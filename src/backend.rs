//! The WhatsApp connection: a thread with its own async runtime that links this device, turns
//! what the protocol library reports into [`Update`]s, and carries out the UI's [`Command`]s.
//! Every update is logged before the UI folds it in, so a relaunch replays the same history.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::AppHandle;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until, timeout};
use whatsapp_rust::download::{DownloadLimits, DownloadParams};
use whatsapp_rust::media::{
    AudioOptions, DocumentOptions, ImageOptions, VideoOptions, audio_message, document_message,
    image_message, video_message,
};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::proto_helpers::{MessageExt, build_quote_context};
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore::types::events::{Event, EventHandler};
use whatsapp_rust::wacore::types::presence::{ChatActivity, ReceiptType};
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{
    EditOptions, Jid, PresencePolicy, ProfilePictureLookup, ProfilePictureRequest,
    ProfilePictureTarget, ProfilePictureType, RevokeType, UploadOptions,
};

use crate::files;
use crate::model::{
    Avatar, Card, Detail, Kind, Link, ME, Media, Message, Quote, State, Status, Update,
};
use crate::pictures::{from_base64, to_base64};
use crate::qr;
use crate::store::{self, Store};
use crate::time::Clock;

/// What the UI asks of the connection.
pub enum Command {
    /// Send this pending message; its id is the local one until WhatsApp gives it another.
    /// `again` when it failed before and is already in the log.
    Send {
        chat: String,
        message: Message,
        again: bool,
    },
    /// React to a message with an emoji, or with none to take the reaction back.
    React {
        chat: String,
        id: String,
        from_me: bool,
        sender: Option<String>,
        emoji: String,
    },
    /// Change the text of a message this account sent.
    Edit {
        chat: String,
        id: String,
        text: String,
    },
    /// Delete a message this account sent, for everyone.
    Revoke {
        chat: String,
        id: String,
    },
    /// Fetch a message's file into the media folder.
    Fetch {
        chat: String,
        id: String,
        kind: Kind,
        media: Media,
    },
    /// The draft in this chat changed.
    Typing {
        chat: String,
    },
    /// Is this phone number on WhatsApp?
    Find {
        number: String,
    },
    /// Ask the phone for messages older than this one.
    Earlier {
        chat: String,
        id: String,
        from_me: bool,
        ts: i64,
    },
    /// Check this chat's profile picture.
    Avatar {
        id: String,
    },
    /// Tell the senders these messages were read: `(message id, who wrote it in a group)`.
    MarkRead {
        chat: String,
        messages: Vec<(String, Option<String>)>,
    },
    /// Pin a chat at this Unix second, or unpin it (0).
    Pin {
        chat: String,
        at: i64,
    },
    /// Archive a chat, or bring it back.
    Archive {
        chat: String,
        archived: bool,
    },
    /// Mute a chat until this Unix second (`i64::MAX` for always), or unmute it (0).
    Mute {
        chat: String,
        until: i64,
    },
    /// Show the account as online, or stop.
    Presence {
        available: bool,
    },
    Logout,
}

#[derive(Clone)]
pub struct Backend {
    tx: UnboundedSender<Command>,
}

impl Backend {
    pub fn send(&self, command: Command) {
        let _ = self.tx.send(command);
    }
}

/// How long a send or a receipt may take before it counts as failed.
const SEND_TIMEOUT: Duration = Duration::from_secs(60);
/// A "typing" notice with no "stopped" after it is dropped after this long.
const TYPING_FOR: Duration = Duration::from_secs(20);
/// The app clock moves this often; the view redraws only when the minute changes.
const TICK: Duration = Duration::from_secs(15);
/// How long sending or fetching a file may take.
const FILE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How long a question to WhatsApp (a number, a picture, a hidden address) may take.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
/// The largest file this app sends: it is held in memory while it goes out.
const LARGEST: usize = 100 * 1024 * 1024;
/// "Typing" is said again this often while the draft keeps changing, and taken back after
/// this long without a change.
const TYPING_EVERY: Duration = Duration::from_secs(5);
const TYPING_IDLE: Duration = Duration::from_secs(6);
/// A profile picture is checked again after this long.
const AVATAR_FRESH: i64 = 86_400;
/// Profile pictures are asked for this far apart, and at most this many in one session.
const AVATAR_GAP: Duration = Duration::from_millis(500);
const AVATAR_CAP: usize = 400;
/// How many hidden addresses one session asks WhatsApp to name.
const RESOLVE_CAP: usize = 100;
/// How many earlier messages one request asks the phone for.
const EARLIER: i32 = 50;

/// What the last run knew, which the connection carries on from.
#[derive(Default)]
pub struct Seed {
    /// The address the saved chats belong to: linking a different account starts them over.
    pub account: Option<String>,
    /// Hidden addresses already matched to a phone number.
    pub aliases: HashMap<String, String>,
    /// Hidden addresses the saved chats still go by.
    pub hidden: HashSet<String>,
    pub avatars: HashMap<String, Avatar>,
}

/// Starts the connection on its own thread.
pub fn start(handle: AppHandle<State>, dir: PathBuf, store: Store, seed: Seed) -> Backend {
    let (tx, rx) = mpsc::unbounded_channel();
    std::thread::Builder::new()
        .name("whatsapp".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("the async runtime starts");
            runtime.block_on(run(handle, dir, store, seed, rx));
        })
        .expect("the connection thread starts");
    Backend { tx }
}

/// Says what the connection is doing, on stderr, when `WHATSAPP_RUNE_LOG` is set. Never
/// carries a name, a number or a message.
fn note(what: &str) {
    static ON: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os("WHATSAPP_RUNE_LOG").is_some());
    if *ON {
        eprintln!("whatsapp: {what}");
    }
}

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
}

async fn run(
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

/// Where fetched files and profile pictures are kept.
#[derive(Clone)]
struct Folders {
    media: PathBuf,
    avatars: PathBuf,
}

impl Folders {
    fn make(&self) {
        let _ = std::fs::create_dir_all(&self.media);
        let _ = std::fs::create_dir_all(&self.avatars);
    }

    /// Deletes every file an account left behind.
    fn empty(&self) {
        let _ = std::fs::remove_dir_all(&self.media);
        let _ = std::fs::remove_dir_all(&self.avatars);
        self.make();
    }
}

struct Forward(UnboundedSender<Arc<Event>>);

impl EventHandler for Forward {
    fn handle_event(&self, event: Arc<Event>) {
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
    let os = match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        _ => "Linux",
    };
    let built = Bot::builder()
        .with_backend(keys)
        .with_event_handler(Forward(events_tx))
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
        available: AtomicBool::new(true),
        logged_out: Notify::new(),
        folders: folders.clone(),
        fetches: Semaphore::new(3),
        avatars: avatar_tx,
        typing: typing_tx,
        sending: Mutex::new(None),
        jobs: Mutex::new(JoinSet::new()),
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
                moved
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

/// What the session and the command worker both need.
struct Shared {
    /// An address as the app names it → the one WhatsApp used for it, which receipts answer to.
    wire: Mutex<HashMap<String, Jid>>,
    /// Whether the window is in front.
    available: AtomicBool,
    logged_out: Notify,
    folders: Folders,
    /// How many files are fetched at once.
    fetches: Semaphore,
    avatars: UnboundedSender<Want>,
    typing: UnboundedSender<Typed>,
    /// The send the worker is carrying out: `(chat, local id)`.
    sending: Mutex<Option<(String, String)>>,
    /// Work the session started beside the queue: stopped when the session ends.
    jobs: Mutex<JoinSet<()>>,
}

/// A chat whose profile picture should be checked; `changed` when WhatsApp said it is new.
struct Want {
    id: String,
    changed: bool,
}

enum Typed {
    /// The draft in this chat changed.
    Key(String),
    /// A message went out, which ends "typing" on its own.
    Sent,
}

impl Shared {
    /// Runs work that belongs to this session, and ends with it.
    fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        if let Ok(mut jobs) = self.jobs.lock() {
            // What has finished is let go, so the set holds only what still runs.
            while jobs.try_join_next().is_some() {}
            jobs.spawn(work);
        }
    }

    fn wire(&self, id: &str) -> Option<Jid> {
        self.wire
            .lock()
            .ok()
            .and_then(|w| w.get(id).cloned())
            .or_else(|| id.parse().ok())
    }
}

/// Runs its closure when dropped, unless defused: work stopped when its session ends still
/// tells the app it is over.
struct Settle<F: FnOnce()>(Option<F>);

impl<F: FnOnce()> Settle<F> {
    fn new(settle: F) -> Self {
        Settle(Some(settle))
    }

    fn defuse(mut self) {
        self.0 = None;
    }
}

impl<F: FnOnce()> Drop for Settle<F> {
    fn drop(&mut self) {
        if let Some(settle) = self.0.take() {
            settle();
        }
    }
}

/// Writes a file without leaving the task: a task stopped while writing still finishes
/// the write before it stops, so nothing lands in a folder after its session ended.
fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    tokio::task::block_in_place(|| std::fs::write(path, bytes))
}

fn now() -> i64 {
    Clock::system().now
}

fn emit(handle: &AppHandle<State>, store: &Store, updates: Vec<Update>) {
    if updates.is_empty() {
        return;
    }
    store.append(updates.clone());
    handle.update(move |s, _| s.apply_all(updates));
}

