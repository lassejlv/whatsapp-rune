//! The app's state and the one normalized event type that changes its chats: [`Update`]. The
//! WhatsApp connection emits updates, the store logs them, and [`State::apply`] folds them in,
//! so a restart replays the same events the live session saw.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use rune::{Pixels, TextEdit, Tx};
use rune_kit::shell::PaneState;
use serde::{Deserialize, Serialize};

use crate::backend::{Backend, Command};
use crate::ephemeral::Ephemeral;
use crate::pictures::Pictures;
use crate::settings::Settings;
use crate::store::Store;
use crate::time::Clock;

/// A chat's WhatsApp address ("4512345678@s.whatsapp.net", "1203…@g.us").
pub type ChatId = String;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Leaving this device.
    Pending,
    /// Accepted by the server.
    #[default]
    Sent,
    Delivered,
    Read,
    Failed,
}

impl Status {
    fn rank(self) -> u8 {
        match self {
            Status::Failed => 0,
            Status::Pending => 1,
            Status::Sent => 2,
            Status::Delivered => 3,
            Status::Read => 4,
        }
    }

    /// Moves `current` to `status` unless that would go backwards: receipts arrive out of
    /// order, and a read message never goes back to delivered. A failed one can be sent again.
    fn raise(current: &mut Status, status: Status) {
        if status.rank() > current.rank() || status == Status::Failed && *current == Status::Pending
        {
            *current = status;
        }
    }
}

/// What a message holds besides text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Text,
    Photo,
    Video,
    Voice,
    Audio,
    Document,
    Sticker,
    Location,
    Contact,
    Poll,
    Call,
    Deleted,
    Other,
    /// A line from the app itself, not a message anyone wrote: see [`Detail::SecurityCode`].
    Info,
}

impl Kind {
    /// The words shown for a message that isn't plain text.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Text => "",
            Kind::Photo => "Photo",
            Kind::Video => "Video",
            Kind::Voice => "Voice message",
            Kind::Audio => "Audio",
            Kind::Document => "Document",
            Kind::Sticker => "Sticker",
            Kind::Location => "Location",
            Kind::Contact => "Contact",
            Kind::Poll => "Poll",
            Kind::Call => "Call",
            Kind::Deleted => "Message deleted",
            Kind::Other => "Unsupported message",
            Kind::Info => "Security code changed",
        }
    }

    /// Whether the message draws a picture.
    pub fn pictured(self) -> bool {
        matches!(self, Kind::Photo | Kind::Video | Kind::Sticker)
    }
}

/// A message's file: where WhatsApp keeps it encrypted, the keys that open it, and where it
/// is on this computer once it has been fetched.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Media {
    /// WhatsApp's path to the encrypted file. Empty while this app is still sending it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// The media key and the two checksums, base64.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub enc: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mime: String,
    /// Pixels, for a picture or a video.
    #[serde(default)]
    pub w: u32,
    #[serde(default)]
    pub h: u32,
    /// Seconds, for sound and video.
    #[serde(default)]
    pub secs: u32,
    /// A document's file name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A small JPEG that stands in until the file is here, base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
    /// The file on this computer: a name in the app's media folder, or the full path of a
    /// file being sent from somewhere else.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// A video that plays as a GIF: silent, looping, on its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gif: bool,
    /// How loud a voice message is along its length: 64 points, 0 to 100, base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waveform: Option<String>,
}

impl Media {
    /// What tells one sticker or GIF from another: the checksum of its file, or where
    /// WhatsApp keeps it when there is none.
    pub fn identity(&self) -> &str {
        if self.sha.is_empty() {
            &self.path
        } else {
            &self.sha
        }
    }
}

/// The message another one answers, as it read when it was quoted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Quote {
    pub id: String,
    #[serde(default)]
    pub from_me: bool,
    /// Who wrote it, when it wasn't this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub from_me: bool,
    /// Who wrote it, in a group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<String>,
    /// The name the sender's phone gave with the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    pub kind: Kind,
    /// The text, or a media message's caption.
    pub text: String,
    /// Unix seconds.
    pub ts: i64,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Media>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<Quote>,
    /// Who reacted with what: an address ([`ME`] for this account) and an emoji.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<(String, String)>,
    /// The text was changed after it was sent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub edited: bool,
    /// Passed on from another chat.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forwarded: bool,
    /// What a location, contact or poll holds beyond its one line of text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Box<Detail>>,
    /// The people the text mentions, by address: the text has each as "@" and the address's
    /// user part (see [`crate::mentions`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    /// How long it stays, and whether it opens only once (see [`crate::ephemeral`]).
    #[serde(default, skip_serializing_if = "Ephemeral::is_plain")]
    pub ephemeral: Ephemeral,
}

/// The parts of a location, a contact card or a poll that its text doesn't carry. The text
/// holds the place's name, the contact's name or the poll's question.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Detail {
    Location {
        lat: f64,
        lng: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<String>,
    },
    Contacts {
        cards: Vec<Card>,
    },
    Poll {
        options: Vec<String>,
        /// How many options one person may pick.
        choose: u32,
        /// Each person's latest answer (see [`crate::polls`]).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        votes: Vec<crate::polls::Vote>,
        /// What its votes are sealed with; none for a poll that can't be voted in from here.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        key: Option<crate::polls::PollKey>,
    },
    /// An info line: the person's security code changed (they reinstalled WhatsApp or
    /// moved to a new phone), and this device now trusts their new one.
    SecurityCode,
    /// An info line: something changed in a group (see [`crate::groups::Note`]).
    Group(crate::groups::Note),
    /// An info line: the message's author set the chat's disappearing-messages timer to
    /// `secs` seconds (0 for off) from `was`.
    Timer {
        secs: u32,
        was: u32,
    },
    /// A text's link preview, as the sender's phone made it (see [`crate::links`]).
    Link(crate::links::Preview),
}

/// One shared contact: the name shown and its vCard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub name: String,
    pub vcard: String,
}

/// The name this account goes by where an address is expected (a reaction's author).
pub const ME: &str = "me";

/// How long after sending WhatsApp lets a message be edited, and deleted for everyone.
pub const EDIT_WINDOW: i64 = 15 * 60;
pub const UNSEND_WINDOW: i64 = 60 * 60 * 60;

/// A sent message whose text the draft is changing, and the draft it set aside.
pub struct Editing {
    pub id: String,
    pub saved: String,
}

fn flat(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One line for a message of this kind and text, its formatting markers taken out.
fn one_line(kind: Kind, text: &str, name: Option<&str>) -> String {
    let text = &crate::format::plain(text);
    match (kind, text.is_empty(), name) {
        (Kind::Text, ..) => flat(text),
        (Kind::Document, true, Some(name)) => format!("{}: {}", kind.label(), flat(name)),
        // A call's line says what it was by itself: "Missed voice call".
        (Kind::Call, false, _) => flat(text),
        (kind, true, _) => kind.label().to_owned(),
        (kind, false, _) => format!("{}: {}", kind.label(), flat(text)),
    }
}

impl Message {
    /// One line for the chat list.
    pub fn preview(&self) -> String {
        if self.is_view_once() {
            return self.once_preview();
        }
        if self.is_gif() {
            return match self.text.is_empty() {
                true => "GIF".to_owned(),
                false => format!("GIF: {}", flat(&crate::format::plain(&self.text))),
            };
        }
        let name = self.media.as_ref().and_then(|m| m.name.as_deref());
        one_line(self.kind, &self.text, name)
    }

    /// A video that plays as a GIF.
    pub fn is_gif(&self) -> bool {
        self.kind == Kind::Video && self.media.as_ref().is_some_and(|m| m.gif)
    }

    /// The reactions as shown: each emoji once, with how many gave it and whether this
    /// account did, most given first.
    pub fn reaction_counts(&self) -> Vec<(&str, usize, bool)> {
        let mut counts: Vec<(&str, usize, bool)> = Vec::new();
        for (who, emoji) in &self.reactions {
            match counts.iter_mut().find(|(e, ..)| e == emoji) {
                Some(count) => {
                    count.1 += 1;
                    count.2 |= who == ME;
                }
                None => counts.push((emoji, 1, who == ME)),
            }
        }
        counts.sort_by_key(|count| std::cmp::Reverse(count.1));
        counts
    }

    /// A line from the app itself rather than a message: it is never sent, counted as
    /// unread, notified about or shown as a chat's last message.
    pub fn is_info(&self) -> bool {
        self.kind == Kind::Info
    }

    /// An info line saying the security code with a person changed, placed just before
    /// the message whose sending found it out. `before` is that message.
    pub fn security_code_changed(before: &Message) -> Message {
        Message {
            id: format!("security-{}", before.id),
            from_me: true,
            sender: None,
            sender_name: None,
            kind: Kind::Info,
            text: String::new(),
            ts: before.ts - 1,
            status: Status::Sent,
            media: None,
            quote: None,
            reactions: Vec::new(),
            edited: false,
            forwarded: false,
            detail: Some(Box::new(Detail::SecurityCode)),
            mentions: Vec::new(),
            ephemeral: Ephemeral::default(),
        }
    }

    pub fn my_reaction(&self) -> Option<&str> {
        self.reactions
            .iter()
            .find(|(who, _)| who == ME)
            .map(|(_, emoji)| emoji.as_str())
    }
}

impl Quote {
    pub fn preview(&self) -> String {
        one_line(self.kind, &self.text, None)
    }
}

/// A change to the chats. Everything here is logged and replayed at launch.
// Most updates carry a message, and one is folded in as soon as it lands: boxing the message
// would cost an allocation each for nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Update {
    /// The linked account.
    Me { id: String, name: String },
    /// A chat exists, with what is known about it.
    Chat {
        id: ChatId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unread: Option<u32>,
    },
    /// A person's display name. A `weak` one (the name their phone gave) never replaces a
    /// name from the address book.
    Name {
        id: String,
        name: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        weak: bool,
    },
    /// A message arriving now: it counts as unread unless its chat is being read.
    Message { chat: ChatId, message: Message },
    /// Messages from before this device was linked. They change no unread count.
    History {
        chat: ChatId,
        messages: Vec<Message>,
        /// The phone's answer to "earlier messages" (an on-demand history sync), not
        /// history that came on its own.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        earlier: bool,
    },
    /// A message this device sent got its server id.
    Sent {
        chat: ChatId,
        local: String,
        id: String,
        ts: i64,
    },
    Status {
        chat: ChatId,
        ids: Vec<String>,
        status: Status,
    },
    /// The chat was read, here or on another device.
    Read { chat: ChatId },
    /// `from_me` and `sender` say who sent the edit; only the message's author may edit it.
    /// Updates logged before they were carried have neither and are trusted.
    Edited {
        chat: ChatId,
        id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_me: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender: Option<String>,
    },
    /// Who deleted it, as for [`Update::Edited`].
    Deleted {
        chat: ChatId,
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_me: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender: Option<String>,
    },
    /// Someone reacted to a message; an empty emoji takes the reaction back.
    Reaction {
        chat: ChatId,
        id: String,
        who: String,
        emoji: String,
    },
    /// A message's file is on this computer now (or, for one this app sent, WhatsApp has it).
    Media {
        chat: ChatId,
        id: String,
        media: Media,
    },
    /// Two addresses are one person: everything under `from` belongs to `to`.
    Alias { from: String, to: String },
    /// A chat is muted until this Unix second (`i64::MAX` for always), or not at all (0).
    Mute { id: ChatId, until: i64 },
    /// A chat was pinned at this Unix second, or unpinned (0).
    Pin { id: ChatId, at: i64 },
    /// A chat was archived, or brought back. Archiving unpins it.
    Archive { id: ChatId, archived: bool },
    /// The account's setting for whether a new message brings its chat out of the archive
    /// (WhatsApp's "keep chats archived", inverted).
    Unarchiving { on: bool },
    /// What this person changed about someone, here only: a nickname, an avatar colour.
    /// WhatsApp never hears of it. Both `None` takes the changes back.
    Custom {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nickname: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hue: Option<u8>,
    },
    /// A sticker or GIF was made a favourite at this Unix second, or (0) no longer is.
    /// Favourite stickers are WhatsApp's, the same on every device; favourite GIFs are kept
    /// here only.
    Favorite { kind: Kind, media: Media, at: i64 },
    /// A favourite's file was fetched: a name in the media folder.
    FavoriteFile { identity: String, file: String },
    /// A chat's disappearing-messages timer, in seconds (0 for off). A `change` someone made
    /// shows as a quiet line; history and the log's snapshot bring the timer alone.
    Timer {
        chat: ChatId,
        secs: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        change: Option<crate::ephemeral::Change>,
    },
    /// A view-once message was opened here: it can't be opened again, and its file is gone.
    Opened { chat: ChatId, id: String },
    /// A chat's profile picture: a file in the app's avatar folder, or none.
    Avatar {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
        /// WhatsApp's id for the picture, to ask whether it changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pic: Option<String>,
        /// When this was last checked, Unix seconds.
        #[serde(default)]
        at: i64,
    },
    /// A group's members, roles and settings, as WhatsApp last said.
    Group {
        id: ChatId,
        group: crate::groups::Group,
    },
    /// Something changed in a group: a quiet line in its chat, and its members follow.
    GroupEvent {
        chat: ChatId,
        /// The line's id: the same notice told twice is one line.
        id: String,
        ts: i64,
        /// Who did it, when WhatsApp says.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        change: crate::groups::Change,
    },
    /// Someone's answer to a poll, which replaces the one they gave before: the options they
    /// picked, by place (none takes the answer back), and when, Unix milliseconds. `who` is
    /// an address, or [`ME`].
    Vote {
        chat: ChatId,
        id: String,
        who: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        picked: Vec<u32>,
        at: i64,
    },
    /// What a poll this device sent seals its votes with, once WhatsApp has it.
    PollKey {
        chat: ChatId,
        id: String,
        key: crate::polls::PollKey,
    },
    /// A status update was posted, deleted, viewed or fetched (see [`crate::status`]).
    Story(crate::status::Change),
}

