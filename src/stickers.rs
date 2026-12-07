//! Stickers and GIFs: the picker above the composer, the favourites it keeps, and the GIFs that
//! play where they are in a chat.
//!
//! What the picker offers comes from WhatsApp only: the stickers and GIFs sent and received in
//! the chats, and the favourite stickers the account keeps on every device. A favourite GIF is
//! kept on this computer. A pick goes out under the keys its file already has on WhatsApp's
//! servers, as WhatsApp sends a forwarded sticker, so nothing is uploaded again.

use crate::backend::Command;
use crate::model::{ChatId, Favorite, Kind, Media, Message, Picker, State, Status, Update};

/// How many stickers or GIFs the picker's Recent section shows.
pub const RECENT: usize = 48;
/// How many GIFs play at once in a chat; the one started longest ago stops first.
const PLAYING: usize = 4;

impl State {
    /// Opens the picker on `tab`, switches to it, or closes the picker when it is on it.
    pub fn toggle_picker(&mut self, tab: Picker) {
        self.picker = if self.picker == Some(tab) {
            None
        } else {
            Some(tab)
        };
    }

    /// The favourites of a kind, latest first: stickers, or GIFs.
    pub fn favorites_of(&self, kind: Kind) -> impl Iterator<Item = &Favorite> {
        self.favorites.iter().filter(move |f| f.kind == kind)
    }

    pub fn is_favorite(&self, media: &Media) -> bool {
        self.favorites
            .iter()
            .any(|f| f.media.identity() == media.identity())
    }

    /// The stickers (or GIFs) sent and received across the chats, latest first, each once.
    /// Only those WhatsApp still has a file for can be sent again.
    pub fn recent(&self, kind: Kind) -> Vec<(&ChatId, &Message)> {
        let mut found: Vec<(&ChatId, &Message)> = self
            .chats
            .values()
            .flat_map(|chat| chat.messages.iter().map(move |m| (&chat.id, m)))
            .filter(|(_, m)| pickable(m, kind))
            .collect();
        found.sort_by_key(|(_, m)| std::cmp::Reverse(m.ts));
        let mut seen = std::collections::HashSet::new();
        found.retain(|(_, m)| {
            let media = m.media.as_ref().expect("a pickable message has media");
            seen.insert(media.identity().to_owned())
        });
        found.truncate(RECENT);
        found
    }

    /// Sends a sticker or GIF to the open chat, under the keys it already has, answering the
    /// reply in progress. The picker closes.
    pub fn send_pick(&mut self, kind: Kind, media: &Media) {
        let Some(chat) = self.selected.clone() else {
            return;
        };
        if media.path.is_empty() || media.key.is_empty() {
            return;
        }
        let ts = self
            .clock
            .now
            .max(self.chats.get(&chat).map_or(0, |c| c.last_ts()));
        let quote = self.take_quote(&chat);
        let message = Message {
            id: self.local_id(),
            from_me: true,
            kind,
            ts,
            status: Status::Pending,
            media: Some(Media {
                gif: kind == Kind::Video,
                ..media.clone()
            }),
            quote,
            ..Message::default()
        };
        let message = self.timed(&chat, message);
        let id = message.id.clone();
        self.apply(Update::Message {
            chat: chat.clone(),
            message: message.clone(),
        });
        self.send(Command::Send {
            chat: chat.clone(),
            message,
            again: false,
        });
        self.picker = None;
        self.draft.focused = true;
        self.refresh_picture(&chat, &id);
    }

    /// Makes a sticker or GIF a favourite, or no longer one. A sticker's favourites are the
    /// account's, so WhatsApp hears of it; a GIF's stay here.
    pub fn set_favorite(&mut self, kind: Kind, media: &Media, on: bool) {
        if media.identity().is_empty() || self.is_favorite(media) == on {
            return;
        }
        let update = Update::Favorite {
            kind,
            media: Media {
                gif: kind == Kind::Video,
                ..media.clone()
            },
            at: if on { self.clock.now.max(1) } else { 0 },
        };
        if let Some(store) = &self.store {
            store.append(vec![update.clone()]);
        }
        self.apply(update);
        if kind == Kind::Sticker {
            self.send(Command::FavoriteSticker {
                media: media.clone(),
                favorite: on,
            });
        }
    }

    pub(crate) fn fold_favorite(&mut self, kind: Kind, media: Media, at: i64) {
        let identity = media.identity().to_owned();
        if identity.is_empty() {
            return;
        }
        let kept = self
            .favorites
            .iter()
            .position(|f| f.media.identity() == identity)
            .map(|i| self.favorites.remove(i));
        if at == 0 {
            return;
        }
        // A favourite synced again keeps the file already fetched for it.
        let file = media
            .file
            .clone()
            .or_else(|| kept.and_then(|f| f.media.file));
        let favorite = Favorite {
            kind,
            media: Media { file, ..media },
            at,
        };
        let at = self.favorites.partition_point(|f| f.at > favorite.at);
        self.favorites.insert(at, favorite);
    }