/// Carries out the UI's commands one at a time, so messages leave in the order they were sent.
async fn carry_out(
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
    work: Arc<tokio::sync::Mutex<UnboundedReceiver<Command>>>,
) {
    // The queue stays locked while a command is carried out; only the session, once this
    // task has stopped, takes it.
    while let Some(command) = work.lock().await.recv().await {
        match command {
            Command::Send { chat, message, .. } => {
                // Already in the log as pending: the session put it there when it was queued.
                if let Ok(mut sending) = shared.sending.lock() {
                    *sending = Some((chat.clone(), message.id.clone()));
                }
                let _ = shared.typing.send(Typed::Sent);
                let limit = if message.media.is_some() {
                    FILE_TIMEOUT
                } else {
                    SEND_TIMEOUT
                };
                let source = message.media.as_ref().and_then(|m| m.file.clone());
                let mut changed = false;
                let sent = timeout(
                    limit,
                    deliver(&client, &shared, &chat, &message, &mut changed),
                )
                .await
                .ok()
                .flatten();
                let mut updates = Vec::new();
                if changed {
                    // As WhatsApp says it: the new code is trusted, and the chat shows that.
                    updates.push(Update::Message {
                        chat: chat.clone(),
                        message: Message::security_code_changed(&message),
                    });
                }
                let cleanup = match sent {
                    Some((id, media)) => {
                        // Only once the message points at a kept copy, not the original.
                        let replaced = media.as_ref().is_some_and(|m| m.file != source);
                        if let Some(media) = media {
                            updates.push(Update::Media {
                                chat: chat.clone(),
                                id: message.id.clone(),
                                media,
                            });
                        }
                        updates.push(Update::Sent {
                            chat,
                            local: message.id,
                            id,
                            ts: now(),
                        });
                        replaced.then_some(source).flatten()
                    }
                    None => {
                        updates.push(Update::Status {
                            chat,
                            ids: vec![message.id],
                            status: Status::Failed,
                        });
                        None
                    }
                };
                if let Ok(mut sending) = shared.sending.lock() {
                    *sending = None;
                }
                emit(&handle, &store, updates);
                if let Some(source) = cleanup {
                    remove_pasted(&shared.folders.media, Path::new(&source));
                }
            }
            Command::React {
                chat,
                id,
                from_me,
                sender,
                emoji,
            } => {
                // The UI already shows the reaction; the log has to agree after a relaunch.
                store.append(vec![Update::Reaction {
                    chat: chat.clone(),
                    id: id.clone(),
                    who: ME.to_owned(),
                    emoji: emoji.clone(),
                }]);
                let Some(to) = address(&chat) else {
                    continue;
                };
                let mut key = wa::MessageKey::default();
                key.remote_jid = Some(to.to_string());
                key.from_me = Some(from_me);
                key.id = Some(id);
                key.participant = sender
                    .and_then(|s| shared.wire(&s))
                    .map(|jid| jid.to_string());
                let _ = timeout(SEND_TIMEOUT, client.send_reaction_raw(to, key, &emoji)).await;
            }
            Command::Edit { chat, id, text } => {
                // The UI already shows the new text; the log has to agree after a relaunch.
                store.append(vec![Update::Edited {
                    chat: chat.clone(),
                    id: id.clone(),
                    text: text.clone(),
                    from_me: Some(true),
                    sender: None,
                }]);
                let Some(to) = address(&chat) else {
                    continue;
                };
                let body = text_message(&text, None);
                let edit = client.edit_message_raw(to, id, body, EditOptions::default());
                if !matches!(timeout(SEND_TIMEOUT, edit).await, Ok(Ok(_))) {
                    note("edit failed");
                }
            }
            Command::Revoke { chat, id } => {
                store.append(vec![Update::Deleted {
                    chat: chat.clone(),
                    id: id.clone(),
                    from_me: Some(true),
                    sender: None,
                }]);
                let Some(to) = address(&chat) else {
                    continue;
                };
                let revoke = client.revoke_message_raw(to, id, RevokeType::Sender);
                if !matches!(timeout(SEND_TIMEOUT, revoke).await, Ok(Ok(_))) {
                    note("delete failed");
                }
            }
            Command::MarkRead { chat, messages } => {
                // The UI already shows the chat as read; the log has to agree after a relaunch.
                store.append(vec![Update::Read { chat: chat.clone() }]);
                let Some(to) = shared.wire(&chat) else {
                    continue;
                };
                let mut by_sender: Vec<(Option<String>, Vec<String>)> = Vec::new();
                for (id, sender) in messages {
                    match by_sender.iter_mut().find(|(s, _)| *s == sender) {
                        Some((_, ids)) => ids.push(id),
                        None => by_sender.push((sender, vec![id])),
                    }
                }
                for (sender, ids) in by_sender {
                    let sender = sender.and_then(|s| shared.wire(&s));
                    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                    let _ = timeout(
                        SEND_TIMEOUT,
                        client.mark_as_read(&to, sender.as_ref(), &ids),
                    )
                    .await;
                }
            }
            Command::Pin { chat, at } => {
                // The UI already shows it; the log has to agree after a relaunch.
                store.append(vec![Update::Pin {
                    id: chat.clone(),
                    at,
                }]);
                let Some(to) = shared.wire(&chat) else {
                    continue;
                };
                let actions = client.chat_actions();
                let done = if at != 0 {
                    timeout(SEND_TIMEOUT, actions.pin_chat(&to)).await
                } else {
                    timeout(SEND_TIMEOUT, actions.unpin_chat(&to)).await
                };
                if !matches!(done, Ok(Ok(()))) {
                    note("pin failed");
                }
            }
            Command::Archive { chat, archived } => {
                store.append(vec![Update::Archive {
                    id: chat.clone(),
                    archived,
                }]);
                let Some(to) = shared.wire(&chat) else {
                    continue;
                };
                // No message range: WhatsApp takes that as safe from a device that may not
                // have every message of the chat.
                let actions = client.chat_actions();
                let done = if archived {
                    timeout(SEND_TIMEOUT, actions.archive_chat(&to, None)).await
                } else {
                    timeout(SEND_TIMEOUT, actions.unarchive_chat(&to, None)).await
                };
                if !matches!(done, Ok(Ok(()))) {
                    note("archive failed");
                }
            }
            Command::Mute { chat, until } => {
                store.append(vec![Update::Mute {
                    id: chat.clone(),
                    until,
                }]);
                let Some(to) = shared.wire(&chat) else {
                    continue;
                };
                let actions = client.chat_actions();
                let done = match until {
                    0 => timeout(SEND_TIMEOUT, actions.unmute_chat(&to)).await,
                    i64::MAX => timeout(SEND_TIMEOUT, actions.mute_chat(&to)).await,
                    until => {
                        let ms = until.saturating_mul(1000);
                        timeout(SEND_TIMEOUT, actions.mute_chat_until(&to, ms)).await
                    }
                };
                if !matches!(done, Ok(Ok(()))) {
                    note("mute failed");
                }
            }
            Command::Presence { available } => {
                shared.available.store(available, Ordering::Relaxed);
                show_presence(&client, available).await;
            }
            Command::Logout => {
                let _ = timeout(SEND_TIMEOUT, client.logout()).await;
                shared.logged_out.notify_one();
            }
            // These never wait behind a send: the session routes them elsewhere.
            Command::Fetch { .. }
            | Command::Typing { .. }
            | Command::Find { .. }
            | Command::Earlier { .. }
            | Command::Avatar { .. } => {}
        }
    }
}

/// Where a message, and an edit, deletion or reaction of one, is sent: the chat's own
/// address, as the app names it. Edits and deletions name their message by this address
/// (the raw calls put it in the message key), so it has to be the one the message went to.
/// [`Shared::wire`] is for answering what arrived: it can give a hidden address the
/// contact wrote from, which is not where this app's messages went.
fn address(chat: &str) -> Option<Jid> {
    chat.parse().ok()
}

/// Removes a temporary pasted image once its uploaded copy is kept in the media folder.
fn remove_pasted(media_dir: &Path, path: &Path) {
    if path.parent() == Some(media_dir)
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(crate::model::PASTED_PREFIX))
    {
        let _ = std::fs::remove_file(path);
    }
}

/// What the library says, through the error's chain of causes, when a person's security
/// code (their phone's identity key) no longer matches the one this device stored: they
/// reinstalled WhatsApp or moved to a new phone. The library's error type for it is not
/// public, so it is told apart by these words.
const IDENTITY_CHANGED: &str = "primary identity changed during companion bootstrap";

/// Whether a send failed only because the person's security code changed.
fn identity_changed(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |e| e.source())
        .any(|e| e.to_string().contains(IDENTITY_CHANGED))
}

/// After a send to a person failed because their security code changed (`code_changed`,
/// from [`identity_changed`]), forgets the code this device stored for them, the way
/// WhatsApp itself accepts a new one. True when it was forgotten and the send is worth one
/// more try; groups and other failures are left alone. `changed` is set once the code was
/// forgotten, and only one try is made.
async fn recover(client: &Client, to: &Jid, code_changed: bool, changed: &mut bool) -> bool {
    if *changed || !code_changed || !(to.is_pn() || to.is_lid()) {
        return false;
    }
    note(&format!(
        "security code of {to} changed: forgetting the old one"
    ));
    // The library may hold the code under the phone number and under the hidden address
    // (LID); both are cleared. `delete_sessions` removes each address's session and
    // identity together through the library's own cache and writes that to disk.
    let mut people = vec![to.to_non_ad()];
    if let Ok(Some(entry)) = client.get_lid_pn_entry(to).await {
        people.push(if to.is_lid() {
            Jid::pn(&*entry.phone_number)
        } else {
            Jid::lid(&*entry.lid)
        });
    }
    match client.signal().delete_sessions(&people).await {
        Ok(()) => {
            *changed = true;
            true
        }
        Err(e) => {
            note(&format!(
                "forgetting the security code of {to} failed: {e:?}"
            ));
            false
        }
    }
}