/// Where linking this device stands.
#[derive(Clone, Default)]
pub enum Link {
    /// Not known yet: the session is being opened.
    #[default]
    Starting,
    /// Waiting for the phone to scan this code.
    Code(Qr),
    /// Linked to an account.
    Linked,
}

/// A QR code as drawn: its pixels and the text it encodes.
#[derive(Clone)]
pub struct Qr {
    pub text: String,
    pub pixels: Pixels,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Menu {
    Profile,
}

/// The microphones and speakers a listing found, waiting for the window to take them.
pub type AudioListed = std::sync::Arc<std::sync::Mutex<Option<crate::settings::Devices>>>;

/// What the picker above the composer shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Picker {
    Stickers,
    Gifs,
}

/// A sticker or GIF kept as a favourite.
#[derive(Clone, Debug, PartialEq)]
pub struct Favorite {
    /// [`Kind::Sticker`], or [`Kind::Video`] for a GIF.
    pub kind: Kind,
    pub media: Media,
    /// When it became a favourite, Unix seconds.
    pub at: i64,
}

/// A chat's profile picture as last fetched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Avatar {
    pub file: Option<String>,
    pub pic: Option<String>,
    pub at: i64,
}

/// What this person changed about a chat or a person on this computer (see [`Update::Custom`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Custom {
    /// Shown instead of the name WhatsApp has.
    pub nickname: Option<String>,
    /// One of the identity colours, by index, instead of the one the address picks.
    pub hue: Option<u8>,
}

impl Custom {
    pub fn is_empty(&self) -> bool {
        self.nickname.is_none() && self.hue.is_none()
    }
}

/// A message to tell the person about while the window is in the background.
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub chat: ChatId,
    /// The chat's name.
    pub title: String,
    /// The message in one line, with who wrote it in a group.
    pub body: String,
}

/// A message older than this when it arrives was waiting for the connection, not sent just
/// now: it counts as unread without a notification.
const RECENT: i64 = 120;

/// How many receipts for messages not seen yet are kept, waiting for [`Update::Sent`].
const RECEIPTS_KEPT: usize = 256;

/// How many chats WhatsApp lets an account pin.
pub const MAX_PINNED: usize = 3;

/// The prefix of temporary files written from pasted clipboard images.
pub const PASTED_PREFIX: &str = "pasted-";

/// A file picked or pasted to send with the next message.
#[derive(Clone, Debug, PartialEq)]
pub struct Staged {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub kind: Kind,
    /// Pixel dimensions when already known (a pasted image).
    pub w: u32,
    pub h: u32,
    /// Written by this app from the clipboard; removed if unstaged before sending.
    pub temporary: bool,
    /// A photo or video that goes as view-once.
    pub view_once: bool,
}

/// A phone number being looked up to start a chat with.
#[derive(Clone, Debug, PartialEq)]
pub enum Finding {
    Looking(String),
    /// The number isn't on WhatsApp.
    Missing(String),
}

pub struct Chat {
    pub id: ChatId,
    pub name: Option<String>,
    pub messages: Vec<Message>,
    ids: HashSet<String>,
    pub unread: u32,
    /// Who is typing, by address, and the stamp of that notice (see [`State::set_typing`]).
    pub typing: Option<(String, u64)>,
    /// The one typing is recording a voice message instead.
    pub voice: bool,
    /// What was typed here and not sent, kept while another chat is open.
    pub draft: String,
    /// Bumped whenever the messages change in place, so the list rebuilds its rows.
    pub revision: u64,
    /// The phone has nothing older than what is here.
    pub complete: bool,
    /// Muted until this Unix second; 0 when it isn't.
    pub muted: i64,
    /// Pinned at this Unix second; 0 when it isn't. Pinned chats lead the list.
    pub pinned: i64,
    /// Kept out of the list, in the archive.
    pub archived: bool,
    /// The disappearing-messages timer, in seconds; 0 when it is off.
    pub timer: u32,
}

impl Chat {
    fn new(id: ChatId) -> Chat {
        Chat {
            id,
            name: None,
            messages: Vec::new(),
            ids: HashSet::new(),
            unread: 0,
            typing: None,
            voice: false,
            draft: String::new(),
            revision: 0,
            complete: false,
            muted: 0,
            pinned: 0,
            archived: false,
            timer: 0,
        }
    }

    pub fn is_group(&self) -> bool {
        is_group(&self.id)
    }

    pub fn is_muted(&self, now: i64) -> bool {
        self.muted > now
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned != 0
    }

    pub fn last(&self) -> Option<&Message> {
        self.messages.last()
    }

    /// The last message someone wrote, for the chat list: info lines are left out.
    pub fn last_said(&self) -> Option<&Message> {
        self.messages.iter().rev().find(|m| !m.is_info())
    }

    pub fn last_ts(&self) -> i64 {
        self.last().map_or(0, |m| m.ts)
    }

    pub(crate) fn insert(&mut self, message: Message) -> bool {
        if !self.ids.insert(message.id.clone()) {
            return false;
        }
        // History arrives in any order; live messages land at the end.
        let at = self.messages.partition_point(|m| m.ts <= message.ts);
        self.revision += 1;
        self.messages.insert(at, message);
        true
    }

    pub fn message(&self, id: &str) -> Option<&Message> {
        if !self.ids.contains(id) {
            return None;
        }
        self.messages.iter().rev().find(|m| m.id == id)
    }

    pub(crate) fn find(&mut self, id: &str) -> Option<&mut Message> {
        if !self.ids.contains(id) {
            return None;
        }
        self.revision += 1;
        self.messages.iter_mut().rev().find(|m| m.id == id)
    }

    /// Takes out the messages `gone` picks; the rest keep their order.
    pub(crate) fn take_where(&mut self, gone: impl Fn(&Message) -> bool) -> Vec<Message> {
        if !self.messages.iter().any(&gone) {
            return Vec::new();
        }
        let (out, kept): (Vec<Message>, Vec<Message>) = std::mem::take(&mut self.messages)
            .into_iter()
            .partition(&gone);
        self.messages = kept;
        for m in &out {
            self.ids.remove(&m.id);
        }
        self.revision += 1;
        out
    }
}

/// Whether an edit or a delete from `from_me`/`sender` (an address already made canonical)
/// came from the author of `m`. One logged without an author is trusted: it was applied
/// before authors were carried. A message without a sender is this account's or, in a chat
/// with one person, that person's, so `from_me` alone tells those apart. A group admin's
/// delete of someone else's message is refused too: nothing in it says the sender is admin.
fn by_author(m: &Message, from_me: Option<bool>, sender: Option<&str>) -> bool {
    match from_me {
        None => true,
        Some(true) => m.from_me,
        Some(false) => !m.from_me && m.sender.as_deref().is_none_or(|s| Some(s) == sender),
    }
}

pub fn is_group(id: &str) -> bool {
    id.ends_with("@g.us")
}

/// Whether an address is one WhatsApp hides the phone number behind.
pub fn is_hidden(id: &str) -> bool {
    id.ends_with("@lid")
}

/// The part of an address before the server: a phone number for a person.
pub fn user_part(id: &str) -> &str {
    let user = id.split('@').next().unwrap_or(id);
    user.split([':', '.']).next().unwrap_or(user)
}

/// The digits of what was typed, when it reads as a phone number.
pub fn phone_number(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let shaped = typed
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '+' | '-' | '(' | ')'));
    let digits: String = typed.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_start_matches('0').to_owned();
    (shaped && (7..=15).contains(&digits.len())).then_some(digits)
}

/// The kind a file is sent as, by its extension.
pub fn kind_of_file(path: &std::path::Path) -> Kind {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" => Kind::Photo,
        "mp4" => Kind::Video,
        "mp3" | "m4a" | "ogg" | "opus" | "wav" | "aac" => Kind::Audio,
        _ => Kind::Document,
    }
}

/// "1.4 MB", for a file.
pub fn size_words(bytes: u64) -> String {
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.0} kB", b / 1024.0)
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    } else {
        format!("{:.1} GB", b / 1024.0 / 1024.0 / 1024.0)
    }
}

/// "0:42".
pub fn length_words(secs: f64) -> String {
    let secs = secs.max(0.0).round() as u64;
    format!("{}:{:02}", secs / 60, secs % 60)
}

