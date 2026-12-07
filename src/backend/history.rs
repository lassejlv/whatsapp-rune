//! The chats and messages from before this device was linked, and earlier ones asked of the
//! phone.

use std::sync::Arc;
use std::time::Duration;

use rune::AppHandle;
use tokio::time::{sleep, timeout};
use whatsapp_rust::Jid;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::model::{ME, Message, State, Status, Update};

use super::protocol::{Content, content, forwarded, is_chat, muted_until, unix_secs};
use super::session::Session;
use super::{LOOKUP_TIMEOUT, Settle, Shared};

/// How many earlier messages one request asks the phone for.
const EARLIER: i32 = 50;

impl Session {
    /// The chats and messages from before this device was linked.
    pub(super) async fn history(&mut self, sync: &wa::HistorySync) {
        let mut learned = Vec::new();
        for mapping in &sync.phone_number_to_lid_mappings {
            let (Some(phone), Some(lid)) = (&mapping.pn_jid, &mapping.lid_jid) else {
                continue;
            };
            if let (Ok(phone), Ok(lid)) = (phone.parse::<Jid>(), lid.parse::<Jid>()) {
                let update = self.learn(&lid.to_non_ad_string(), &phone.to_non_ad_string());
                learned.extend(update);
            }
        }
        self.emit(learned);
        let mut updates = Vec::new();
        let mut chats = Vec::new();
        let on_demand = sync.sync_type == wa::history_sync::HistorySyncType::ON_DEMAND;
        for name in &sync.pushnames {
            let (Some(id), Some(name)) = (&name.id, &name.pushname) else {
                continue;
            };
            if name.trim().is_empty() || name == "-" {
                continue;
            }
            if let Some(id) = self.address(id).await {
                self.pushed.insert(id.clone(), name.clone());
                updates.push(Update::Name {
                    id,
                    name: name.clone(),
                    weak: true,
                });
            }
        }
        for conversation in &sync.conversations {
            let Ok(jid) = conversation.id.parse::<Jid>() else {
                continue;
            };
            if !is_chat(&jid) {
                continue;
            }
            let group = jid.is_group();
            let phone = conversation
                .pn_jid
                .as_deref()
                .and_then(|p| p.parse::<Jid>().ok());
            let chat = self.chat(&jid, phone.as_ref()).await;
            let name = conversation
                .name
                .clone()
                .or_else(|| conversation.display_name.clone())
                .filter(|n| !n.trim().is_empty());

            let mut messages = Vec::new();
            // The answers polls had, which follow the chat's history.
            let mut votes = Vec::new();
            for entry in &conversation.messages {
                let Some(info) = entry.message.as_option() else {
                    continue;
                };
                let (Some(key), Some(message)) = (info.key.as_option(), info.message.as_option())
                else {
                    continue;
                };
                let (
                    Some(id),
                    Some(Content::New {
                        kind,
                        mut text,
                        media,
                        mut detail,
                    }),
                ) = (key.id.clone(), content(message))
                else {
                    continue;
                };
                let mentions = self.mentions(message, &mut text).await;
                self.history_poll((&jid, &chat), info, &mut detail, &mut votes)
                    .await;
                let from_me = key.from_me.unwrap_or(false);
                let mut sender = None;
                if group
                    && !from_me
                    && let Some(participant) =
                        key.participant.as_deref().or(info.participant.as_deref())
                {
                    sender = self.address(participant).await;
                }
                use wa::web_message_info::Status as Wire;
                let status = match info.status {
                    Some(Wire::ERROR) => Status::Failed,
                    Some(Wire::DELIVERY_ACK) => Status::Delivered,
                    Some(Wire::READ | Wire::PLAYED) => Status::Read,
                    _ => Status::Sent,
                };
                let mut reactions = Vec::new();
                for reaction in &info.reactions {
                    let Some(emoji) = reaction.text.clone().filter(|t| !t.is_empty()) else {
                        continue;
                    };
                    let by = reaction.key.as_option();
                    let who = if by.and_then(|k| k.from_me) == Some(true) {
                        Some(ME.to_owned())
                    } else if !group {
                        Some(chat.clone())
                    } else if let Some(who) = by.and_then(|k| k.participant.as_deref()) {
                        self.address(who).await
                    } else {
                        None
                    };
                    reactions.extend(who.map(|who| (who, emoji)));
                }
                let ephemeral = super::ephemeral::of(message, kind, media.as_ref());
                messages.push(Message {
                    id,
                    from_me,
                    sender,
                    sender_name: info.push_name.clone().filter(|n| !n.trim().is_empty()),
                    kind,
                    text,
                    ts: unix_secs(info.message_timestamp.unwrap_or(0)),
                    status,
                    media,
                    quote: self.quote(message).await,
                    reactions,
                    edited: false,
                    forwarded: forwarded(message),
                    detail,
                    mentions,
                    ephemeral,
                });
            }

            match name {
                Some(name) if group => updates.push(Update::Chat {
                    id: chat.clone(),
                    name: Some(name),
                    unread: conversation.unread_count,
                }),
                name => {
                    if let Some(name) = name.filter(|_| !group) {
                        updates.push(Update::Name {
                            id: chat.clone(),
                            name,
                            weak: false,
                        });
                    }
                    if conversation.unread_count.is_some() {
                        updates.push(Update::Chat {
                            id: chat.clone(),
                            name: None,
                            unread: conversation.unread_count,
                        });
                    }
                }
            }
            if let Some(end) = conversation.mute_end_time.filter(|end| *end != 0) {
                updates.push(Update::Mute {
                    id: chat.clone(),
                    until: muted_until(end as i64),
                });
            }
            if let Some(at) = conversation.pinned.filter(|at| *at != 0) {
                updates.push(Update::Pin {
                    id: chat.clone(),
                    at: i64::from(at),
                });
            }
            if let Some(secs) = conversation.ephemeral_expiration {
                updates.push(Update::Timer {
                    chat: chat.clone(),
                    secs,
                    change: None,
                });
            }
            if conversation.archived == Some(true) {
                updates.push(Update::Archive {
                    id: chat.clone(),
                    archived: true,
                });
            }
            if !messages.is_empty() {
                chats.push((messages.last().map_or(0, |m| m.ts), chat.clone()));
                updates.push(Update::History {
                    chat,
                    messages,
                    earlier: on_demand,
                });
                updates.append(&mut votes);
            } else if on_demand {
                // The phone had nothing older for this chat.
                self.handle.update(move |s, _| s.earlier_done(&chat, true));
            }
        }
        self.emit(updates);
        // Profile pictures for the most recent of these chats; the rest wait until opened.
        chats.sort_by_key(|chat| std::cmp::Reverse(chat.0));
        for (_, chat) in chats.into_iter().take(40) {
            self.want(chat, false);
        }
    }
}

/// Asks the phone for a chat's earlier messages. They arrive as history; if nothing does,
/// the request is let go.
pub(super) async fn earlier(
    client: Arc<Client>,
    handle: AppHandle<State>,
    shared: Arc<Shared>,
    (chat, id, from_me, ts): (String, String, bool, i64),
) {
    // Let go however this ends, even stopped with its session.
    let _done = {
        let chat = chat.clone();
        Settle::new(move || handle.update(move |s, _| s.earlier_done(&chat, false)))
    };
    let asked = match shared.wire(&chat) {
        Some(jid) => matches!(
            timeout(
                LOOKUP_TIMEOUT,
                client.fetch_message_history(&jid, &id, from_me, ts * 1000, EARLIER),
            )
            .await,
            Ok(Ok(_))
        ),
        None => false,
    };
    if asked {
        sleep(Duration::from_secs(25)).await;
    }
}