/// Sends one message: its file first, if it has one. Gives the id WhatsApp knows it by, and
/// where the file went.
async fn deliver(
    client: &Arc<Client>,
    shared: &Shared,
    chat: &str,
    message: &Message,
    changed: &mut bool,
) -> Option<(String, Option<Media>)> {
    let to = address(chat)?;
    let mut context = message
        .quote
        .as_ref()
        .map(|quote| quote_context(client, shared, chat, quote));
    if message.forwarded {
        let context = context.get_or_insert_with(wa::ContextInfo::default);
        context.is_forwarded = Some(true);
        context.forwarding_score = Some(1);
    }
    let (wire, media) = match (message.kind, &message.media, message.detail.as_deref()) {
        // A poll is always a new one: it needs its own secret for the votes.
        (Kind::Poll, _, Some(Detail::Poll { options, choose })) => {
            let polls = client.polls();
            let poll = || polls.create(to.clone(), &message.text, options, *choose);
            let created = match poll().await {
                Ok(created) => created,
                Err(e) if recover(client, &to, identity_changed(&e), changed).await => {
                    match poll().await {
                        Ok(created) => created,
                        Err(e) => {
                            note(&format!("poll to {to} failed again: {e:?}"));
                            return None;
                        }
                    }
                }
                Err(e) => {
                    note(&format!("poll to {to} failed: {e:?}"));
                    return None;
                }
            };
            return Some((created.send_result().message_id.to_string(), None));
        }
        (Kind::Sticker, Some(media), _) => (sticker_message(media, context)?, None),
        (Kind::Location, _, Some(Detail::Location { lat, lng, address })) => {
            let mut location = wa::message::LocationMessage::default();
            location.degrees_latitude = Some(*lat);
            location.degrees_longitude = Some(*lng);
            location.name = Some(message.text.clone()).filter(|n| !n.is_empty());
            location.address = address.clone();
            location.context_info = context.map(MessageField::some).unwrap_or_default();
            let mut wire = wa::Message::default();
            wire.location_message = MessageField::some(location);
            (wire, None)
        }
        (Kind::Contact, _, Some(Detail::Contacts { cards })) => {
            (contacts_message(&message.text, cards, context), None)
        }
        (_, Some(media), _) => {
            let (wire, media) = attach(client, shared, chat, message, media, context).await?;
            (wire, Some(media))
        }
        _ => (text_message(&message.text, context), None),
    };
    // Kept for one more try, should the person's security code have changed.
    let again = wire.clone();
    let sent = match client.send_message(to.clone(), wire).await {
        Ok(sent) => sent,
        Err(e) if recover(client, &to, identity_changed(&e), changed).await => {
            match client.send_message(to.clone(), again).await {
                Ok(sent) => sent,
                Err(e) => {
                    note(&format!("send to {to} failed again: {e:?}"));
                    return None;
                }
            }
        }
        Err(e) => {
            note(&format!("send to {to} failed: {e:?}"));
            return None;
        }
    };
    Some((sent.message_id.to_string(), media))
}

/// A sticker sent again under the keys it already has on WhatsApp's servers.
fn sticker_message(media: &Media, context: Option<wa::ContextInfo>) -> Option<wa::Message> {
    let mut sticker = wa::message::StickerMessage::default();
    sticker.direct_path = Some(media.path.clone());
    sticker.media_key = Some(from_base64(&media.key)?);
    sticker.file_sha256 = Some(from_base64(&media.sha)?);
    sticker.file_enc_sha256 = Some(from_base64(&media.enc)?);
    sticker.file_length = Some(media.size);
    sticker.mimetype = Some(media.mime.clone()).filter(|m| !m.is_empty());
    sticker.width = Some(media.w).filter(|w| *w > 0);
    sticker.height = Some(media.h).filter(|h| *h > 0);
    sticker.context_info = context.map(MessageField::some).unwrap_or_default();
    let mut wire = wa::Message::default();
    wire.sticker_message = MessageField::some(sticker);
    Some(wire)
}

/// One contact card, or several under one name.
fn contacts_message(name: &str, cards: &[Card], context: Option<wa::ContextInfo>) -> wa::Message {
    let card = |c: &Card| {
        let mut contact = wa::message::ContactMessage::default();
        contact.display_name = Some(c.name.clone());
        contact.vcard = Some(c.vcard.clone());
        contact
    };
    let mut wire = wa::Message::default();
    match cards {
        [one] => {
            let mut contact = card(one);
            contact.context_info = context.map(MessageField::some).unwrap_or_default();
            wire.contact_message = MessageField::some(contact);
        }
        many => {
            let mut contacts = wa::message::ContactsArrayMessage::default();
            contacts.display_name = Some(name.to_owned());
            contacts.contacts = many.iter().map(card).collect();
            contacts.context_info = context.map(MessageField::some).unwrap_or_default();
            wire.contacts_array_message = MessageField::some(contacts);
        }
    }
    wire
}

/// Whether a message arrived marked as passed on from another chat.
fn forwarded(message: &wa::Message) -> bool {
    message
        .context_info()
        .is_some_and(|c| c.is_forwarded == Some(true))
}

fn text_message(text: &str, context: Option<wa::ContextInfo>) -> wa::Message {
    let mut message = wa::Message::default();
    match context {
        Some(context) => {
            let mut body = wa::message::ExtendedTextMessage::default().with_text(text);
            body.context_info = MessageField::some(context);
            message.extended_text_message = MessageField::some(body);
        }
        None => message.conversation = Some(text.to_owned()),
    }
    message
}

/// What a reply carries about the message it answers.
fn quote_context(client: &Client, shared: &Shared, chat: &str, quote: &Quote) -> wa::ContextInfo {
    let author = if quote.from_me {
        client.pn().or_else(|| client.lid())
    } else {
        shared.wire(quote.sender.as_deref().unwrap_or(chat))
    };
    let mut quoted = wa::Message::default();
    quoted.conversation = Some(quote.preview());
    build_quote_context(
        quote.id.clone(),
        author.map(|jid| jid.to_non_ad_string()).unwrap_or_default(),
        &quoted,
    )
}

/// Uploads a message's file and builds the message around it.
async fn attach(
    client: &Arc<Client>,
    shared: &Shared,
    chat: &str,
    message: &Message,
    media: &Media,
    context: Option<wa::ContextInfo>,
) -> Option<(wa::Message, Media)> {
    let path = PathBuf::from(media.file.as_ref()?);
    let path = if path.is_absolute() {
        path
    } else {
        shared.folders.media.join(path)
    };
    // Checked before the file is read: one too large to send is never loaded whole.
    let size = tokio::fs::metadata(&path).await.ok()?.len();
    if size > LARGEST as u64 {
        return None;
    }
    let kind = message.kind;
    let out = tokio::task::spawn_blocking(move || files::outgoing(&path, kind))
        .await
        .ok()??;
    // A photo that doesn't decode goes as a document, under its own name.
    let (kind, name) = (out.kind, media.name.clone().or_else(|| out.name.clone()));
    if out.bytes.len() > LARGEST {
        return None;
    }
    // A copy stays in the media folder, so the message still opens if the original moves.
    // If the copy can't be written, the message keeps pointing at the original.
    let kept = media_name(chat, &message.id, &out.ext);
    let kept = match write_file(&shared.folders.media.join(&kept), &out.bytes) {
        Ok(()) => Some(kept),
        Err(_) => media.file.clone(),
    };

    let kind_of = match kind {
        Kind::Photo => MediaType::Image,
        Kind::Video => MediaType::Video,
        Kind::Voice | Kind::Audio => MediaType::Audio,
        _ => MediaType::Document,
    };
    let upload = client
        .upload(out.bytes, kind_of, UploadOptions::default())
        .await
        .ok()?;
    let stored = Media {
        path: upload.direct_path.clone(),
        key: to_base64(&upload.media_key),
        sha: to_base64(&upload.file_sha256),
        enc: to_base64(&upload.file_enc_sha256),
        size: upload.file_length,
        mime: out.mime.clone(),
        w: out.w,
        h: out.h,
        secs: media.secs,
        name: name.clone(),
        thumb: out.thumb.as_deref().map(to_base64),
        file: kept,
    };
    let caption = Some(message.text.clone()).filter(|t| !t.is_empty());
    let context = context.map(Box::new);
    let wire = match kind {
        Kind::Photo => {
            let mut options = ImageOptions::default().with_mimetype(out.mime);
            if let Some(caption) = caption {
                options = options.with_caption(caption);
            }
            if let Some(thumb) = out.thumb {
                options = options.with_jpeg_thumbnail(thumb);
            }
            if let Some(context) = context {
                options = options.with_context_info(context);
            }
            let mut wire = image_message(upload, options);
            if let Some(image) = wire.image_message.as_option_mut() {
                image.width = Some(out.w);
                image.height = Some(out.h);
            }
            wire
        }
        Kind::Video => {
            let mut options = VideoOptions::default().with_mimetype(out.mime);
            if let Some(caption) = caption {
                options = options.with_caption(caption);
            }
            if let Some(context) = context {
                options = options.with_context_info(context);
            }
            video_message(upload, options)
        }
        Kind::Voice | Kind::Audio => {
            let mut options = AudioOptions::default()
                .with_mimetype(out.mime)
                .with_ptt(kind == Kind::Voice);
            if media.secs > 0 {
                options = options.with_duration_seconds(media.secs);
            }
            if let Some(context) = context {
                options = options.with_context_info(context);
            }
            audio_message(upload, options)
        }
        _ => {
            let mut options = DocumentOptions::default().with_mimetype(out.mime);
            if let Some(name) = &name {
                options = options
                    .with_file_name(name.clone())
                    .with_title(name.clone());
            }
            if let Some(caption) = caption {
                options = options.with_caption(caption);
            }
            if let Some(context) = context {
                options = options.with_context_info(context);
            }
            document_message(upload, options)
        }
    };
    Some((wire, stored))
}