pub struct State {
    pub link: Link,
    /// Whether the connection to WhatsApp is up.
    pub online: bool,
    /// Why WhatsApp won't let this app in, when it won't.
    pub problem: Option<&'static str>,
    pub me: Option<(String, String)>,
    pub chats: HashMap<ChatId, Chat>,
    /// Chats by latest message, newest first.
    pub order: Vec<ChatId>,
    pub names: HashMap<String, String>,
    /// Addresses that turned out to be another one's: hidden address → phone-number address.
    pub aliases: HashMap<String, String>,
    pub avatars: HashMap<String, Avatar>,
    pub selected: Option<ChatId>,
    pub draft: TextEdit,
    /// The message the draft answers, in the open chat.
    pub replying: Option<String>,
    /// The message the draft is changing, in the open chat.
    pub editing: Option<Editing>,
    /// Files that go with the next message.
    pub staged: Vec<Staged>,
    pub search: TextEdit,
    pub searching: bool,
    /// The list shows the archived chats instead of the others.
    pub archive_open: bool,
    /// A new message brings its chat out of the archive (see [`Update::Unarchiving`]).
    pub unarchiving: bool,
    pub finding: Option<Finding>,
    pub sidebar: PaneState,
    /// The profile panel at the conversation's side.
    pub profile: PaneState,
    /// The person the profile panel shows, when it isn't the open chat (someone in a group).
    pub profile_of: Option<String>,
    /// The nickname field in the profile panel.
    pub nickname: TextEdit,
    /// Nicknames and colours this person gave chats and people, by address.
    pub custom: HashMap<String, Custom>,
    /// Groups' members and settings as WhatsApp last said, by group.
    pub groups: HashMap<ChatId, crate::groups::Group>,
    /// What the window is doing to groups: making one, adding people, renaming one.
    pub group_desk: crate::groups::Desk,
    /// The call ringing, going, or just ended.
    pub call: Option<crate::calls::Call>,
    /// The microphones, speakers and cameras there are, once Settings has asked.
    pub devices: Option<crate::settings::Devices>,
    /// Where a listing of them lands from its thread.
    pub audio_listed: AudioListed,
    /// Favourite stickers and GIFs, latest first.
    pub favorites: Vec<Favorite>,
    /// The voice message being recorded in the composer.
    pub recording: Option<crate::voice::Recording>,
    /// The sticker and GIF picker above the composer, when it is open.
    pub picker: Option<Picker>,
    /// The preview of the draft's link, above the composer.
    pub link_preview: crate::links::Composing,
    /// The list of people to mention above the composer, when "@" is typed in a group.
    pub mentioning: crate::mentions::Suggesting,
    /// The new-poll form, and votes waiting for their poll.
    pub polls: crate::polls::Polls,
    /// GIFs playing in the open chat, by message id, the latest started last. A few at most.
    pub gifs: Vec<(String, rune::Player)>,
    /// Favourites whose file is on its way here, by identity.
    pub fetching_favorites: HashSet<String>,
    /// What this person chose in Settings.
    pub settings: Settings,
    /// The Settings page covers the window.
    pub settings_open: bool,
    /// Status updates from the last day, and the page and viewer that show them.
    pub stories: crate::status::Stories,
    /// The log and settings file on disk, once they are open. Changes made only here (a
    /// nickname, a setting) are written through it.
    pub store: Option<Store>,
    pub menu: Option<Menu>,
    pub clock: Clock,
    /// Whether the window is the active one. Messages are only read in an active window.
    pub focused: bool,
    pub backend: Option<Backend>,
    /// Decoded pictures: avatars and the photos on screen.
    pub pictures: Pictures,
    /// Where fetched files and profile pictures are kept.
    pub media_dir: PathBuf,
    pub avatar_dir: PathBuf,
    /// Messages whose file is on its way here, and those WhatsApp no longer has.
    pub fetching: HashSet<String>,
    pub gone: HashSet<String>,
    /// A message to open or play as soon as its file arrives.
    pub opening: Option<String>,
    /// The voice message or sound that is playing or paused.
    pub playing: Option<(String, rune::Player)>,
    /// The chat whose earlier messages the phone was asked for.
    pub earlier: Option<ChatId>,
    /// A file is being dragged over the conversation.
    pub dropping: bool,
    /// The view-once viewer, and which groups' timers this account may change.
    pub ephemeral: crate::ephemeral::Window,
    /// Messages to notify about, until [`State::apply_all`] hands them to the system.
    notes: Vec<Note>,
    /// What was handed over, kept where a test can read it.
    #[cfg(test)]
    pub announced: Vec<Note>,
    /// The window, for the unread count on the Dock or taskbar, and the count it shows.
    window: Option<rune::WindowHandle>,
    badge: u32,
    /// Wakes the window when a picture is decoded or a sound changes; set once it exists.
    wake: std::sync::Arc<std::sync::OnceLock<rune::Waker>>,
    next_local: u64,
    /// Receipts for ids no message has yet, by chat, oldest first: a receipt for a server id
    /// can come before [`Update::Sent`] gives the local copy that id.
    receipts: VecDeque<(ChatId, String, Status)>,
}

impl State {
    pub fn new() -> State {
        let wake = std::sync::Arc::new(std::sync::OnceLock::<rune::Waker>::new());
        let slot = wake.clone();
        State {
            link: Link::Starting,
            online: false,
            problem: None,
            me: None,
            chats: HashMap::new(),
            order: Vec::new(),
            names: HashMap::new(),
            aliases: HashMap::new(),
            avatars: HashMap::new(),
            selected: None,
            draft: TextEdit::new(""),
            replying: None,
            editing: None,
            staged: Vec::new(),
            search: TextEdit::new(""),
            searching: false,
            archive_open: false,
            unarchiving: false,
            finding: None,
            sidebar: PaneState::new(320.0).range(260.0, 440.0),
            profile: PaneState::new(300.0).range(260.0, 400.0).collapsed(),
            profile_of: None,
            nickname: TextEdit::new(""),
            custom: HashMap::new(),
            groups: HashMap::new(),
            group_desk: crate::groups::Desk::default(),
            call: None,
            devices: None,
            audio_listed: AudioListed::default(),
            favorites: Vec::new(),
            recording: None,
            picker: None,
            link_preview: Default::default(),
            mentioning: Default::default(),
            polls: Default::default(),
            gifs: Vec::new(),
            fetching_favorites: HashSet::new(),
            settings: Settings::default(),
            settings_open: false,
            stories: crate::status::Stories::default(),
            store: None,
            menu: None,
            clock: Clock::system(),
            focused: true,
            backend: None,
            pictures: Pictures::new(std::sync::Arc::new(move || {
                if let Some(wake) = slot.get() {
                    wake();
                }
            })),
            wake,
            notes: Vec::new(),
            #[cfg(test)]
            announced: Vec::new(),
            window: None,
            badge: 0,
            media_dir: PathBuf::new(),
            avatar_dir: PathBuf::new(),
            fetching: HashSet::new(),
            gone: HashSet::new(),
            opening: None,
            playing: None,
            earlier: None,
            dropping: false,
            ephemeral: Default::default(),
            next_local: 0,
            receipts: VecDeque::new(),
        }
    }

    pub fn send(&self, command: Command) {
        if let Some(backend) = &self.backend {
            backend.send(command);
        }
    }

    /// Folds updates in and re-sorts the list once.
    pub fn apply_all(&mut self, updates: impl IntoIterator<Item = Update>) {
        for update in updates {
            self.fold(update);
        }
        self.open_waiting_votes();
        self.sort();
        self.announce();
        self.sync_badge();
    }

    /// Hands the waiting notifications to the system. Each chat has one: a newer message
    /// replaces the one before it, and a reply can be written into it.
    fn announce(&mut self) {
        for note in std::mem::take(&mut self.notes) {
            rune_notify::post(
                &rune_notify::Notification::new(&note.chat, &note.title)
                    .body(&note.body)
                    .info("chat", &note.chat)
                    .reply("reply", "Message", "Send")
                    .sound(self.settings.sound),
            );
            #[cfg(test)]
            self.announced.push(note);
        }
    }

    /// Unread messages in chats that aren't muted: the number on the app's icon.
    pub fn badge_total(&self) -> u32 {
        let now = self.clock.now;
        self.chats
            .values()
            .filter(|c| !c.is_muted(now))
            .map(|c| c.unread)
            .sum()
    }

    fn sync_badge(&mut self) {
        let count = if self.settings.badge {
            self.badge_total()
        } else {
            0
        };
        if count != self.badge
            && let Some(window) = &self.window
        {
            let words = format!("{count} unread messages");
            window.set_taskbar(rune::Taskbar::new().badge(count, words));
            self.badge = count;
        }
    }

    /// Takes the window once it exists, and shows the unread count on its icon.
    pub fn use_window(&mut self, window: rune::WindowHandle) {
        self.window = Some(window);
        self.sync_badge();
    }

    fn note(&mut self, chat: &str, sender: Option<String>, words: String) {
        let Some(c) = self.chats.get(chat) else {
            return;
        };
        let body = match sender {
            _ if !self.settings.previews => "New message".to_owned(),
            Some(sender) if c.is_group() => format!("{}: {words}", self.person(&sender)),
            _ => words,
        };
        self.notes.push(Note {
            chat: chat.to_owned(),
            title: self.chat_name(c),
            body,
        });
    }

    /// A notification was pressed: its chat opens. With `reply`, the words typed into the
    /// notification are sent there instead, and the window stays where it is.
    pub fn notice_clicked(&mut self, chat: &str, reply: Option<String>, tx: &mut Tx) {
        let chat = self.canon(chat.to_owned());
        if !self.chats.contains_key(&chat) {
            return;
        }
        match reply.map(|r| r.trim().to_owned()).filter(|r| !r.is_empty()) {
            Some(text) => {
                self.read(&chat, true);
                self.say(&chat, text, None);
            }
            None => {
                rune_notify::bring_to_front();
                self.focused = true;
                self.select(&chat);
                self.mark_read(&chat);
                tx.scroll_to_bottom_instant("messages");
            }
        }
    }

    pub fn apply(&mut self, update: Update) {
        self.apply_all([update]);
    }

    pub(crate) fn chat(&mut self, id: &str) -> &mut Chat {
        self.chats
            .entry(id.to_owned())
            .or_insert_with(|| Chat::new(id.to_owned()))
    }

    /// The address everything about `id` is kept under.
    pub(crate) fn canon(&self, id: String) -> String {
        match self.aliases.get(&id) {
            Some(to) => to.clone(),
            None => id,
        }
    }

    fn canon_message(&self, mut message: Message) -> Message {
        message.sender = message.sender.map(|s| self.canon(s));
        if let Some(quote) = &mut message.quote {
            quote.sender = quote.sender.take().map(|s| self.canon(s));
        }
        for (who, _) in &mut message.reactions {
            *who = self.canon(std::mem::take(who));
        }
        for id in message.mentions.clone() {
            crate::mentions::rename(&mut message, &id, &self.canon(id.clone()));
        }
        message
    }

