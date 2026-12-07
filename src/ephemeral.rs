//! Disappearing messages and view-once media, on the window's side.
//!
//! A chat keeps WhatsApp's timer for it, and a change shows as a quiet line. A message sent
//! while the timer is on carries it, and leaves this computer, file and all, once its time is
//! up: as the clock moves, and when the app starts. A view-once photo, video or voice message
//! is a small chip that opens once, full size, and afterwards only says it was opened; its
//! file is gone by then.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::Tx;
use rune::image::Image;
use serde::{Deserialize, Serialize};

use crate::backend::Command;
use crate::model::{ChatId, Detail, Kind, Message, Staged, State, Status, Update};

const DAY: u32 = 86_400;

/// The timers WhatsApp offers, in seconds: off, 24 hours, 7 days and 90 days.
pub const TIMERS: [u32; 4] = [0, DAY, 7 * DAY, 90 * DAY];

/// The start of the name a view-once file takes while it is shown, so one a quit left behind
/// is found and deleted at the next launch.
const SHOWING: &str = "view-once-";

/// The longest side a view-once photo is decoded to, in points, and the scale it is for.
const WHOLE: f32 = 1600.0;
const SCALE: f32 = 2.0;

/// What a message carries about leaving: how long it stays, and whether it opens only once.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ephemeral {
    /// The chat's timer when the message was sent, in seconds: it disappears this long after
    /// its time. 0 for a message that stays.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timer: u32,
    /// A photo, video or voice message that opens once, and how far that went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub once: Option<Once>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Ephemeral {
    /// Nothing to say: the message stays, and opens as often as it likes.
    pub fn is_plain(&self) -> bool {
        *self == Ephemeral::default()
    }
}

/// How far a view-once message went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Once {
    /// Not opened yet. One this account sent never opens here, as on the phone.
    Waiting,
    /// Opened on this computer. Its file is gone.
    Opened,
    /// WhatsApp gives it to the phone only: there is nothing here to open.
    Phone,
}

/// Who changed a chat's timer, and when: the chat shows it as a quiet line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Change {
    /// The id of the message or notice that said so. The line's own id comes from it, so the
    /// same change never shows twice.
    pub id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_me: bool,
    /// Who, in a group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    /// Unix seconds.
    pub ts: i64,
}

/// What the window keeps for disappearing messages and view-once media, besides the chats.
#[derive(Default)]
pub struct Window {
    /// The view-once message being shown.
    pub viewer: Option<Viewer>,
    /// Groups whose timer this account may change, as WhatsApp last said. A group not here
    /// hasn't been asked about yet.
    pub rights: HashMap<ChatId, bool>,
}

/// A view-once message, open full size.
pub struct Viewer {
    pub chat: ChatId,
    pub id: String,
    pub kind: Kind,
    pub caption: String,
    /// The file while it is shown, deleted when the viewer closes. A scene's has none.
    pub path: Option<PathBuf>,
    /// A photo, decoded whole.
    pub picture: Option<Image>,
    /// A video or a voice message, playing.
    pub player: Option<rune::Player>,
    /// Whether the player was playing when the window last looked.
    pub playing: bool,
    /// The decoder the picture came from, kept while it is shown.
    _cache: Option<rune::ImageCache>,
}

impl Viewer {
    /// Shows a view-once file: a photo is decoded whole, and a video or a voice message
    /// starts playing.
    fn open(chat: &str, m: &Message, path: PathBuf, waker: rune::Waker) -> Viewer {
        let (mut picture, mut player, mut cache) = (None, None, None);
        match m.kind {
            Kind::Photo => {
                let decoder = rune::ImageCache::new(waker.clone());
                picture = Some(decoder.file_scaled(&path, WHOLE, SCALE));
                cache = Some(decoder);
            }
            Kind::Video => player = Some(rune::Player::file(&path)),
            _ => player = Some(rune::Player::audio(path.clone())),
        }
        if let Some(player) = &player {
            player.set_waker(waker);
            player.play();
        }
        Viewer {
            chat: chat.to_owned(),
            id: m.id.clone(),
            kind: m.kind,
            caption: m.text.clone(),
            path: Some(path),
            picture,
            playing: player.is_some(),
            player,
            _cache: cache,
        }
    }