/// What a message's file is called in the media folder. Message ids are only unique within
/// a chat, so the chat is part of the name. Files saved under the older name (the id alone)
/// still open: a message keeps the name its file was saved under.
fn media_name(chat: &str, id: &str, ext: &str) -> String {
    format!("{}-{}.{ext}", files::safe(chat), files::safe(id))
}

/// Fetches a message's file and saves it in the media folder.
async fn fetch(
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
    (chat, id, kind, media): (String, String, Kind, Media),
) {
    // If this is stopped with its session, the message is shown as not fetched.
    let failed = {
        let (handle, chat, id) = (handle.clone(), chat.clone(), id.clone());
        Settle::new(move || handle.update(move |s, _| s.fetch_failed(&chat, &id)))
    };
    let _turn = shared.fetches.acquire().await;
    let saved = timeout(FILE_TIMEOUT, async {
        let (key, sha, enc) = (
            from_base64(&media.key)?,
            from_base64(&media.sha)?,
            from_base64(&media.enc)?,
        );
        let kind_of = match kind {
            Kind::Photo => MediaType::Image,
            Kind::Video => MediaType::Video,
            Kind::Voice | Kind::Audio => MediaType::Audio,
            Kind::Sticker => MediaType::Sticker,
            _ => MediaType::Document,
        };
        let from =
            DownloadParams::encrypted(media.path.clone(), &key, &sha, &enc, media.size, kind_of)
                .ok()?;
        let bytes = client
            .download(&from, DownloadLimits::default())
            .await
            .ok()?;
        let name = media_name(
            &chat,
            &id,
            &files::extension(kind, &media.mime, media.name.as_deref()),
        );
        write_file(&shared.folders.media.join(&name), &bytes).ok()?;
        files::quarantine(&shared.folders.media.join(&name));
        Some(name)
    })
    .await
    .ok()
    .flatten();
    match saved {
        Some(name) => {
            failed.defuse();
            let media = Media {
                file: Some(name),
                ..media
            };
            emit(
                &handle,
                &store,
                vec![Update::Media {
                    chat,
                    id: id.clone(),
                    media,
                }],
            );
            handle.update(move |s, tx| s.arrived(&id, tx));
        }
        // Dropping `failed` says so.
        None => note("a file couldn't be fetched"),
    }
}

/// Asks whether a phone number is on WhatsApp.
async fn find(client: Arc<Client>, handle: AppHandle<State>, number: String) {
    let failed = {
        let (handle, number) = (handle.clone(), number.clone());
        Settle::new(move || handle.update(move |s, _| s.find_failed(&number)))
    };
    let asked = Jid::pn(number.as_str());
    let answer = timeout(
        LOOKUP_TIMEOUT,
        client
            .contacts()
            .is_on_whatsapp(std::slice::from_ref(&asked)),
    )
    .await;
    // Otherwise dropping `failed` says so.
    if let Ok(Ok(found)) = answer {
        let id = found.into_iter().find(|r| r.is_registered).map(|r| {
            r.pn_jid
                .or_else(|| r.jid.is_pn().then_some(r.jid))
                .unwrap_or(asked)
                .to_non_ad_string()
        });
        failed.defuse();
        handle.update(move |s, _| s.found(&number, id));
    }
}

/// Asks the phone for a chat's earlier messages. They arrive as history; if nothing does,
/// the request is let go.
async fn earlier(
    client: Arc<Client>,
    handle: AppHandle<State>,
    shared: Arc<Shared>,
    (chat, id, from_me, ts): (String, String, bool, i64),
) {
    // Let go however this ends, even stopped with its session.
    let _done = {
        let chat = chat.clone();
        Settle::new(move || handle.update(move |s, _| s.earlier_done(&chat, false)))
    };
    let asked = match shared.wire(&chat) {
        Some(jid) => matches!(
            timeout(
                LOOKUP_TIMEOUT,
                client.fetch_message_history(&jid, &id, from_me, ts * 1000, EARLIER),
            )
            .await,
            Ok(Ok(_))
        ),
        None => false,
    };
    if asked {
        sleep(Duration::from_secs(25)).await;
    }
}

/// Tells the other side when this account is typing: said once, repeated while the draft
/// keeps changing, and taken back when it rests.
async fn typing(client: Arc<Client>, shared: Arc<Shared>, mut typed: UnboundedReceiver<Typed>) {
    // The chat being typed in, when "typing" was last said, and when it lapses.
    let mut current: Option<(Jid, Instant, Instant)> = None;
    loop {
        let lapse = current.as_ref().map(|c| c.2);
        tokio::select! {
            typed = typed.recv() => match typed {
                None => return,
                Some(Typed::Sent) => current = None,
                Some(Typed::Key(chat)) => {
                    let Some(to) = shared.wire(&chat) else { continue };
                    let now = Instant::now();
                    let said = match &current {
                        Some((at, said, _)) if *at == to && now.duration_since(*said) < TYPING_EVERY => *said,
                        _ => {
                            if let Some((old, ..)) = current.take().filter(|c| c.0 != to) {
                                let _ = client.chatstate().send_paused(&old).await;
                            }
                            let _ = client.chatstate().send_composing(&to).await;
                            now
                        }
                    };
                    current = Some((to, said, now + TYPING_IDLE));
                }
            },
            _ = async {
                match lapse {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some((to, ..)) = current.take() {
                    let _ = client.chatstate().send_paused(&to).await;
                }
            }
        }
    }
}

/// Asks WhatsApp which phone numbers hidden addresses stand for, a few at a time.
async fn resolve(
    client: Arc<Client>,
    mut hidden: UnboundedReceiver<Jid>,
    learned: UnboundedSender<(Jid, Jid)>,
) {
    let mut asked = 0;
    while let Some(first) = hidden.recv().await {
        let mut batch = vec![first];
        while batch.len() < 20
            && let Ok(next) = hidden.try_recv()
        {
            batch.push(next);
        }
        if asked >= RESOLVE_CAP {
            continue;
        }
        asked += batch.len();
        if let Ok(Ok(found)) =
            timeout(LOOKUP_TIMEOUT, client.contacts().get_user_info(&batch)).await
        {
            for (jid, info) in found {
                if let Some(phone) = info.pn_jid.filter(|p| p.is_pn()) {
                    let _ = learned.send((jid, phone));
                }
            }
        }
        sleep(Duration::from_secs(3)).await;
    }
}

/// Keeps profile pictures current: asks WhatsApp for each wanted chat's picture, fetches
/// one that is new, and leaves alone what was checked within a day.
async fn avatars(
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
    known: Arc<Mutex<HashMap<String, Avatar>>>,
    mut wanted: UnboundedReceiver<Want>,
) {
    let web: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(LOOKUP_TIMEOUT))
        .build()
        .into();
    let folder = &shared.folders.avatars;
    let mut asked = 0;
    while let Some(want) = wanted.recv().await {
        let had = known.lock().ok().and_then(|k| k.get(&want.id).cloned());
        let fresh = had.as_ref().is_some_and(|a| now() - a.at < AVATAR_FRESH);
        if (fresh && !want.changed) || asked >= AVATAR_CAP {
            continue;
        }
        let Some(jid) = shared.wire(&want.id) else {
            continue;
        };
        asked += 1;
        let target = if jid.is_group() {
            ProfilePictureTarget::Group(&jid)
        } else {
            ProfilePictureTarget::Contact(&jid)
        };
        // Only a picture that is still on disk can be "unchanged".
        let here = had
            .as_ref()
            .filter(|a| a.file.as_ref().is_some_and(|f| folder.join(f).exists()));
        let request = ProfilePictureRequest::new(target, ProfilePictureType::Preview)
            .existing_id(here.and_then(|a| a.pic.as_deref()));
        let answer = timeout(LOOKUP_TIMEOUT, client.pictures().lookup(request)).await;
        let next = match answer {
            Ok(Ok(ProfilePictureLookup::Found(picture))) => {
                let (web, url) = (web.clone(), picture.url.clone());
                let bytes = tokio::task::spawn_blocking(move || {
                    let mut answer = web.get(&url).call().ok()?;
                    answer
                        .body_mut()
                        .with_config()
                        .limit(4 * 1024 * 1024)
                        .read_to_vec()
                        .ok()
                })
                .await
                .ok()
                .flatten();
                let name = format!("{}-{}.jpg", files::safe(&want.id), files::safe(&picture.id));
                match bytes {
                    Some(bytes) if write_file(&folder.join(&name), &bytes).is_ok() => {
                        Some(Avatar {
                            file: Some(name),
                            pic: Some(picture.id),
                            at: now(),
                        })
                    }
                    _ => None,
                }
            }
            Ok(Ok(ProfilePictureLookup::Unchanged)) => {
                here.cloned().map(|a| Avatar { at: now(), ..a })
            }
            Ok(Ok(ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized)) => {
                Some(Avatar {
                    file: None,
                    pic: None,
                    at: now(),
                })
            }
            _ => {
                // No answer: leave what there is, and ask again in an hour at the earliest.
                if let Ok(mut known) = known.lock() {
                    let kept = known.entry(want.id.clone()).or_default();
                    kept.at = now() - AVATAR_FRESH + 3600;
                }
                None
            }
        };
        if let Some(next) = next {
            if let Some(old) = had.as_ref().and_then(|a| a.file.as_ref())
                && next.file.as_ref() != Some(old)
            {
                let _ = tokio::fs::remove_file(folder.join(old)).await;
            }
            if let Ok(mut known) = known.lock() {
                known.insert(want.id.clone(), next.clone());
            }
            emit(
                &handle,
                &store,
                vec![Update::Avatar {
                    id: want.id,
                    file: next.file,
                    pic: next.pic,
                    at: next.at,
                }],
            );
        }
        sleep(AVATAR_GAP).await;
    }
}