    fn fold(&mut self, update: Update) {
        match update {
            Update::Me { id, name } => {
                self.me = Some((id, name));
                self.link = Link::Linked;
            }
            Update::Chat { id, name, unread } => {
                let id = self.canon(id);
                let chat = self.chat(&id);
                if let Some(name) = name.filter(|n| !n.trim().is_empty()) {
                    chat.name = Some(name);
                }
                if let Some(unread) = unread {
                    chat.unread = unread;
                }
            }
            Update::Name { id, name, weak } => {
                let id = self.canon(id);
                if name.trim().is_empty() {
                } else if weak {
                    self.names.entry(id).or_insert(name);
                } else {
                    self.names.insert(id, name);
                }
            }
            Update::Message { chat, message } => {
                let chat = self.canon(chat);
                let message = self.canon_message(message);
                let reading = self.focused && self.selected.as_deref() == Some(chat.as_str());
                let incoming = !message.from_me && !message.is_info();
                self.learn_sender(&message);
                let read = (message.id.clone(), message.sender.clone());
                let now = self.clock.now;
                // Worth a notification: it came just now, to a window that isn't in front.
                let note = (incoming
                    && !self.focused
                    && message.ts >= now - RECENT
                    && self.settings.notifications)
                    .then(|| (message.sender.clone(), self.preview_of(&message)));
                let mentioned = self.mentions_me(&message);
                let unarchiving = self.unarchiving;
                let c = self.chat(&chat);
                if c.insert(message) && incoming {
                    c.typing = None;
                    let loud = !c.is_muted(now);
                    // Unless the account keeps chats archived, news brings a chat back; a
                    // muted one stays where it is. Every device does this itself.
                    if c.archived && unarchiving && loud {
                        c.archived = false;
                    }
                    if reading {
                        self.send(Command::MarkRead {
                            chat: chat.clone(),
                            messages: vec![read],
                        });
                    } else {
                        c.unread += 1;
                    }
                    // A mention of this account is told about in a muted chat too.
                    let told = crate::mentions::notifies(!loud, mentioned);
                    if let Some((sender, words)) = note.filter(|_| told) {
                        self.note(&chat, sender, words);
                    }
                }
            }
            Update::History {
                chat,
                messages,
                earlier,
            } => {
                let chat = self.canon(chat);
                let messages: Vec<Message> = messages
                    .into_iter()
                    .map(|m| self.canon_message(m))
                    .collect();
                for message in &messages {
                    self.learn_sender(message);
                }
                // The answer to "earlier messages" that brings nothing new was the last one.
                // Other history for the chat may come meanwhile; only the phone's on-demand
                // answer ends the request.
                let asked = earlier && self.earlier.as_deref() == Some(chat.as_str());
                if asked {
                    self.earlier = None;
                }
                let c = self.chat(&chat);
                let mut added = false;
                for message in messages {
                    added |= c.insert(message);
                }
                if asked && !added {
                    c.complete = true;
                }
            }
            // The message keeps the time it was put in the list at: `ts` is only when the
            // send finished, and changing a message's time in place would unsort the list.
            Update::Sent {
                chat,
                local,
                id,
                ts: _,
            } => {
                let chat = self.canon(chat);
                if self.replying.as_deref() == Some(local.as_str()) {
                    self.replying = Some(id.clone());
                }
                let merged = {
                    let c = self.chat(&chat);
                    if local != id && c.ids.contains(&local) && c.ids.contains(&id) {
                        // WhatsApp already echoed this message under its server id before
                        // `Update::Sent` arrived: fold the local copy into it so it never
                        // appears twice.
                        c.ids.remove(&local);
                        if let Some(pos) = c.messages.iter().rposition(|m| m.id == local) {
                            let old = c.messages.remove(pos);
                            c.revision += 1;
                            if let Some(existing) = c.find(&id) {
                                if old.status.rank() > existing.status.rank() {
                                    existing.status = old.status;
                                }
                                if existing.status == Status::Pending {
                                    existing.status = Status::Sent;
                                }
                                if let Some(local_media) = old.media {
                                    match &mut existing.media {
                                        Some(m) => {
                                            if m.file.is_none() {
                                                m.file = local_media.file;
                                            }
                                            if m.thumb.is_none() {
                                                m.thumb = local_media.thumb;
                                            }
                                            if m.w == 0 || m.h == 0 {
                                                m.w = local_media.w;
                                                m.h = local_media.h;
                                            }
                                        }
                                        None => existing.media = Some(local_media),
                                    }
                                }
                                if existing.quote.is_none() {
                                    existing.quote = old.quote;
                                }
                            }
                        }
                        true
                    } else {
                        if let Some(m) = c.find(&local) {
                            m.id = id.clone();
                            if m.status == Status::Pending {
                                m.status = Status::Sent;
                            }
                            c.ids.remove(&local);
                            c.ids.insert(id.clone());
                        }
                        false
                    }
                };
                self.early_receipts(&chat, &id);
                self.pictures.rename(&local, &id);
                self.rename_message(&local, &id);
                if merged {
                    self.refresh_picture(&chat, &id);
                }
            }
            Update::Status { chat, ids, status } => {
                let chat = self.canon(chat);
                let c = self.chat(&chat);
                let mut early = Vec::new();
                for id in ids {
                    if c.ids.contains(&id) {
                        if let Some(m) = c.find(&id).filter(|m| m.from_me) {
                            Status::raise(&mut m.status, status);
                        }
                    } else {
                        early.push(id);
                    }
                }
                for id in early {
                    self.keep_receipt(&chat, id, status);
                }
            }
            Update::Read { chat } => {
                let chat = self.canon(chat);
                self.chat(&chat).unread = 0;
                rune_notify::remove(&[chat.as_str()]);
            }
            Update::Mute { id, until } => {
                let id = self.canon(id);
                self.chat(&id).muted = until;
            }
            Update::Pin { id, at } => {
                let id = self.canon(id);
                self.chat(&id).pinned = at;
            }
            Update::Archive { id, archived } => {
                let id = self.canon(id);
                let c = self.chat(&id);
                c.archived = archived;
                if archived {
                    c.pinned = 0;
                }
            }
            Update::Unarchiving { on } => self.unarchiving = on,
            Update::Edited {
                chat,
                id,
                text,
                from_me,
                sender,
            } => {
                let chat = self.canon(chat);
                let sender = sender.map(|s| self.canon(s));
                // A deleted message stays deleted, whatever edit arrives after it.
                if let Some(m) = self.chat(&chat).find(&id)
                    && m.kind != Kind::Deleted
                    && by_author(m, from_me, sender.as_deref())
                {
                    m.edited |= m.text != text;
                    m.text = text;
                }
            }
            Update::Deleted {
                chat,
                id,
                from_me,
                sender,
            } => {
                let chat = self.canon(chat);
                let sender = sender.map(|s| self.canon(s));
                if let Some(m) = self.chat(&chat).find(&id)
                    && by_author(m, from_me, sender.as_deref())
                {
                    m.kind = Kind::Deleted;
                    m.edited = false;
                    m.text.clear();
                    m.media = None;
                    m.quote = None;
                    m.reactions.clear();
                    m.detail = None;
                }
            }
            Update::Reaction {
                chat,
                id,
                who,
                emoji,
            } => {
                let (chat, who) = (self.canon(chat), self.canon(who));
                if let Some(m) = self.chat(&chat).find(&id) {
                    m.reactions.retain(|(w, _)| *w != who);
                    if !emoji.is_empty() {
                        m.reactions.push((who, emoji));
                    }
                }
            }
            Update::Media { chat, id, media } => {
                let chat = self.canon(chat);
                self.fetching.remove(&id);
                if let Some(m) = self.chat(&chat).find(&id) {
                    m.media = Some(media);
                }
                self.refresh_picture(&chat, &id);
            }
            Update::Alias { from, to } => self.alias(from, to),
            Update::Timer { chat, secs, change } => self.fold_timer(chat, secs, change),
            Update::Opened { chat, id } => self.fold_opened(chat, id),
            Update::Favorite { kind, media, at } => self.fold_favorite(kind, media, at),
            Update::FavoriteFile { identity, file } => {
                self.fetching_favorites.remove(&identity);
                if let Some(f) = self
                    .favorites
                    .iter_mut()
                    .find(|f| f.media.identity() == identity)
                {
                    f.media.file = Some(file);
                }
            }
            Update::Custom { id, nickname, hue } => {
                let id = self.canon(id);
                let custom = Custom {
                    nickname: nickname.filter(|n| !n.trim().is_empty()),
                    hue,
                };
                if custom.is_empty() {
                    self.custom.remove(&id);
                } else {
                    self.custom.insert(id, custom);
                }
            }
            Update::Avatar { id, file, pic, at } => {
                let id = self.canon(id);
                self.pictures
                    .avatar(&id, file.as_ref().map(|f| self.avatar_dir.join(f)));
                self.avatars.insert(id, Avatar { file, pic, at });
            }
            Update::Group { id, group } => {
                let id = self.canon(id);
                self.fold_group(id, group);
            }
            Update::GroupEvent {
                chat,
                id,
                ts,
                by,
                change,
            } => {
                let chat = self.canon(chat);
                if let Some(line) = self.group_event(&chat, id, ts, by, change) {
                    self.chat(&chat).insert(line);
                }
            }
            Update::Vote {
                chat,
                id,
                who,
                picked,
                at,
            } => self.fold_vote(chat, id, who, picked, at),
            Update::PollKey { chat, id, key } => self.fold_poll_key(chat, id, key),
            Update::Story(change) => self.fold_story(change),
        }
    }

    /// A message took its server id: what was kept under its local one follows it.
    fn rename_message(&mut self, local: &str, id: &str) {
        if local == id {
            return;
        }
        if self.fetching.remove(local) {
            self.fetching.insert(id.to_owned());
        }
        if self.gone.remove(local) {
            self.gone.insert(id.to_owned());
        }
        if self.opening.as_deref() == Some(local) {
            self.opening = Some(id.to_owned());
        }
        if let Some((playing, _)) = &mut self.playing
            && playing == local
        {
            *playing = id.to_owned();
        }
        if let Some(editing) = &mut self.editing
            && editing.id == local
        {
            editing.id = id.to_owned();
        }
    }

    /// Keeps a receipt for a message that isn't here yet, the furthest one per message.
    fn keep_receipt(&mut self, chat: &str, id: String, status: Status) {
        if let Some((_, _, kept)) = self
            .receipts
            .iter_mut()
            .find(|(c, i, _)| c == chat && *i == id)
        {
            Status::raise(kept, status);
            return;
        }
        if self.receipts.len() >= RECEIPTS_KEPT {
            self.receipts.pop_front();
        }
        self.receipts.push_back((chat.to_owned(), id, status));
    }

    /// A message got its server id: the receipts that came for that id first apply now.
    fn early_receipts(&mut self, chat: &str, id: &str) {
        let mut statuses = Vec::new();
        self.receipts.retain(|(c, i, status)| {
            let mine = c == chat && i == id;
            if mine {
                statuses.push(*status);
            }
            !mine
        });
        if statuses.is_empty() {
            return;
        }
        if let Some(m) = self
            .chats
            .get_mut(chat)
            .and_then(|c| c.find(id))
            .filter(|m| m.from_me)
        {
            for status in statuses {
                Status::raise(&mut m.status, status);
            }
        }
    }

    /// Moves everything kept under `from` to `to`: its chat, its name, and every mention.
    fn alias(&mut self, from: String, to: String) {
        // `to` may itself have become another address's: everything goes to where it points,
        // and an alias that leads back to `from` would make a loop.
        let to = self.canon(to);
        if from == to || self.aliases.get(&from) == Some(&to) {
            return;
        }
        if let Some(old) = self.chats.remove(&from) {
            let chat = self.chat(&to);
            for message in old.messages {
                chat.insert(message);
            }
            chat.unread += old.unread;
            if chat.muted == 0 {
                chat.muted = old.muted;
            }
            if chat.pinned == 0 {
                chat.pinned = old.pinned;
            }
            if chat.timer == 0 {
                chat.timer = old.timer;
            }
            // A pinned chat isn't archived; otherwise either address being archived is.
            chat.archived = chat.pinned == 0 && (chat.archived || old.archived);
            chat.revision += 1;
            if chat.name.is_none() {
                chat.name = old.name;
            }
            if chat.draft.is_empty() {
                chat.draft = old.draft;
            }
        }
        if let Some(name) = self.names.remove(&from) {
            self.names.entry(to.clone()).or_insert(name);
        }
        if let Some(custom) = self.custom.remove(&from) {
            self.custom.entry(to.clone()).or_insert(custom);
        }
        self.alias_members(&from, &to);
        if self.profile_of.as_deref() == Some(from.as_str()) {
            self.profile_of = Some(to.clone());
        }
        if let Some(avatar) = self.avatars.remove(&from) {
            self.pictures.avatar(&from, None);
            if !self.avatars.contains_key(&to) {
                self.pictures
                    .avatar(&to, avatar.file.as_ref().map(|f| self.avatar_dir.join(f)));
                self.avatars.insert(to.clone(), avatar);
            }
        }
        if self.selected.as_deref() == Some(from.as_str()) {
            self.selected = Some(to.clone());
        }
        for chat in self.chats.values_mut() {
            let mut changed = false;
            for message in &mut chat.messages {
                if message.sender.as_deref() == Some(from.as_str()) {
                    message.sender = Some(to.clone());
                    changed = true;
                }
                if let Some(quote) = &mut message.quote
                    && quote.sender.as_deref() == Some(from.as_str())
                {
                    quote.sender = Some(to.clone());
                    changed = true;
                }
                for (who, _) in &mut message.reactions {
                    if *who == from {
                        *who = to.clone();
                        changed = true;
                    }
                }
                changed |= crate::mentions::rename(message, &from, &to);
                changed |= crate::polls::rename_voter(message, &from, &to);
            }
            if changed {
                chat.revision += 1;
            }
        }
        self.alias_stories(&from, &to);
        // An address that pointed at `from` points at `to` now.
        for target in self.aliases.values_mut() {
            if *target == from {
                *target = to.clone();
            }
        }
        self.aliases.insert(from, to);
    }

