//! Sessions, one after another: each opens the keys, starts the work beside it, runs until the
//! connection ends, and settles what is left for the next one.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::AppHandle;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};
use whatsapp_rust::PresencePolicy;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore::types::events::{Event, EventHandler};
use whatsapp_rust::waproto::whatsapp as wa;

use crate::model::{Avatar, State, Status, Update};
use crate::store::{self, Store};
use crate::time::Clock;

use super::avatars::avatars;
use super::people::resolve;
use super::presence::typing;
use super::session::Session;
use super::worker::carry_out;
use super::{Command, Folders, Seed, Shared, emit, note};

/// The app clock moves this often; the view redraws only when the minute changes.
const TICK: Duration = Duration::from_secs(15);

enum End {
    /// The account was unlinked, here or from the phone.
    LoggedOut,
    /// The session stopped: the link codes ran out, or the connection gave up.
    Stopped,
    /// The session couldn't be opened at all.
    Failed,
    /// The app is going away.
    Closed,
}

/// What outlives one session: a reconnect carries on with what the last one learned.
struct Memory {
    account: Option<String>,
    aliases: HashMap<String, String>,
    handed: HashSet<String>,
    avatars: Arc<Mutex<HashMap<String, Avatar>>>,
    /// Edits, deletions, reactions and receipts the last session had queued but not carried
    /// out: the next one does them first.
    carried: Vec<Command>,
    /// Whether the account shows as online, as last asked for.
    available: Arc<AtomicBool>,
}

pub(super) async fn run(
    handle: AppHandle<State>,
    dir: PathBuf,
    store: Store,
    seed: Seed,
    mut commands: UnboundedReceiver<Command>,
) {
    let folders = Folders {
        media: dir.join(store::MEDIA),
        avatars: dir.join(store::AVATARS),
    };
    folders.make();
    let session = dir.join(store::SESSION);
    let mut memory = Memory {
        account: seed.account,
        aliases: seed.aliases,
        handed: seed.hidden,
        avatars: Arc::new(Mutex::new(seed.avatars)),
        carried: Vec::new(),
        available: Arc::new(AtomicBool::new(seed.available)),
    };
    loop {
        match connect(
            &handle,
            &session,
            &folders,
            &store,
            &mut memory,
            &mut commands,
        )
        .await
        {
            End::LoggedOut => {
                forget(&session);
                memory.account = None;
                memory.aliases.clear();
                memory.handed.clear();
                if let Ok(mut avatars) = memory.avatars.lock() {
                    avatars.clear();
                }
                folders.empty();
                store.rewrite(Vec::new());
                handle.update(|s, _| s.reset());
            }
            End::Stopped => sleep(Duration::from_secs(1)).await,
            End::Failed => sleep(Duration::from_secs(5)).await,
            End::Closed => return,
        }
    }
}

/// Deletes the session's keys, so the next session links from nothing.
fn forget(session: &Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = session.as_os_str().to_owned();
        name.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(name));
    }
}

/// Hands each event to the session, counting it.
struct Forward(UnboundedSender<Arc<Event>>, Arc<AtomicU64>);

impl EventHandler for Forward {
    fn handle_event(&self, event: Arc<Event>) {
        self.1.fetch_add(1, Ordering::AcqRel);
        let _ = self.0.send(event);
    }
}