async fn show_presence(client: &Client, available: bool) {
    let presence = client.presence();
    let _ = if available {
        presence.set_available().await
    } else {
        presence.set_unavailable().await
    };
}

struct Session {
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
    /// A hidden address → the phone-number address it stands for, so one person is one chat.
    aliases: HashMap<String, String>,
    /// Hidden addresses the chats go by, because nothing said whose they are. Only these
    /// need an [`Update::Alias`] once their phone number is learned.
    handed: HashSet<String>,
    /// Hidden addresses WhatsApp was asked about this session, each once.
    asked: HashSet<String>,
    resolve: UnboundedSender<Jid>,
    avatars: Arc<Mutex<HashMap<String, Avatar>>>,
    /// The names phones gave, as last logged.
    pushed: HashMap<String, String>,
    stamp: u64,
}

/// What a protocol message means for a chat.
// One lives only while a message is read, so the big variant costs nothing worth boxing.
#[allow(clippy::large_enum_variant)]
enum Content {
    New {
        kind: Kind,
        text: String,
        media: Option<Media>,
        detail: Option<Box<Detail>>,
    },
    Edit {
        id: String,
        text: String,
    },
    Revoke {
        id: String,
    },
    Reaction {
        id: String,
        emoji: String,
    },
}

impl Session {
    fn emit(&self, updates: Vec<Update>) {
        emit(&self.handle, &self.store, updates);
    }

    /// Sends a command where it is carried out: sends, receipts and reactions wait their
    /// turn in one queue; everything else runs beside it.
    fn route(&self, command: Command, work: &UnboundedSender<Command>) {
        let (client, handle) = (self.client.clone(), self.handle.clone());
        match command {
            Command::Fetch {
                chat,
                id,
                kind,
                media,
            } => {
                let (store, shared) = (self.store.clone(), self.shared.clone());
                self.shared.spawn(fetch(
                    client,
                    handle,
                    store,
                    shared,
                    (chat, id, kind, media),
                ));
            }
            Command::Typing { chat } => {
                let _ = self.shared.typing.send(Typed::Key(chat));
            }
            Command::Find { number } => {
                self.shared.spawn(find(client, handle, number));
            }
            Command::Earlier {
                chat,
                id,
                from_me,
                ts,
            } => {
                let shared = self.shared.clone();
                self.shared
                    .spawn(earlier(client, handle, shared, (chat, id, from_me, ts)));
            }
            Command::Avatar { id } => self.want(id, false),
            Command::Send {
                chat,
                message,
                again,
            } => {
                // Logged as it is queued, so a send the session ends before is not lost: it is
                // marked failed then, and can be sent again.
                self.store.append(vec![if again {
                    Update::Status {
                        chat: chat.clone(),
                        ids: vec![message.id.clone()],
                        status: Status::Pending,
                    }
                } else {
                    Update::Message {
                        chat: chat.clone(),
                        message: message.clone(),
                    }
                }]);
                let _ = work.send(Command::Send {
                    chat,
                    message,
                    again,
                });
            }
            command => {
                let _ = work.send(command);
            }
        }
    }

    fn want(&self, id: String, changed: bool) {
        let _ = self.shared.avatars.send(Want { id, changed });
    }

    /// Records that a hidden address stands for a phone number. Gives the update that says
    /// so, the first time.
    fn learn(&mut self, hidden: &str, phone: &str) -> Option<Update> {
        if hidden == phone {
            return None;
        }
        self.aliases.insert(hidden.to_owned(), phone.to_owned());
        self.handed.remove(hidden).then(|| Update::Alias {
            from: hidden.to_owned(),
            to: phone.to_owned(),
        })
    }

    /// The address the app uses for a person: their phone number's, whenever it is known.
    async fn person(&mut self, jid: &Jid, alt: Option<&Jid>) -> String {
        let hidden = jid.to_non_ad_string();
        let id = if !jid.is_lid() {
            hidden
        } else if let Some(phone) = alt.filter(|a| a.is_pn()) {
            let id = phone.to_non_ad_string();
            let update = self.learn(&hidden, &id);
            self.emit(update.into_iter().collect());
            id
        } else if let Some(id) = self.aliases.get(&hidden) {
            id.clone()
        } else if self.asked.contains(&hidden) {
            hidden
        } else {
            match self.client.get_lid_pn_entry(jid).await {
                Ok(Some(entry)) => {
                    let id = Jid::pn(&*entry.phone_number).to_string();
                    let update = self.learn(&hidden, &id);
                    self.emit(update.into_iter().collect());
                    id
                }
                _ => {
                    // Nothing on this device says who this is: ask WhatsApp, once.
                    self.asked.insert(hidden.clone());
                    self.handed.insert(hidden.clone());
                    let _ = self.resolve.send(jid.to_non_ad());
                    hidden
                }
            }
        };
        if let Ok(mut wire) = self.shared.wire.lock() {
            wire.insert(id.clone(), jid.to_non_ad());
        }
        id
    }

    async fn address(&mut self, text: &str) -> Option<String> {
        let jid = text.parse::<Jid>().ok()?;
        Some(self.person(&jid, None).await)
    }

    /// A chat's address: a group's own, or the person's.
    async fn chat(&mut self, jid: &Jid, alt: Option<&Jid>) -> String {
        if jid.is_group() {
            jid.to_non_ad_string()
        } else {
            self.person(jid, alt).await
        }
    }

