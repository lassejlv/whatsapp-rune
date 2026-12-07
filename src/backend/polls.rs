//! Polls on the wire: the secret a poll comes with, the votes sealed to it, and answering one.
//! Votes are sealed and opened by the library's poll crypto. The window keeps the polls, so a
//! vote that arrives goes there first, and comes back with its poll's key to be opened here.

use std::sync::Arc;

use rune::AppHandle;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::poll::compute_option_hash;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::wacore::types::message::MessageInfo;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{CreatedPoll, Jid, PollVoteCiphertext};

use crate::model::{Detail, ME, State, Update};
use crate::pictures::{from_base64, to_base64};
use crate::polls::{Opening, PollKey, Sealed};
use crate::store::Store;

use super::send::address;
use super::session::Session;
use super::{emit, note};

/// How many bytes a message's secret has.
const SECRET: usize = 32;

/// A vote as its protocol message carries it: the poll it answers, and the answer, sealed.
pub(super) struct Ballot {
    poll: String,
    payload: Vec<u8>,
    iv: Vec<u8>,
    /// When it was cast, Unix milliseconds, when it says.
    at: Option<i64>,
}

/// Reads a vote in a poll.
pub(super) fn ballot(m: &wa::Message) -> Option<Ballot> {
    let update = m.poll_update_message.as_option()?;
    let poll = update.poll_creation_message_key.as_option()?.id.clone()?;
    let vote = update.vote.as_option()?;
    Some(Ballot {
        poll,
        payload: vote.enc_payload.clone()?,
        iv: vote.enc_iv.clone()?,
        at: update.sender_timestamp_ms.filter(|ms| *ms > 0),
    })
}

/// The secret a message was sent with, which a poll's votes are sealed to: on the message
/// itself, or on the one inside its wrapper (a disappearing message's).
fn secret_of(message: &wa::Message) -> Option<&[u8]> {
    fn own(m: &wa::Message) -> Option<&[u8]> {
        m.message_context_info
            .as_option()
            .and_then(|c| c.message_secret.as_deref())
            .filter(|s| s.len() == SECRET)
    }
    own(message).or_else(|| own(message.get_base_message()))
}

fn key(secret: &[u8], creator: &Jid) -> PollKey {
    PollKey {
        secret: to_base64(secret),
        creator: creator.to_non_ad_string(),
    }
}

/// Gives a poll arriving now what its votes are sealed with: the secret it came with, and
/// `creator`, who sent it, as WhatsApp addressed them.
pub(super) fn keep_key(detail: &mut Option<Box<Detail>>, message: &wa::Message, creator: &Jid) {
    if let Some(Detail::Poll { key: kept, .. }) = detail.as_deref_mut()
        && let Some(secret) = secret_of(message)
        && !creator.user.is_empty()
    {
        *kept = Some(key(secret, creator));
    }
}

/// The key of a poll this device just made, under the id WhatsApp gave it.
pub(super) fn made(chat: &str, id: &str, created: &CreatedPoll) -> Update {
    Update::PollKey {
        chat: chat.to_owned(),
        id: id.to_owned(),
        key: key(created.secret().as_bytes(), created.creator()),
    }
}

/// The options a vote picked, by place, from the hashes it names them by.
fn picked(options: &[String], hashes: &[Vec<u8>]) -> Vec<u32> {
    options
        .iter()
        .enumerate()
        .filter(|(_, name)| {
            let hash = compute_option_hash(name);
            hashes.iter().any(|h| h.as_slice() == hash)
        })
        .map(|(i, _)| i as u32)
        .collect()
}

impl Session {
    /// A vote arriving now, handed to the window, which has the poll it answers. `sender` is
    /// who cast it as the app names them; the seal is keyed to their address as WhatsApp gave
    /// it. One cast on another of this account's devices is this account's.
    pub(super) fn vote_came(
        &self,
        chat: String,
        sender: Option<String>,
        info: &MessageInfo,
        ballot: Ballot,
    ) {
        let source = &info.source;
        let sealed = Sealed {
            chat,
            poll: ballot.poll,
            who: match sender {
                Some(sender) if !source.is_from_me => sender,
                _ => ME.to_owned(),
            },
            voter: source.sender.to_non_ad_string(),
            payload: ballot.payload,
            iv: ballot.iv,
            at: ballot
                .at
                .unwrap_or_else(|| info.timestamp.as_secs().saturating_mul(1000)),
        };
        self.handle.update(move |s, _| s.votes_came(vec![sealed]));
    }

