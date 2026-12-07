//! Status updates: what people posted in the last day, the page that lists them, and the viewer
//! that shows one person's updates in turn.
//!
//! Updates come from WhatsApp's status feed (see `backend::status`) as [`Change`]s inside
//! [`Update::Story`], which are logged and replayed like every other update, so a relaunch keeps
//! what was seen. Nothing older than a day is kept: an update past that is dropped as it is
//! folded in, at launch, and as the clock moves.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use rune::image::Image;
use rune::{Color, ImageCache, Key, KeyEvent, Pixels, Tx};
use serde::{Deserialize, Serialize};

use crate::backend::Command;
use crate::model::{Kind, Media, State, Update};
use crate::pictures::from_base64;

/// How long an update stays, in seconds.
pub const DAY: i64 = 24 * 60 * 60;
/// How long a photo or a text update shows before the next one, in seconds.
pub const STILL: f64 = 5.0;
/// The longest side a photo in the viewer is decoded to, in points, and the scale it is
/// decoded for.
const SHOT: f32 = 720.0;
const SCALE: f32 = 2.0;
/// The prefix of a status update's file in the media folder.
pub const FILE_PREFIX: &str = "status-";

/// The face a text update was written in. Every one is drawn in the app's own sans: a bold or
/// typewriter face a little heavier, a script one leaning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Font {
    #[default]
    Plain,
    Bold,
    Script,
    Serif,
    Typewriter,
}

impl Font {
    fn is_plain(&self) -> bool {
        *self == Font::Plain
    }
}

/// One status update: a text on its own colour, or a photo or video with a caption.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Story {
    pub id: String,
    /// Unix seconds.
    pub ts: i64,
    /// [`Kind::Text`], [`Kind::Photo`] or [`Kind::Video`].
    pub kind: Kind,
    /// The text, or a photo's or video's caption.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// A text update's background and ink, 0xAARRGGBB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ink: Option<u32>,
    #[serde(default, skip_serializing_if = "Font::is_plain")]
    pub font: Font,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Media>,
    /// Viewed, here or on another device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seen: bool,
}

impl Story {
    /// A text update's background, or none for a photo or video, or a text that came without
    /// one.
    pub fn background(&self) -> Option<Color> {
        self.background.map(opaque)
    }

    /// A text update's ink: its own, or white or near-black, whichever reads on its background.
    pub fn ink(&self) -> Option<Color> {
        let background = self.background()?;
        Some(self.ink.map(opaque).unwrap_or_else(|| {
            if background.luminance() > 0.4 {
                Color::BLACK.alpha(0.88)
            } else {
                Color::WHITE
            }
        }))
    }

    /// What it is, in a few words, for assistive technology.
    pub fn words(&self) -> String {
        let text = self.text.split_whitespace().collect::<Vec<_>>().join(" ");
        match (self.kind, text.is_empty()) {
            (Kind::Text, _) => text,
            (kind, true) => kind.label().to_owned(),
            (kind, false) => format!("{}: {text}", kind.label()),
        }
    }
}

/// What the window asks of the connection about status updates, inside [`Command::Story`].
// One crosses to the connection once per update viewed, so the big variant costs nothing worth
// boxing.
#[allow(clippy::large_enum_variant)]
pub enum Ask {
    /// Fetch an update's photo or video into the media folder.
    Fetch {
        who: String,
        id: String,
        kind: Kind,
        media: Media,
    },
    /// Tell the poster these updates were viewed.
    Read { who: String, ids: Vec<String> },
}

/// A change to the status updates, logged inside [`Update::Story`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Change {
    /// Someone posted an update. `who` is their address.
    Posted { who: String, story: Story },
    /// Its poster deleted it.
    Revoked { who: String, id: String },
    /// These updates were viewed, here or on another of this account's devices.
    Seen { ids: Vec<String> },
    /// An update's file is on this computer now.
    Fetched {
        who: String,
        id: String,
        media: Media,
    },
}

/// One person on the Status page.
#[derive(Clone, Debug, PartialEq)]
pub struct Poster<'a> {
    pub who: &'a str,
    /// When they last posted, Unix seconds.
    pub latest: i64,
    /// Something of theirs hasn't been viewed yet.
    pub unseen: bool,
}

/// One person's updates on screen, one at a time.
pub struct Viewer {
    pub who: String,
    /// Which of their updates, oldest first, and its id.
    pub at: usize,
    pub id: String,
    /// The people as the page listed them when the viewer opened: after one person's updates
    /// come the next one's, in this order, however the list changed since.
    pub queue: Vec<String>,
    /// When the update on screen started counting (the frame clock), once it can be seen.
    started: Option<f64>,
    /// How far through it is, from 0 to 1.
    pub progress: f32,
    /// The video on screen, playing.
    pub player: Option<rune::Player>,
}