    /// Handles one event. True when the account was unlinked.
    async fn event(&mut self, event: &Arc<Event>, account: &mut Option<String>) -> bool {
        match &**event {
            Event::PairingQrCode(code) => {
                note("link code received");
                let code = qr::qr(&code.code);
                self.handle.update(move |s, _| {
                    if let Some(code) = code {
                        s.link = Link::Code(code);
                    }
                });
            }
            Event::PairSuccess(_) => {
                note("linked");
                self.handle.update(|s, _| s.link = Link::Starting);
            }
            Event::Connected(_) => {
                note("connected");
                self.connected(account).await;
            }
            Event::Disconnected(_) | Event::StreamReplaced(_) => {
                note("disconnected");
                self.handle.update(|s, _| s.online = false)
            }
            Event::LoggedOut(_) => {
                note("logged out");
                return true;
            }
            Event::ClientOutdated(_) => self
                .handle
                .update(|s, _| s.problem = Some("This version is too old for WhatsApp")),
            Event::TemporaryBan(_) => self
                .handle
                .update(|s, _| s.problem = Some("WhatsApp has blocked this account for now")),
            Event::Messages(batch) => {
                let mut updates = Vec::new();
                for inbound in batch.messages.iter() {
                    self.message(&inbound.message, &inbound.info, &mut updates)
                        .await;
                }
                self.emit(updates);
            }
            Event::Receipt(receipt) => {
                let source = &receipt.source;
                let group = source.chat.is_group();
                let ids = || {
                    receipt
                        .message_ids
                        .iter()
                        .map(|id| id.to_string())
                        .collect::<Vec<_>>()
                };
                let update = match receipt.r#type {
                    ReceiptType::ReadSelf => Some(None),
                    _ if source.is_from_me => None,
                    ReceiptType::Delivered => Some(Some(Status::Delivered)),
                    // A group message is read when everyone has read it, which one receipt can't say.
                    ReceiptType::Read | ReceiptType::Played => Some(Some(if group {
                        Status::Delivered
                    } else {
                        Status::Read
                    })),
                    _ => None,
                };
                if let Some(status) = update {
                    let chat = self
                        .chat(&source.chat, source.sender_alt.as_ref().filter(|_| !group))
                        .await;
                    self.emit(vec![match status {
                        Some(status) => Update::Status {
                            chat,
                            ids: ids(),
                            status,
                        },
                        None => Update::Read { chat },
                    }]);
                }
            }
            Event::ChatPresence(presence) => {
                let source = &presence.source;
                if source.is_from_me {
                    return false;
                }
                let group = source.chat.is_group();
                let chat = self
                    .chat(&source.chat, source.sender_alt.as_ref().filter(|_| !group))
                    .await;
                let who = self
                    .person(&source.sender, source.sender_alt.as_ref())
                    .await;
                let typing = matches!(
                    presence.state,
                    ChatActivity::Typing | ChatActivity::RecordingAudio
                );
                self.stamp += 1;
                let stamp = self.stamp;
                let at = chat.clone();
                self.handle
                    .update(move |s, _| s.set_typing(&at, typing.then_some(who), stamp));
                if typing {
                    let handle = self.handle.clone();
                    self.shared.spawn(async move {
                        // Also when stopped with the session, so "typing" doesn't stay up.
                        let _expire = Settle::new(move || {
                            handle.update_if(move |s, _| s.typing_expired(&chat, stamp));
                        });
                        sleep(TYPING_FOR).await;
                    });
                }
            }
            Event::ContactUpdate(contact) => {
                let action = &contact.action;
                let name = action
                    .full_name
                    .clone()
                    .or_else(|| action.first_name.clone())
                    .filter(|n| !n.trim().is_empty());
                if let Some(name) = name {
                    let phone = action.pn_jid.as_deref().and_then(|p| p.parse::<Jid>().ok());
                    let id = self.person(&contact.jid, phone.as_ref()).await;
                    self.emit(vec![Update::Name {
                        id,
                        name,
                        weak: false,
                    }]);
                }
            }
            Event::GroupUpdate(group) => {
                if let GroupNotificationAction::Subject { subject, .. } = &*group.action {
                    self.emit(vec![Update::Chat {
                        id: group.group_jid.to_non_ad_string(),
                        name: Some(subject.clone()),
                        unread: None,
                    }]);
                }
            }
            Event::MuteUpdate(mute) => {
                let id = self.chat(&mute.jid, None).await;
                let until = match (mute.action.muted, mute.action.mute_end_timestamp) {
                    (Some(true), Some(end)) if end != 0 => muted_until(end),
                    (Some(true), _) => i64::MAX,
                    _ => 0,
                };
                self.emit(vec![Update::Mute { id, until }]);
            }
            Event::ArchiveUpdate(archive) => {
                let id = self.chat(&archive.jid, None).await;
                let archived = archive.action.archived == Some(true);
                self.emit(vec![Update::Archive { id, archived }]);
            }
            Event::UnarchiveChatsSettingUpdate(setting) => {
                self.emit(vec![Update::Unarchiving {
                    on: setting.unarchive_chats,
                }]);
            }
            Event::PinUpdate(pin) => {
                let id = self.chat(&pin.jid, None).await;
                let at = if pin.action.pinned == Some(true) {
                    pinned_at(pin.action_timestamp.map(|t| t.as_secs()))
                } else {
                    0
                };
                self.emit(vec![Update::Pin { id, at }]);
            }
            Event::PictureUpdate(picture) => {
                let chat = self.chat(&picture.jid, None).await;
                self.want(chat, true);
            }
            Event::MarkChatAsReadUpdate(mark) => {
                if mark.action.read == Some(true) {
                    let chat = self.chat(&mark.jid, None).await;
                    self.emit(vec![Update::Read { chat }]);
                }
            }
            Event::SelfPushNameUpdated(update) => {
                if let Some(id) = account.clone() {
                    self.emit(vec![Update::Me {
                        id,
                        name: update.new_name.clone(),
                    }]);
                }
            }
            Event::HistorySync(history) => {
                // Inflating and decoding a history chunk is heavy; it happens off the async threads.
                let decode = event.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Event::HistorySync(history) = &*decode {
                        history.get();
                    }
                })
                .await;
                if let Some(sync) = history.get() {
                    note("history received");
                    self.history(sync).await;
                }
            }
            _ => {}
        }
        false
    }

    async fn connected(&mut self, account: &mut Option<String>) {
        let me = self
            .client
            .pn()
            .or_else(|| self.client.lid())
            .map(|jid| jid.to_non_ad_string());
        let Some(id) = me else { return };
        // A different account than the saved chats belong to: they start over.
        if account.as_ref().is_some_and(|saved| *saved != id) {
            self.aliases.clear();
            self.handed.clear();
            self.asked.clear();
            if let Ok(mut avatars) = self.avatars.lock() {
                avatars.clear();
            }
            self.shared.folders.empty();
            self.store.rewrite(Vec::new());
            self.handle.update(|s, _| s.reset());
        }
        *account = Some(id.clone());
        self.emit(vec![Update::Me {
            id,
            name: self.client.push_name(),
        }]);
        // Chats saved under a hidden address get another try at their phone number.
        let saved: Vec<Jid> = self
            .handed
            .iter()
            .take(50)
            .filter_map(|id| id.parse().ok())
            .collect();
        for jid in saved {
            self.person(&jid, None).await;
        }
        self.handle.update(|s, _| {
            s.came_online();
            s.problem = None;
            // Profile pictures for the account and the chats at the top of the list.
            let wanted: Vec<String> =
                s.me.iter()
                    .map(|(id, _)| id.clone())
                    .chain(s.order.iter().take(80).cloned())
                    .collect();
            for id in wanted {
                s.send(Command::Avatar { id });
            }
        });

        let (client, shared) = (self.client.clone(), self.shared.clone());
        self.shared.spawn(async move {
            show_presence(&client, shared.available.load(Ordering::Relaxed)).await
        });

        // Group names aren't in messages; ask for them once per connection.
        let (client, handle, store) =
            (self.client.clone(), self.handle.clone(), self.store.clone());
        self.shared.spawn(async move {
            if let Ok(groups) = client.groups().list_participating().await {
                let names = groups
                    .into_iter()
                    .filter_map(|g| {
                        Some(Update::Chat {
                            id: g.id.to_non_ad_string(),
                            name: Some(g.subject?),
                            unread: None,
                        })
                    })
                    .collect();
                emit(&handle, &store, names);
            }
        });
    }

    /// A message arriving now.
    async fn message(
        &mut self,
        message: &wa::Message,
        info: &whatsapp_rust::wacore::types::message::MessageInfo,
        out: &mut Vec<Update>,
    ) {
        let source = &info.source;
        if info.is_status_stanza || !is_chat(&source.chat) {
            return;
        }
        let Some(content) = content(message) else {
            return;
        };
        let group = source.chat.is_group();
        let from_me = source.is_from_me;
        let chat = if group {
            source.chat.to_non_ad_string()
        } else {
            self.person(
                &source.chat,
                if from_me {
                    source.recipient_alt.as_ref()
                } else {
                    source.sender_alt.as_ref()
                },
            )
            .await
        };
        let sender = if from_me {
            None
        } else {
            Some(
                self.person(&source.sender, source.sender_alt.as_ref())
                    .await,
            )
        };
        if let Some(sender) = &sender {
            let name = info.push_name.as_str();
            if !name.trim().is_empty() && self.pushed.get(sender).map(String::as_str) != Some(name)
            {
                self.pushed.insert(sender.clone(), name.to_owned());
                out.push(Update::Name {
                    id: sender.clone(),
                    name: name.to_owned(),
                    weak: true,
                });
            }
        }
        out.push(match content {
            Content::New {
                kind,
                text,
                media,
                detail,
            } => {
                self.want(chat.clone(), false);
                Update::Message {
                    chat,
                    message: Message {
                        id: info.id.to_string(),
                        from_me,
                        sender: sender.filter(|_| group),
                        sender_name: None,
                        kind,
                        text,
                        ts: info.timestamp.as_secs(),
                        status: if from_me {
                            Status::Sent
                        } else {
                            Status::Delivered
                        },
                        media,
                        quote: self.quote(message).await,
                        reactions: Vec::new(),
                        edited: false,
                        forwarded: forwarded(message),
                        detail,
                    },
                }
            }
            // Who sent the edit or the revoke, said the way a message's author is, so the
            // model can refuse one from anyone but the author.
            Content::Edit { id, text } => Update::Edited {
                chat,
                id,
                text,
                from_me: Some(from_me),
                sender: sender.filter(|_| group),
            },
            Content::Revoke { id } => Update::Deleted {
                chat,
                id,
                from_me: Some(from_me),
                sender: sender.filter(|_| group),
            },
            Content::Reaction { id, emoji } => Update::Reaction {
                chat,
                id,
                who: sender.unwrap_or_else(|| ME.to_owned()),
                emoji,
            },
        });
    }

    fn is_me(&self, jid: &Jid) -> bool {
        [self.client.pn(), self.client.lid()]
            .into_iter()
            .flatten()
            .any(|me| me.user == jid.user)
    }

    /// The message this one answers, as it was quoted.
    async fn quote(&mut self, message: &wa::Message) -> Option<Quote> {
        let context = message.context_info()?;
        let id = context.stanza_id.clone()?;
        let (kind, text) = match context.quoted_message.as_option().and_then(content) {
            Some(Content::New {
                kind, text, media, ..
            }) => {
                let name = media.and_then(|m| m.name);
                (
                    kind,
                    if text.is_empty() {
                        name.unwrap_or_default()
                    } else {
                        text
                    },
                )
            }
            _ => (Kind::Other, String::new()),
        };
        let author = context
            .participant
            .as_deref()
            .and_then(|p| p.parse::<Jid>().ok());
        let from_me = author.as_ref().is_some_and(|a| self.is_me(a));
        let sender = match &author {
            Some(author) if !from_me => Some(self.person(author, None).await),
            _ => None,
        };
        Some(Quote {
            id,
            from_me,
            sender,
            kind,
            text,
        })
    }

    /// The chats and messages from before this device was linked.
    async fn history(&mut self, sync: &wa::HistorySync) {
        let mut learned = Vec::new();
        for mapping in &sync.phone_number_to_lid_mappings {
            let (Some(phone), Some(lid)) = (&mapping.pn_jid, &mapping.lid_jid) else {
                continue;
            };
            if let (Ok(phone), Ok(lid)) = (phone.parse::<Jid>(), lid.parse::<Jid>()) {
                let update = self.learn(&lid.to_non_ad_string(), &phone.to_non_ad_string());
                learned.extend(update);
            }
        }
        self.emit(learned);
        let mut updates = Vec::new();
        let mut chats = Vec::new();
        let on_demand = sync.sync_type == wa::history_sync::HistorySyncType::ON_DEMAND;
        for name in &sync.pushnames {
            let (Some(id), Some(name)) = (&name.id, &name.pushname) else {
                continue;
            };
            if name.trim().is_empty() || name == "-" {
                continue;
            }
            if let Some(id) = self.address(id).await {
                self.pushed.insert(id.clone(), name.clone());
                updates.push(Update::Name {
                    id,
                    name: name.clone(),
                    weak: true,
                });
            }
        }
        for conversation in &sync.conversations {
            let Ok(jid) = conversation.id.parse::<Jid>() else {
                continue;
            };
            if !is_chat(&jid) {
                continue;
            }
            let group = jid.is_group();
            let phone = conversation
                .pn_jid
                .as_deref()
                .and_then(|p| p.parse::<Jid>().ok());
            let chat = self.chat(&jid, phone.as_ref()).await;
            let name = conversation
                .name
                .clone()
                .or_else(|| conversation.display_name.clone())
                .filter(|n| !n.trim().is_empty());

            let mut messages = Vec::new();
            for entry in &conversation.messages {
                let Some(info) = entry.message.as_option() else {
                    continue;
                };
                let (Some(key), Some(message)) = (info.key.as_option(), info.message.as_option())
                else {
                    continue;
                };
                let (
                    Some(id),
                    Some(Content::New {
                        kind,
                        text,
                        media,
                        detail,
                    }),
                ) = (key.id.clone(), content(message))
                else {
                    continue;
                };
                let from_me = key.from_me.unwrap_or(false);
                let mut sender = None;
                if group
                    && !from_me
                    && let Some(participant) =
                        key.participant.as_deref().or(info.participant.as_deref())
                {
                    sender = self.address(participant).await;
                }
                use wa::web_message_info::Status as Wire;
                let status = match info.status {
                    Some(Wire::ERROR) => Status::Failed,
                    Some(Wire::DELIVERY_ACK) => Status::Delivered,
                    Some(Wire::READ | Wire::PLAYED) => Status::Read,
                    _ => Status::Sent,
                };
                let mut reactions = Vec::new();
                for reaction in &info.reactions {
                    let Some(emoji) = reaction.text.clone().filter(|t| !t.is_empty()) else {
                        continue;
                    };
                    let by = reaction.key.as_option();
                    let who = if by.and_then(|k| k.from_me) == Some(true) {
                        Some(ME.to_owned())
                    } else if !group {
                        Some(chat.clone())
                    } else if let Some(who) = by.and_then(|k| k.participant.as_deref()) {
                        self.address(who).await
                    } else {
                        None
                    };
                    reactions.extend(who.map(|who| (who, emoji)));
                }
                messages.push(Message {
                    id,
                    from_me,
                    sender,
                    sender_name: info.push_name.clone().filter(|n| !n.trim().is_empty()),
                    kind,
                    text,
                    ts: unix_secs(info.message_timestamp.unwrap_or(0)),
                    status,
                    media,
                    quote: self.quote(message).await,
                    reactions,
                    edited: false,
                    forwarded: forwarded(message),
                    detail,
                });
            }

            match name {
                Some(name) if group => updates.push(Update::Chat {
                    id: chat.clone(),
                    name: Some(name),
                    unread: conversation.unread_count,
                }),
                name => {
                    if let Some(name) = name.filter(|_| !group) {
                        updates.push(Update::Name {
                            id: chat.clone(),
                            name,
                            weak: false,
                        });
                    }
                    if conversation.unread_count.is_some() {
                        updates.push(Update::Chat {
                            id: chat.clone(),
                            name: None,
                            unread: conversation.unread_count,
                        });
                    }
                }
            }
            if let Some(end) = conversation.mute_end_time.filter(|end| *end != 0) {
                updates.push(Update::Mute {
                    id: chat.clone(),
                    until: muted_until(end as i64),
                });
            }
            if let Some(at) = conversation.pinned.filter(|at| *at != 0) {
                updates.push(Update::Pin {
                    id: chat.clone(),
                    at: i64::from(at),
                });
            }
            if conversation.archived == Some(true) {
                updates.push(Update::Archive {
                    id: chat.clone(),
                    archived: true,
                });
            }
            if !messages.is_empty() {
                chats.push((messages.last().map_or(0, |m| m.ts), chat.clone()));
                updates.push(Update::History {
                    chat,
                    messages,
                    earlier: on_demand,
                });
            } else if on_demand {
                // The phone had nothing older for this chat.
                self.handle.update(move |s, _| s.earlier_done(&chat, true));
            }
        }
        self.emit(updates);
        // Profile pictures for the most recent of these chats; the rest wait until opened.
        chats.sort_by_key(|chat| std::cmp::Reverse(chat.0));
        for (_, chat) in chats.into_iter().take(40) {
            self.want(chat, false);
        }
    }
}

