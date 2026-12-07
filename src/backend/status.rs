//! Status updates: read from WhatsApp's status feed (`status@broadcast`) as they arrive and from
//! history, their files fetched when one is viewed, and a read receipt for each one viewed.

use std::sync::Arc;

use rune::AppHandle;
use tokio::time::timeout;
use whatsapp_rust::Jid;
use whatsapp_rust::download::{DownloadLimits, DownloadParams};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::wacore::types::events::Receipt;
use whatsapp_rust::wacore::types::message::MessageInfo;
use whatsapp_rust::wacore::types::presence::ReceiptType;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::files;
use crate::model::{Kind, Media, State, Update};
use crate::pictures::from_base64;
use crate::status::{Ask, Change, FILE_PREFIX, Font, Story};
use crate::store::Store;

use super::protocol::{Content, content, unix_secs};
use super::session::Session;
use super::{FILE_TIMEOUT, LOOKUP_TIMEOUT, Settle, Shared, emit, note, write_file};

/// What a message on the status feed means.
// One lives only while a message is read, so the big variant costs nothing worth boxing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq)]
pub(super) enum Read {
    /// An update: its id and time are the message's, filled in by the caller.
    Posted(Story),
    /// Its poster deleted the update with this id.
    Revoked(String),
}

/// Reads a message on the status feed: a text on its colour, a photo or a video with its
/// caption, or a deletion. `None` for anything else (a voice update, a reaction, bookkeeping).
pub(super) fn read(message: &wa::Message) -> Option<Read> {
    match content(message)? {
        Content::Revoke { id } => Some(Read::Revoked(id)),
        Content::New {
            kind: kind @ (Kind::Text | Kind::Photo | Kind::Video),
            text,
            media,
            ..
        } => {
            let mut story = Story {
                kind,
                text,
                media,
                ..Story::default()
            };
            if kind == Kind::Text {
                if story.text.trim().is_empty() {
                    return None;
                }
                let m = message.get_base_message();
                if let Some(written) = m.extended_text_message.as_option() {
                    story.background = written.background_argb;
                    story.ink = written.text_argb;
                    story.font = font_of(written.font);
                }
            }
            Some(Read::Posted(story))
        }
        _ => None,
    }
}

/// The face WhatsApp names, as the app draws it.
fn font_of(font: Option<wa::message::extended_text_message::FontType>) -> Font {
    use wa::message::extended_text_message::FontType as F;
    match font {
        Some(F::SYSTEM_BOLD | F::EXO2_EXTRABOLD) => Font::Bold,
        Some(F::FB_SCRIPT | F::MORNINGBREEZE_REGULAR) => Font::Script,
        Some(F::CALISTOGA_REGULAR) => Font::Serif,
        Some(F::COURIERPRIME_BOLD) => Font::Typewriter,
        _ => Font::Plain,
    }
}

impl Session {
    /// A message on the status feed arriving now.
    pub(super) async fn status(
        &mut self,
        message: &wa::Message,
        info: &MessageInfo,
        out: &mut Vec<Update>,
    ) {
        let source = &info.source;
        // This account's own updates, posted from the phone, aren't listed.
        if source.is_from_me {
            return;
        }
        let Some(read) = read(message) else {
            return;
        };
        let who = self
            .person(&source.sender, source.sender_alt.as_ref())
            .await;
        let name = info.push_name.as_str();
        if !name.trim().is_empty() && self.pushed.get(&who).map(String::as_str) != Some(name) {
            self.pushed.insert(who.clone(), name.to_owned());
            out.push(Update::Name {
                id: who.clone(),
                name: name.to_owned(),
                weak: true,
            });
        }
        out.push(Update::Story(match read {
            Read::Posted(mut story) => {
                self.want(who.clone(), false);
                story.id = info.id.to_string();
                story.ts = info.timestamp.as_secs();
                Change::Posted { who, story }
            }
            Read::Revoked(id) => Change::Revoked { who, id },
        }));
    }