    /// A photo shown from bytes, for scenes: there is no file to delete.
    pub fn scene(chat: &str, m: &Message, bytes: Vec<u8>) -> Viewer {
        let decoder = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        let picture = decoder.load_scaled(bytes, WHOLE, SCALE);
        let _ = picture.wait();
        Viewer {
            chat: chat.to_owned(),
            id: m.id.clone(),
            kind: m.kind,
            caption: m.text.clone(),
            path: None,
            picture: Some(picture),
            player: None,
            playing: false,
            _cache: Some(decoder),
        }
    }
}

/// How long a timer is, in words: "24 hours", "7 days", "90 days", or "Off".
pub fn timer_words(secs: u32) -> String {
    let count = |n: u32, unit: &str| match n {
        1 => format!("1 {unit}"),
        n => format!("{n} {unit}s"),
    };
    match secs {
        0 => "Off".to_owned(),
        s if s % DAY == 0 && s != DAY => count(s / DAY, "day"),
        s if s % 3600 == 0 => count(s / 3600, "hour"),
        s if s % 60 == 0 => count(s / 60, "minute"),
        s => count(s, "second"),
    }
}

/// What the quiet line says when `who` changed a chat's timer from `was` to `secs`.
pub fn change_words(who: &str, secs: u32, was: u32) -> String {
    let after = timer_words(secs);
    match (secs, was) {
        (0, _) => format!("{who} turned off disappearing messages."),
        (_, 0) => format!(
            "{who} turned on disappearing messages. New messages will disappear after {after}."
        ),
        _ => format!("{who} changed disappearing messages to {after}."),
    }
}

impl Message {
    /// A photo, video or voice message that opens only once. One deleted for everyone is
    /// just deleted.
    pub fn is_view_once(&self) -> bool {
        self.ephemeral.once.is_some() && self.kind != Kind::Deleted
    }

    /// When the message disappears, in Unix seconds; `None` for one that stays.
    pub fn expires(&self) -> Option<i64> {
        (self.ephemeral.timer > 0).then(|| self.ts.saturating_add(i64::from(self.ephemeral.timer)))
    }

    /// Whether pressing this message shows it: a view-once message someone sent here, not
    /// opened yet, that WhatsApp gave this computer.
    pub fn can_open_once(&self) -> bool {
        !self.from_me && self.ephemeral.once == Some(Once::Waiting) && self.media.is_some()
    }

    /// One line for a view-once message in the chat list or a notification: what it is,
    /// never its caption.
    pub fn once_preview(&self) -> String {
        match self.ephemeral.once {
            Some(Once::Phone) => "View once message".to_owned(),
            _ => self.kind.label().to_owned(),
        }
    }

    /// The quiet line that says who changed a chat's timer from `was` to `secs`.
    fn timer_changed(change: Change, secs: u32, was: u32) -> Message {
        Message {
            id: format!("timer-{}", change.id),
            from_me: change.from_me,
            sender: change.sender,
            kind: Kind::Info,
            ts: change.ts,
            status: Status::Sent,
            detail: Some(Box::new(Detail::Timer { secs, was })),
            ..Message::default()
        }
    }
}

impl Staged {
    /// Whether the file can go as view-once: a photo or a video.
    pub fn can_go_once(&self) -> bool {
        matches!(self.kind, Kind::Photo | Kind::Video)
    }
}

impl State {
    /// A chat's timer, in seconds; 0 when it is off.
    pub fn timer_of(&self, chat: &str) -> u32 {
        self.chats.get(chat).map_or(0, |c| c.timer)
    }