/// The latest time a message may claim: the end of year 9999. Later ones are garbage, and
/// would overflow as milliseconds (an earlier-messages request asks in milliseconds).
const LATEST: u64 = 253_402_300_799;

/// A timestamp from WhatsApp, in Unix seconds, kept to a sane range.
fn unix_secs(ts: u64) -> i64 {
    ts.min(LATEST) as i64
}

/// When a mute ends, in Unix seconds. WhatsApp gives it in seconds or milliseconds, and a
/// negative number for a chat muted for good.
fn muted_until(end: i64) -> i64 {
    match end {
        i64::MIN..0 => i64::MAX,
        100_000_000_000.. => end / 1000,
        _ => end,
    }
}

/// When a chat was pinned, in Unix seconds, from the time the pin carried; now when it carried
/// none. Never 0, which means unpinned.
fn pinned_at(at: Option<i64>) -> i64 {
    match at {
        Some(at) if at > 0 => unix_secs(at as u64),
        _ => now(),
    }
    .max(1)
}

/// Whether an address is a conversation this app shows: a person or a group, not a status
/// feed, channel or broadcast list.
fn is_chat(jid: &Jid) -> bool {
    !(jid.is_status_broadcast()
        || jid.is_newsletter()
        || jid.is_broadcast_list()
        || jid.is_psa()
        || jid.is_bot())
}

fn base64_of(bytes: &Option<Vec<u8>>) -> String {
    bytes.as_deref().map(to_base64).unwrap_or_default()
}

/// Where WhatsApp keeps a message's file, read from any of the message types that have one.
macro_rules! stored {
    ($m:expr) => {
        Media {
            path: $m.direct_path.clone().unwrap_or_default(),
            key: base64_of(&$m.media_key),
            sha: base64_of(&$m.file_sha256),
            enc: base64_of(&$m.file_enc_sha256),
            size: $m.file_length.unwrap_or(0),
            mime: $m.mimetype.clone().unwrap_or_default(),
            ..Media::default()
        }
    };
}