    /// The updates a history sync carries: those of the last day, and whether each was viewed
    /// on the phone.
    pub(super) async fn history_statuses(&mut self, sync: &wa::HistorySync) {
        use wa::web_message_info::Status as Wire;
        let mut out = Vec::new();
        for info in &sync.status_v3_messages {
            let (Some(key), Some(message)) = (info.key.as_option(), info.message.as_option())
            else {
                continue;
            };
            if key.from_me == Some(true) {
                continue;
            }
            let poster = key.participant.as_deref().or(info.participant.as_deref());
            let (Some(id), Some(poster)) = (key.id.clone(), poster) else {
                continue;
            };
            let Some(read) = read(message) else {
                continue;
            };
            let Some(who) = self.address(poster).await else {
                continue;
            };
            out.push(Update::Story(match read {
                Read::Posted(mut story) => {
                    story.id = id;
                    story.ts = unix_secs(info.message_timestamp.unwrap_or(0));
                    story.seen = matches!(info.status, Some(Wire::READ | Wire::PLAYED));
                    Change::Posted { who, story }
                }
                Read::Revoked(id) => Change::Revoked { who, id },
            }));
        }
        self.emit(out);
    }

    /// A receipt on the status feed. Only this account viewing an update on another device
    /// matters here: who viewed this account's own updates isn't shown.
    pub(super) fn status_receipt(&self, receipt: &Receipt) {
        let viewed = matches!(
            receipt.r#type,
            ReceiptType::ReadSelf
                | ReceiptType::PlayedSelf
                | ReceiptType::Read
                | ReceiptType::Played
        );
        if receipt.source.is_from_me && viewed {
            let ids = receipt
                .message_ids
                .iter()
                .map(|id| id.to_string())
                .collect();
            self.emit(vec![Update::Story(Change::Seen { ids })]);
        }
    }

    /// Carries out what the window asks about status updates, beside the send queue.
    pub(super) fn story(&self, ask: Ask) {
        let (client, handle) = (self.client.clone(), self.handle.clone());
        match ask {
            Ask::Fetch {
                who,
                id,
                kind,
                media,
            } => {
                let (store, shared) = (self.store.clone(), self.shared.clone());
                self.shared
                    .spawn(fetch(client, handle, store, shared, (who, id, kind, media)));
            }
            Ask::Read { who, ids } => {
                let shared = self.shared.clone();
                self.shared.spawn(mark_read(client, shared, who, ids));
            }
        }
    }
}

/// Tells a poster their updates were viewed, unless the account turned read receipts off on
/// the phone: WhatsApp keeps status views private then, though the library would still send
/// the receipt.
async fn mark_read(client: Arc<Client>, shared: Arc<Shared>, who: String, ids: Vec<String>) {
    if client
        .persistence_manager()
        .get_device_snapshot()
        .read_receipts_disabled
    {
        return;
    }
    let Some(poster) = shared.wire(&who) else {
        return;
    };
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let sent = timeout(
        LOOKUP_TIMEOUT,
        client.mark_as_read(&Jid::status_broadcast(), Some(&poster), &ids),
    )
    .await;
    if !matches!(sent, Ok(Ok(()))) {
        note("a status read receipt failed");
    }
}

/// What an update's file is called in the media folder. The poster is part of the name: ids
/// are only unique per sender.
fn file_name(who: &str, id: &str, ext: &str) -> String {
    format!(
        "{FILE_PREFIX}{}-{}.{ext}",
        files::safe(who),
        files::safe(id)
    )
}

