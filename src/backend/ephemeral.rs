//! Disappearing messages and view-once media on the wire: the timer a message carries both
//! ways, a chat's timer as WhatsApp reports it and as this account sets it, and view-once
//! photos, videos and voice messages both ways.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rune::AppHandle;
use tokio::time::timeout;
use whatsapp_rust::Jid;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::types::events::{GroupUpdate, UnavailableType, UndecryptableMessage};
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::ephemeral::{Change, Ephemeral, Once};
use crate::model::{Kind, Media, Message, State, Status, Update};
use crate::store::Store;

use super::protocol::is_chat;
use super::send::address;
use super::session::Session;
use super::{LOOKUP_TIMEOUT, emit, note};

/// How long setting a chat's timer may take.
const SET_TIMEOUT: Duration = Duration::from_secs(60);

/// What a message (arriving, or from history) carries about leaving: the timer in its
/// context, and whether it is a view-once photo, video or voice message. One whose file
/// WhatsApp didn't pass on opens only on the phone.
pub(super) fn of(message: &wa::Message, kind: Kind, media: Option<&Media>) -> Ephemeral {
    let here = media.is_some_and(|m| !m.path.is_empty() && !m.key.is_empty());
    let once = (message.is_view_once()
        && matches!(kind, Kind::Photo | Kind::Video | Kind::Voice | Kind::Audio))
    .then_some(if here { Once::Waiting } else { Once::Phone });
    Ephemeral {
        timer: message
            .get_base_message()
            .get_ephemeral_expiration()
            .unwrap_or(0),
        once,
    }
}

/// Puts a message's timer on it as it goes out, where WhatsApp wants it: its context's
/// expiration, so every phone in the chat deletes it in time too. The library leaves this
/// to the app.
pub(super) fn stamp(wire: &mut wa::Message, message: &Message) {
    if message.ephemeral.timer > 0 && !wire.set_ephemeral_expiration(message.ephemeral.timer) {
        note("a message that can't carry the chat's timer");
    }
}

/// Makes an uploaded photo, video or voice message open once: the flag WhatsApp reads, and no
/// preview picture. This account can't open it again either, so the copy kept in the media
/// folder goes.
pub(super) fn seal(wire: &mut wa::Message, stored: &mut Media, folder: &Path) {
    if let Some(image) = wire.image_message.as_option_mut() {
        image.view_once = Some(true);
        image.jpeg_thumbnail = None;
    }
    if let Some(video) = wire.video_message.as_option_mut() {
        video.view_once = Some(true);
        video.jpeg_thumbnail = None;
    }
    if let Some(audio) = wire.audio_message.as_option_mut() {
        audio.view_once = Some(true);
    }
    stored.thumb = None;
    // A name is the kept copy; a full path is the person's own file, and stays.
    if let Some(kept) = stored.file.take()
        && Path::new(&kept).is_relative()
    {
        let _ = std::fs::remove_file(folder.join(kept));
    }
}

/// Whether an address is this account's own.
fn mine(client: &Client, jid: &Jid) -> bool {
    [client.pn(), client.lid()]
        .into_iter()
        .flatten()
        .any(|me| me.user == jid.user)
}

impl Session {
    /// A group's timer changed: kept, with a quiet line that names who changed it.
    pub(super) async fn group_timer(&mut self, group: &GroupUpdate) -> Option<Update> {
        let GroupNotificationAction::Ephemeral { expiration, .. } = &*group.action else {
            return None;
        };
        let from_me = group
            .participant
            .as_ref()
            .is_some_and(|p| mine(&self.client, p));
        let sender = match &group.participant {
            Some(who) if !from_me => Some(self.person(who, group.participant_pn.as_ref()).await),
            _ => None,
        };
        let ts = group.timestamp.as_secs();
        let chat = group.group_jid.to_non_ad_string();
        let notice = group
            .notification_id
            .clone()
            .unwrap_or_else(|| format!("{chat}-{ts}"));
        Some(Update::Timer {
            chat,
            secs: *expiration,
            change: Some(Change {
                id: format!("{notice}-{}", group.action_index),
                from_me,
                sender,
                ts,
            }),
        })
    }