/// One session: from opening the keys to the connection ending.
async fn connect(
    handle: &AppHandle<State>,
    session: &Path,
    folders: &Folders,
    store: &Store,
    memory: &mut Memory,
    commands: &mut UnboundedReceiver<Command>,
) -> End {
    let Some(path) = session.to_str() else {
        return End::Failed;
    };
    let keys = match SqliteStore::open(path).await {
        Ok(keys) => keys,
        Err(error) => {
            eprintln!("whatsapp: the session couldn't be opened: {error}");
            return End::Failed;
        }
    };
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let reported = Arc::new(AtomicU64::new(0));
    let os = match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        _ => "Linux",
    };
    let built = Bot::builder()
        .with_backend(keys)
        .with_event_handler(Forward(events_tx, reported.clone()))
        .with_device_props(
            DevicePropsOverride::new()
                .with_os(os)
                .with_platform_type(wa::device_props::PlatformType::DESKTOP),
        )
        // The account is online only while the window is in front, so the phone keeps notifying.
        .with_presence_policy(PresencePolicy::Manual)
        .build()
        .await;
    let bot = match built {
        Ok(bot) => bot,
        Err(error) => {
            eprintln!("whatsapp: the session couldn't start: {error}");
            return End::Failed;
        }
    };
    note("session started");
    let client = bot.client();
    let mut running = std::pin::pin!(bot.spawn());

    let (avatar_tx, avatar_rx) = mpsc::unbounded_channel();
    let (typing_tx, typing_rx) = mpsc::unbounded_channel();
    let (resolve_tx, resolve_rx) = mpsc::unbounded_channel();
    let (learned_tx, mut learned) = mpsc::unbounded_channel();
    let shared = Arc::new(Shared {
        wire: Mutex::new(HashMap::new()),
        available: memory.available.clone(),
        logged_out: Notify::new(),
        folders: folders.clone(),
        fetches: Semaphore::new(3),
        avatars: avatar_tx,
        typing: typing_tx,
        sending: Mutex::new(None),
        jobs: Mutex::new(JoinSet::new()),
        calls: Mutex::default(),
        reported,
        handled: AtomicU64::new(0),
    });
    let (work_tx, work) = mpsc::unbounded_channel();
    for command in std::mem::take(&mut memory.carried) {
        let _ = work_tx.send(command);
    }
    // Shared, so what the worker hadn't got to can be taken back when the session ends.
    let work = Arc::new(tokio::sync::Mutex::new(work));
    let tasks = [
        tokio::spawn(carry_out(
            client.clone(),
            handle.clone(),
            store.clone(),
            shared.clone(),
            work.clone(),
        )),
        tokio::spawn(avatars(
            client.clone(),
            handle.clone(),
            store.clone(),
            shared.clone(),
            memory.avatars.clone(),
            avatar_rx,
        )),
        tokio::spawn(typing(client.clone(), shared.clone(), typing_rx)),
        tokio::spawn(resolve(client.clone(), resolve_rx, learned_tx)),
    ];
    let mut session = Session {
        client: client.clone(),
        handle: handle.clone(),
        store: store.clone(),
        shared: shared.clone(),
        aliases: std::mem::take(&mut memory.aliases),
        handed: std::mem::take(&mut memory.handed),
        asked: HashSet::new(),
        resolve: resolve_tx,
        avatars: memory.avatars.clone(),
        pushed: HashMap::new(),
        stamp: 0,
    };
    let mut tick = tokio::time::interval(TICK);

    let end = loop {
        tokio::select! {
            _ = running.as_mut() => break End::Stopped,
            _ = shared.logged_out.notified() => break End::LoggedOut,
            event = events.recv() => {
                let Some(event) = event else { break End::Stopped };
                if session.event(&event, &mut memory.account).await {
                    break End::LoggedOut;
                }
                shared.handled.fetch_add(1, Ordering::AcqRel);
            }
            command = commands.recv() => match command {
                Some(command) => session.route(command, &work_tx),
                None => break End::Closed,
            },
            Some((hidden, phone)) = learned.recv() => {
                let update = session.learn(&hidden.to_non_ad_string(), &phone.to_non_ad_string());
                if let Ok(mut wire) = shared.wire.lock() {
                    wire.insert(phone.to_non_ad_string(), hidden.to_non_ad());
                }
                session.emit(update.into_iter().collect());
            }
            _ = tick.tick() => handle.update_if(|s, _| {
                let clock = Clock::system();
                let moved = clock.now / 60 != s.clock.now / 60;
                s.clock = clock;
                // Messages whose time is up leave as the clock passes it.
                s.expire() || moved
            }),
        }
    };
    for task in &tasks {
        task.abort();
    }
    // Once the worker has stopped, what it hadn't finished is settled: a send in flight or
    // still queued is marked failed, so it can be sent again; anything else waits for the
    // next session, unless the account is gone.
    for task in tasks {
        let _ = task.await;
    }
    // Nothing the session started outlives it: after a logout, a fetch or a group list
    // finishing late would write into the emptied folders and the fresh log.
    let jobs = shared.jobs.lock().map(|mut j| std::mem::take(&mut *j));
    if let Ok(mut jobs) = jobs {
        jobs.shutdown().await;
    }
    let mut failed = Vec::new();
    if let Some((chat, id)) = shared.sending.lock().ok().and_then(|mut s| s.take()) {
        failed.push(Update::Status {
            chat,
            ids: vec![id],
            status: Status::Failed,
        });
    }
    {
        let mut work = work.lock().await;
        while let Ok(command) = work.try_recv() {
            match command {
                Command::Send { chat, message, .. } => failed.push(Update::Status {
                    chat,
                    ids: vec![message.id],
                    status: Status::Failed,
                }),
                command if !matches!(end, End::LoggedOut) => memory.carried.push(command),
                _ => {}
            }
        }
    }
    emit(handle, store, failed);
    memory.aliases = std::mem::take(&mut session.aliases);
    memory.handed = std::mem::take(&mut session.handed);
    if !matches!(end, End::Stopped) {
        let _ = timeout(Duration::from_secs(5), async {
            let _ = client.shutdown().await;
            running.as_mut().await;
        })
        .await;
    }
    handle.update(|s, _| s.online = false);
    end
}