    /// A poll from history: what its votes are sealed with, and the answers it had, which the
    /// phone already opened. They become updates that follow the chat's history. `chat` is
    /// the chat's address as WhatsApp gave it, and as the app names it.
    pub(super) async fn history_poll(
        &mut self,
        (jid, chat): (&Jid, &str),
        info: &wa::WebMessageInfo,
        detail: &mut Option<Box<Detail>>,
        votes: &mut Vec<Update>,
    ) {
        let Some(Detail::Poll {
            options, key: kept, ..
        }) = detail.as_deref_mut()
        else {
            return;
        };
        let (Some(wire), Some(message)) = (info.key.as_option(), info.message.as_option()) else {
            return;
        };
        let Some(id) = wire.id.clone() else {
            return;
        };
        let group = jid.is_group();
        let from_me = wire.from_me == Some(true);
        // Who made it, as WhatsApp addressed them: the seal is keyed to that.
        let named = wire
            .participant
            .as_deref()
            .or(info.participant.as_deref())
            .and_then(|p| p.parse::<Jid>().ok());
        let creator = if group && named.is_some() {
            named
        } else if from_me {
            self.own_address(jid)
        } else if group {
            None
        } else {
            Some(jid.clone())
        };
        let secret =
            secret_of(message).or(info.message_secret.as_deref().filter(|s| s.len() == SECRET));
        if let (Some(secret), Some(creator)) = (secret, &creator) {
            *kept = Some(key(secret, creator));
        }
        let options = options.clone();
        for update in &info.poll_updates {
            let Some(vote) = update.vote.as_option() else {
                continue;
            };
            let by = update.poll_update_message_key.as_option();
            let who = if by.and_then(|k| k.from_me) == Some(true) {
                Some(ME.to_owned())
            } else if !group {
                Some(chat.to_owned())
            } else if let Some(who) = by.and_then(|k| k.participant.as_deref()) {
                self.address(who).await
            } else {
                None
            };
            let Some(who) = who else {
                continue;
            };
            votes.push(Update::Vote {
                chat: chat.to_owned(),
                id: id.clone(),
                who,
                picked: picked(&options, &vote.selected_options),
                at: update
                    .sender_timestamp_ms
                    .or(update.server_timestamp_ms)
                    .unwrap_or(0),
            });
        }
    }

    /// This account's address in the kind a chat is addressed in: hidden, or a phone number.
    fn own_address(&self, chat: &Jid) -> Option<Jid> {
        let (pn, lid) = (self.client.pn(), self.client.lid());
        if chat.is_lid() {
            lid.or(pn)
        } else {
            pn.or(lid)
        }
    }
}

/// Opens sealed votes with their polls' keys, and hands on the answers they hold.
pub(super) async fn open(
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    votes: Vec<Opening>,
) {
    let polls = client.polls();
    let mut updates = Vec::new();
    for Opening { vote, key, options } in votes {
        let (Some(secret), Ok(creator), Ok(voter)) = (
            from_base64(&key.secret),
            key.creator.parse::<Jid>(),
            vote.voter.parse::<Jid>(),
        ) else {
            continue;
        };
        let sealed = PollVoteCiphertext {
            enc_payload: &vote.payload,
            enc_iv: &vote.iv,
        };
        // The library also tries the voter's and the maker's other address, should one of
        // them have moved to a hidden one since.
        match polls
            .decrypt_vote_raw(sealed, &secret, &vote.poll, &creator, &voter)
            .await
        {
            Ok(hashes) => updates.push(Update::Vote {
                chat: vote.chat,
                id: vote.poll,
                who: vote.who,
                picked: picked(&options, &hashes),
                at: vote.at,
            }),
            Err(_) => note("a vote couldn't be opened"),
        }
    }
    emit(&handle, &store, updates);
}