    /// A view-once message WhatsApp gives only to the phone: it arrives here as a notice with
    /// nothing in it, and shows as a chip that says where to open it.
    pub(super) async fn view_once_elsewhere(
        &mut self,
        notice: &UndecryptableMessage,
    ) -> Option<Update> {
        let info = &notice.info;
        let source = &info.source;
        if notice.unavailable_type != UnavailableType::ViewOnce
            || info.is_status_stanza
            || !is_chat(&source.chat)
        {
            return None;
        }
        let group = source.chat.is_group();
        let from_me = source.is_from_me;
        let chat = if group {
            source.chat.to_non_ad_string()
        } else {
            let alt = if from_me {
                source.recipient_alt.as_ref()
            } else {
                source.sender_alt.as_ref()
            };
            self.person(&source.chat, alt).await
        };
        let sender = if group && !from_me {
            Some(
                self.person(&source.sender, source.sender_alt.as_ref())
                    .await,
            )
        } else {
            None
        };
        Some(Update::Message {
            chat,
            message: Message {
                id: info.id.to_string(),
                from_me,
                sender,
                kind: Kind::Other,
                ts: info.timestamp.as_secs(),
                status: if from_me {
                    Status::Sent
                } else {
                    Status::Delivered
                },
                ephemeral: Ephemeral {
                    timer: 0,
                    once: Some(Once::Phone),
                },
                ..Message::default()
            },
        })
    }
}

/// Asks WhatsApp for a group's timer and whether this account may change it: anyone in the
/// group may, unless only admins edit its settings.
pub(super) async fn ask(client: Arc<Client>, handle: AppHandle<State>, chat: String) {
    let Ok(jid) = chat.parse::<Jid>() else {
        return;
    };
    let Ok(Ok(group)) = timeout(LOOKUP_TIMEOUT, client.groups().fetch_metadata(&jid)).await else {
        note("a group's timer couldn't be asked for");
        return;
    };
    let secs = group
        .ephemeral
        .as_ref()
        .and_then(|e| e.expiration)
        .unwrap_or(0);
    let admin = group.participants.iter().any(|p| {
        p.is_admin()
            && [Some(&p.jid), p.phone_number.as_ref(), p.lid.as_ref()]
                .into_iter()
                .flatten()
                .any(|jid| mine(&client, jid))
    });
    let may = !group.is_locked || admin;
    handle.update(move |s, _| s.group_answered(&chat, secs, may));
}