    /// A sticker in the picker came on screen: its picture is decoded, and its file asked for
    /// when it isn't here yet. A sticker from a chat goes by its message; a favourite by its
    /// identity.
    pub fn pick_shown(&mut self, chat: Option<&str>, id: &str) {
        match chat {
            Some(chat) => {
                // A GIF shows its stand-in here; a sticker has only its file.
                self.refresh_picture(chat, id);
                if self
                    .message_in(chat, id)
                    .is_some_and(|m| m.kind == Kind::Sticker)
                {
                    self.fetch(chat, id);
                }
            }
            None => {
                let Some(f) = self.favorites.iter().find(|f| f.media.identity() == id) else {
                    return;
                };
                let (key, thumb) = (favorite_key(id), f.media.thumb.clone());
                match self.file_of(&f.media).filter(|_| f.kind == Kind::Sticker) {
                    Some(path) => self.pictures.media(&key, thumb.as_deref(), Some(path)),
                    None if f.kind != Kind::Sticker => {
                        self.pictures.media(&key, thumb.as_deref(), None)
                    }
                    None => {
                        self.pictures.media(&key, thumb.as_deref(), None);
                        if self.online && self.fetching_favorites.insert(id.to_owned()) {
                            let (kind, media) = (f.kind, f.media.clone());
                            self.send(Command::FetchFavorite { kind, media });
                        }
                    }
                }
            }
        }
    }

    /// A favourite couldn't be fetched; it may be asked for again.
    pub fn favorite_fetch_failed(&mut self, identity: &str) {
        self.fetching_favorites.remove(identity);
    }

    /// Plays a GIF where it is in the chat, once its file is here: silent and looping.
    pub(crate) fn start_gif(&mut self, chat: &str, id: &str) {
        if self.gifs.iter().any(|(playing, _)| playing == id) {
            return;
        }
        let Some(path) = self
            .message_in(chat, id)
            .filter(|m| m.is_gif())
            .and_then(|m| m.media.as_ref())
            .and_then(|media| self.file_of(media))
        else {
            return;
        };
        let player = rune::Player::file(path);
        player.set_looping(true);
        player.set_muted(true);
        player.play();
        self.gifs.push((id.to_owned(), player));
        if self.gifs.len() > PLAYING {
            self.gifs.remove(0);
        }
        self.bump(chat);
    }

    /// Pauses a playing GIF, or plays it on.
    pub(crate) fn toggle_gif(&mut self, chat: &str, id: &str) {
        match self.gifs.iter().find(|(playing, _)| playing == id) {
            Some((_, player)) if player.is_playing() => player.pause(),
            Some((_, player)) => player.play(),
            None => self.start_gif(chat, id),
        }
        self.bump(chat);
    }

    pub fn gif_player(&self, id: &str) -> Option<&rune::Player> {
        self.gifs
            .iter()
            .find(|(playing, _)| playing == id)
            .map(|(_, player)| player)
    }
}

/// Whether a message is a sticker (or GIF) the picker can send again.
fn pickable(m: &Message, kind: Kind) -> bool {
    let is_kind = match kind {
        Kind::Sticker => m.kind == Kind::Sticker,
        _ => m.is_gif(),
    };
    is_kind
        && m.media
            .as_ref()
            .is_some_and(|media| !media.path.is_empty() && !media.key.is_empty())
}

/// What a favourite's picture is kept under, beside the messages' pictures.
pub fn favorite_key(identity: &str) -> String {
    format!("favorite:{identity}")
}

#[cfg(test)]
mod tests {
    use crate::model::{Kind, Media, Picker, State, Status, Update};
    use crate::sample::{ASTRID, GROUP, linked, with_stickers};

    #[test]
    fn recent_stickers_and_gifs_come_from_every_chat_latest_first_each_once() {
        let state = with_stickers(linked());
        let stickers = state.recent(Kind::Sticker);
        assert!(stickers.len() >= 2);
        assert!(stickers.windows(2).all(|p| p[0].1.ts >= p[1].1.ts));
        let identities: std::collections::HashSet<&str> = stickers
            .iter()
            .map(|(_, m)| m.media.as_ref().unwrap().identity())
            .collect();
        assert_eq!(identities.len(), stickers.len(), "the same sticker once");
        let gifs = state.recent(Kind::Video);
        assert!(!gifs.is_empty());
        assert!(gifs.iter().all(|(_, m)| m.is_gif()));
    }