/// Answers a poll, as the window already shows: logged, then sealed and sent. True when
/// WhatsApp took it.
pub(super) async fn vote(
    client: &Client,
    store: &Store,
    (chat, id): (String, String),
    key: PollKey,
    (picked, names): (Vec<u32>, Vec<String>),
    at: i64,
) -> bool {
    store.append(vec![Update::Vote {
        chat: chat.clone(),
        id: id.clone(),
        who: ME.to_owned(),
        picked,
        at,
    }]);
    let (Some(to), Some(secret), Ok(creator)) = (
        address(&chat),
        from_base64(&key.secret),
        key.creator.parse::<Jid>(),
    ) else {
        return false;
    };
    client
        .polls()
        .vote_raw(to, &id, &creator, &secret, &names)
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::protocol::{Content, content};
    use whatsapp_rust::wacore::poll::{
        decrypt_poll_vote_with_secret, encrypt_poll_vote_with_secret,
    };
    use whatsapp_rust::waproto::protobuf::MessageField;

    fn options() -> Vec<String> {
        vec!["Lørdag".into(), "Søndag".into(), "Begge dage".into()]
    }

    #[test]
    fn a_vote_reads_as_its_poll_and_its_sealed_answer() {
        let mut key = wa::MessageKey::default();
        key.id = Some("3EB0POLL".into());
        let mut sealed = wa::message::PollEncValue::default();
        sealed.enc_payload = Some(vec![9; 40]);
        sealed.enc_iv = Some(vec![4; 12]);
        let mut update = wa::message::PollUpdateMessage::default();
        update.poll_creation_message_key = MessageField::some(key);
        update.vote = MessageField::some(sealed);
        update.sender_timestamp_ms = Some(1_796_563_920_500);
        let mut wire = wa::Message::default();
        wire.poll_update_message = MessageField::some(update);
        let Some(Content::Vote(ballot)) = content(&wire) else {
            panic!("a vote");
        };
        assert_eq!(ballot.poll, "3EB0POLL");
        assert_eq!((ballot.payload.len(), ballot.iv.len()), (40, 12));
        assert_eq!(ballot.at, Some(1_796_563_920_500));
    }

    #[test]
    fn a_poll_keeps_the_secret_it_came_with_and_who_made_it() {
        let mut poll = wa::message::PollCreationMessage::default();
        poll.name = Some("Hvornår?".into());
        for name in options() {
            let mut option = wa::message::poll_creation_message::Option::default();
            option.option_name = Some(name);
            poll.options.push(option);
        }
        poll.selectable_options_count = Some(1);
        let mut wire = wa::Message::default();
        wire.poll_creation_message_v3 = MessageField::some(poll);
        let mut context = wa::MessageContextInfo::default();
        context.message_secret = Some(vec![7; SECRET]);
        wire.message_context_info = MessageField::some(context);

        let Some(Content::New { mut detail, .. }) = content(&wire) else {
            panic!("a poll");
        };
        let maker: Jid = "4526778899:3@s.whatsapp.net".parse().unwrap();
        keep_key(&mut detail, &wire, &maker);
        let Some(Detail::Poll { choose, key, .. }) = detail.as_deref() else {
            panic!("a poll");
        };
        assert_eq!(*choose, 1);
        assert_eq!(
            key.as_ref(),
            Some(&PollKey {
                secret: to_base64(&[7; SECRET]),
                creator: "4526778899@s.whatsapp.net".into(),
            }),
            "the device is left out of the maker's address"
        );

        // A secret that isn't one leaves the poll without a key.
        let mut short = wire.clone();
        short
            .message_context_info
            .get_or_insert_default()
            .message_secret = Some(vec![7; 8]);
        let Some(Content::New { mut detail, .. }) = content(&short) else {
            panic!("a poll");
        };
        keep_key(&mut detail, &short, &maker);
        assert!(matches!(
            detail.as_deref(),
            Some(Detail::Poll { key: None, .. })
        ));
    }

    #[test]
    fn an_opened_vote_names_its_options_by_place() {
        let (secret, poll, maker, voter) = (
            [3u8; SECRET],
            "3EB0POLL",
            "4526778899@s.whatsapp.net",
            "4520112233@s.whatsapp.net",
        );
        let chosen = [
            compute_option_hash("Begge dage").to_vec(),
            compute_option_hash("Lørdag").to_vec(),
        ];
        let (payload, iv) =
            encrypt_poll_vote_with_secret(&chosen, &secret, poll, maker, voter).unwrap();
        let hashes = decrypt_poll_vote_with_secret(
            PollVoteCiphertext {
                enc_payload: &payload,
                enc_iv: &iv,
            },
            &secret,
            poll,
            maker,
            voter,
        )
        .unwrap();
        assert_eq!(
            picked(&options(), &hashes),
            vec![0, 2],
            "in the poll's order"
        );
        assert_eq!(
            picked(&options(), &[compute_option_hash("Fredag").to_vec()]),
            Vec::<u32>::new(),
            "an option the poll hasn't"
        );
        assert_eq!(picked(&options(), &[]), Vec::<u32>::new(), "taken back");
    }
}