/// The status updates and what the window shows of them.
#[derive(Default)]
pub struct Stories {
    /// Each person's updates from the last day, oldest first, by address.
    pub by: HashMap<String, Vec<Story>>,
    /// The Status page covers the window.
    pub open: bool,
    pub viewer: Option<Viewer>,
    /// Updates whose file is on its way here, and those WhatsApp no longer has.
    pub fetching: HashSet<String>,
    pub gone: HashSet<String>,
    /// The clock second updates were last checked for their age.
    checked: i64,
    shots: Shots,
}

/// The pictures of the update on screen and the one after it, decoded larger than a chat's.
#[derive(Default)]
struct Shots {
    cache: Option<ImageCache>,
    shown: HashMap<String, Shot>,
}

#[derive(Default)]
struct Shot {
    thumb: Option<Image>,
    full: Option<(PathBuf, Image)>,
}

/// A colour WhatsApp gives as 0xAARRGGBB, drawn opaque.
fn opaque(argb: u32) -> Color {
    rune::color::hex(&format!("#{:06x}", argb & 0x00FF_FFFF)).unwrap_or(Color::BLACK)
}

/// "Just now", "1 minute ago", "3 hours ago".
pub fn ago(now: i64, ts: i64) -> String {
    let secs = (now - ts).max(0);
    let (n, unit) = match secs {
        0..60 => return "Just now".to_owned(),
        60..3600 => (secs / 60, "minute"),
        _ => (secs / 3600, "hour"),
    };
    if n == 1 {
        format!("1 {unit} ago")
    } else {
        format!("{n} {unit}s ago")
    }
}

fn insert_story(list: &mut Vec<Story>, story: Story) {
    let at = list.partition_point(|s| s.ts <= story.ts);
    list.insert(at, story);
}

impl State {
    /// Folds a change to the status updates in.
    pub(crate) fn fold_story(&mut self, change: Change) {
        match change {
            Change::Posted { who, story } => {
                if story.id.is_empty() || story.ts < self.clock.now - DAY {
                    // Past a day already (a relaunch replaying the log): its file goes too.
                    self.forget_files(story.media.into_iter().collect());
                    return;
                }
                let who = self.aliases.get(&who).cloned().unwrap_or(who);
                let list = self.stories.by.entry(who).or_default();
                match list.iter_mut().find(|s| s.id == story.id) {
                    // The same update again (a relaunch, or history after the live copy): it
                    // stays seen, and keeps the file already fetched.
                    Some(kept) => {
                        let seen = kept.seen || story.seen;
                        let file = kept.media.as_ref().and_then(|m| m.file.clone());
                        *kept = story;
                        kept.seen = seen;
                        if let Some(media) = kept.media.as_mut().filter(|m| m.file.is_none()) {
                            media.file = file;
                        }
                    }
                    None => insert_story(list, story),
                }
            }
            Change::Revoked { who, id } => {
                let who = self.aliases.get(&who).cloned().unwrap_or(who);
                let Some(list) = self.stories.by.get_mut(&who) else {
                    return;
                };
                let Some(at) = list.iter().position(|s| s.id == id) else {
                    return;
                };
                let gone = list.remove(at);
                if list.is_empty() {
                    self.stories.by.remove(&who);
                }
                self.stories.fetching.remove(&id);
                self.forget_files(gone.media.into_iter().collect());
                self.settle_viewer();
            }
            Change::Seen { ids } => {
                for story in self.stories.by.values_mut().flatten() {
                    if ids.contains(&story.id) {
                        story.seen = true;
                    }
                }
            }
            Change::Fetched { who, id, media } => {
                let who = self.aliases.get(&who).cloned().unwrap_or(who);
                self.stories.fetching.remove(&id);
                self.stories.gone.remove(&id);
                let Some(story) = self
                    .stories
                    .by
                    .get_mut(&who)
                    .and_then(|list| list.iter_mut().find(|s| s.id == id))
                else {
                    // Deleted or past a day while its file was on its way.
                    self.forget_files(vec![media]);
                    return;
                };
                story.media = Some(media);
                let story = story.clone();
                if self.stories.shots.shown.contains_key(&id) {
                    self.decode_story(&story);
                }
                if self.stories.viewer.as_ref().is_some_and(|v| v.id == id) {
                    self.play_story();
                }
            }
        }
    }

