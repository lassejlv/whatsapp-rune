//! WhatsApp's protocol messages: read into what a chat shows, and built from what the app sends.

use whatsapp_rust::Jid;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::model::{Card, Detail, Kind, Media, Update};
use crate::pictures::{from_base64, to_base64};

use super::now;

/// What a protocol message means for a chat.
// One lives only while a message is read, so the big variant costs nothing worth boxing.
#[allow(clippy::large_enum_variant)]
pub(super) enum Content {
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
    /// An answer to a poll, sealed to it.
    Vote(super::polls::Ballot),
    /// The chat's disappearing-messages timer was set, in seconds (0 for off).
    Timer {
        secs: u32,
    },
}

/// The latest time a message may claim: the end of year 9999. Later ones are garbage, and
/// would overflow as milliseconds (an earlier-messages request asks in milliseconds).
const LATEST: u64 = 253_402_300_799;

/// A timestamp from WhatsApp, in Unix seconds, kept to a sane range.
pub(super) fn unix_secs(ts: u64) -> i64 {
    ts.min(LATEST) as i64
}

/// When a mute ends, in Unix seconds. WhatsApp gives it in seconds or milliseconds, and a
/// negative number for a chat muted for good.
pub(super) fn muted_until(end: i64) -> i64 {
    match end {
        i64::MIN..0 => i64::MAX,
        100_000_000_000.. => end / 1000,
        _ => end,
    }
}

/// When a chat was pinned, in Unix seconds, from the time the pin carried; now when it carried
/// none. Never 0, which means unpinned.
pub(super) fn pinned_at(at: Option<i64>) -> i64 {
    match at {
        Some(at) if at > 0 => unix_secs(at as u64),
        _ => now(),
    }
    .max(1)
}

