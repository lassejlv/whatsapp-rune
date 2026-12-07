//! A message arriving now, read into the app's terms: its chat, who wrote it and what it quotes.

use whatsapp_rust::Jid;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::model::{Kind, ME, Message, Quote, Status, Update, user_part};

use super::protocol::{Content, content, forwarded, is_chat, mentioned};
use super::session::Session;

impl Session {
    /// A message arriving now.
    pub(super) async fn message(
        &mut self,
        message: &wa::Message,
        info: &whatsapp_rust::wacore::types::message::MessageInfo,
        out: &mut Vec<Update>,
    ) {
        let source = &info.source;
        if source.chat.is_status_broadcast() {
            return self.status(message, info, out).await;
        }
        if info.is_status_stanza || !is_chat(&source.chat) {
            return;
        }
        let Some(content) = content(message) else {
            return;
        };
        let group = source.chat.is_group();
        let from_me = source.is_from_me;
        let chat = if group {
            source.chat.to_non_ad_string()
        } else {
            self.person(
                &source.chat,
                if from_me {
                    source.recipient_alt.as_ref()
                } else {
                    source.sender_alt.as_ref()
                },
            )
            .await
        };
        let sender = if from_me {
            None
        } else {
            Some(
                self.person(&source.sender, source.sender_alt.as_ref())
                    .await,
            )
        };
        if let Some(sender) = &sender {
            let name = info.push_name.as_str();
            if !name.trim().is_empty() && self.pushed.get(sender).map(String::as_str) != Some(name)
            {
                self.pushed.insert(sender.clone(), name.to_owned());
                out.push(Update::Name {
                    id: sender.clone(),
                    name: name.to_owned(),
                    weak: true,
                });
            }
        }
        out.push(match content {
            Content::New {
                kind,
                mut text,
                media,
                mut detail,
            } => {
                super::polls::keep_key(&mut detail, message, &source.sender);
                self.want(chat.clone(), false);
                let mentions = self.mentions(message, &mut text).await;
                let ephemeral = super::ephemeral::of(message, kind, media.as_ref());
                Update::Message {
                    chat,
                    message: Message {
                        id: info.id.to_string(),
                        from_me,
                        sender: sender.filter(|_| group),
                        sender_name: None,
                        kind,
                        text,
                        ts: info.timestamp.as_secs(),
                        status: if from_me {
                            Status::Sent
                        } else {
                            Status::Delivered
                        },
                        media,
                        quote: self.quote(message).await,
                        reactions: Vec::new(),
                        edited: false,
                        forwarded: forwarded(message),
                        detail,
                        mentions,
                        ephemeral,
                    },
                }
            }
            // Who sent the edit or the revoke, said the way a message's author is, so the
            // model can refuse one from anyone but the author.
            Content::Edit { id, mut text } => {
                self.mentions(message, &mut text).await;
                Update::Edited {
                    chat,
                    id,
                    text,
                    from_me: Some(from_me),
                    sender: sender.filter(|_| group),
                }
            }
            Content::Revoke { id } => Update::Deleted {
                chat,
                id,
                from_me: Some(from_me),
                sender: sender.filter(|_| group),
            },
            Content::Reaction { id, emoji } => Update::Reaction {
                chat,
                id,
                who: sender.unwrap_or_else(|| ME.to_owned()),
                emoji,
            },
            // Only the window has the poll's secret: the vote goes there to be opened.
            Content::Vote(ballot) => {
                self.vote_came(chat, sender, info, ballot);
                return;
            }
            Content::Timer { secs } => Update::Timer {
                chat,
                secs,
                change: Some(crate::ephemeral::Change {
                    id: info.id.to_string(),
                    from_me,
                    sender: sender.filter(|_| group),
                    ts: info.timestamp.as_secs(),
                }),
            },
        });
    }

    /// Whom a message mentions, as the app names people, with its text written to match: a
    /// hidden address becomes its phone number's where that is known, and this account's
    /// own (in a group that goes by hidden addresses) the address it has here.
    pub(super) async fn mentions(
        &mut self,
        message: &wa::Message,
        text: &mut String,
    ) -> Vec<String> {
        let me = self
            .client
            .pn()
            .or_else(|| self.client.lid())
            .map(|jid| jid.to_non_ad_string());
        let mut mentions: Vec<String> = Vec::new();
        for jid in mentioned(message) {
            let id = match &me {
                Some(me) if self.is_me(&jid) => me.clone(),
                _ if jid.is_lid() => self.person(&jid, None).await,
                _ => jid.to_non_ad_string(),
            };
            *text = crate::mentions::respell(text, jid.user.as_str(), user_part(&id));
            if !mentions.contains(&id) {
                mentions.push(id);
            }
        }
        mentions
    }

    fn is_me(&self, jid: &Jid) -> bool {
        [self.client.pn(), self.client.lid()]
            .into_iter()
            .flatten()
            .any(|me| me.user == jid.user)
    }

    /// The message this one answers, as it was quoted.
    pub(super) async fn quote(&mut self, message: &wa::Message) -> Option<Quote> {
        let context = message.context_info()?;
        let id = context.stanza_id.clone()?;
        let (kind, text) = match context.quoted_message.as_option().and_then(content) {
            Some(Content::New {
                kind, text, media, ..
            }) => {
                let name = media.and_then(|m| m.name);
                (
                    kind,
                    if text.is_empty() {
                        name.unwrap_or_default()
                    } else {
                        text
                    },
                )
            }
            _ => (Kind::Other, String::new()),
        };
        let author = context
            .participant
            .as_deref()
            .and_then(|p| p.parse::<Jid>().ok());
        let from_me = author.as_ref().is_some_and(|a| self.is_me(a));
        let sender = match &author {
            Some(author) if !from_me => Some(self.person(author, None).await),
            _ => None,
        };
        Some(Quote {
            id,
            from_me,
            sender,
            kind,
            text,
        })
    }
}