    /// A message this account is about to send, set to disappear as its chat's timer says.
    pub(crate) fn timed(&self, chat: &str, mut message: Message) -> Message {
        message.ephemeral.timer = self.timer_of(chat);
        message
    }

    /// Whether this account may change a chat's timer: always with a person; in a group once
    /// WhatsApp said so (anyone may, unless only admins edit the group's settings).
    pub fn may_set_timer(&self, chat: &str) -> bool {
        !crate::model::is_group(chat) || self.ephemeral.rights.get(chat) == Some(&true)
    }

    /// Turns a chat's timer on, off or to another length. It shows at once, with its quiet
    /// line, and the connection sets it on WhatsApp.
    pub fn set_timer(&mut self, chat: &str, secs: u32) {
        let was = self.timer_of(chat);
        let Some(last) = self.chats.get(chat).map(crate::model::Chat::last_ts) else {
            return;
        };
        if was == secs || !self.may_set_timer(chat) {
            return;
        }
        let change = Change {
            id: self.local_id(),
            from_me: true,
            sender: None,
            ts: self.clock.now.max(last),
        };
        self.apply(Update::Timer {
            chat: chat.to_owned(),
            secs,
            change: Some(change.clone()),
        });
        self.send(Command::SetTimer {
            chat: chat.to_owned(),
            secs,
            was,
            change,
        });
    }

    /// Asks WhatsApp for a group's timer and whether this account may change it.
    pub fn ask_timer(&mut self, chat: &str) {
        if crate::model::is_group(chat) {
            self.send(Command::AskTimer {
                chat: chat.to_owned(),
            });
        }
    }

    /// WhatsApp's answer about a group: its timer, and whether this account may change it.
    pub fn group_answered(&mut self, chat: &str, secs: u32, may: bool) {
        self.ephemeral.rights.insert(chat.to_owned(), may);
        if self.chats.contains_key(chat) && self.timer_of(chat) != secs {
            let update = Update::Timer {
                chat: chat.to_owned(),
                secs,
                change: None,
            };
            if let Some(store) = &self.store {
                store.append(vec![update.clone()]);
            }
            self.apply(update);
        }
    }

    /// A chat's timer changed: kept, and a change someone made shows as a quiet line. A change
    /// this account made shows once: its echo finds the timer already set.
    pub(crate) fn fold_timer(&mut self, chat: ChatId, secs: u32, change: Option<Change>) {
        let chat = self.canon(chat);
        let change = change.map(|c| Change {
            sender: c.sender.map(|s| self.canon(s)),
            ..c
        });
        let c = self.chat(&chat);
        let was = std::mem::replace(&mut c.timer, secs);
        if let Some(change) = change
            && !(change.from_me && was == secs)
        {
            c.insert(Message::timer_changed(change, secs, was));
        }
    }

    /// A view-once message was opened here: it reads as opened, and what it showed is gone.
    pub(crate) fn fold_opened(&mut self, chat: ChatId, id: String) {
        let chat = self.canon(chat);
        if let Some(m) = self.chat(&chat).find(&id)
            && m.is_view_once()
        {
            m.ephemeral.once = Some(Once::Opened);
            m.media = None;
            m.text.clear();
        }
    }

    /// Takes out every message whose time is up, with its file. True when any went. Runs as
    /// the clock moves, and once at launch.
    pub fn expire(&mut self) -> bool {
        let now = self.clock.now;
        let mut gone = Vec::new();
        for chat in self.chats.values_mut() {
            let out = chat.take_where(|m| m.expires().is_some_and(|at| at <= now));
            if out.is_empty() {
                continue;
            }
            // What was unread may have gone too.
            let incoming = chat
                .messages
                .iter()
                .filter(|m| !m.from_me && !m.is_info())
                .count();
            chat.unread = chat.unread.min(incoming as u32);
            gone.extend(out);
        }
        if gone.is_empty() {
            return false;
        }
        for m in &gone {
            self.forget_file(m);
            let id = m.id.as_str();
            if self.replying.as_deref() == Some(id) {
                self.replying = None;
            }
            if self.editing.as_ref().is_some_and(|e| e.id == id) {
                self.cancel_edit();
            }
            if self.opening.as_deref() == Some(id) {
                self.opening = None;
            }
            if self.playing.as_ref().is_some_and(|(p, _)| p == id) {
                self.playing = None;
            }
            self.gifs.retain(|(g, _)| g != id);
        }
        // The list re-sorts, and the unread count on the icon follows.
        self.apply_all([]);
        true
    }