/// Fetches an update's photo or video into the media folder.
async fn fetch(
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
    (who, id, kind, media): (String, String, Kind, Media),
) {
    // If this is stopped with its session, the viewer shows the stand-in instead.
    let failed = {
        let (handle, id) = (handle.clone(), id.clone());
        Settle::new(move || handle.update(move |s, _| s.story_fetch_failed(&id)))
    };
    let _turn = shared.fetches.acquire().await;
    let saved = timeout(FILE_TIMEOUT, async {
        let (key, sha, enc) = (
            from_base64(&media.key)?,
            from_base64(&media.sha)?,
            from_base64(&media.enc)?,
        );
        let kind_of = if kind == Kind::Video {
            MediaType::Video
        } else {
            MediaType::Image
        };
        let from =
            DownloadParams::encrypted(media.path.clone(), &key, &sha, &enc, media.size, kind_of)
                .ok()?;
        let bytes = client
            .download(&from, DownloadLimits::default())
            .await
            .ok()?;
        let name = file_name(&who, &id, &files::extension(kind, &media.mime, None));
        let path = shared.folders.media.join(&name);
        write_file(&path, &bytes).ok()?;
        files::quarantine(&path);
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
                vec![Update::Story(Change::Fetched { who, id, media })],
            );
        }
        // Dropping `failed` says so.
        None => note("a status update couldn't be fetched"),
    }
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::waproto::protobuf::MessageField;

    use super::*;

    #[test]
    fn a_text_update_keeps_its_colour_ink_and_face() {
        use wa::message::extended_text_message::FontType;
        let mut written = wa::message::ExtendedTextMessage::default();
        written.text = Some("God søndag".into());
        written.background_argb = Some(0xFF2E4A3B);
        written.text_argb = Some(0xFFFFFFFF);
        written.font = Some(FontType::FB_SCRIPT);
        let mut wire = wa::Message::default();
        wire.extended_text_message = MessageField::some(written);
        let Some(Read::Posted(story)) = read(&wire) else {
            panic!("a text update");
        };
        assert_eq!(story.kind, Kind::Text);
        assert_eq!(story.text, "God søndag");
        assert_eq!(
            (story.background, story.ink, story.font),
            (Some(0xFF2E4A3B), Some(0xFFFFFFFF), Font::Script)
        );
    }

    #[test]
    fn a_photo_keeps_its_caption_and_file_and_a_deletion_names_its_update() {
        let mut image = wa::message::ImageMessage::default();
        image.caption = Some("Havnen i morges".into());
        image.direct_path = Some("/v/t62.7118-24/status.enc".into());
        image.width = Some(1080);
        image.height = Some(1920);
        let mut wire = wa::Message::default();
        wire.image_message = MessageField::some(image);
        let Some(Read::Posted(story)) = read(&wire) else {
            panic!("a photo update");
        };
        assert_eq!(
            (story.kind, story.text.as_str()),
            (Kind::Photo, "Havnen i morges")
        );
        let media = story.media.expect("its file");
        assert_eq!(
            (media.path.as_str(), media.w, media.h),
            ("/v/t62.7118-24/status.enc", 1080, 1920)
        );

        let mut protocol = wa::message::ProtocolMessage::default();
        protocol.r#type = Some(wa::message::protocol_message::Type::REVOKE);
        let mut key = wa::MessageKey::default();
        key.id = Some("3EB0STATUS".into());
        protocol.key = MessageField::some(key);
        let mut revoke = wa::Message::default();
        revoke.protocol_message = MessageField::some(protocol);
        assert_eq!(read(&revoke), Some(Read::Revoked("3EB0STATUS".into())));
    }

    #[test]
    fn a_voice_update_or_a_reaction_is_left_out() {
        let mut audio = wa::message::AudioMessage::default();
        audio.ptt = Some(true);
        let mut wire = wa::Message::default();
        wire.audio_message = MessageField::some(audio);
        assert_eq!(read(&wire), None);
        let mut blank = wa::Message::default();
        blank.conversation = Some("  ".into());
        assert_eq!(read(&blank), None);
    }

    #[test]
    fn files_of_different_posters_never_share_a_name() {
        let a = file_name("4520112233@s.whatsapp.net", "3EB0", "jpg");
        let b = file_name("4526778899@s.whatsapp.net", "3EB0", "jpg");
        assert_ne!(a, b);
        assert!(a.starts_with(FILE_PREFIX));
    }
}