    #[test]
    fn a_picked_sticker_goes_out_under_its_keys_and_answers_the_reply() {
        let mut state = with_stickers(linked());
        state.select(ASTRID);
        state.toggle_picker(Picker::Stickers);
        state.reply_to("a7");
        let (_, m) = state.recent(Kind::Sticker)[0];
        let media = m.media.clone().unwrap();
        state.send_pick(Kind::Sticker, &media);
        let last = state.chats[ASTRID].last().expect("the sticker");
        let sent = last.media.as_ref().expect("its file");
        assert_eq!((last.kind, last.status), (Kind::Sticker, Status::Pending));
        assert_eq!(
            (sent.path.as_str(), sent.key.as_str()),
            (media.path.as_str(), media.key.as_str())
        );
        assert_eq!(last.quote.as_ref().map(|q| q.id.as_str()), Some("a7"));
        assert!(state.picker.is_none() && state.replying.is_none());
    }

    #[test]
    fn a_picked_gif_stays_a_gif() {
        let mut state = with_stickers(linked());
        state.select(GROUP);
        let (_, m) = state.recent(Kind::Video)[0];
        let media = m.media.clone().unwrap();
        state.send_pick(Kind::Video, &media);
        let last = state.chats[GROUP].last().expect("the GIF");
        assert!(last.is_gif());
        assert_eq!(last.preview(), "GIF");
    }

    #[test]
    fn favourites_lead_latest_first_survive_a_relaunch_and_keep_their_file() {
        let mut state = with_stickers(linked());
        let recent: Vec<Media> = state
            .recent(Kind::Sticker)
            .iter()
            .map(|(_, m)| m.media.clone().unwrap())
            .collect();
        state.set_favorite(Kind::Sticker, &recent[1], true);
        state.clock.now += 10;
        state.set_favorite(Kind::Sticker, &recent[0], true);
        let order: Vec<&str> = state
            .favorites_of(Kind::Sticker)
            .map(|f| f.media.identity())
            .collect();
        assert_eq!(order, [recent[0].identity(), recent[1].identity()]);
        assert!(state.is_favorite(&recent[0]));

        state.apply(Update::FavoriteFile {
            identity: recent[0].identity().into(),
            file: "sticker-a.webp".into(),
        });
        // Synced again from the phone, without the file this computer fetched.
        state.apply(Update::Favorite {
            kind: Kind::Sticker,
            media: recent[0].clone(),
            at: state.clock.now + 5,
        });
        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        let first = relaunched.favorites_of(Kind::Sticker).next().unwrap();
        assert_eq!(first.media.file.as_deref(), Some("sticker-a.webp"));
        assert_eq!(relaunched.favorites.len(), 2);

        relaunched.set_favorite(Kind::Sticker, &recent[0], false);
        assert!(!relaunched.is_favorite(&recent[0]));
        relaunched.reset();
        assert!(relaunched.favorites.is_empty());
    }

    #[test]
    fn a_gif_favourite_is_its_own() {
        let mut state = with_stickers(linked());
        let gif = state.recent(Kind::Video)[0].1.media.clone().unwrap();
        state.set_favorite(Kind::Video, &gif, true);
        assert_eq!(state.favorites_of(Kind::Video).count(), 1);
        assert_eq!(state.favorites_of(Kind::Sticker).count(), 0);
    }

    #[test]
    fn a_gif_plays_in_place_once_its_file_is_here() {
        let mut state = with_stickers(linked());
        state.select(ASTRID);
        state.shown(ASTRID, "gf2");
        assert!(state.gif_player("gf2").is_none(), "nothing to play yet");
        let media = state.chats[ASTRID]
            .message("gf2")
            .unwrap()
            .media
            .clone()
            .unwrap();
        state.apply(Update::Media {
            chat: ASTRID.into(),
            id: "gf2".into(),
            media: Media {
                file: Some("gf2.mp4".into()),
                ..media
            },
        });
        state.shown(ASTRID, "gf2");
        assert!(state.gif_player("gf2").is_some());
        assert!(state.gif_player("st3").is_none(), "a sticker is no GIF");
    }

    #[test]
    fn the_picker_opens_switches_and_closes() {
        let mut state = linked();
        state.toggle_picker(Picker::Stickers);
        assert_eq!(state.picker, Some(Picker::Stickers));
        state.toggle_picker(Picker::Gifs);
        assert_eq!(state.picker, Some(Picker::Gifs));
        state.toggle_picker(Picker::Gifs);
        assert_eq!(state.picker, None);
    }
}