    /// Drops what is older than a day. True when anything went.
    pub fn expire_stories(&mut self) -> bool {
        let now = self.clock.now;
        if self.stories.checked == now {
            return false;
        }
        self.stories.checked = now;
        let (mut dropped, mut files) = (0, Vec::new());
        self.stories.by.retain(|_, list| {
            list.retain(|s| {
                let keep = s.ts >= now - DAY;
                if !keep {
                    dropped += 1;
                    files.extend(s.media.clone());
                }
                keep
            });
            !list.is_empty()
        });
        if dropped == 0 {
            return false;
        }
        self.forget_files(files);
        self.settle_viewer();
        true
    }

    /// Deletes the fetched files of updates that are gone, off the window's thread.
    fn forget_files(&self, media: Vec<Media>) {
        if self.media_dir.as_os_str().is_empty() {
            return;
        }
        let files: Vec<PathBuf> = media
            .iter()
            .filter_map(|m| m.file.as_deref())
            .filter(|f| f.starts_with(FILE_PREFIX))
            .map(|f| self.media_dir.join(f))
            .collect();
        if !files.is_empty() {
            std::thread::spawn(move || {
                for file in files {
                    let _ = std::fs::remove_file(file);
                }
            });
        }
    }

    /// The updates the log is compacted to: every one still here, as it is now.
    pub(crate) fn story_snapshot(&self) -> Vec<Update> {
        self.stories
            .by
            .iter()
            .flat_map(|(who, list)| {
                list.iter().map(|story| {
                    Update::Story(Change::Posted {
                        who: who.clone(),
                        story: story.clone(),
                    })
                })
            })
            .collect()
    }

    /// Two addresses are one person: the updates under `from` go to `to`.
    pub(crate) fn alias_stories(&mut self, from: &str, to: &str) {
        if let Some(list) = self.stories.by.remove(from) {
            let into = self.stories.by.entry(to.to_owned()).or_default();
            for story in list {
                if !into.iter().any(|s| s.id == story.id) {
                    insert_story(into, story);
                }
            }
        }
        if let Some(viewer) = &mut self.stories.viewer {
            for who in std::iter::once(&mut viewer.who).chain(viewer.queue.iter_mut()) {
                if who == from {
                    *who = to.to_owned();
                }
            }
            viewer.queue.dedup();
            let id = viewer.id.clone();
            if let Some(at) = self
                .stories
                .by
                .get(&viewer.who)
                .and_then(|list| list.iter().position(|s| s.id == id))
            {
                viewer.at = at;
            }
        }
    }

