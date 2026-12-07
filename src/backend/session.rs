//! One session's state, and what it does with each event WhatsApp reports and each command the
//! UI sends.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::AppHandle;
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::sleep;
use whatsapp_rust::Jid;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction;
use whatsapp_rust::wacore::types::events::Event;
use whatsapp_rust::wacore::types::presence::{ChatActivity, ReceiptType};
use whatsapp_rust::wacore_binary::JidExt;

use crate::calls::Ended;
use crate::model::{Avatar, Link, State, Status, Update};
use crate::qr;
use crate::store::Store;
use whatsapp_rust::wacore::types::call::{CallAction, ElsewhereOutcome};

use super::calls;
use super::history::earlier;
use super::media::{fetch, fetch_favorite};
use super::people::find;
use super::presence::show_presence;
use super::protocol::{favorite_sticker, muted_until, pinned_at};
use super::{Command, Settle, Shared, Typed, Want, emit, note};

/// A "typing" notice with no "stopped" after it is dropped after this long.
const TYPING_FOR: Duration = Duration::from_secs(20);

pub(super) struct Session {
    pub(super) client: Arc<Client>,
    pub(super) handle: AppHandle<State>,
    pub(super) store: Store,
    pub(super) shared: Arc<Shared>,
    /// A hidden address → the phone-number address it stands for, so one person is one chat.
    pub(super) aliases: HashMap<String, String>,
    /// Hidden addresses the chats go by, because nothing said whose they are. Only these
    /// need an [`Update::Alias`] once their phone number is learned.
    pub(super) handed: HashSet<String>,
    /// Hidden addresses WhatsApp was asked about this session, each once.
    pub(super) asked: HashSet<String>,
    pub(super) resolve: UnboundedSender<Jid>,
    pub(super) avatars: Arc<Mutex<HashMap<String, Avatar>>>,
    /// The names phones gave, as last logged.
    pub(super) pushed: HashMap<String, String>,
    pub(super) stamp: u64,
}

impl Session {
    pub(super) fn emit(&self, updates: Vec<Update>) {
        emit(&self.handle, &self.store, updates);
    }

    /// Sends a command where it is carried out: sends, receipts and reactions wait their
    /// turn in one queue; everything else runs beside it.
    pub(super) fn route(&self, command: Command, work: &UnboundedSender<Command>) {
        let (client, handle) = (self.client.clone(), self.handle.clone());
        match command {
            Command::Fetch {
                chat,
                id,
                kind,
                media,
            } => {
                let (store, shared) = (self.store.clone(), self.shared.clone());
                self.shared.spawn(fetch(
                    client,
                    handle,
                    store,
                    shared,
                    (chat, id, kind, media),
                ));
            }
            Command::Typing { chat } => {
                let _ = self.shared.typing.send(Typed::Key(chat));
            }
            Command::Recording { chat, on } => {
                let _ = self.shared.typing.send(if on {
                    Typed::Recording(chat)
                } else {
                    Typed::Stopped(chat)
                });
            }
            Command::Find { number } => {
                self.shared.spawn(find(client, handle, number));
            }
            Command::Earlier {
                chat,
                id,
                from_me,
                ts,
            } => {
                let shared = self.shared.clone();
                self.shared
                    .spawn(earlier(client, handle, shared, (chat, id, from_me, ts)));
            }
            Command::Avatar { id } => self.want(id, false),
            Command::AskTimer { chat } => {
                self.shared
                    .spawn(super::ephemeral::ask(client, handle, chat));
            }
            Command::Call { chat, audio, video } => {
                let shared = self.shared.clone();
                self.shared
                    .spawn(calls::place(client, handle, shared, chat, audio, video));
            }
            Command::AnswerCall { id, audio, video } => {
                let shared = self.shared.clone();
                self.shared
                    .spawn(calls::answer(client, handle, shared, id, audio, video));
            }
            Command::Video { feed } => {
                let shared = self.shared.clone();
                self.shared.spawn(calls::set_video(handle, shared, feed));
            }
            Command::DeclineCall { id } => {
                let shared = self.shared.clone();
                self.shared
                    .spawn(calls::decline(client, handle, shared, id));
            }
            Command::HangUp => {
                self.shared.spawn(calls::hang_up(self.shared.clone()));
            }
            Command::MuteCall { muted } => {
                self.shared.spawn(calls::mute(self.shared.clone(), muted));
            }
            Command::Story(ask) => self.story(ask),
            Command::FetchFavorite { kind, media } => {
                let (store, shared) = (self.store.clone(), self.shared.clone());
                self.shared
                    .spawn(fetch_favorite(client, handle, store, shared, kind, media));
            }
            Command::OpenVotes { votes } => {
                let store = self.store.clone();
                self.shared
                    .spawn(super::polls::open(client, handle, store, votes));
            }
            Command::Send {
                chat,
                message,
                again,
            } => {
                // Logged as it is queued, so a send the session ends before is not lost: it is
                // marked failed then, and can be sent again.
                self.store.append(vec![if again {
                    Update::Status {
                        chat: chat.clone(),
                        ids: vec![message.id.clone()],
                        status: Status::Pending,
                    }
                } else {
                    Update::Message {
                        chat: chat.clone(),
                        message: message.clone(),
                    }
                }]);
                let _ = work.send(Command::Send {
                    chat,
                    message,
                    again,
                });
            }
            command => {
                let _ = work.send(command);
            }
        }
    }

