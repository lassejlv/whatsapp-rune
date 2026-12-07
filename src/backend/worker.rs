//! The queue the UI's commands wait in: sends, edits, deletions, reactions, receipts and chat
//! settings, carried out one at a time.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rune::AppHandle;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{EditOptions, RevokeType, schemas};

use crate::model::{ME, Message, State, Status, Update};
use crate::store::Store;

use super::media::remove_pasted;
use super::presence::show_presence;
use super::protocol::sticker_action;
use super::send::{address, deliver, edit_body};
use super::{Command, FILE_TIMEOUT, Shared, Typed, emit, note, now};

/// How long a send or a receipt may take before it counts as failed.
const SEND_TIMEOUT: Duration = Duration::from_secs(60);

/// Carries out the UI's commands one at a time, so messages leave in the order they were sent.
pub(super) async fn carry_out(
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
    work: Arc<tokio::sync::Mutex<UnboundedReceiver<Command>>>,
) {
    // The queue stays locked while a command is carried out; only the session, once this
    // task has stopped, takes it.
    while let Some(command) = work.lock().await.recv().await {
        match command {
            Command::Send { chat, message, .. } => {
                // Already in the log as pending: the session put it there when it was queued.
                if let Ok(mut sending) = shared.sending.lock() {
                    *sending = Some((chat.clone(), message.id.clone()));
                }
                let _ = shared.typing.send(Typed::Sent);
                let limit = if message.media.is_some() {
                    FILE_TIMEOUT
                } else {
                    SEND_TIMEOUT
                };
                let source = message.media.as_ref().and_then(|m| m.file.clone());
                let mut changed = false;
                let mut learned = Vec::new();
                let sent = timeout(
                    limit,
                    deliver(
                        &client,
                        &shared,
                        &chat,
                        &message,
                        &mut changed,
                        &mut learned,
                    ),
                )
                .await
                .ok()
                .flatten();
                let mut updates = Vec::new();
                if changed {
                    // As WhatsApp says it: the new code is trusted, and the chat shows that.
                    updates.push(Update::Message {
                        chat: chat.clone(),
                        message: Message::security_code_changed(&message),
                    });
                }
                let cleanup = match sent {
                    Some((id, media)) => {
                        // Only once the message points at a kept copy, not the original.
                        let replaced = media.as_ref().is_some_and(|m| m.file != source);
                        if let Some(media) = media {
                            updates.push(Update::Media {
                                chat: chat.clone(),
                                id: message.id.clone(),
                                media,
                            });
                        }
                        updates.push(Update::Sent {
                            chat,
                            local: message.id,
                            id,
                            ts: now(),
                        });
                        updates.append(&mut learned);
                        replaced.then_some(source).flatten()
                    }
                    None => {
                        updates.push(Update::Status {
                            chat,
                            ids: vec![message.id],
                            status: Status::Failed,
                        });
                        None
                    }
                };
                if let Ok(mut sending) = shared.sending.lock() {
                    *sending = None;
                }
                emit(&handle, &store, updates);
                if let Some(source) = cleanup {
                    remove_pasted(&shared.folders.media, Path::new(&source));
                }
            }
            Command::React {
                chat,
                id,
                from_me,
                sender,
                emoji,
            } => {
                // The UI already shows the reaction; the log has to agree after a relaunch.
                store.append(vec![Update::Reaction {
                    chat: chat.clone(),
                    id: id.clone(),
                    who: ME.to_owned(),
                    emoji: emoji.clone(),
                }]);
                let Some(to) = address(&chat) else {
                    continue;
                };
                let mut key = wa::MessageKey::default();
                key.remote_jid = Some(to.to_string());
                key.from_me = Some(from_me);
                key.id = Some(id);
                key.participant = sender
                    .and_then(|s| shared.wire(&s))
                    .map(|jid| jid.to_string());
                let _ = timeout(SEND_TIMEOUT, client.send_reaction_raw(to, key, &emoji)).await;
            }
            Command::Edit {
                chat,
                id,
                text,
                mentions,
            } => {
                // The UI already shows the new text; the log has to agree after a relaunch.
                store.append(vec![Update::Edited {
                    chat: chat.clone(),
                    id: id.clone(),
                    text: text.clone(),
                    from_me: Some(true),
                    sender: None,
                }]);
                let Some(to) = address(&chat) else {
                    continue;
                };
                let body = edit_body(&client, &to, &text, &mentions).await;
                let edit = client.edit_message_raw(to, id, body, EditOptions::default());
                if !matches!(timeout(SEND_TIMEOUT, edit).await, Ok(Ok(_))) {
                    note("edit failed");
                }
            }
            Command::Revoke { chat, id } => {
                store.append(vec![Update::Deleted {
                    chat: chat.clone(),
                    id: id.clone(),
                    from_me: Some(true),
                    sender: None,
                }]);
                let Some(to) = address(&chat) else {
                    continue;
                };
                let revoke = client.revoke_message_raw(to, id, RevokeType::Sender);
                if !matches!(timeout(SEND_TIMEOUT, revoke).await, Ok(Ok(_))) {
                    note("delete failed");
                }
            }
            Command::MarkRead { chat, messages } => {
                // The UI already shows the chat as read; the log has to agree after a relaunch.
                store.append(vec![Update::Read { chat: chat.clone() }]);
                let Some(to) = shared.wire(&chat) else {
                    continue;
                };
                let mut by_sender: Vec<(Option<String>, Vec<String>)> = Vec::new();
                for (id, sender) in messages {
                    match by_sender.iter_mut().find(|(s, _)| *s == sender) {
                        Some((_, ids)) => ids.push(id),
                        None => by_sender.push((sender, vec![id])),
                    }
                }
                for (sender, ids) in by_sender {
                    let sender = sender.and_then(|s| shared.wire(&s));
                    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                    let _ = timeout(
                        SEND_TIMEOUT,
                        client.mark_as_read(&to, sender.as_ref(), &ids),
                    )
                    .await;
                }
            }
            Command::Pin { chat, at } => {
                // The UI already shows it; the log has to agree after a relaunch.
                store.append(vec![Update::Pin {
                    id: chat.clone(),
                    at,
                }]);
                let Some(to) = shared.wire(&chat) else {
                    continue;
                };
                let actions = client.chat_actions();
                let done = if at != 0 {
                    timeout(SEND_TIMEOUT, actions.pin_chat(&to)).await
                } else {
                    timeout(SEND_TIMEOUT, actions.unpin_chat(&to)).await
                };
                if !matches!(done, Ok(Ok(()))) {
                    note("pin failed");
                }
            }
            Command::FavoriteSticker { media, favorite } => {
                // The UI already shows it, and the log has it.
                let action = sticker_action(&media, favorite);
                let index = [media.sha.as_str()];
                let done = timeout(
                    SEND_TIMEOUT,
                    client.send_app_state_action(&schemas::FAVORITE_STICKER, &index, &action),
                )
                .await;
                if !matches!(done, Ok(Ok(()))) {
                    note("favourite sticker failed");
                }
            }
            Command::Archive { chat, archived } => {
                store.append(vec![Update::Archive {
                    id: chat.clone(),
                    archived,
                }]);
                let Some(to) = shared.wire(&chat) else {
                    continue;
                };
                // No message range: WhatsApp takes that as safe from a device that may not
                // have every message of the chat.
                let actions = client.chat_actions();
                let done = if archived {
                    timeout(SEND_TIMEOUT, actions.archive_chat(&to, None)).await
                } else {
                    timeout(SEND_TIMEOUT, actions.unarchive_chat(&to, None)).await
                };
                if !matches!(done, Ok(Ok(()))) {
                    note("archive failed");
                }
            }
            Command::Mute { chat, until } => {
                store.append(vec![Update::Mute {
                    id: chat.clone(),
                    until,
                }]);
                let Some(to) = shared.wire(&chat) else {
                    continue;
                };
                let actions = client.chat_actions();
                let done = match until {
                    0 => timeout(SEND_TIMEOUT, actions.unmute_chat(&to)).await,
                    i64::MAX => timeout(SEND_TIMEOUT, actions.mute_chat(&to)).await,
                    until => {
                        let ms = until.saturating_mul(1000);
                        timeout(SEND_TIMEOUT, actions.mute_chat_until(&to, ms)).await
                    }
                };
                if !matches!(done, Ok(Ok(()))) {
                    note("mute failed");
                }
            }
            Command::SetTimer {
                chat,
                secs,
                was,
                change,
            } => {
                let timer = (chat, secs, was, change);
                super::ephemeral::set_timer(&client, &handle, &store, timer).await;
            }
            Command::Presence { available } => {
                shared.available.store(available, Ordering::Relaxed);
                show_presence(&client, available).await;
            }
            Command::Logout => {
                let _ = timeout(SEND_TIMEOUT, client.logout()).await;
                shared.logged_out.notify_one();
            }
            Command::Vote {
                chat,
                id,
                key,
                picked,
                names,
                at,
            } => {
                let vote =
                    super::polls::vote(&client, &store, (chat, id), key, (picked, names), at);
                if !matches!(timeout(SEND_TIMEOUT, vote).await, Ok(true)) {
                    note("vote failed");
                }
            }
            // These never wait behind a send: the session routes them elsewhere.
            Command::Fetch { .. }
            | Command::FetchFavorite { .. }
            | Command::Story(_)
            | Command::Call { .. }
            | Command::AnswerCall { .. }
            | Command::DeclineCall { .. }
            | Command::HangUp
            | Command::Video { .. }
            | Command::MuteCall { .. }
            | Command::Typing { .. }
            | Command::Recording { .. }
            | Command::Find { .. }
            | Command::Earlier { .. }
            | Command::Group(_)
            | Command::AskTimer { .. }
            | Command::Avatar { .. }
            | Command::OpenVotes { .. } => {}
        }
    }
}
