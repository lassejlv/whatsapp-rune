//! The WhatsApp connection: a thread with its own async runtime that links this device, turns
//! what the protocol library reports into [`Update`]s, and carries out the UI's [`Command`]s.
//! Every update is logged before the UI folds it in, so a relaunch replays the same history.

pub mod audio;
mod avatars;
mod calls;
mod connection;
mod ephemeral;
mod groups;
mod history;
mod incoming;
pub(crate) mod links;
mod media;
mod people;
mod polls;
mod presence;
mod protocol;
pub mod record;
mod send;
mod session;
mod status;
pub mod video;
mod worker;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::AppHandle;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;
use whatsapp_rust::Jid;

use crate::model::{Avatar, Kind, Media, Message, State, Update};
use crate::store::Store;
use crate::time::Clock;

use connection::run;

/// What the UI asks of the connection.
// A send carries its message, and one waits in the queue only until it goes: boxing it would
// cost an allocation each for nothing.
#[allow(clippy::large_enum_variant)]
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
    /// Change the text of a message this account sent, and whom the new text mentions.
    Edit {
        chat: String,
        id: String,
        text: String,
        mentions: Vec<String>,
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
    /// A voice message is being recorded in this chat: said when it starts and again every
    /// few seconds while it goes on; or (`on: false`) the recording was sent or let go.
    Recording {
        chat: String,
        on: bool,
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
    /// Fetch a favourite sticker's (or GIF's) file into the media folder.
    FetchFavorite {
        kind: Kind,
        media: Media,
    },
    /// Make a sticker one of the account's favourites, or no longer one, on every device.
    FavoriteSticker {
        media: Media,
        favorite: bool,
    },
    /// Call a person or a group, with these devices, and the camera on when `video`.
    Call {
        chat: String,
        audio: audio::Choice,
        video: bool,
    },
    /// Answer the offer ringing here, with these devices and the camera on when `video`; or
    /// decline it.
    AnswerCall {
        id: String,
        audio: audio::Choice,
        video: bool,
    },
    /// Send this side's camera, or its screen, in the call in progress; or nothing.
    Video {
        feed: crate::calls::Feed,
    },
    DeclineCall {
        id: String,
    },
    /// End the call in progress, or stop one being placed.
    HangUp,
    /// Mute this side of the call in progress, or unmute it.
    MuteCall {
        muted: bool,
    },
    /// Set a chat's disappearing-messages timer, in seconds (0 for off). The window shows it
    /// already, with `change`; `was` is what it goes back to if WhatsApp refuses.
    SetTimer {
        chat: String,
        secs: u32,
        was: u32,
        change: crate::ephemeral::Change,
    },
    /// Ask a group's timer, and whether this account may change it.
    AskTimer {
        chat: String,
    },
    /// Show the account as online, or stop.
    Presence {
        available: bool,
    },
    /// Fetch, make or change a group (see [`crate::groups::Action`]).
    Group(crate::groups::Action),
    /// Fetch a status update's file, or say one was viewed (see [`crate::status::Ask`]).
    Story(crate::status::Ask),
    Logout,
    /// Answer a poll with these options, by place and by name (none takes the answer back),
    /// at this Unix millisecond. The window already shows it.
    Vote {
        chat: String,
        id: String,
        key: crate::polls::PollKey,
        picked: Vec<u32>,
        names: Vec<String>,
        at: i64,
    },
    /// Open votes that arrived sealed, each with what its poll seals votes with.
    OpenVotes {
        votes: Vec<crate::polls::Opening>,
    },
}

#[derive(Clone)]
pub struct Backend {
    tx: UnboundedSender<Command>,
}

impl Backend {
    pub fn send(&self, command: Command) {
        let _ = self.tx.send(command);
    }

    /// A connection that only keeps what it is asked, for tests to read.
    #[cfg(test)]
    pub fn capture() -> (Backend, mpsc::UnboundedReceiver<Command>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Backend { tx }, rx)
    }
}

/// How long sending or fetching a file may take.
const FILE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How long a question to WhatsApp (a number, a picture, a hidden address) may take.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);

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
    /// Whether the account may show as online from the start (see [`Command::Presence`]).
    pub available: bool,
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

/// What the session and the command worker both need.
struct Shared {
    /// An address as the app names it → the one WhatsApp used for it, which receipts answer to.
    wire: Mutex<HashMap<String, Jid>>,
    /// Whether the account shows as online: the window is in front and Settings allow it. It
    /// outlives one connection, so a reconnect shows what was last asked for.
    available: Arc<AtomicBool>,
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
    /// The offers ringing here and the call in progress.
    calls: Mutex<calls::Calls>,
    /// How many events WhatsApp reported this session, and how many the session has handled:
    /// work beside the session waits for the second to reach the first (see
    /// `status::reload_contacts`).
    reported: Arc<AtomicU64>,
    handled: AtomicU64,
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
    /// A voice message is being recorded in this chat.
    Recording(String),
    /// The recording in this chat was sent or let go.
    Stopped(String),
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