/// Whether an address is a conversation this app shows: a person or a group, not a status
/// feed, channel or broadcast list.
pub(super) fn is_chat(jid: &Jid) -> bool {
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

/// Reads a protocol message as something a chat shows, or a vote in a poll. `None` for what
/// it doesn't show: key exchanges and other bookkeeping.
pub(super) fn content(message: &wa::Message) -> Option<Content> {
    use wa::message::protocol_message::Type;
    let m = message.get_base_message();
    if let Some(protocol) = m.protocol_message.as_option() {
        // Unlike the others, a new timer names no message.
        if protocol.r#type == Some(Type::EPHEMERAL_SETTING) {
            let secs = protocol.ephemeral_expiration.unwrap_or(0);
            return Some(Content::Timer { secs });
        }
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
    if let Some(ballot) = super::polls::ballot(m) {
        return Some(Content::Vote(ballot));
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
        // A link's preview comes as the sender's phone made it; nothing is fetched here.
        return Some(Content::New {
            kind: Kind::Text,
            text: text.to_owned(),
            media: None,
            detail: super::links::preview_of(m).map(|p| Box::new(Detail::Link(p))),
        });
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
            gif: video.gif_playback == Some(true),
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
        // Its secret and maker are filled in where who sent it is known.
        return detailed(
            Kind::Poll,
            some(&poll.name),
            Detail::Poll {
                options,
                choose,
                votes: Vec::new(),
                key: None,
            },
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

/// The addresses a message mentions, from its ContextInfo.mentioned_jid; for an edit, those
/// of the message it changes to. The text has each as "@" and its user part.
pub(super) fn mentioned(message: &wa::Message) -> Vec<Jid> {
    let edited = message
        .get_base_message()
        .protocol_message
        .as_option()
        .and_then(|p| p.edited_message.as_option());
    edited
        .unwrap_or(message)
        .context_info()
        .map(|c| {
            c.mentioned_jid
                .iter()
                .filter_map(|j| j.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Whether a message arrived marked as passed on from another chat.
pub(super) fn forwarded(message: &wa::Message) -> bool {
    message
        .context_info()
        .is_some_and(|c| c.is_forwarded == Some(true))
}

pub(super) fn text_message(text: &str, context: Option<wa::ContextInfo>) -> wa::Message {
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

/// A GIF sent again under the keys it already has on WhatsApp's servers: a silent video that
/// loops.
pub(super) fn gif_message(media: &Media, context: Option<wa::ContextInfo>) -> Option<wa::Message> {
    let mut video = wa::message::VideoMessage::default();
    video.direct_path = Some(media.path.clone());
    video.media_key = Some(from_base64(&media.key)?);
    video.file_sha256 = Some(from_base64(&media.sha)?);
    video.file_enc_sha256 = Some(from_base64(&media.enc)?);
    video.file_length = Some(media.size);
    video.mimetype = Some(media.mime.clone()).filter(|m| !m.is_empty());
    video.width = Some(media.w).filter(|w| *w > 0);
    video.height = Some(media.h).filter(|h| *h > 0);
    video.seconds = Some(media.secs).filter(|s| *s > 0);
    video.jpeg_thumbnail = media.thumb.as_deref().and_then(from_base64);
    video.gif_playback = Some(true);
    video.context_info = context.map(MessageField::some).unwrap_or_default();
    let mut wire = wa::Message::default();
    wire.video_message = MessageField::some(video);
    Some(wire)
}

/// A favourite sticker as another device made it one: its file's keys, its checksum (the
/// favourite's identity) and when. `None` when it carries too little to send or fetch.
pub(super) fn favorite_sticker(
    favorite: &whatsapp_rust::wacore::types::events::FavoriteStickerUpdate,
) -> Option<Update> {
    let action = &favorite.action;
    let on = action.is_favorite?;
    let media = Media {
        path: action.direct_path.clone().unwrap_or_default(),
        key: action
            .media_key
            .as_deref()
            .map(to_base64)
            .unwrap_or_default(),
        sha: favorite.filehash.clone(),
        enc: action
            .file_enc_sha256
            .as_deref()
            .map(to_base64)
            .unwrap_or_default(),
        size: action.file_length.unwrap_or(0),
        mime: action.mimetype.clone().unwrap_or_default(),
        w: action.width.unwrap_or(0),
        h: action.height.unwrap_or(0),
        ..Media::default()
    };
    if on && (media.path.is_empty() || media.key.is_empty() || action.is_lottie == Some(true)) {
        return None;
    }
    let at = if on {
        unix_secs(favorite.timestamp.as_secs() as u64).max(1)
    } else {
        0
    };
    Some(Update::Favorite {
        kind: Kind::Sticker,
        media,
        at,
    })
}

/// What tells WhatsApp a sticker became a favourite, or no longer is.
pub(super) fn sticker_action(media: &Media, favorite: bool) -> wa::SyncActionValue {
    let mut sticker = wa::sync_action_value::StickerAction::default();
    sticker.direct_path = Some(media.path.clone()).filter(|p| !p.is_empty());
    sticker.media_key = from_base64(&media.key);
    sticker.file_enc_sha256 = from_base64(&media.enc);
    sticker.mimetype = Some(media.mime.clone()).filter(|m| !m.is_empty());
    sticker.width = Some(media.w).filter(|w| *w > 0);
    sticker.height = Some(media.h).filter(|h| *h > 0);
    sticker.file_length = Some(media.size).filter(|s| *s > 0);
    sticker.is_favorite = Some(favorite);
    let mut value = wa::SyncActionValue::default();
    value.sticker_action = MessageField::some(sticker);
    value.timestamp = Some(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64),
    );
    value
}

/// A sticker sent again under the keys it already has on WhatsApp's servers.
pub(super) fn sticker_message(
    media: &Media,
    context: Option<wa::ContextInfo>,
) -> Option<wa::Message> {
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
pub(super) fn contacts_message(
    name: &str,
    cards: &[Card],
    context: Option<wa::ContextInfo>,
) -> wa::Message {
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

    fn keyed() -> Media {
        Media {
            path: "/v/t62.7161-24/gif.enc".into(),
            key: to_base64(&[1u8; 32]),
            sha: to_base64(&[2u8; 32]),
            enc: to_base64(&[3u8; 32]),
            size: 182_000,
            mime: "video/mp4".into(),
            w: 320,
            h: 240,
            secs: 3,
            thumb: Some(to_base64(b"jpeg")),
            gif: true,
            ..Media::default()
        }
    }

    #[test]
    fn a_gif_goes_out_under_its_keys_and_reads_back_as_a_gif() {
        let media = keyed();
        let wire = gif_message(&media, None).expect("a GIF");
        let video = wire.video_message.as_option().expect("set");
        assert_eq!(video.gif_playback, Some(true));
        assert_eq!(video.media_key.as_deref(), Some(&[1u8; 32][..]));
        assert_eq!(video.jpeg_thumbnail.as_deref(), Some(&b"jpeg"[..]));
        let Some(Content::New {
            kind,
            media: Some(back),
            ..
        }) = content(&wire)
        else {
            panic!("a message with a file");
        };
        assert_eq!(kind, Kind::Video);
        assert!(back.gif, "it stays a GIF");
        assert_eq!((back.path, back.w, back.h), (media.path, 320, 240));
    }

    #[test]
    fn a_favourite_sticker_from_the_phone_becomes_one_here_and_goes_back_the_same() {
        use whatsapp_rust::wacore::types::events::FavoriteStickerUpdate;
        let media = Media {
            mime: "image/webp".into(),
            w: 512,
            h: 512,
            gif: false,
            thumb: None,
            secs: 0,
            ..keyed()
        };
        let mut action = sticker_action(&media, true)
            .sticker_action
            .take()
            .expect("set");
        assert_eq!(action.is_favorite, Some(true));
        assert_eq!(action.direct_path.as_deref(), Some(media.path.as_str()));
        let update = |action: &wa::sync_action_value::StickerAction| {
            FavoriteStickerUpdate::builder()
                .filehash(media.sha.clone())
                .timestamp(whatsapp_rust::wacore::time::from_secs(1_700_000_000).unwrap())
                .action(Box::new(action.clone()))
                .from_full_sync(true)
                .build()
        };
        match favorite_sticker(&update(&action)) {
            Some(Update::Favorite {
                kind,
                media: back,
                at,
            }) => {
                assert_eq!((kind, at), (Kind::Sticker, 1_700_000_000));
                assert_eq!(
                    (back.path.as_str(), back.key.as_str(), back.sha.as_str()),
                    (media.path.as_str(), media.key.as_str(), media.sha.as_str())
                );
                assert_eq!((back.w, back.size), (512, media.size));
            }
            other => panic!("a favourite, not {other:?}"),
        }
        action.is_favorite = Some(false);
        assert!(matches!(
            favorite_sticker(&update(&action)),
            Some(Update::Favorite { at: 0, .. })
        ));
        action.is_lottie = Some(true);
        action.is_favorite = Some(true);
        assert!(
            favorite_sticker(&update(&action)).is_none(),
            "an animated one this app can't draw"
        );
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
                    votes: Vec::new(),
                    key: None,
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

    #[test]
    fn mentions_are_read_from_a_message_and_from_an_edit_of_it() {
        let mut context = wa::ContextInfo::default();
        context.mentioned_jid = vec![
            "4526778899@s.whatsapp.net".into(),
            "88112233445566@lid".into(),
        ];
        let wire = text_message("@4526778899 og @88112233445566", Some(context.clone()));
        let read: Vec<String> = mentioned(&wire).iter().map(|j| j.to_string()).collect();
        assert_eq!(read, ["4526778899@s.whatsapp.net", "88112233445566@lid"]);
        assert_eq!(
            detail_of(&wire).1,
            "@4526778899 og @88112233445566",
            "the text keeps the numbers"
        );

        // An edit's mentions are those of the message it changes to.
        let mut key = wa::MessageKey::default();
        key.id = Some("3EB0EDITED".into());
        let mut protocol = wa::message::ProtocolMessage::default();
        protocol.r#type = Some(wa::message::protocol_message::Type::MESSAGE_EDIT);
        protocol.key = MessageField::some(key);
        protocol.edited_message = MessageField::some(text_message("@4526778899", Some(context)));
        let mut edit = wa::Message::default();
        edit.protocol_message = MessageField::some(protocol);
        assert_eq!(mentioned(&edit).len(), 2);
        assert!(mentioned(&text_message("Hej", None)).is_empty());
    }
}