    /// The people with updates: those with something unseen first, then the rest, each part
    /// latest first.
    pub fn posters(&self) -> Vec<Poster<'_>> {
        let mut posters: Vec<Poster<'_>> = self
            .stories
            .by
            .iter()
            .filter_map(|(who, list)| {
                Some(Poster {
                    who,
                    latest: list.last()?.ts,
                    unseen: list.iter().any(|s| !s.seen),
                })
            })
            .collect();
        posters.sort_by(|a, b| {
            b.unseen
                .cmp(&a.unseen)
                .then(b.latest.cmp(&a.latest))
                .then(a.who.cmp(b.who))
        });
        posters
    }

    /// Whether anyone has an update not viewed yet.
    pub fn has_unseen_stories(&self) -> bool {
        self.stories.by.values().flatten().any(|s| !s.seen)
    }

    /// Opens the Status page over the chats.
    pub fn open_status(&mut self) {
        self.expire_stories();
        self.stories.open = true;
        self.settings_open = false;
        self.menu = None;
    }

    /// Closes the Status page, and the viewer with it.
    pub fn close_status(&mut self) {
        self.close_viewer();
        self.stories.open = false;
    }

    pub fn toggle_status(&mut self) {
        if self.stories.open {
            self.close_status();
        } else {
            self.open_status();
        }
    }

    /// Opens a person's updates at the first one not viewed yet, or at the first.
    pub fn view_story(&mut self, who: &str) {
        let queue: Vec<String> = self.posters().iter().map(|p| p.who.to_owned()).collect();
        let Some(at) = self.first_unseen(who) else {
            return;
        };
        self.stories.viewer = Some(Viewer {
            who: who.to_owned(),
            at,
            id: String::new(),
            queue,
            started: None,
            progress: 0.0,
            player: None,
        });
        self.move_to(who, at);
    }

    fn first_unseen(&self, who: &str) -> Option<usize> {
        let list = self.stories.by.get(who).filter(|l| !l.is_empty())?;
        Some(list.iter().position(|s| !s.seen).unwrap_or(0))
    }

    /// The person after (or, `back`, before) the one on screen, in the viewer's order, who
    /// still has updates.
    fn neighbour(&self, back: bool) -> Option<String> {
        let v = self.stories.viewer.as_ref()?;
        let here = v.queue.iter().position(|w| *w == v.who)?;
        let has = |w: &&String| self.stories.by.get(*w).is_some_and(|l| !l.is_empty());
        if back {
            v.queue[..here].iter().rev().find(has).cloned()
        } else {
            v.queue[here + 1..].iter().find(has).cloned()
        }
    }

    /// Where the viewer goes next: the person's next update, or the next person's first one
    /// not viewed. `None` past the last.
    fn next_place(&self) -> Option<(String, usize)> {
        let v = self.stories.viewer.as_ref()?;
        let len = self.stories.by.get(&v.who).map_or(0, Vec::len);
        if v.at + 1 < len {
            return Some((v.who.clone(), v.at + 1));
        }
        let next = self.neighbour(false)?;
        let at = self.first_unseen(&next)?;
        Some((next, at))
    }

    /// The next update, the next person's, or back to the list after the last.
    pub fn story_forward(&mut self) {
        match self.next_place() {
            Some((who, at)) => self.move_to(&who, at),
            None => self.close_viewer(),
        }
    }

    /// The update before; from a person's first, the person before's last. The very first
    /// starts again.
    pub fn story_back(&mut self) {
        let Some(v) = self.stories.viewer.as_ref() else {
            return;
        };
        let (who, at) = (v.who.clone(), v.at);
        if at > 0 {
            self.move_to(&who, at - 1);
        } else if let Some(before) = self.neighbour(true) {
            let last = self.stories.by.get(&before).map_or(0, |l| l.len() - 1);
            self.move_to(&before, last);
        } else {
            self.move_to(&who, 0);
        }
    }

    /// Back to the list.
    pub fn close_viewer(&mut self) {
        if let Some(player) = self.stories.viewer.take().and_then(|v| v.player) {
            player.pause();
        }
        self.stories.shots.shown.clear();
    }

    /// The update on screen, and whose it is.
    pub fn current_story(&self) -> Option<(&str, &Story)> {
        let v = self.stories.viewer.as_ref()?;
        let story = self.stories.by.get(&v.who)?.get(v.at)?;
        Some((v.who.as_str(), story))
    }

    /// Shows a person's update: it counts as viewed, and its picture and file are made ready,
    /// with the next one's.
    fn move_to(&mut self, who: &str, at: usize) {
        let Some(story) = self.stories.by.get(who).and_then(|l| l.get(at)).cloned() else {
            self.close_viewer();
            return;
        };
        let Some(v) = self.stories.viewer.as_mut() else {
            return;
        };
        if let Some(player) = v.player.take() {
            player.pause();
        }
        v.who = who.to_owned();
        v.at = at;
        v.id = story.id.clone();
        v.started = None;
        v.progress = 0.0;
        if !story.seen {
            self.mark_story_seen(who, &story.id);
        }
        // Only this update's pictures and the next one's stay decoded.
        let next = self
            .next_place()
            .and_then(|(w, i)| self.stories.by.get(&w)?.get(i).cloned().map(|s| (w, s)));
        let keep: Vec<&str> = std::iter::once(story.id.as_str())
            .chain(next.as_ref().map(|(_, s)| s.id.as_str()))
            .collect();
        self.stories
            .shots
            .shown
            .retain(|id, _| keep.contains(&id.as_str()));
        self.decode_story(&story);
        self.fetch_story(who, &story);
        if let Some((next_who, next)) = next {
            self.decode_story(&next);
            self.fetch_story(&next_who, &next);
        }
        self.play_story();
    }

    /// Marks an update viewed, on disk too, and tells its poster.
    fn mark_story_seen(&mut self, who: &str, id: &str) {
        let update = Update::Story(Change::Seen {
            ids: vec![id.to_owned()],
        });
        if let Some(store) = &self.store {
            store.append(vec![update.clone()]);
        }
        if let Update::Story(change) = update {
            self.fold_story(change);
        }
        // WhatsApp tells a poster who viewed their update unless the account turned read
        // receipts off on the phone; the connection checks that setting before it sends. The
        // app has no setting of its own for it.
        self.send(Command::Story(Ask::Read {
            who: who.to_owned(),
            ids: vec![id.to_owned()],
        }));
    }

    /// Asks for an update's file, unless it is here, on its way or gone.
    fn fetch_story(&mut self, who: &str, story: &Story) {
        let Some(media) = story
            .media
            .clone()
            .filter(|m| m.file.is_none() && !m.path.is_empty())
        else {
            return;
        };
        if !self.online
            || self.stories.gone.contains(&story.id)
            || !self.stories.fetching.insert(story.id.clone())
        {
            return;
        }
        self.send(Command::Story(Ask::Fetch {
            who: who.to_owned(),
            id: story.id.clone(),
            kind: story.kind,
            media,
        }));
    }

    /// An update's file couldn't be fetched: its stand-in shows instead.
    pub fn story_fetch_failed(&mut self, id: &str) {
        self.stories.fetching.remove(id);
        self.stories.gone.insert(id.to_owned());
    }

    /// Decodes an update's stand-in and, for a photo here, the photo itself.
    fn decode_story(&mut self, story: &Story) {
        let Some(media) = &story.media else {
            return;
        };
        let full = (story.kind == Kind::Photo)
            .then(|| self.file_of(media))
            .flatten();
        let waker = self.waker();
        let Shots { cache, shown } = &mut self.stories.shots;
        let cache = cache.get_or_insert_with(|| {
            ImageCache::new(waker.unwrap_or_else(|| std::sync::Arc::new(|| {})))
        });
        let shot = shown.entry(story.id.clone()).or_default();
        if shot.thumb.is_none()
            && let Some(bytes) = media.thumb.as_deref().and_then(from_base64)
        {
            shot.thumb = Some(cache.load(bytes));
        }
        if let Some(path) = full
            && shot.full.as_ref().is_none_or(|(at, _)| *at != path)
        {
            let image = cache.file_scaled(&path, SHOT, SCALE);
            shot.full = Some((path, image));
        }
    }

    /// An update's stand-in and its photo, whichever are decoded.
    pub fn story_pictures(&self, id: &str) -> (Option<&Pixels>, Option<&Pixels>) {
        let Some(shot) = self.stories.shots.shown.get(id) else {
            return (None, None);
        };
        let ready = |image: &&Image| image.is_ready() && image.error().is_none();
        (
            shot.thumb.as_ref().filter(ready).map(Image::pixels),
            shot.full
                .as_ref()
                .map(|(_, image)| image)
                .filter(ready)
                .map(Image::pixels),
        )
    }

    /// Plays the video on screen once its file is here.
    fn play_story(&mut self) {
        let Some((_, story)) = self.current_story() else {
            return;
        };
        if story.kind != Kind::Video
            || self
                .stories
                .viewer
                .as_ref()
                .is_some_and(|v| v.player.is_some())
        {
            return;
        }
        let Some(path) = story.media.as_ref().and_then(|m| self.file_of(m)) else {
            return;
        };
        let player = rune::Player::file(path);
        player.set_muted(false);
        if let Some(wake) = self.waker() {
            player.set_waker(wake);
        }
        player.play();
        if let Some(v) = self.stories.viewer.as_mut() {
            v.started = None;
            v.player = Some(player);
        }
    }

    /// Whether the update on screen can be seen yet: a text at once, a photo once it is
    /// decoded, and either one's stand-in once its file won't come.
    fn story_ready(&self) -> bool {
        let Some((_, story)) = self.current_story() else {
            return false;
        };
        let here = story.media.as_ref().is_some_and(|m| m.file.is_some());
        let fetchable = story.media.as_ref().is_some_and(|m| !m.path.is_empty());
        let waiting = !here && fetchable && self.online && !self.stories.gone.contains(&story.id);
        match story.kind {
            Kind::Photo if here => self.story_pictures(&story.id).1.is_some(),
            Kind::Photo | Kind::Video => !waiting,
            _ => true,
        }
    }

    /// The viewer moves on its own: a photo or text after a few seconds, a video when it ends.
    /// Updates older than a day go as the clock passes them. True when something on screen
    /// changed.
    pub fn tick_status(&mut self, now: f64, tx: &mut Tx) -> bool {
        let expired = self.expire_stories();
        if self.stories.viewer.is_none() {
            return expired;
        }
        let ready = self.story_ready();
        let Some(v) = self.stories.viewer.as_mut() else {
            return expired;
        };
        let before = v.progress;
        // Nothing moves on while the window is in the background: a video pauses, and a still
        // update holds where it was.
        if !self.focused {
            if let Some(player) = v.player.as_ref().filter(|p| p.is_playing()) {
                player.pause();
            }
            if v.started.is_some() {
                v.started = Some(now - f64::from(v.progress) * STILL);
            }
            return expired;
        }
        if let Some(player) = &v.player {
            if player.state() == rune::PlayerState::Ready {
                player.play();
            }
            match player.state() {
                rune::PlayerState::Ended => {
                    self.story_forward();
                    return true;
                }
                // A video that can't play stands still for as long as a photo.
                rune::PlayerState::Failed(_) => {
                    v.player = None;
                }
                _ => {
                    if let Some(length) = player.duration().filter(|d| *d > 0.0) {
                        v.progress = (player.time() / length).clamp(0.0, 1.0) as f32;
                    }
                    tx.wake_after(Duration::from_millis(50));
                    return expired || v.progress != before;
                }
            }
        }
        if !ready {
            v.started = None;
            v.progress = 0.0;
            return expired || before != 0.0;
        }
        let started = *v.started.get_or_insert(now);
        let progress = ((now - started) / STILL).clamp(0.0, 1.0);
        if progress >= 1.0 {
            self.story_forward();
            return true;
        }
        v.progress = progress as f32;
        tx.wake_after(Duration::from_millis(40));
        expired || v.progress != before
    }

    /// Whether the update on screen is still on its way: its file is being fetched or decoded.
    pub fn story_loading(&self) -> bool {
        self.current_story()
            .is_some_and(|(_, s)| s.kind != Kind::Text)
            && !self.story_ready()
    }

    /// The video on screen, playing.
    pub fn story_player(&self) -> Option<&rune::Player> {
        self.stories.viewer.as_ref()?.player.as_ref()
    }

    /// A key on the Status page: Escape goes back a step, the arrows move through the updates.
    /// True when it did something.
    pub fn status_key(&mut self, ev: &KeyEvent) -> bool {
        let viewing = self.stories.viewer.is_some();
        match ev.key {
            Key::Escape if viewing => self.close_viewer(),
            Key::Escape => self.close_status(),
            Key::Right if viewing => self.story_forward(),
            Key::Left if viewing => self.story_back(),
            _ => return false,
        }
        true
    }

    /// Blocks until the pictures of the update on screen are decoded, so a rendered scene
    /// shows them.
    pub fn wait_stories(&self) {
        for shot in self.stories.shots.shown.values() {
            for image in shot.thumb.iter().chain(shot.full.iter().map(|(_, i)| i)) {
                let _ = image.wait();
            }
        }
    }

    /// After updates went: the viewer moves past the one on screen if it was among them.
    fn settle_viewer(&mut self) {
        let Some(v) = self.stories.viewer.as_ref() else {
            return;
        };
        let list = self.stories.by.get(&v.who);
        if list.is_some_and(|l| l.iter().any(|s| s.id == v.id)) {
            let id = v.id.clone();
            let at = list.and_then(|l| l.iter().position(|s| s.id == id));
            if let (Some(at), Some(v)) = (at, self.stories.viewer.as_mut()) {
                v.at = at;
            }
            return;
        }
        // What slid into its place comes next; past a person's last, the next person.
        let (who, at) = (v.who.clone(), v.at);
        match list.filter(|l| at < l.len()) {
            Some(_) => self.move_to(&who, at),
            None => match self.neighbour(false) {
                Some(next) => {
                    let at = self.first_unseen(&next).unwrap_or(0);
                    self.move_to(&next, at);
                }
                None => self.close_viewer(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::{ASTRID, MADS, MOR, linked, with_stories};

    fn text(id: &str, ts: i64) -> Story {
        Story {
            id: id.into(),
            ts,
            kind: Kind::Text,
            text: "Hej".into(),
            background: Some(0xFF2E4A3B),
            ..Story::default()
        }
    }

    fn post(state: &mut State, who: &str, story: Story) {
        state.apply(Update::Story(Change::Posted {
            who: who.into(),
            story,
        }));
    }

    #[test]
    fn nothing_older_than_a_day_is_kept_on_load_or_as_the_clock_moves() {
        let mut state = linked();
        let now = state.clock.now;
        post(&mut state, ASTRID, text("old", now - DAY - 1));
        assert!(state.stories.by.is_empty(), "too old to fold in");
        post(&mut state, ASTRID, text("a", now - DAY + 60));
        post(&mut state, ASTRID, text("b", now - 60));
        assert_eq!(state.stories.by[ASTRID].len(), 2);

        // A relaunch a minute and a half later replays the log: the first is past a day.
        let log = state.snapshot();
        let mut relaunched = State::new();
        relaunched.clock = crate::time::Clock::fixed(now + 90, 0);
        relaunched.restore(log);
        let ids: Vec<&str> = relaunched.stories.by[ASTRID]
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(ids, ["b"]);

        // The clock moving on drops the rest.
        state.clock.now = now + DAY;
        assert!(state.expire_stories());
        assert!(state.stories.by.is_empty());
        assert!(!state.expire_stories(), "nothing left to drop");
    }

    #[test]
    fn people_with_unseen_updates_come_first_latest_first() {
        let mut state = linked();
        let now = state.clock.now;
        post(&mut state, ASTRID, text("a1", now - 3 * 3600));
        post(&mut state, MADS, text("k1", now - 600));
        post(&mut state, MOR, text("m1", now - 7200));
        post(&mut state, MOR, text("m2", now - 60));
        state.apply(Update::Story(Change::Seen {
            ids: vec!["m1".into(), "m2".into()],
        }));
        let order: Vec<(&str, bool)> = state.posters().iter().map(|p| (p.who, p.unseen)).collect();
        assert_eq!(order, [(MADS, true), (ASTRID, true), (MOR, false)]);
        assert_eq!(state.posters()[2].latest, now - 60, "the latest of theirs");
    }

    #[test]
    fn a_deleted_update_goes_and_its_poster_with_it_when_it_was_the_last() {
        let mut state = linked();
        let now = state.clock.now;
        post(&mut state, ASTRID, text("a1", now - 600));
        post(&mut state, ASTRID, text("a2", now - 60));
        post(&mut state, MADS, text("k1", now - 60));
        state.apply(Update::Story(Change::Revoked {
            who: ASTRID.into(),
            id: "a1".into(),
        }));
        assert_eq!(state.stories.by[ASTRID].len(), 1);
        state.apply(Update::Story(Change::Revoked {
            who: MADS.into(),
            id: "k1".into(),
        }));
        assert!(!state.stories.by.contains_key(MADS));
        // A relaunch doesn't bring it back.
        let mut relaunched = State::new();
        relaunched.clock = state.clock;
        relaunched.restore(state.snapshot());
        assert_eq!(relaunched.stories.by.len(), 1);
    }

    #[test]
    fn deleting_the_update_on_screen_moves_the_viewer_on() {
        let mut state = with_stories(linked());
        state.open_status();
        state.view_story(ASTRID);
        assert_eq!(
            state.current_story().map(|(_, s)| s.id.as_str()),
            Some("as1")
        );
        let revoke = |state: &mut State, id: &str| {
            state.apply(Update::Story(Change::Revoked {
                who: ASTRID.into(),
                id: id.into(),
            }));
        };
        revoke(&mut state, "as1");
        assert_eq!(
            state.current_story().map(|(_, s)| s.id.as_str()),
            Some("as2")
        );
        revoke(&mut state, "as2");
        assert_eq!(
            state.current_story().map(|(who, s)| (who, s.id.as_str())),
            Some((MADS, "ma1")),
            "past Astrid's last, the next person"
        );
        assert_eq!(state.stories.by[ASTRID].len(), 1);
    }

    #[test]
    fn viewing_marks_an_update_seen_and_that_survives_a_relaunch() {
        let mut state = with_stories(linked());
        state.open_status();
        let first = state.posters()[0].who.to_owned();
        state.view_story(&first);
        let (_, story) = state.current_story().expect("an update on screen");
        assert!(story.seen);
        let id = story.id.clone();
        let mut relaunched = State::new();
        relaunched.clock = state.clock;
        relaunched.restore(state.snapshot());
        let kept = relaunched.stories.by[&first]
            .iter()
            .find(|s| s.id == id)
            .expect("still here");
        assert!(kept.seen);
    }

    #[test]
    fn the_same_update_again_stays_seen_and_keeps_its_file() {
        let mut state = linked();
        let now = state.clock.now;
        let photo = Story {
            id: "p1".into(),
            ts: now - 60,
            kind: Kind::Photo,
            media: Some(Media {
                path: "/v/photo".into(),
                ..Media::default()
            }),
            ..Story::default()
        };
        post(&mut state, ASTRID, photo.clone());
        state.apply(Update::Story(Change::Seen {
            ids: vec!["p1".into()],
        }));
        state.apply(Update::Story(Change::Fetched {
            who: ASTRID.into(),
            id: "p1".into(),
            media: Media {
                file: Some("status-p1.jpg".into()),
                ..photo.media.clone().unwrap()
            },
        }));
        post(&mut state, ASTRID, photo);
        let kept = &state.stories.by[ASTRID][0];
        assert!(kept.seen);
        assert_eq!(
            kept.media.as_ref().and_then(|m| m.file.as_deref()),
            Some("status-p1.jpg")
        );
    }

    #[test]
    fn a_hidden_address_brings_its_updates_to_the_phone_number() {
        let mut state = linked();
        let now = state.clock.now;
        let hidden = "88112233445566@lid";
        post(&mut state, hidden, text("h1", now - 60));
        state.apply(Update::Alias {
            from: hidden.into(),
            to: ASTRID.into(),
        });
        assert!(!state.stories.by.contains_key(hidden));
        assert_eq!(state.stories.by[ASTRID][0].id, "h1");
        post(&mut state, hidden, text("h2", now - 30));
        assert_eq!(state.stories.by[ASTRID].len(), 2, "later ones follow");
    }

    #[test]
    fn minutes_and_hours_ago() {
        assert_eq!(ago(1000, 990), "Just now");
        assert_eq!(ago(1000, 1000 - 60), "1 minute ago");
        assert_eq!(ago(10_000, 10_000 - 59 * 60), "59 minutes ago");
        assert_eq!(ago(10_000, 10_000 - 3600), "1 hour ago");
        assert_eq!(ago(100_000, 100_000 - 23 * 3600 - 59), "23 hours ago");
    }

    /// The window over the sample updates, with the Status page open and the app's keys.
    fn window() -> rune::Runtime<State> {
        let mut state = with_stories(linked());
        state.open_status();
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        rt.on_key = Some(crate::on_key);
        rt.frame(0.0);
        rt
    }

    fn press(rt: &mut rune::Runtime<State>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Default::default(),
        });
        rt.frame(1.0 / 60.0);
    }

    fn on_screen(rt: &rune::Runtime<State>) -> Option<String> {
        rt.state.current_story().map(|(_, s)| s.id.clone())
    }

    #[test]
    fn the_viewer_goes_forward_and_back_on_to_the_next_person_and_closes() {
        let mut rt = window();
        assert!(rt.find("status-column").is_some(), "the list is drawn");
        rt.try_click(&format!("status-{ASTRID}"))
            .expect("Astrid's row");
        // Astrid's first update was viewed before: the viewer opens at the next one.
        assert_eq!(on_screen(&rt).as_deref(), Some("as1"));
        assert!(rt.find("status-progress").is_some());
        rt.try_click("status-content").expect("the update");
        assert_eq!(on_screen(&rt).as_deref(), Some("as2"), "a click goes on");
        press(&mut rt, Key::Left);
        press(&mut rt, Key::Left);
        assert_eq!(on_screen(&rt).as_deref(), Some("as0"));
        press(&mut rt, Key::Left);
        assert_eq!(
            on_screen(&rt).as_deref(),
            Some("as0"),
            "the very first starts again"
        );
        for _ in 0..3 {
            press(&mut rt, Key::Right);
        }
        assert_eq!(
            on_screen(&rt).as_deref(),
            Some("ma1"),
            "then the next person"
        );
        press(&mut rt, Key::Left);
        assert_eq!(
            on_screen(&rt).as_deref(),
            Some("as2"),
            "back to the last of the one before"
        );
        press(&mut rt, Key::Escape);
        assert!(
            rt.state.stories.viewer.is_none(),
            "Escape goes back to the list"
        );
        assert!(rt.state.stories.open);
        assert!(rt.find("status-column").is_some());
        press(&mut rt, Key::Escape);
        assert!(!rt.state.stories.open, "and then to the chats");
        assert!(rt.find("sidebar").is_some());
    }

    #[test]
    fn past_the_last_update_the_viewer_goes_back_to_the_list() {
        let mut rt = window();
        rt.try_click(&format!("status-{MOR}")).expect("Mor's row");
        assert_eq!(on_screen(&rt).as_deref(), Some("mo1"));
        press(&mut rt, Key::Right);
        assert!(rt.state.stories.viewer.is_none());
        assert!(rt.find("status-column").is_some(), "the list again");
    }

    #[test]
    fn a_still_update_holds_while_the_window_is_in_the_background() {
        let mut rt = window();
        rt.update(|s, _| s.view_story(MADS));
        rt.update(|s, tx| {
            s.tick_status(10.0, tx);
        });
        rt.update(|s, tx| {
            s.tick_status(12.0, tx);
        });
        rt.update(|s, tx| {
            s.focused = false;
            s.tick_status(30.0, tx);
        });
        assert_eq!(on_screen(&rt).as_deref(), Some("ma1"), "still there");
        rt.update(|s, tx| {
            s.focused = true;
            s.tick_status(31.0, tx);
        });
        let progress = rt.state.stories.viewer.as_ref().map(|v| v.progress);
        assert!(
            progress.is_some_and(|p| (p - 0.6).abs() < 0.01),
            "it carries on from where it was: {progress:?}"
        );
    }

    #[test]
    fn a_still_update_moves_on_by_itself_and_everything_viewed_is_unringed() {
        let mut rt = window();
        rt.update(|s, _| s.view_story(MADS));
        assert_eq!(on_screen(&rt).as_deref(), Some("ma1"));
        rt.update(|s, tx| {
            s.tick_status(10.0, tx);
        });
        rt.update(|s, tx| {
            s.tick_status(12.5, tx);
        });
        let half = rt.state.stories.viewer.as_ref().map(|v| v.progress);
        assert!(half.is_some_and(|p| (p - 0.5).abs() < 0.01), "{half:?}");
        rt.update(|s, tx| {
            s.tick_status(15.1, tx);
        });
        assert_ne!(
            on_screen(&rt).as_deref(),
            Some("ma1"),
            "five seconds on, the next"
        );
        rt.update(|s, _| s.close_viewer());
        let viewed = rt
            .state
            .posters()
            .iter()
            .find(|p| p.who == MADS)
            .map(|p| p.unseen);
        assert_eq!(viewed, Some(false), "Mads moves below Viewed");
    }
}