    pub(super) fn want(&self, id: String, changed: bool) {
        let _ = self.shared.avatars.send(Want { id, changed });
    }

    /// Handles one event. True when the account was unlinked.
    pub(super) async fn event(&mut self, event: &Arc<Event>, account: &mut Option<String>) -> bool {
        match &**event {
            Event::PairingQrCode(code) => {
                note("link code received");
                let code = qr::qr(&code.code);
                self.handle.update(move |s, _| {
                    if let Some(code) = code {
                        s.link = Link::Code(code);
                    }
                });
            }
            Event::PairSuccess(_) => {
                note("linked");
                self.handle.update(|s, _| s.link = Link::Starting);
            }
            Event::Connected(_) => {
                note("connected");
                self.connected(account).await;
            }
            Event::Disconnected(_) | Event::StreamReplaced(_) => {
                note("disconnected");
                self.handle.update(|s, _| s.online = false)
            }
            Event::LoggedOut(_) => {
                note("logged out");
                return true;
            }
            Event::ClientOutdated(_) => self
                .handle
                .update(|s, _| s.problem = Some("This version is too old for WhatsApp")),
            Event::TemporaryBan(_) => self
                .handle
                .update(|s, _| s.problem = Some("WhatsApp has blocked this account for now")),
            Event::Messages(batch) => {
                let mut updates = Vec::new();
                for inbound in batch.messages.iter() {
                    self.message(&inbound.message, &inbound.info, &mut updates)
                        .await;
                }
                self.emit(updates);
            }
            Event::Receipt(receipt) if receipt.source.chat.is_status_broadcast() => {
                self.status_receipt(receipt).await
            }
            Event::Receipt(receipt) => {
                let source = &receipt.source;
                let group = source.chat.is_group();
                let ids = || {
                    receipt
                        .message_ids
                        .iter()
                        .map(|id| id.to_string())
                        .collect::<Vec<_>>()
                };
                let update = match receipt.r#type {
                    ReceiptType::ReadSelf => Some(None),
                    _ if source.is_from_me => None,
                    ReceiptType::Delivered => Some(Some(Status::Delivered)),
                    // A group message is read when everyone has read it, which one receipt can't say.
                    ReceiptType::Read | ReceiptType::Played => Some(Some(if group {
                        Status::Delivered
                    } else {
                        Status::Read
                    })),
                    _ => None,
                };
                if let Some(status) = update {
                    let chat = self
                        .chat(&source.chat, source.sender_alt.as_ref().filter(|_| !group))
                        .await;
                    self.emit(vec![match status {
                        Some(status) => Update::Status {
                            chat,
                            ids: ids(),
                            status,
                        },
                        None => Update::Read { chat },
                    }]);
                }
            }
            Event::ChatPresence(presence) => {
                let source = &presence.source;
                if source.is_from_me {
                    return false;
                }
                let group = source.chat.is_group();
                let chat = self
                    .chat(&source.chat, source.sender_alt.as_ref().filter(|_| !group))
                    .await;
                let who = self
                    .person(&source.sender, source.sender_alt.as_ref())
                    .await;
                let typing = matches!(
                    presence.state,
                    ChatActivity::Typing | ChatActivity::RecordingAudio
                );
                // WhatsApp says "recording audio" apart from typing; the chat says which.
                let voice = presence.state == ChatActivity::RecordingAudio;
                self.stamp += 1;
                let stamp = self.stamp;
                let at = chat.clone();
                self.handle
                    .update(move |s, _| s.set_activity(&at, typing.then_some(who), voice, stamp));
                if typing {
                    let handle = self.handle.clone();
                    self.shared.spawn(async move {
                        // Also when stopped with the session, so "typing" doesn't stay up.
                        let _expire = Settle::new(move || {
                            handle.update_if(move |s, _| s.typing_expired(&chat, stamp));
                        });
                        sleep(TYPING_FOR).await;
                    });
                }
            }
            Event::ContactUpdate(contact) => {
                self.contact_saved(contact).await;
                let action = &contact.action;
                let name = action
                    .full_name
                    .clone()
                    .or_else(|| action.first_name.clone())
                    .filter(|n| !n.trim().is_empty());
                if let Some(name) = name {
                    let phone = action.pn_jid.as_deref().and_then(|p| p.parse::<Jid>().ok());
                    let id = self.person(&contact.jid, phone.as_ref()).await;
                    self.emit(vec![Update::Name {
                        id,
                        name,
                        weak: false,
                    }]);
                }
            }
            Event::ContactRemoved(removed) => self.contact_removed(removed).await,
            Event::StatusPrivacyUpdate(update) => self.status_privacy(Some(&*update.action)).await,
            Event::GroupUpdate(group) => {
                if let GroupNotificationAction::Subject { subject, .. } = &*group.action {
                    self.emit(vec![Update::Chat {
                        id: group.group_jid.to_non_ad_string(),
                        name: Some(subject.clone()),
                        unread: None,
                    }]);
                }
                if let Some(timer) = self.group_timer(group).await {
                    self.emit(vec![timer]);
                }
            }
            Event::UndecryptableMessage(notice) => {
                if let Some(once) = self.view_once_elsewhere(notice).await {
                    self.emit(vec![once]);
                }
            }
            Event::MuteUpdate(mute) => {
                let id = self.chat(&mute.jid, None).await;
                let until = match (mute.action.muted, mute.action.mute_end_timestamp) {
                    (Some(true), Some(end)) if end != 0 => muted_until(end),
                    (Some(true), _) => i64::MAX,
                    _ => 0,
                };
                self.emit(vec![Update::Mute { id, until }]);
            }
            Event::ArchiveUpdate(archive) => {
                let id = self.chat(&archive.jid, None).await;
                let archived = archive.action.archived == Some(true);
                self.emit(vec![Update::Archive { id, archived }]);
            }
            Event::UnarchiveChatsSettingUpdate(setting) => {
                self.emit(vec![Update::Unarchiving {
                    on: setting.unarchive_chats,
                }]);
            }
            Event::PinUpdate(pin) => {
                let id = self.chat(&pin.jid, None).await;
                let at = if pin.action.pinned == Some(true) {
                    pinned_at(pin.action_timestamp.map(|t| t.as_secs()))
                } else {
                    0
                };
                self.emit(vec![Update::Pin { id, at }]);
            }
            Event::IncomingCall(incoming) => match &incoming.action {
                CallAction::Offer {
                    call_creator,
                    caller_pn,
                    group_jid,
                    ..
                } if !incoming.offline => {
                    let chat = self.chat(call_creator, caller_pn.as_ref()).await;
                    let group = group_jid
                        .as_ref()
                        .or(incoming.group.as_ref().and_then(|g| g.group_jid.as_ref()))
                        .map(|g| g.to_non_ad_string());
                    let (client, handle, shared) = (
                        self.client.clone(),
                        self.handle.clone(),
                        self.shared.clone(),
                    );
                    let incoming = (**incoming).clone();
                    self.shared.spawn(calls::offered(
                        client, handle, shared, chat, group, incoming,
                    ));
                }
                CallAction::Terminate {
                    call_id, reason, ..
                } => {
                    let ended = match reason.as_deref() {
                        Some("accepted_elsewhere") => Ended::AnsweredElsewhere,
                        Some("rejected_elsewhere") => Ended::DeclinedElsewhere,
                        _ => Ended::Missed,
                    };
                    calls::stopped_ringing(&self.handle, &self.shared, call_id, ended);
                }
                // Only a person's own decline ends the call: a busy device's doesn't.
                CallAction::Reject {
                    call_id,
                    reason: None,
                    ..
                } => {
                    let (handle, shared) = (self.handle.clone(), self.shared.clone());
                    self.shared
                        .spawn(calls::declined(handle, shared, call_id.clone()));
                }
                _ => {}
            },
            Event::MissedCall(missed) => {
                let chat = self.chat(&missed.from, None).await;
                let id = missed.call_id.clone();
                self.handle
                    .update(move |s, _| s.call_missed(&chat, &id, false));
            }
            Event::CallEndedElsewhere(elsewhere) => {
                let ended = match elsewhere.outcome {
                    ElsewhereOutcome::Accepted => Ended::AnsweredElsewhere,
                    _ => Ended::DeclinedElsewhere,
                };
                calls::stopped_ringing(&self.handle, &self.shared, &elsewhere.call_id, ended);
            }
            Event::FavoriteStickerUpdate(favorite) => {
                if let Some(update) = favorite_sticker(favorite) {
                    self.emit(vec![update]);
                }
            }
            Event::PictureUpdate(picture) => {
                let chat = self.chat(&picture.jid, None).await;
                self.want(chat, true);
            }
            Event::MarkChatAsReadUpdate(mark) => {
                if mark.action.read == Some(true) {
                    let chat = self.chat(&mark.jid, None).await;
                    self.emit(vec![Update::Read { chat }]);
                }
            }
            Event::SelfPushNameUpdated(update) => {
                if let Some(id) = account.clone() {
                    self.emit(vec![Update::Me {
                        id,
                        name: update.new_name.clone(),
                    }]);
                }
            }
            Event::HistorySync(history) => {
                // Inflating and decoding a history chunk is heavy; it happens off the async threads.
                let decode = event.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Event::HistorySync(history) = &*decode {
                        history.get();
                    }
                })
                .await;
                if let Some(sync) = history.get() {
                    note("history received");
                    self.history(sync).await;
                    self.history_statuses(sync).await;
                }
            }
            _ => {}
        }
        false
    }

    async fn connected(&mut self, account: &mut Option<String>) {
        let me = self
            .client
            .pn()
            .or_else(|| self.client.lid())
            .map(|jid| jid.to_non_ad_string());
        let Some(id) = me else { return };
        // A different account than the saved chats belong to: they start over.
        if account.as_ref().is_some_and(|saved| *saved != id) {
            self.aliases.clear();
            self.handed.clear();
            self.asked.clear();
            if let Ok(mut avatars) = self.avatars.lock() {
                avatars.clear();
            }
            self.shared.folders.empty();
            self.store.rewrite(Vec::new());
            self.handle.update(|s, _| s.reset());
        }
        *account = Some(id.clone());
        self.emit(vec![Update::Me {
            id,
            name: self.client.push_name(),
        }]);
        // Chats saved under a hidden address get another try at their phone number.
        let saved: Vec<Jid> = self
            .handed
            .iter()
            .take(50)
            .filter_map(|id| id.parse().ok())
            .collect();
        for jid in saved {
            self.person(&jid, None).await;
        }
        self.handle.update(|s, _| {
            s.came_online();
            s.problem = None;
            // Profile pictures for the account and the chats at the top of the list.
            let wanted: Vec<String> =
                s.me.iter()
                    .map(|(id, _)| id.clone())
                    .chain(s.order.iter().take(80).cloned())
                    .collect();
            for id in wanted {
                s.send(Command::Avatar { id });
            }
        });

        // Who this account's status updates go to, as the phone last said.
        let privacy = self.client.status().audience();
        self.status_privacy(privacy.as_deref()).await;

        let (client, shared) = (self.client.clone(), self.shared.clone());
        self.shared.spawn(async move {
            show_presence(&client, shared.available.load(Ordering::Relaxed)).await
        });

        // Group names aren't in messages; ask for them once per connection.
        let (client, handle, store) =
            (self.client.clone(), self.handle.clone(), self.store.clone());
        self.shared.spawn(async move {
            if let Ok(groups) = client.groups().list_participating().await {
                let names = groups
                    .into_iter()
                    .filter_map(|g| {
                        Some(Update::Chat {
                            id: g.id.to_non_ad_string(),
                            name: Some(g.subject?),
                            unread: None,
                        })
                    })
                    .collect();
                emit(&handle, &store, names);
            }
        });
    }
}
