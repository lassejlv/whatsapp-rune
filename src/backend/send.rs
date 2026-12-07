//! Sending one message: where it goes, what it carries, and one more try when the person's
//! security code changed.

use std::sync::Arc;

use whatsapp_rust::Jid;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::proto_helpers::build_quote_context;
use whatsapp_rust::waproto::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::model::{Detail, Kind, Media, Message, Quote, Update};

use super::media::attach;
use super::protocol::{contacts_message, gif_message, sticker_message, text_message};
use super::{Shared, note};

/// Where a message, and an edit, deletion or reaction of one, is sent: the chat's own
/// address, as the app names it. Edits and deletions name their message by this address
/// (the raw calls put it in the message key), so it has to be the one the message went to.
/// [`Shared::wire`] is for answering what arrived: it can give a hidden address the
/// contact wrote from, which is not where this app's messages went.
pub(super) fn address(chat: &str) -> Option<Jid> {
    chat.parse().ok()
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
/// where the file went. What else the send taught (a poll's key) goes in `learned`, to follow
/// the message's new id.
pub(super) async fn deliver(
    client: &Arc<Client>,
    shared: &Shared,
    chat: &str,
    message: &Message,
    changed: &mut bool,
    learned: &mut Vec<Update>,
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
        (
            Kind::Poll,
            _,
            Some(Detail::Poll {
                options, choose, ..
            }),
        ) => {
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
            let id = created.send_result().message_id.to_string();
            learned.push(super::polls::made(chat, &id, &created));
            return Some((id, None));
        }
        (Kind::Sticker, Some(media), _) => (sticker_message(media, context)?, None),
        // A GIF picked from the chats goes out under the keys it has; a forwarded one, which
        // has only its file, is uploaded again below.
        (Kind::Video, Some(media), _) if media.gif && !media.key.is_empty() => {
            (gif_message(media, context)?, None)
        }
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