    fn learn_sender(&mut self, message: &Message) {
        if let (Some(sender), Some(name)) = (&message.sender, &message.sender_name)
            && !name.trim().is_empty()
            && !self.names.contains_key(sender)
        {
            self.names.insert(sender.clone(), name.clone());
        }
    }

    fn sort(&mut self) {
        // Pinned chats first, the latest pinned on top; then the rest, latest message first.
        let mut order: Vec<(i64, i64, &ChatId)> = self
            .chats
            .values()
            .filter(|c| !c.messages.is_empty())
            .map(|c| (c.pinned, c.last_ts(), &c.id))
            .collect();
        order.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| a.2.cmp(b.2))
        });
        self.order = order.into_iter().map(|(_, _, id)| id.clone()).collect();
    }

    /// The name shown for a chat: the nickname given here, its own, the person's, or their
    /// number.
    pub fn chat_name(&self, chat: &Chat) -> String {
        if let Some(nickname) = self.nickname_of(&chat.id) {
            return nickname.to_owned();
        }
        self.whatsapp_chat_name(chat)
    }

    /// A chat's name as WhatsApp has it, without a nickname given here.
    pub fn whatsapp_chat_name(&self, chat: &Chat) -> String {
        match &chat.name {
            Some(name) => name.clone(),
            None if chat.is_group() => "Group".to_owned(),
            None => self.whatsapp_name(&chat.id),
        }
    }

    /// The words of an info line in a chat.
    pub fn info_words(&self, chat: &Chat, m: &Message) -> String {
        match m.detail.as_deref() {
            Some(Detail::SecurityCode) => {
                format!("Your security code with {} changed", self.chat_name(chat))
            }
            Some(Detail::Group(note)) => self.note_words(note),
            Some(Detail::Timer { secs, was }) => crate::ephemeral::change_words(
                &self.author(m.from_me, m.sender.as_deref(), chat),
                *secs,
                *was,
            ),
            _ => m.kind.label().to_owned(),
        }
    }

    /// The name shown for a person's address: the nickname given here, or
    /// [`State::whatsapp_name`].
    pub fn person(&self, id: &str) -> String {
        match self.nickname_of(id) {
            Some(nickname) => nickname.to_owned(),
            None => self.whatsapp_name(id),
        }
    }

    pub fn nickname_of(&self, id: &str) -> Option<&str> {
        self.custom.get(id)?.nickname.as_deref()
    }

    /// A person's name as WhatsApp has it: from the address book or their phone, else their
    /// number.
    pub fn whatsapp_name(&self, id: &str) -> String {
        if let Some(name) = self.names.get(id) {
            return name.clone();
        }
        if is_hidden(id) {
            return "Unknown".to_owned();
        }
        format!("+{}", user_part(id))
    }

    /// Who wrote a message, as a quote names them.
    pub fn author(&self, from_me: bool, sender: Option<&str>, chat: &Chat) -> String {
        match sender {
            _ if from_me => "You".to_owned(),
            Some(sender) if sender == ME => "You".to_owned(),
            Some(sender) => self.person(sender),
            None => self.chat_name(chat),
        }
    }

    fn matches(&self, name: &str, id: &str, query: &str) -> bool {
        query.is_empty() || name.to_lowercase().contains(query) || user_part(id).contains(query)
    }

    /// The chats the list shows: those matching the search, archived or not; or else those
    /// out of the archive, or (while it is open) those in it.
    pub fn visible(&self) -> Vec<&Chat> {
        let query = self.search.text.trim().to_lowercase();
        let chats = self.order.iter().filter_map(|id| self.chats.get(id));
        if query.is_empty() {
            chats.filter(|c| c.archived == self.archive_open).collect()
        } else {
            chats
                .filter(|c| {
                    self.matches(&self.chat_name(c), &c.id, &query)
                        || self.matches(&self.whatsapp_chat_name(c), &c.id, &query)
                })
                .collect()
        }
    }

    /// How many chats are in the archive.
    pub fn archived_count(&self) -> usize {
        self.order
            .iter()
            .filter_map(|id| self.chats.get(id))
            .filter(|c| c.archived)
            .count()
    }

    /// People a search finds who have no chat yet, by name.
    pub fn contacts(&self) -> Vec<(&str, &str)> {
        let query = self.search.text.trim().to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let mut found: Vec<(&str, &str)> = self
            .names
            .iter()
            .filter(|(id, _)| id.ends_with("@s.whatsapp.net"))
            .filter(|(id, _)| self.chats.get(*id).is_none_or(|c| c.messages.is_empty()))
            .filter(|(id, _)| self.me.as_ref().is_none_or(|(me, _)| me != *id))
            .filter(|(id, name)| self.matches(name, id, &query))
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .collect();
        found.sort_by(|a, b| {
            a.1.to_lowercase()
                .cmp(&b.1.to_lowercase())
                .then(a.0.cmp(b.0))
        });
        found.truncate(20);
        found
    }

    /// The phone number the search asks for, when no chat or contact has it already.
    pub fn number(&self) -> Option<String> {
        let digits = phone_number(&self.search.text)?;
        let id = format!("{digits}@s.whatsapp.net");
        let known = self.names.contains_key(&id)
            || self.chats.get(&id).is_some_and(|c| !c.messages.is_empty());
        (!known).then_some(digits)
    }

    /// A message's time, on the clock Settings chose.
    pub fn time(&self, ts: i64) -> String {
        self.clock.time_in(ts, self.settings.clock_24h)
    }

    /// A chat row's time, on the clock Settings chose.
    pub fn brief(&self, ts: i64) -> String {
        self.clock.brief_in(ts, self.settings.clock_24h)
    }

    pub fn current(&self) -> Option<&Chat> {
        self.selected.as_ref().and_then(|id| self.chats.get(id))
    }

    /// Opens a chat: its draft comes back, and what was unread is read.
    pub fn select(&mut self, id: &str) {
        if self.selected.as_deref() == Some(id) {
            return;
        }
        self.cancel_edit();
        // A recording belongs to the chat it was started in: leaving it lets it go.
        self.cancel_recording();
        let draft = self.draft.text.clone();
        if let Some(previous) = self.selected.take().and_then(|p| self.chats.get_mut(&p)) {
            previous.draft = draft;
        }
        let Some(chat) = self.chats.get_mut(id) else {
            return;
        };
        self.draft = TextEdit::new(std::mem::take(&mut chat.draft));
        self.draft.focused = true;
        self.replying = None;
        self.clear_staged();
        self.selected = Some(id.to_owned());
        self.mark_read(id);
        self.send(Command::Avatar { id: id.to_owned() });
        self.group_opened(id);
        // An open profile panel follows to the chat now open.
        self.profile_of = None;
        self.load_nickname();
    }

    /// Opens the chat with a person, making it when there is none yet.
    pub fn start_chat(&mut self, id: &str) {
        self.chat(id);
        self.select(id);
        self.close_search();
    }

    /// Asks whether a phone number is on WhatsApp, to start a chat with it.
    pub fn find(&mut self, number: String) {
        self.send(Command::Find {
            number: number.clone(),
        });
        self.finding = Some(Finding::Looking(number));
    }

    /// The answer to [`State::find`].
    pub fn found(&mut self, number: &str, id: Option<String>) {
        if !matches!(&self.finding, Some(Finding::Looking(n)) if n == number) {
            return;
        }
        match id {
            Some(id) => {
                self.finding = None;
                self.start_chat(&id);
            }
            None => self.finding = Some(Finding::Missing(number.to_owned())),
        }
    }

    /// The lookup didn't get an answer; the number can be asked for again.
    pub fn find_failed(&mut self, number: &str) {
        if matches!(&self.finding, Some(Finding::Looking(n)) if n == number) {
            self.finding = None;
        }
    }

    /// Clears a chat's unread count and tells the senders.
    pub fn mark_read(&mut self, id: &str) {
        self.read(id, false);
    }

    /// How many chats are pinned.
    pub fn pinned_count(&self) -> usize {
        self.chats.values().filter(|c| c.is_pinned()).count()
    }

    /// Whether another chat may be pinned: WhatsApp allows [`MAX_PINNED`].
    pub fn can_pin(&self) -> bool {
        self.pinned_count() < MAX_PINNED
    }

    /// Pins a chat to the top of the list, or unpins it. Shown at once; the connection
    /// logs it and tells the other devices.
    pub fn pin(&mut self, id: &str, pinned: bool) {
        let Some(chat) = self.chats.get(id) else {
            return;
        };
        if chat.is_pinned() == pinned || (pinned && !self.can_pin()) {
            return;
        }
        let at = if pinned { self.clock.now.max(1) } else { 0 };
        self.apply(Update::Pin {
            id: id.to_owned(),
            at,
        });
        self.send(Command::Pin {
            chat: id.to_owned(),
            at,
        });
    }

    /// Moves a chat into the archive, or out. Archiving a pinned chat unpins it, as
    /// WhatsApp does.
    pub fn archive(&mut self, id: &str, archived: bool) {
        let Some(chat) = self.chats.get(id) else {
            return;
        };
        if chat.archived == archived {
            return;
        }
        if archived && chat.is_pinned() {
            self.pin(id, false);
        }
        self.apply(Update::Archive {
            id: id.to_owned(),
            archived,
        });
        self.send(Command::Archive {
            chat: id.to_owned(),
            archived,
        });
    }

    /// Mutes a chat until this Unix second (`i64::MAX` for always), or unmutes it (0).
    pub fn mute(&mut self, id: &str, until: i64) {
        if !self.chats.contains_key(id) {
            return;
        }
        self.apply(Update::Mute {
            id: id.to_owned(),
            until,
        });
        self.send(Command::Mute {
            chat: id.to_owned(),
            until,
        });
    }

    /// [`State::mark_read`], also from a window in the background when `anyway`: answering
    /// from a notification reads the chat.
    fn read(&mut self, id: &str, anyway: bool) {
        let Some(chat) = self.chats.get_mut(id) else {
            return;
        };
        if chat.unread == 0 || !(self.focused || anyway) {
            return;
        }
        let unread: Vec<(String, Option<String>)> = chat
            .messages
            .iter()
            .rev()
            .filter(|m| !m.from_me)
            .take(chat.unread as usize)
            .map(|m| (m.id.clone(), m.sender.clone()))
            .collect();
        chat.unread = 0;
        self.send(Command::MarkRead {
            chat: id.to_owned(),
            messages: unread,
        });
        rune_notify::remove(&[id]);
        self.sync_badge();
    }

    /// Sends a text message to a chat, open or not.
    fn say(&mut self, chat: &str, text: String, quote: Option<Quote>) {
        let ts = self
            .clock
            .now
            .max(self.chats.get(chat).map_or(0, Chat::last_ts));
        let message = Message {
            id: self.local_id(),
            from_me: true,
            kind: Kind::Text,
            text,
            ts,
            status: Status::Pending,
            quote,
            ..Message::default()
        };
        let message = self.timed(chat, message);
        self.apply(Update::Message {
            chat: chat.to_owned(),
            message: message.clone(),
        });
        self.send(Command::Send {
            chat: chat.to_owned(),
            message,
            again: false,
        });
    }

    pub(crate) fn local_id(&mut self) -> String {
        self.next_local += 1;
        format!("local-{}-{}", self.clock.now, self.next_local)
    }

    /// What a new message answers, taken from the reply in progress.
    pub(crate) fn take_quote(&mut self, chat: &str) -> Option<Quote> {
        let id = self.replying.take()?;
        let m = self.chats.get(chat)?.message(&id)?;
        let name = m.media.as_ref().and_then(|x| x.name.clone());
        Some(Quote {
            id,
            from_me: m.from_me,
            sender: m.sender.clone(),
            kind: m.kind,
            text: if m.text.is_empty() || m.is_view_once() {
                name.unwrap_or_default()
            } else {
                m.text.clone()
            },
        })
    }

    /// Sends the draft and the staged files to the open chat. With nothing to send, nothing
    /// happens. The text goes with the first file as its caption.
    pub fn send_draft(&mut self) {
        if self.editing.is_some() {
            self.save_edit();
            return;
        }
        let (text, mentions) = self.draft_to_send();
        if text.is_empty() && self.staged.is_empty() {
            return;
        }
        let Some(chat) = self.selected.clone() else {
            return;
        };
        let staged = std::mem::take(&mut self.staged);
        // The app clock moves in steps; a message sent now never lands above one already here.
        let ts = self
            .clock
            .now
            .max(self.chats.get(&chat).map_or(0, Chat::last_ts));
        let mut quote = self.take_quote(&chat);
        let preview = self.take_draft_preview(&text);
        let mut caption = Some(text);
        let mut outgoing = Vec::new();
        for file in staged {
            // Photos, videos and documents carry a caption; sound doesn't, and a view-once
            // file leaves it to the next one.
            let text = if file.kind == Kind::Audio || file.view_once {
                String::new()
            } else {
                caption.take().unwrap_or_default()
            };
            outgoing.push(Message {
                id: self.local_id(),
                from_me: true,
                kind: file.kind,
                text,
                ts,
                status: Status::Pending,
                media: Some(Media {
                    size: file.size,
                    w: file.w,
                    h: file.h,
                    name: (file.kind == Kind::Document).then(|| file.name.clone()),
                    file: Some(file.path.to_string_lossy().into_owned()),
                    ..Media::default()
                }),
                quote: quote.take(),
                ephemeral: Ephemeral {
                    once: file.view_once.then_some(crate::ephemeral::Once::Waiting),
                    ..Ephemeral::default()
                },
                ..Message::default()
            });
        }
        if let Some(text) = caption.filter(|t| !t.is_empty()) {
            outgoing.push(Message {
                id: self.local_id(),
                from_me: true,
                kind: Kind::Text,
                text,
                ts,
                status: Status::Pending,
                quote: quote.take(),
                detail: preview,
                ..Message::default()
            });
        }
        // The mentions go with whichever message carries the text.
        if let Some(m) = outgoing.iter_mut().find(|m| !m.text.is_empty()) {
            m.mentions = mentions;
        }
        self.draft.clear();
        for message in outgoing {
            let message = self.timed(&chat, message);
            self.apply(Update::Message {
                chat: chat.clone(),
                message: message.clone(),
            });
            self.send(Command::Send {
                chat: chat.clone(),
                message,
                again: false,
            });
        }
    }

    /// Sends a message that failed once more.
    pub fn retry(&mut self, id: &str) {
        let Some(chat) = self.selected.clone() else {
            return;
        };
        let Some(message) = self.chats.get(&chat).and_then(|c| c.message(id)).cloned() else {
            return;
        };
        if message.status != Status::Failed || !message.from_me {
            return;
        }
        if let Some(m) = self.chat(&chat).find(id) {
            m.status = Status::Pending;
        }
        self.send(Command::Send {
            chat,
            message: Message {
                status: Status::Pending,
                ..message
            },
            again: true,
        });
    }

    /// Reacts to a message in the open chat; the same emoji again takes it back.
    pub fn react(&mut self, id: &str, emoji: &str) {
        let Some(chat) = self.selected.clone() else {
            return;
        };
        let Some(m) = self.chats.get(&chat).and_then(|c| c.message(id)) else {
            return;
        };
        let emoji = if m.my_reaction() == Some(emoji) {
            ""
        } else {
            emoji
        };
        let (from_me, sender) = (m.from_me, m.sender.clone());
        self.apply(Update::Reaction {
            chat: chat.clone(),
            id: id.to_owned(),
            who: ME.to_owned(),
            emoji: emoji.to_owned(),
        });
        self.send(Command::React {
            chat,
            id: id.to_owned(),
            from_me,
            sender,
            emoji: emoji.to_owned(),
        });
    }

    /// Starts answering a message in the open chat.
    pub fn reply_to(&mut self, id: &str) {
        self.cancel_edit();
        self.replying = Some(id.to_owned());
        self.draft.focused = true;
    }

    /// Whether WhatsApp still lets this account change a message's text.
    pub fn can_edit(&self, m: &Message) -> bool {
        m.from_me
            && m.kind == Kind::Text
            && !matches!(m.status, Status::Pending | Status::Failed)
            && self.clock.now - m.ts < EDIT_WINDOW
    }

    /// Whether WhatsApp still lets this account delete a message for everyone.
    pub fn can_unsend(&self, m: &Message) -> bool {
        m.from_me
            && !matches!(m.kind, Kind::Deleted | Kind::Info)
            && !matches!(m.status, Status::Pending | Status::Failed)
            && self.clock.now - m.ts < UNSEND_WINDOW
    }

    /// Whether a message can be passed on to another chat: text, or a file that is here.
    pub fn can_forward(&self, m: &Message) -> bool {
        if matches!(m.status, Status::Pending | Status::Failed) || m.is_view_once() {
            return false;
        }
        match (m.kind, m.detail.as_deref()) {
            (Kind::Text, _) => !m.text.trim().is_empty(),
            (Kind::Photo | Kind::Video | Kind::Voice | Kind::Audio | Kind::Document, _) => m
                .media
                .as_ref()
                .and_then(|x| self.file_of(x))
                .is_some_and(|path| path.is_file()),
            // A sticker goes out again under the keys it came with: nothing is uploaded.
            (Kind::Sticker, _) => m
                .media
                .as_ref()
                .is_some_and(|x| !x.path.is_empty() && !x.key.is_empty()),
            (Kind::Location, Some(Detail::Location { .. })) => true,
            (Kind::Contact, Some(Detail::Contacts { cards })) => !cards.is_empty(),
            (Kind::Poll, Some(Detail::Poll { options, .. })) => {
                options.len() >= 2 && !m.text.trim().is_empty()
            }
            _ => false,
        }
    }

    /// The chats a message can be forwarded to from the open one, latest first.
    pub fn forward_targets(&self, limit: usize) -> Vec<(ChatId, String)> {
        self.order
            .iter()
            .filter(|id| Some(*id) != self.selected.as_ref())
            .filter_map(|id| Some((id.clone(), self.chat_name(self.chats.get(id)?))))
            .take(limit)
            .collect()
    }

    /// Sends a copy of a message in the open chat to another chat, marked as forwarded. The
    /// open chat stays open.
    pub fn forward(&mut self, id: &str, to: &str) {
        let Some(m) = self.current().and_then(|c| c.message(id)) else {
            return;
        };
        if !self.can_forward(m) || !self.chats.contains_key(to) {
            return;
        }
        let media = match (m.kind, &m.media) {
            (Kind::Text | Kind::Location | Kind::Contact | Kind::Poll, _) => None,
            (Kind::Sticker, media) => media.clone(),
            (_, Some(media)) => Some(Media {
                size: media.size,
                w: media.w,
                h: media.h,
                secs: media.secs,
                mime: media.mime.clone(),
                name: media.name.clone(),
                file: self
                    .file_of(media)
                    .map(|path| path.to_string_lossy().into_owned()),
                gif: media.gif,
                thumb: media.thumb.clone().filter(|_| media.gif),
                ..Media::default()
            }),
            (_, None) => return,
        };
        // Passed on, a mention is the name it read as: WhatsApp drops the mentions. A poll goes
        // without its votes.
        let (kind, text, detail) = (
            m.kind,
            self.named(m).0,
            m.detail.as_deref().map(Detail::copied),
        );
        let ts = self
            .clock
            .now
            .max(self.chats.get(to).map_or(0, Chat::last_ts));
        let message = Message {
            id: self.local_id(),
            from_me: true,
            kind,
            text,
            ts,
            status: Status::Pending,
            media,
            detail,
            // A poll goes out as a new poll of this account's, as WhatsApp does it.
            forwarded: kind != Kind::Poll,
            ..Message::default()
        };
        let message = self.timed(to, message);
        self.apply(Update::Message {
            chat: to.to_owned(),
            message: message.clone(),
        });
        self.send(Command::Send {
            chat: to.to_owned(),
            message,
            again: false,
        });
    }

    /// Puts a sent message's text in the draft to change it; the draft in progress waits.
    pub fn start_edit(&mut self, id: &str) {
        let Some(m) = self.current().and_then(|c| c.message(id)) else {
            return;
        };
        if !self.can_edit(m) {
            return;
        }
        let draft = self.draft_of(m);
        self.cancel_edit();
        self.replying = None;
        let saved = self.draft.text.clone();
        self.draft = draft;
        self.draft.focused = true;
        self.editing = Some(Editing {
            id: id.to_owned(),
            saved,
        });
    }

    /// Stops editing and brings back the draft that was set aside.
    pub fn cancel_edit(&mut self) {
        if let Some(editing) = self.editing.take() {
            self.draft = TextEdit::new(editing.saved);
            self.draft.focused = true;
        }
    }

    /// Sends the changed text. Empty or unchanged text changes nothing.
    fn save_edit(&mut self) {
        let Some(editing) = self.editing.as_ref() else {
            return;
        };
        let (text, mentions) = self.draft_to_send();
        let id = editing.id.clone();
        let chat = self.selected.clone();
        let changed = chat
            .as_ref()
            .and_then(|c| self.chats.get(c))
            .and_then(|c| c.message(&id))
            .is_some_and(|m| self.can_edit(m) && !text.is_empty() && m.text != text);
        self.cancel_edit();
        let (true, Some(chat)) = (changed, chat) else {
            return;
        };
        self.apply(Update::Edited {
            chat: chat.clone(),
            id: id.clone(),
            text: text.clone(),
            from_me: Some(true),
            sender: None,
        });
        self.send(Command::Edit {
            chat,
            id,
            text,
            mentions,
        });
    }

    /// Deletes a message this account sent, for everyone in the open chat.
    pub fn unsend(&mut self, id: &str) {
        let Some(chat) = self.selected.clone() else {
            return;
        };
        if !self
            .chats
            .get(&chat)
            .and_then(|c| c.message(id))
            .is_some_and(|m| self.can_unsend(m))
        {
            return;
        }
        if self.editing.as_ref().is_some_and(|e| e.id == id) {
            self.cancel_edit();
        }
        if self.replying.as_deref() == Some(id) {
            self.replying = None;
        }
        self.apply(Update::Deleted {
            chat: chat.clone(),
            id: id.to_owned(),
            from_me: Some(true),
            sender: None,
        });
        self.send(Command::Revoke {
            chat,
            id: id.to_owned(),
        });
    }

    /// Adds files to send with the next message.
    pub fn stage(&mut self, paths: &[PathBuf]) {
        for path in paths {
            let Ok(meta) = std::fs::metadata(path) else {
                continue;
            };
            if !meta.is_file() || self.staged.iter().any(|s| s.path == *path) {
                continue;
            }
            self.staged.push(Staged {
                name: path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                size: meta.len(),
                kind: kind_of_file(path),
                path: path.clone(),
                w: 0,
                h: 0,
                temporary: false,
                view_once: false,
            });
        }
        self.draft.focused = true;
    }

    /// Writes a pasted image to disk and stages it to send with the next message.
    pub fn stage_image(&mut self, image: &rune::ClipboardImage) -> bool {
        let png = image.png();
        if self.staged.iter().any(|f| {
            f.temporary
                && f.size == png.len() as u64
                && std::fs::read(&f.path).ok().as_deref() == Some(png)
        }) {
            self.draft.focused = true;
            return true;
        }
        let dir = if self.media_dir.as_os_str().is_empty() {
            std::env::temp_dir().join("whatsapp-rune")
        } else {
            self.media_dir.clone()
        };
        if std::fs::create_dir_all(&dir).is_err() {
            return false;
        }
        self.next_local += 1;
        let file = format!(
            "{PASTED_PREFIX}{}-{}-{}.png",
            std::process::id(),
            self.clock.now,
            self.next_local
        );
        let path = dir.join(file);
        if std::fs::write(&path, image.png()).is_err() {
            return false;
        }
        let (w, h) = image.size();
        let name = self.next_pasted_name();
        self.staged.push(Staged {
            path,
            name,
            size: image.png().len() as u64,
            kind: Kind::Photo,
            w,
            h,
            temporary: true,
            view_once: false,
        });
        self.draft.focused = true;
        true
    }

    fn next_pasted_name(&self) -> String {
        let mut n = 1usize;
        loop {
            let name = if n == 1 {
                "Image.png".to_owned()
            } else {
                format!("Image {n}.png")
            };
            if !self.staged.iter().any(|f| f.name == name) {
                return name;
            }
            n += 1;
        }
    }

    /// Handles pasted files or an image for the open chat. Returns `true` when the clipboard
    /// carried files or an image, so a focused field doesn't also insert accompanying text
    /// (such as Finder file names).
    pub fn paste(&mut self, content: &rune::ClipboardContent) -> bool {
        if !matches!(self.link, Link::Linked) || self.selected.is_none() {
            return false;
        }
        if !content.files().is_empty() {
            self.stage(content.files());
            return true;
        }
        if let Some(image) = content.image() {
            return self.stage_image(image);
        }
        false
    }

    /// Removes one staged file, deleting its temporary copy if it came from the clipboard.
    pub fn unstage(&mut self, path: &std::path::Path) {
        self.staged.retain(|f| {
            let keep = f.path != path;
            if !keep && f.temporary {
                let _ = std::fs::remove_file(&f.path);
            }
            keep
        });
    }

    /// Drops every staged file, deleting any temporary copies written from the clipboard.
    pub fn clear_staged(&mut self) {
        for file in self.staged.drain(..) {
            if file.temporary {
                let _ = std::fs::remove_file(&file.path);
            }
        }
    }

    /// The draft changed: the other side sees "typing", and a link in it gets its preview.
    pub fn typed(&mut self) {
        if let Some(chat) = self.selected.clone()
            && !self.draft.text.is_empty()
            && self.settings.typing
        {
            self.send(Command::Typing { chat });
        }
        self.draft_links();
    }

    /// Where a message's file is on this computer, if it is.
    pub fn file_of(&self, media: &Media) -> Option<PathBuf> {
        let file = media.file.as_ref()?;
        let path = PathBuf::from(file);
        Some(if path.is_absolute() {
            path
        } else {
            self.media_dir.join(path)
        })
    }

    pub(crate) fn message_in(&self, chat: &str, id: &str) -> Option<&Message> {
        self.chats.get(chat)?.message(id)
    }

    /// Asks for a message's file, unless it is here, on its way or gone.
    pub fn fetch(&mut self, chat: &str, id: &str) {
        let Some(m) = self.message_in(chat, id) else {
            return;
        };
        let kind = m.kind;
        let Some(media) = m
            .media
            .clone()
            .filter(|x| x.file.is_none() && !x.path.is_empty())
        else {
            return;
        };
        if !self.online || self.gone.contains(id) || !self.fetching.insert(id.to_owned()) {
            return;
        }
        self.bump(chat);
        self.send(Command::Fetch {
            chat: chat.to_owned(),
            id: id.to_owned(),
            kind,
            media,
        });
    }

    /// The connection is up: what couldn't be fetched gets another try.
    pub fn came_online(&mut self) {
        self.online = true;
        self.gone.clear();
        let Some(chat) = self.current() else { return };
        let id = chat.id.clone();
        let recent: Vec<String> = chat
            .messages
            .iter()
            .rev()
            .take(40)
            .filter(|m| m.media.is_some())
            .map(|m| m.id.clone())
            .collect();
        for message in recent {
            self.shown(&id, &message);
        }
    }

    /// The hidden addresses the chats still go by.
    pub fn hidden_ids(&self) -> HashSet<String> {
        let mut hidden = HashSet::new();
        for chat in self.chats.values() {
            let senders = chat.messages.iter().flat_map(|m| {
                let quoted = m.quote.as_ref().and_then(|q| q.sender.as_ref());
                let reacted = m.reactions.iter().map(|(who, _)| who);
                m.sender
                    .iter()
                    .chain(quoted)
                    .chain(reacted)
                    .chain(&m.mentions)
            });
            for id in std::iter::once(&chat.id).chain(senders) {
                if is_hidden(id) && !hidden.contains(id) {
                    hidden.insert(id.clone());
                }
            }
        }
        hidden
    }

    /// A fetch failed: WhatsApp no longer has the file, or the connection is down.
    pub fn fetch_failed(&mut self, chat: &str, id: &str) {
        self.fetching.remove(id);
        self.gone.insert(id.to_owned());
        if self.opening.as_deref() == Some(id) {
            self.opening = None;
        }
        self.bump(chat);
    }

    /// A message with a picture, sound or file came on screen: its picture is decoded, and
    /// what plays or shows without asking is fetched.
    pub fn shown(&mut self, chat: &str, id: &str) {
        self.refresh_picture(chat, id);
        let auto = self.settings.auto_download
            && self.message_in(chat, id).is_some_and(|m| {
                (matches!(m.kind, Kind::Photo | Kind::Sticker | Kind::Voice) || m.is_gif())
                    && !m.is_view_once()
            });
        if auto {
            self.fetch(chat, id);
        }
        self.start_gif(chat, id);
    }

    pub(crate) fn refresh_picture(&mut self, chat: &str, id: &str) {
        let Some(m) = self.chats.get(chat).and_then(|c| c.message(id)) else {
            return;
        };
        let Some(media) = &m.media else { return };
        if !m.kind.pictured() {
            return;
        }
        let full = matches!(m.kind, Kind::Photo | Kind::Sticker)
            .then(|| self.file_of(media))
            .flatten();
        self.pictures.media(id, media.thumb.as_deref(), full);
        self.bump(chat);
    }

    /// Pressing a message's file: fetch it if it isn't here, then open it or play it.
    pub fn open_media(&mut self, id: &str, tx: &mut Tx) {
        let Some(chat) = self.selected.clone() else {
            return;
        };
        // A view-once message opens once, in the viewer, never in another app.
        if self
            .message_in(&chat, id)
            .is_some_and(Message::is_view_once)
        {
            return self.open_once(id);
        }
        let Some(m) = self.message_in(&chat, id) else {
            return;
        };
        let (kind, gif, path) = (
            m.kind,
            m.is_gif(),
            m.media.as_ref().and_then(|x| self.file_of(x)),
        );
        match path {
            // A GIF plays where it is; pressing it pauses it or plays it on.
            Some(_) if gif => self.toggle_gif(&chat, id),
            None => {
                self.gone.remove(id);
                self.opening = Some(id.to_owned());
                self.fetch(&chat, id);
            }
            Some(path) if matches!(kind, Kind::Voice | Kind::Audio) => {
                self.toggle_sound(id, path, tx)
            }
            Some(path) if crate::files::runs_code(&path) => {
                let _ = tx.reveal_path(path);
            }
            Some(path) => {
                let _ = tx.open_path(path);
            }
        }
    }

    /// A file arrived; if it was asked for by pressing it, it opens or plays.
    pub fn arrived(&mut self, id: &str, tx: &mut Tx) {
        if let Some(chat) = self.selected.clone() {
            self.start_gif(&chat, id);
        }
        if self.opening.as_deref() == Some(id) {
            self.opening = None;
            self.open_media(id, tx);
        }
    }

    fn toggle_sound(&mut self, id: &str, path: PathBuf, tx: &mut Tx) {
        match &self.playing {
            Some((playing, player)) if playing == id => {
                if player.is_playing() {
                    player.pause();
                } else {
                    player.play();
                }
            }
            _ => {
                if let Some((_, old)) = self.playing.take() {
                    old.pause();
                }
                let player = rune::Player::audio(path);
                if let Some(wake) = self.wake.get() {
                    player.set_waker(wake.clone());
                }
                player.play();
                self.playing = Some((id.to_owned(), player));
            }
        }
        tx.wake_after(std::time::Duration::from_millis(100));
        self.bump_selected();
    }

    pub(crate) fn bump(&mut self, chat: &str) {
        if let Some(chat) = self.chats.get_mut(chat) {
            chat.revision += 1;
        }
    }

    fn bump_selected(&mut self) {
        if let Some(chat) = self.selected.clone() {
            self.bump(&chat);
        }
    }

    /// Keeps a playing sound's progress moving. True while something changed on screen.
    pub fn tick_sound(&mut self, tx: &mut Tx) -> bool {
        let Some((_, player)) = &self.playing else {
            return false;
        };
        match player.state() {
            rune::PlayerState::Ended | rune::PlayerState::Failed(_) => {
                self.playing = None;
                self.bump_selected();
                true
            }
            rune::PlayerState::Playing | rune::PlayerState::Loading => {
                tx.wake_after(std::time::Duration::from_millis(100));
                self.bump_selected();
                true
            }
            _ => false,
        }
    }

    /// Asks the phone for messages older than the open chat's first.
    pub fn load_earlier(&mut self) {
        let Some(chat) = self.current() else { return };
        let Some(first) = chat.messages.first() else {
            return;
        };
        let command = Command::Earlier {
            chat: chat.id.clone(),
            id: first.id.clone(),
            from_me: first.from_me,
            ts: first.ts,
        };
        let asked = chat.id.clone();
        self.earlier = Some(asked);
        self.send(command);
    }

    /// The phone didn't answer, or had nothing older.
    pub fn earlier_done(&mut self, chat: &str, complete: bool) {
        if self.earlier.as_deref() == Some(chat) {
            self.earlier = None;
        }
        if let Some(c) = self.chats.get_mut(chat).filter(|_| complete) {
            c.complete = true;
        }
    }

    /// The fewest updates that rebuild the chats: what the log is compacted to at launch.
    pub fn snapshot(&self) -> Vec<Update> {
        let mut out = Vec::new();
        if let Some((id, name)) = &self.me {
            out.push(Update::Me {
                id: id.clone(),
                name: name.clone(),
            });
        }
        out.extend(self.aliases.iter().map(|(from, to)| Update::Alias {
            from: from.clone(),
            to: to.clone(),
        }));
        out.extend(self.names.iter().map(|(id, name)| Update::Name {
            id: id.clone(),
            name: name.clone(),
            weak: false,
        }));
        out.extend(self.avatars.iter().map(|(id, a)| Update::Avatar {
            id: id.clone(),
            file: a.file.clone(),
            pic: a.pic.clone(),
            at: a.at,
        }));
        out.extend(self.favorites.iter().rev().map(|f| Update::Favorite {
            kind: f.kind,
            media: f.media.clone(),
            at: f.at,
        }));
        out.extend(self.custom.iter().map(|(id, c)| Update::Custom {
            id: id.clone(),
            nickname: c.nickname.clone(),
            hue: c.hue,
        }));
        out.extend(self.group_snapshot());
        if self.unarchiving {
            out.push(Update::Unarchiving { on: true });
        }
        out.extend(self.story_snapshot());
        for chat in self.chats.values() {
            out.push(Update::History {
                chat: chat.id.clone(),
                messages: chat.messages.clone(),
                earlier: false,
            });
            out.push(Update::Chat {
                id: chat.id.clone(),
                name: chat.name.clone(),
                unread: Some(chat.unread),
            });
            if chat.muted != 0 {
                out.push(Update::Mute {
                    id: chat.id.clone(),
                    until: chat.muted,
                });
            }
            if chat.pinned != 0 {
                out.push(Update::Pin {
                    id: chat.id.clone(),
                    at: chat.pinned,
                });
            }
            if chat.archived {
                out.push(Update::Archive {
                    id: chat.id.clone(),
                    archived: true,
                });
            }
            if chat.timer != 0 {
                out.push(Update::Timer {
                    chat: chat.id.clone(),
                    secs: chat.timer,
                    change: None,
                });
            }
        }
        out
    }

    /// Someone started typing in a chat, or (`None`) stopped. The stamp names this notice, so
    /// [`State::typing_expired`] can drop it if "stopped" never comes.
    pub fn set_typing(&mut self, chat: &str, who: Option<String>, stamp: u64) {
        self.set_activity(chat, who, false, stamp);
    }

    /// Someone started typing in a chat or (`voice`) recording a voice message there, or
    /// (`None`) stopped, as for [`State::set_typing`].
    pub fn set_activity(&mut self, chat: &str, who: Option<String>, voice: bool, stamp: u64) {
        let chat = self.canon(chat.to_owned());
        let who = who.map(|w| self.canon(w));
        if let Some(c) = self.chats.get_mut(&chat) {
            c.voice = voice && who.is_some();
            c.typing = who.map(|who| (who, stamp));
        }
    }

    pub fn typing_expired(&mut self, chat: &str, stamp: u64) -> bool {
        let chat = self.canon(chat.to_owned());
        match self.chats.get_mut(&chat) {
            Some(c) if c.typing.as_ref().is_some_and(|(_, s)| *s == stamp) => {
                c.typing = None;
                true
            }
            _ => false,
        }
    }

    /// The window became active or inactive: what is on screen is read, and the account shows
    /// as online only while the window is in front.
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
        self.send(Command::Presence {
            available: focused && self.settings.online,
        });
        if let Some(open) = self.selected.clone().filter(|_| focused) {
            self.mark_read(&open);
        }
    }

    /// Changes a setting: what it governs follows at once, and it is written to disk.
    pub fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        change(&mut self.settings);
        if self.settings == before {
            return;
        }
        if self.settings.online != before.online {
            self.send(Command::Presence {
                available: self.focused && self.settings.online,
            });
        }
        if self.settings.badge != before.badge {
            // Forget what the icon shows, so it is set again whichever way this went.
            self.badge = u32::MAX;
            self.sync_badge();
        }
        if let Some(store) = &self.store {
            store.save_settings(&self.settings);
        }
    }

    /// What a relaunch finds: nothing is still on its way out.
    pub fn restore(&mut self, updates: Vec<Update>) {
        self.apply_all(updates);
        self.settle_ephemeral();
        self.settle_posts();
        for message in self.chats.values_mut().flat_map(|c| c.messages.iter_mut()) {
            if message.status == Status::Pending {
                message.status = Status::Failed;
            }
        }
    }

    /// The way to wake the window from another thread, once it exists.
    pub(crate) fn waker(&self) -> Option<rune::Waker> {
        self.wake.get().cloned()
    }

    /// Gives the pictures and sounds the way to wake the window.
    pub fn wake_with(&mut self, waker: rune::Waker) {
        let _ = self.wake.set(waker);
    }

    pub fn unread_total(&self) -> u32 {
        self.chats.values().map(|c| c.unread).sum()
    }

    /// Forgets the account after a logout.
    pub fn reset(&mut self) {
        // The logged-out account's notifications go too, posted or still waiting.
        let posted: Vec<&str> = self.chats.keys().map(String::as_str).collect();
        if !posted.is_empty() {
            rune_notify::remove(&posted);
        }
        self.notes.clear();
        self.chats.clear();
        self.order.clear();
        self.names.clear();
        self.aliases.clear();
        self.avatars.clear();
        self.custom.clear();
        self.groups.clear();
        self.group_desk = crate::groups::Desk::default();
        self.call = None;
        self.recording = None;
        self.favorites.clear();
        self.fetching_favorites.clear();
        self.picker = None;
        self.polls = Default::default();
        self.gifs.clear();
        self.profile.set_open(false);
        self.profile_of = None;
        self.nickname = TextEdit::new("");
        self.settings_open = false;
        self.close_status();
        self.stories = crate::status::Stories::default();
        self.pictures.clear();
        self.fetching.clear();
        self.gone.clear();
        self.opening = None;
        self.playing = None;
        self.earlier = None;
        self.close_view_once();
        self.ephemeral = Default::default();
        self.receipts.clear();
        self.me = None;
        self.selected = None;
        self.draft = TextEdit::new("");
        self.replying = None;
        self.editing = None;
        self.clear_staged();
        self.search = TextEdit::new("");
        self.searching = false;
        self.archive_open = false;
        self.unarchiving = false;
        self.finding = None;
        self.menu = None;
        self.online = false;
        self.link = Link::Starting;
        self.sync_badge();
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.clear_staged();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::{ASTRID, linked};

    /// Sends "Hej" in Astrid's chat and returns its local id.
    fn send_hej(state: &mut State) -> String {
        state.select(ASTRID);
        state.draft = TextEdit::new("Hej");
        state.send_draft();
        state.chats[ASTRID].last().expect("a message").id.clone()
    }

    fn sent(state: &mut State, local: &str, id: &str) {
        let ts = state.clock.now;
        state.apply(Update::Sent {
            chat: ASTRID.into(),
            local: local.into(),
            id: id.into(),
            ts,
        });
    }

    fn status(state: &mut State, id: &str, status: Status) {
        state.apply(Update::Status {
            chat: ASTRID.into(),
            ids: vec![id.into()],
            status,
        });
    }

    #[test]
    fn a_receipt_before_the_server_id_is_kept_until_it_comes() {
        let mut state = linked();
        let local = send_hej(&mut state);
        status(&mut state, "3EB0EARLY", Status::Read);
        status(&mut state, "3EB0EARLY", Status::Delivered);
        sent(&mut state, &local, "3EB0EARLY");
        let m = state.chats[ASTRID].message("3EB0EARLY").expect("renamed");
        assert_eq!(m.status, Status::Read, "the furthest receipt wins");
        assert!(state.receipts.is_empty());
    }

    #[test]
    fn kept_receipts_are_bounded() {
        let mut state = linked();
        for n in 0..RECEIPTS_KEPT + 10 {
            status(&mut state, &format!("unknown-{n}"), Status::Delivered);
        }
        assert_eq!(state.receipts.len(), RECEIPTS_KEPT);
    }

    #[test]
    fn other_history_while_earlier_messages_are_asked_for_leaves_the_request() {
        let mut state = linked();
        state.select(ASTRID);
        state.load_earlier();
        let first = state.chats[ASTRID].messages[0].clone();
        let last = state.chats[ASTRID].last().expect("a message").clone();
        // Sync traffic that brings nothing new is not the answer, not even when it holds only
        // messages older than the first one shown.
        for message in [last, first.clone()] {
            state.apply(Update::History {
                chat: ASTRID.into(),
                messages: vec![message],
                earlier: false,
            });
            assert_eq!(state.earlier.as_deref(), Some(ASTRID));
            assert!(!state.chats[ASTRID].complete);
        }
        // The phone's answer that brings nothing new was the last one.
        state.apply(Update::History {
            chat: ASTRID.into(),
            messages: vec![first],
            earlier: true,
        });
        assert!(state.earlier.is_none());
        assert!(state.chats[ASTRID].complete);
        // History logged before the flag existed still loads, as history that came on its own.
        let old: Update =
            serde_json::from_str(r#"{"History":{"chat":"x","messages":[]}}"#).expect("loads");
        assert!(matches!(old, Update::History { earlier: false, .. }));
    }

    #[test]
    fn what_is_kept_by_a_local_id_follows_the_server_id() {
        let mut state = linked();
        let local = send_hej(&mut state);
        state.fetching.insert(local.clone());
        state.gone.insert(local.clone());
        state.opening = Some(local.clone());
        state.editing = Some(Editing {
            id: local.clone(),
            saved: String::new(),
        });
        sent(&mut state, &local, "3EB0RENAMED");
        assert!(state.fetching.contains("3EB0RENAMED") && !state.fetching.contains(&local));
        assert!(state.gone.contains("3EB0RENAMED") && !state.gone.contains(&local));
        assert_eq!(state.opening.as_deref(), Some("3EB0RENAMED"));
        assert_eq!(
            state.editing.as_ref().map(|e| e.id.as_str()),
            Some("3EB0RENAMED")
        );
    }

    #[test]
    fn an_alias_to_an_aliased_address_goes_to_where_that_points() {
        let mut state = linked();
        state.apply(Update::Alias {
            from: "b@lid".into(),
            to: "c@s.whatsapp.net".into(),
        });
        state.apply(Update::Alias {
            from: "a@lid".into(),
            to: "b@lid".into(),
        });
        assert_eq!(state.aliases["a@lid"], "c@s.whatsapp.net");
        // An alias back to where an address already leads changes nothing.
        state.apply(Update::Alias {
            from: "c@s.whatsapp.net".into(),
            to: "b@lid".into(),
        });
        assert!(!state.aliases.contains_key("c@s.whatsapp.net"));
        assert_eq!(state.aliases["b@lid"], "c@s.whatsapp.net");
    }

    #[test]
    fn a_changed_security_code_is_a_quiet_line_before_the_message() {
        let mut state = linked();
        let id = send_hej(&mut state);
        state.set_focused(false);
        let unread = state.chats[ASTRID].unread;
        let notes = state.notes.len();
        let hej = state.chats[ASTRID].message(&id).expect("sent").clone();
        let info = Message::security_code_changed(&hej);
        for _ in 0..2 {
            state.apply(Update::Message {
                chat: ASTRID.into(),
                message: info.clone(),
            });
        }
        let chat = &state.chats[ASTRID];
        assert_eq!(chat.unread, unread, "not unread");
        assert_eq!(state.notes.len(), notes, "no notification");
        assert_eq!(chat.messages.iter().filter(|m| m.is_info()).count(), 1);
        let at = |id: &str| chat.messages.iter().position(|m| m.id == id);
        assert_eq!(
            at(&info.id).map(|i| i + 1),
            at(&id),
            "just before the message"
        );
        assert_eq!(chat.last_said().map(|m| m.id.as_str()), Some(id.as_str()));
        assert_eq!(
            state.info_words(chat, &info),
            "Your security code with Astrid Holm changed"
        );
        assert!(!state.can_edit(&info) && !state.can_unsend(&info) && !state.can_forward(&info));

        // It is logged like any message and reads back the same.
        let line = serde_json::to_string(&Update::Message {
            chat: ASTRID.into(),
            message: info.clone(),
        })
        .expect("it serializes");
        let back: Update = serde_json::from_str(&line).expect("it reads back");
        assert!(matches!(back, Update::Message { message, .. } if message == info));

        // A message logged before info lines existed still loads.
        let old: Update = serde_json::from_str(
            r#"{"Message":{"chat":"4512@s.whatsapp.net","message":{"id":"o1","from_me":false,"kind":"Text","text":"Hej","ts":5,"status":"Delivered"}}}"#,
        )
        .expect("an old message");
        assert!(matches!(old, Update::Message { message, .. } if !message.is_info()));
    }

    #[test]
    fn a_logout_forgets_waiting_notifications() {
        let mut state = linked();
        state.notes.push(Note {
            chat: ASTRID.into(),
            title: "Astrid".into(),
            body: "Hej".into(),
        });
        state.reset();
        assert!(state.notes.is_empty());
        assert_eq!(state.badge_total(), 0);
    }
}