/// Reads a protocol message as something a chat shows. `None` for what it doesn't show:
/// key exchanges, poll votes and other bookkeeping.
fn content(message: &wa::Message) -> Option<Content> {
    use wa::message::protocol_message::Type;
    let m = message.get_base_message();
    if let Some(protocol) = m.protocol_message.as_option() {
        let id = protocol.key.as_option().and_then(|k| k.id.clone())?;
        return match protocol.r#type {
            Some(Type::REVOKE) => Some(Content::Revoke { id }),
            Some(Type::MESSAGE_EDIT) => {
                let edited = protocol.edited_message.as_option()?.get_base_message();
                let text = edited.text_content().or_else(|| edited.get_caption())?;
                Some(Content::Edit {
                    id,
                    text: text.to_owned(),
                })
            }
            _ => None,
        };
    }
    if let Some(reaction) = m.reaction_message.as_option() {
        return Some(Content::Reaction {
            id: reaction.key.as_option().and_then(|k| k.id.clone())?,
            emoji: reaction.text.clone().unwrap_or_default(),
        });
    }
    let caption = || m.get_caption().unwrap_or_default().to_owned();
    let some = |text: &Option<String>| text.clone().unwrap_or_default();
    let new = |kind: Kind, text: String| {
        Some(Content::New {
            kind,
            text,
            media: None,
            detail: None,
        })
    };
    let with = |kind: Kind, text: String, media: Media| {
        Some(Content::New {
            kind,
            text,
            media: Some(media),
            detail: None,
        })
    };
    let detailed = |kind: Kind, text: String, detail: Detail| {
        Some(Content::New {
            kind,
            text,
            media: None,
            detail: Some(Box::new(detail)),
        })
    };
    if let Some(text) = m.text_content() {
        return new(Kind::Text, text.to_owned());
    }
    if let Some(image) = m.image_message.as_option() {
        let media = Media {
            w: image.width.unwrap_or(0),
            h: image.height.unwrap_or(0),
            thumb: image.jpeg_thumbnail.as_deref().map(to_base64),
            ..stored!(image)
        };
        return with(Kind::Photo, caption(), media);
    }
    if let Some(video) = m
        .video_message
        .as_option()
        .or_else(|| m.ptv_message.as_option())
    {
        let media = Media {
            w: video.width.unwrap_or(0),
            h: video.height.unwrap_or(0),
            secs: video.seconds.unwrap_or(0),
            thumb: video.jpeg_thumbnail.as_deref().map(to_base64),
            ..stored!(video)
        };
        return with(Kind::Video, caption(), media);
    }
    if let Some(audio) = m.audio_message.as_option() {
        let media = Media {
            secs: audio.seconds.unwrap_or(0),
            ..stored!(audio)
        };
        let kind = if audio.ptt == Some(true) {
            Kind::Voice
        } else {
            Kind::Audio
        };
        return with(kind, String::new(), media);
    }
    if let Some(document) = m.document_message.as_option() {
        let name = document
            .file_name
            .clone()
            .or_else(|| document.title.clone())
            .filter(|n| !n.trim().is_empty());
        let media = Media {
            name,
            ..stored!(document)
        };
        return with(Kind::Document, caption(), media);
    }
    if let Some(sticker) = m.sticker_message.as_option() {
        let media = Media {
            w: sticker.width.unwrap_or(0),
            h: sticker.height.unwrap_or(0),
            ..stored!(sticker)
        };
        return with(Kind::Sticker, String::new(), media);
    }
    if m.lottie_sticker_message.is_set() {
        return new(Kind::Sticker, String::new());
    }
    if let Some(location) = m.location_message.as_option() {
        let name = some(&location.name);
        return match (location.degrees_latitude, location.degrees_longitude) {
            (Some(lat), Some(lng)) if location.is_live != Some(true) => detailed(
                Kind::Location,
                name,
                Detail::Location {
                    lat,
                    lng,
                    address: location.address.clone().filter(|a| !a.trim().is_empty()),
                },
            ),
            _ => new(Kind::Location, name),
        };
    }
    if m.live_location_message.is_set() {
        return new(Kind::Location, String::new());
    }
    let card = |c: &wa::message::ContactMessage| {
        Some(Card {
            name: some(&c.display_name),
            vcard: c.vcard.clone().filter(|v| !v.trim().is_empty())?,
        })
    };
    if let Some(contact) = m.contact_message.as_option() {
        let name = some(&contact.display_name);
        return match card(contact) {
            Some(card) => detailed(Kind::Contact, name, Detail::Contacts { cards: vec![card] }),
            None => new(Kind::Contact, name),
        };
    }
    if let Some(contacts) = m.contacts_array_message.as_option() {
        let cards: Vec<Card> = contacts.contacts.iter().filter_map(card).collect();
        let name = some(&contacts.display_name);
        return if cards.is_empty() {
            new(Kind::Contact, name)
        } else {
            detailed(Kind::Contact, name, Detail::Contacts { cards })
        };
    }
    let poll = [
        &m.poll_creation_message,
        &m.poll_creation_message_v2,
        &m.poll_creation_message_v3,
    ]
    .into_iter()
    .find_map(|p| p.as_option());
    if let Some(poll) = poll {
        let options: Vec<String> = poll
            .options
            .iter()
            .filter_map(|o| o.option_name.clone())
            .collect();
        // Zero means any number of them.
        let choose = match poll.selectable_options_count.unwrap_or(0) {
            0 => options.len() as u32,
            n => n.min(options.len() as u32),
        };
        return detailed(
            Kind::Poll,
            some(&poll.name),
            Detail::Poll { options, choose },
        );
    }
    if m.call.is_set() || m.call_log_messsage.is_set() || m.scheduled_call_creation_message.is_set()
    {
        return new(Kind::Call, String::new());
    }
    let other = m.template_message.is_set()
        || m.buttons_message.is_set()
        || m.list_message.is_set()
        || m.interactive_message.is_set()
        || m.group_invite_message.is_set()
        || m.event_message.is_set()
        || m.product_message.is_set()
        || m.order_message.is_set()
        || m.album_message.is_set();
    other.then(|| Content::New {
        kind: Kind::Other,
        text: String::new(),
        media: None,
        detail: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail_of(message: &wa::Message) -> (Kind, String, Option<Detail>) {
        match content(message) {
            Some(Content::New {
                kind, text, detail, ..
            }) => (kind, text, detail.map(|d| *d)),
            _ => panic!("not a new message"),
        }
    }

    /// An error with a cause, as the library wraps the one that says the code changed.
    #[derive(Debug)]
    struct Wrapped(&'static str, Option<Box<Wrapped>>);

    impl std::fmt::Display for Wrapped {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }

    impl std::error::Error for Wrapped {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1.as_deref().map(|e| e as _)
        }
    }

    #[test]
    fn a_changed_security_code_is_told_apart_from_other_failures() {
        let cause = Wrapped(IDENTITY_CHANGED, None);
        let wrapped = Wrapped(
            "internal error",
            Some(Box::new(Wrapped(IDENTITY_CHANGED, None))),
        );
        let deeper = Wrapped(
            "send failed",
            Some(Box::new(Wrapped("internal error", Some(Box::new(cause))))),
        );
        assert!(identity_changed(&wrapped));
        assert!(identity_changed(&deeper));
        assert!(identity_changed(&Wrapped(IDENTITY_CHANGED, None)));
        for other in [
            "rate limited",
            "primary identity changed during ADV recovery",
            "not connected",
        ] {
            let e = Wrapped("internal error", Some(Box::new(Wrapped(other, None))));
            assert!(!identity_changed(&e), "{other}");
        }
    }

    #[test]
    fn media_names_differ_between_chats() {
        let a = media_name("4512@s.whatsapp.net", "3EB0ABC", "jpg");
        let b = media_name("4513@s.whatsapp.net", "3EB0ABC", "jpg");
        assert_ne!(a, b);
        assert_eq!(a, "4512_s_whatsapp_net-3EB0ABC.jpg");
    }

    #[test]
    fn a_timestamp_out_of_range_is_clamped() {
        assert_eq!(unix_secs(1_700_000_000), 1_700_000_000);
        assert_eq!(unix_secs(u64::MAX), LATEST as i64);
        assert!(unix_secs(u64::MAX).checked_mul(1000).is_some());
    }

    #[test]
    fn a_location_keeps_where_it_is() {
        let mut location = wa::message::LocationMessage::default();
        location.degrees_latitude = Some(55.68);
        location.degrees_longitude = Some(12.57);
        location.name = Some("Dronning Louises Bro".into());
        location.address = Some("København K".into());
        let mut wire = wa::Message::default();
        wire.location_message = MessageField::some(location);
        assert_eq!(
            detail_of(&wire),
            (
                Kind::Location,
                "Dronning Louises Bro".into(),
                Some(Detail::Location {
                    lat: 55.68,
                    lng: 12.57,
                    address: Some("København K".into()),
                })
            )
        );
    }

    #[test]
    fn contacts_keep_their_cards_both_ways() {
        let cards = vec![
            Card {
                name: "Mads Kjær".into(),
                vcard: "BEGIN:VCARD\nFN:Mads Kjær\nEND:VCARD".into(),
            },
            Card {
                name: "Freja Lund".into(),
                vcard: "BEGIN:VCARD\nFN:Freja Lund\nEND:VCARD".into(),
            },
        ];
        let one = contacts_message("Mads Kjær", &cards[..1], None);
        assert!(one.contact_message.is_set());
        assert_eq!(
            detail_of(&one).2,
            Some(Detail::Contacts {
                cards: cards[..1].to_vec()
            })
        );
        let two = contacts_message("2 contacts", &cards, None);
        assert!(two.contacts_array_message.is_set());
        assert_eq!(
            detail_of(&two),
            (
                Kind::Contact,
                "2 contacts".into(),
                Some(Detail::Contacts { cards })
            )
        );
    }

    #[test]
    fn a_poll_keeps_its_options_and_how_many_to_pick() {
        let mut poll = wa::message::PollCreationMessage::default();
        poll.name = Some("Hvornår?".into());
        for name in ["Lørdag", "Søndag", "Begge"] {
            let mut option = wa::message::poll_creation_message::Option::default();
            option.option_name = Some(name.into());
            poll.options.push(option);
        }
        poll.selectable_options_count = Some(0);
        let mut wire = wa::Message::default();
        wire.poll_creation_message_v3 = MessageField::some(poll);
        assert_eq!(
            detail_of(&wire),
            (
                Kind::Poll,
                "Hvornår?".into(),
                Some(Detail::Poll {
                    options: vec!["Lørdag".into(), "Søndag".into(), "Begge".into()],
                    choose: 3,
                })
            )
        );
    }

    #[test]
    fn a_sticker_goes_out_under_its_own_keys() {
        let media = Media {
            path: "/v/t62.15575-24/sticker".into(),
            key: to_base64(&[1; 32]),
            sha: to_base64(&[2; 32]),
            enc: to_base64(&[3; 32]),
            size: 18_000,
            mime: "image/webp".into(),
            w: 512,
            h: 512,
            ..Media::default()
        };
        let wire = sticker_message(&media, None).expect("a sticker");
        let sticker = wire.sticker_message.as_option().expect("set");
        assert_eq!(sticker.direct_path.as_deref(), Some(media.path.as_str()));
        assert_eq!(sticker.media_key.as_deref(), Some(&[1u8; 32][..]));
        assert_eq!((sticker.width, sticker.height), (Some(512), Some(512)));
    }
}