    /// Deletes a message's file from the media folder, unless another message or a
    /// favourite still shows it. A file somewhere else is the person's own, and stays.
    fn forget_file(&self, m: &Message) {
        let Some(path) = m.media.as_ref().and_then(|media| self.file_of(media)) else {
            return;
        };
        if self.media_dir.as_os_str().is_empty() || !path.starts_with(&self.media_dir) {
            return;
        }
        let shared = self
            .chats
            .values()
            .flat_map(|c| c.messages.iter())
            .filter_map(|other| other.media.as_ref())
            .chain(self.favorites.iter().map(|f| &f.media))
            .any(|media| self.file_of(media).as_deref() == Some(path.as_path()));
        if !shared {
            let _ = std::fs::remove_file(path);
        }
    }

    /// At launch: what is past its time goes, and a view-once file a quit left showing is
    /// deleted.
    pub(crate) fn settle_ephemeral(&mut self) {
        self.expire();
        let Ok(files) = std::fs::read_dir(&self.media_dir) else {
            return;
        };
        for file in files.flatten() {
            if file.file_name().to_string_lossy().starts_with(SHOWING) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }

    /// Turns view-once on or off for a staged photo or video.
    pub fn toggle_once(&mut self, path: &Path) {
        if let Some(file) = self
            .staged
            .iter_mut()
            .find(|f| f.path == path && f.can_go_once())
        {
            file.view_once = !file.view_once;
        }
    }

    /// Opens a view-once message in the open chat: fetched first if its file isn't here, then
    /// shown once, full size. It reads as opened from then on, and its file is deleted when
    /// the viewer closes.
    pub fn open_once(&mut self, id: &str) {
        let Some(chat) = self.selected.clone() else {
            return;
        };
        let Some(m) = self.message_in(&chat, id).filter(|m| m.can_open_once()) else {
            return;
        };
        let path = m
            .media
            .as_ref()
            .and_then(|media| self.file_of(media))
            .filter(|path| path.is_file());
        let Some(path) = path else {
            // Not here yet: it opens as soon as it arrives.
            self.gone.remove(id);
            self.opening = Some(id.to_owned());
            self.fetch(&chat, id);
            return;
        };
        let m = m.clone();
        let shown = self.set_aside(&path, id);
        let waker = self.waker().unwrap_or_else(|| std::sync::Arc::new(|| {}));
        self.ephemeral.viewer = Some(Viewer::open(&chat, &m, shown, waker));
        let update = Update::Opened {
            chat: chat.clone(),
            id: id.to_owned(),
        };
        if let Some(store) = &self.store {
            store.append(vec![update.clone()]);
        }
        self.apply(update);
    }

    /// Moves a view-once file to the name it has while it is shown.
    fn set_aside(&self, path: &Path, id: &str) -> PathBuf {
        if self.media_dir.as_os_str().is_empty() || !path.starts_with(&self.media_dir) {
            return path.to_path_buf();
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("bin");
        let aside = self
            .media_dir
            .join(format!("{SHOWING}{}.{ext}", crate::files::safe(id)));
        match std::fs::rename(path, &aside) {
            Ok(()) => aside,
            Err(_) => path.to_path_buf(),
        }
    }

    /// Closes the viewer. What it showed is deleted, and can't be opened again.
    pub fn close_view_once(&mut self) {
        let Some(viewer) = self.ephemeral.viewer.take() else {
            return;
        };
        if let Some(player) = &viewer.player {
            player.pause();
        }
        let Viewer { chat, path, .. } = viewer;
        if let Some(path) = path {
            let _ = std::fs::remove_file(path);
        }
        self.bump(&chat);
    }

    /// Plays or pauses the voice message or video the viewer shows.
    pub fn toggle_viewer_sound(&mut self) {
        let Some(viewer) = self.ephemeral.viewer.as_mut() else {
            return;
        };
        if let Some(player) = &viewer.player {
            if player.is_playing() {
                player.pause();
            } else {
                player.play();
            }
            viewer.playing = player.is_playing();
        }
    }

    /// Keeps the viewer's play button true to its player. True when it changed.
    pub fn tick_viewer(&mut self, tx: &mut Tx) -> bool {
        let Some(viewer) = self.ephemeral.viewer.as_mut() else {
            return false;
        };
        let Some(player) = &viewer.player else {
            return false;
        };
        let playing = player.is_playing();
        if playing {
            tx.wake_after(Duration::from_millis(250));
        }
        let changed = playing != viewer.playing;
        viewer.playing = playing;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Media, Update};
    use crate::sample::{ASTRID, GROUP, MADS, linked};
    use crate::time::Clock;

    fn incoming(id: &str, ts: i64, timer: u32) -> Message {
        Message {
            id: id.into(),
            text: "Hej".into(),
            ts,
            status: Status::Delivered,
            ephemeral: Ephemeral { timer, once: None },
            ..Message::default()
        }
    }

    fn change(id: &str, from_me: bool, sender: Option<&str>, ts: i64) -> Option<Change> {
        Some(Change {
            id: id.into(),
            from_me,
            sender: sender.map(str::to_owned),
            ts,
        })
    }

    fn lines(state: &State, chat: &str) -> Vec<String> {
        let c = &state.chats[chat];
        c.messages
            .iter()
            .filter(|m| matches!(m.detail.as_deref(), Some(Detail::Timer { .. })))
            .map(|m| state.info_words(c, m))
            .collect()
    }

    #[test]
    fn timers_read_in_plain_words() {
        assert_eq!(
            TIMERS.map(timer_words),
            ["Off", "24 hours", "7 days", "90 days"]
        );
        assert_eq!(timer_words(3600), "1 hour");
        assert_eq!(timer_words(2 * DAY), "2 days");
        assert_eq!(timer_words(90), "90 seconds");
    }

    #[test]
    fn a_change_shows_as_one_quiet_line_and_the_timer_is_kept() {
        let mut state = linked();
        let now = state.clock.now;
        state.apply(Update::Timer {
            chat: MADS.into(),
            secs: 7 * DAY,
            change: change("p1", false, None, now),
        });
        assert_eq!(state.timer_of(MADS), 7 * DAY);
        // The same change again (a resend) shows nothing more.
        state.apply(Update::Timer {
            chat: MADS.into(),
            secs: 7 * DAY,
            change: change("p1", false, None, now),
        });
        state.apply(Update::Timer {
            chat: MADS.into(),
            secs: DAY,
            change: change("p2", false, None, now + 1),
        });
        state.apply(Update::Timer {
            chat: MADS.into(),
            secs: 0,
            change: change("p3", false, None, now + 2),
        });
        assert_eq!(
            lines(&state, MADS),
            [
                "Mads Kjær turned on disappearing messages. New messages will disappear after 7 days.",
                "Mads Kjær changed disappearing messages to 24 hours.",
                "Mads Kjær turned off disappearing messages.",
            ]
        );
        let chat = &state.chats[MADS];
        assert_eq!(chat.unread, 0, "a line is never unread");
        assert_ne!(
            chat.last_said().map(|m| m.id.as_str()),
            Some("timer-p3"),
            "nor the chat's last message"
        );
        // In a group the line names who did it; history brings the timer alone.
        state.apply(Update::Timer {
            chat: GROUP.into(),
            secs: 90 * DAY,
            change: change("n1", false, Some(MADS), now),
        });
        state.apply(Update::Timer {
            chat: ASTRID.into(),
            secs: DAY,
            change: None,
        });
        assert_eq!(
            lines(&state, GROUP),
            [
                "Mads Kjær turned on disappearing messages. New messages will disappear after 90 days."
            ]
        );
        assert!(lines(&state, ASTRID).is_empty());
        assert_eq!(state.timer_of(ASTRID), DAY);
    }

    #[test]
    fn a_timer_set_here_shows_at_once_and_its_echo_adds_nothing() {
        let mut state = linked();
        state.set_timer(ASTRID, 7 * DAY);
        assert_eq!(state.timer_of(ASTRID), 7 * DAY);
        assert_eq!(
            lines(&state, ASTRID),
            ["You turned on disappearing messages. New messages will disappear after 7 days."]
        );
        let now = state.clock.now;
        state.apply(Update::Timer {
            chat: ASTRID.into(),
            secs: 7 * DAY,
            change: change("echo", true, None, now),
        });
        assert_eq!(lines(&state, ASTRID).len(), 1);
        // A group's timer waits until WhatsApp says this account may change it.
        state.set_timer(GROUP, DAY);
        assert_eq!(state.timer_of(GROUP), 0);
        state.group_answered(GROUP, 0, false);
        state.set_timer(GROUP, DAY);
        assert_eq!(state.timer_of(GROUP), 0, "only admins may");
        state.group_answered(GROUP, 7 * DAY, true);
        assert_eq!(state.timer_of(GROUP), 7 * DAY, "the group's own timer");
        assert!(lines(&state, GROUP).is_empty());
        state.set_timer(GROUP, DAY);
        assert_eq!(state.timer_of(GROUP), DAY);
    }

    #[test]
    fn timers_survive_a_relaunch_and_follow_an_alias() {
        let mut state = linked();
        state.set_timer(ASTRID, 90 * DAY);
        let mut relaunched = State::new();
        relaunched.clock = state.clock;
        relaunched.restore(state.snapshot());
        assert_eq!(relaunched.timer_of(ASTRID), 90 * DAY);
        assert_eq!(lines(&relaunched, ASTRID).len(), 1, "the line too, once");

        let hidden = "99887766@lid";
        let mut state = linked();
        state.apply(Update::Timer {
            chat: hidden.into(),
            secs: DAY,
            change: None,
        });
        state.apply(Update::Alias {
            from: hidden.into(),
            to: MADS.into(),
        });
        assert_eq!(state.timer_of(MADS), DAY);
    }

    #[test]
    fn messages_leave_when_their_time_is_up_with_their_files() {
        let dir = std::env::temp_dir().join(format!("whatsapp-rune-expire-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder");
        let mut state = linked();
        state.media_dir = dir.clone();
        state.select(ASTRID);
        let now = state.clock.now;
        std::fs::write(dir.join("photo.jpg"), b"jpeg").expect("a file");
        let mut photo = incoming("e1", now - 10, DAY);
        photo.kind = Kind::Photo;
        photo.media = Some(Media {
            file: Some("photo.jpg".into()),
            ..Media::default()
        });
        state.apply_all([
            Update::Message {
                chat: ASTRID.into(),
                message: photo,
            },
            Update::Message {
                chat: ASTRID.into(),
                message: incoming("e2", now, DAY),
            },
            Update::Message {
                chat: ASTRID.into(),
                message: incoming("e3", now, 7 * DAY),
            },
        ]);
        let before = state.chats[ASTRID].messages.len();
        assert!(!state.expire(), "nothing is due yet");
        let snapshot = state.snapshot();

        // A day later the first two are gone, and the photo's file with them.
        state.clock = Clock::fixed(now + i64::from(DAY), 3600);
        assert!(state.expire());
        let chat = &state.chats[ASTRID];
        assert_eq!(chat.messages.len(), before - 2);
        assert!(chat.message("e1").is_none() && chat.message("e2").is_none());
        assert!(
            chat.message("e3").is_some(),
            "a week's timer still has time"
        );
        assert!(!dir.join("photo.jpg").exists());
        assert!(
            chat.message("a1").is_some(),
            "messages without a timer stay"
        );

        // A relaunch a week on finds them all gone: the log still had them.
        let mut relaunched = State::new();
        relaunched.media_dir = dir.clone();
        relaunched.clock = Clock::fixed(now + i64::from(7 * DAY), 3600);
        relaunched.restore(snapshot);
        let chat = &relaunched.chats[ASTRID];
        assert!(
            ["e1", "e2", "e3"]
                .iter()
                .all(|id| chat.message(id).is_none())
        );
        assert_eq!(chat.messages.len(), before - 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_shared_file_stays_while_another_message_shows_it() {
        let dir = std::env::temp_dir().join(format!("whatsapp-rune-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder");
        let mut state = linked();
        state.media_dir = dir.clone();
        let now = state.clock.now;
        std::fs::write(dir.join("sticker.webp"), b"webp").expect("a file");
        let sticker = |id: &str, timer| Message {
            kind: Kind::Sticker,
            media: Some(Media {
                file: Some("sticker.webp".into()),
                ..Media::default()
            }),
            ..incoming(id, now, timer)
        };
        state.apply_all([
            Update::Message {
                chat: ASTRID.into(),
                message: sticker("s1", DAY),
            },
            Update::Message {
                chat: MADS.into(),
                message: sticker("s2", 0),
            },
        ]);
        state.clock = Clock::fixed(now + i64::from(2 * DAY), 3600);
        assert!(state.expire());
        assert!(dir.join("sticker.webp").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sends_in_a_timed_chat_carry_the_timer() {
        let mut state = linked();
        state.set_timer(ASTRID, 7 * DAY);
        state.select(ASTRID);
        state.draft = rune::TextEdit::new("Hej");
        state.send_draft();
        let sent = state.chats[ASTRID].last().expect("sent").clone();
        assert_eq!(sent.ephemeral.timer, 7 * DAY);
        assert_eq!(sent.expires(), Some(sent.ts + i64::from(7 * DAY)));
        // A forward takes the timer of the chat it goes to.
        state.forward("a7", MADS);
        assert_eq!(state.chats[MADS].last().map(|m| m.ephemeral.timer), Some(0));
        state.apply(Update::Timer {
            chat: MADS.into(),
            secs: DAY,
            change: None,
        });
        state.forward("a7", MADS);
        assert_eq!(
            state.chats[MADS].last().map(|m| m.ephemeral.timer),
            Some(DAY)
        );
        // A sticker from the picker too.
        let sticker = Media {
            path: "/v/t62.15575-24/sticker.enc".into(),
            key: "a2V5".into(),
            ..Media::default()
        };
        state.send_pick(Kind::Sticker, &sticker);
        assert_eq!(
            state.chats[ASTRID].last().map(|m| m.ephemeral.timer),
            Some(7 * DAY)
        );
    }

    #[test]
    fn a_view_once_message_deleted_for_everyone_is_just_deleted() {
        let mut state = linked();
        let mut photo = incoming("o1", state.clock.now, 0);
        photo.kind = Kind::Photo;
        photo.ephemeral.once = Some(Once::Waiting);
        photo.media = Some(Media {
            path: "/v/once.enc".into(),
            ..Media::default()
        });
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: photo,
        });
        let m = state.chats[ASTRID].message("o1").expect("here");
        assert!(m.is_view_once() && m.can_open_once());
        assert_eq!(m.preview(), "Photo", "never the caption");
        assert!(!state.can_forward(m));
        state.apply(Update::Deleted {
            chat: ASTRID.into(),
            id: "o1".into(),
            from_me: Some(false),
            sender: None,
        });
        let m = state.chats[ASTRID].message("o1").expect("still here");
        assert!(!m.is_view_once() && !m.can_open_once());
        assert_eq!(m.preview(), "Message deleted");
    }
}