/// Sets a chat's timer on WhatsApp: a group's through the group, a person's with the message
/// that tells their phone. The window shows it already; if WhatsApp refuses, the timer goes
/// back to what it was.
pub(super) async fn set_timer(
    client: &Client,
    handle: &AppHandle<State>,
    store: &Store,
    (chat, secs, was, change): (String, u32, u32, Change),
) {
    store.append(vec![Update::Timer {
        chat: chat.clone(),
        secs,
        change: Some(change),
    }]);
    let Some(to) = address(&chat) else {
        return;
    };
    let done = if to.is_group() {
        let groups = client.groups();
        let set = groups.set_ephemeral(to, secs);
        matches!(timeout(SET_TIMEOUT, set).await, Ok(Ok(())))
    } else {
        let set = client.set_chat_disappearing_timer(to, secs);
        matches!(timeout(SET_TIMEOUT, set).await, Ok(Ok(_)))
    };
    if !done {
        note("the timer couldn't be set");
        emit(
            handle,
            store,
            vec![Update::Timer {
                chat,
                secs: was,
                change: None,
            }],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::protocol::{Content, content, text_message};
    use crate::pictures::to_base64;
    use whatsapp_rust::waproto::protobuf::MessageField;

    const WEEK: u32 = 7 * 86_400;

    fn photo(view_once: Option<bool>) -> wa::Message {
        let mut image = wa::message::ImageMessage::default();
        image.direct_path = Some("/v/t62.7118-24/once.enc".into());
        image.media_key = Some(vec![1; 32]);
        image.file_sha256 = Some(vec![2; 32]);
        image.file_enc_sha256 = Some(vec![3; 32]);
        image.mimetype = Some("image/jpeg".into());
        image.jpeg_thumbnail = Some(b"jpeg".to_vec());
        image.view_once = view_once;
        let mut wire = wa::Message::default();
        wire.image_message = MessageField::some(image);
        wire
    }

    fn wrapped(inner: wa::Message, v2: bool) -> wa::Message {
        let mut future = wa::message::FutureProofMessage::default();
        future.message = MessageField::some(inner);
        let mut wire = wa::Message::default();
        if v2 {
            wire.view_once_message_v2 = MessageField::some(future);
        } else {
            wire.ephemeral_message = MessageField::some(future);
        }
        wire
    }

    fn read(wire: &wa::Message) -> (Kind, Ephemeral) {
        match content(wire) {
            Some(Content::New { kind, media, .. }) => (kind, of(wire, kind, media.as_ref())),
            _ => panic!("not a new message"),
        }
    }

    #[test]
    fn a_timer_setting_reads_as_the_chats_new_timer() {
        let mut protocol = wa::message::ProtocolMessage::default();
        protocol.r#type = Some(wa::message::protocol_message::Type::EPHEMERAL_SETTING);
        protocol.ephemeral_expiration = Some(WEEK);
        let mut wire = wa::Message::default();
        wire.protocol_message = MessageField::some(protocol.clone());
        assert!(matches!(
            content(&wire),
            Some(Content::Timer { secs: WEEK })
        ));
        // Turned off: no length at all, or zero.
        protocol.ephemeral_expiration = None;
        wire.protocol_message = MessageField::some(protocol);
        assert!(matches!(content(&wire), Some(Content::Timer { secs: 0 })));
    }

    #[test]
    fn a_message_in_a_timed_chat_reads_with_its_timer() {
        let mut context = wa::ContextInfo::default();
        context.expiration = Some(WEEK);
        let wire = wrapped(text_message("Hej", Some(context)), false);
        assert_eq!(
            read(&wire),
            (
                Kind::Text,
                Ephemeral {
                    timer: WEEK,
                    once: None
                }
            )
        );
        assert_eq!(read(&text_message("Hej", None)).1, Ephemeral::default());
    }

    #[test]
    fn view_once_media_reads_as_once_inline_or_wrapped() {
        let waiting = Ephemeral {
            timer: 0,
            once: Some(Once::Waiting),
        };
        assert_eq!(read(&photo(Some(true))), (Kind::Photo, waiting.clone()));
        assert_eq!(read(&wrapped(photo(None), true)), (Kind::Photo, waiting));
        assert_eq!(read(&photo(None)).1, Ephemeral::default());
        // One without its file's keys opens only on the phone.
        let mut bare = photo(Some(true));
        if let Some(image) = bare.image_message.as_option_mut() {
            image.media_key = None;
        }
        assert_eq!(read(&bare).1.once, Some(Once::Phone));
    }

    #[test]
    fn a_message_going_out_carries_its_chats_timer() {
        let timed = Message {
            ephemeral: Ephemeral {
                timer: WEEK,
                once: None,
            },
            ..Message::default()
        };
        // Plain text becomes text with a context, as WhatsApp sends it.
        let mut wire = text_message("Hej", None);
        stamp(&mut wire, &timed);
        assert_eq!(wire.get_ephemeral_expiration(), Some(WEEK));
        assert_eq!(wire.text_content(), Some("Hej"));
        // A reply keeps what it quotes.
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("quoted".into());
        let mut reply = text_message("Ja", Some(context));
        stamp(&mut reply, &timed);
        let back = reply.context_info().expect("a context");
        assert_eq!(
            (back.expiration, back.stanza_id.as_deref()),
            (Some(WEEK), Some("quoted"))
        );
        // A photo too, and nothing changes in a chat without a timer.
        let mut picture = photo(None);
        stamp(&mut picture, &timed);
        assert_eq!(picture.get_ephemeral_expiration(), Some(WEEK));
        let mut plain = text_message("Hej", None);
        stamp(&mut plain, &Message::default());
        assert_eq!(plain, text_message("Hej", None));
    }

    #[test]
    fn a_view_once_send_is_flagged_has_no_preview_and_keeps_no_copy() {
        let dir = std::env::temp_dir().join(format!("whatsapp-rune-seal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        std::fs::write(dir.join("kept.jpg"), b"jpeg").expect("a copy");
        let mut wire = photo(None);
        let mut stored = Media {
            file: Some("kept.jpg".into()),
            thumb: Some(to_base64(b"jpeg")),
            ..Media::default()
        };
        seal(&mut wire, &mut stored, &dir);
        let image = wire.image_message.as_option().expect("a photo");
        assert_eq!(image.view_once, Some(true));
        assert!(image.jpeg_thumbnail.is_none());
        assert!(stored.file.is_none() && stored.thumb.is_none());
        assert!(!dir.join("kept.jpg").exists());
        assert_eq!(
            read(&wire),
            (
                Kind::Photo,
                Ephemeral {
                    timer: 0,
                    once: Some(Once::Waiting)
                }
            )
        );
        // The person's own file, sent when no copy could be kept, stays where it is.
        let own = dir.join("own.jpg");
        std::fs::write(&own, b"jpeg").expect("a file");
        let mut stored = Media {
            file: Some(own.to_string_lossy().into_owned()),
            ..Media::default()
        };
        seal(&mut photo(None), &mut stored, &dir);
        assert!(own.exists());
        let _ = std::fs::remove_dir_all(dir);
    }
}
