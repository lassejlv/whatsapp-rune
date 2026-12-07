//! Groups on WhatsApp's side: their members fetched with roles, groups made, renamed,
//! described, pictured and left, people added, removed and made admins; and what WhatsApp
//! says changed in a group, turned into quiet lines in its chat.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, RgbImage};
use rune::AppHandle;
use tokio::time::timeout;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::stanza::groups::{GroupNotificationAction, GroupParticipantInfo};
use whatsapp_rust::wacore::types::events::{GroupUpdate, PictureUpdate};
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::{
    GroupCreateOptions, GroupDescription, GroupMetadata, GroupParticipantOptions, GroupSubject,
    Jid, MemberAddMode, ParticipantType, PreviousDescription,
};

use crate::groups::{Action, Change, Fetched, Group, Member, Membership, Role};
use crate::model::{ME, State, Update};
use crate::store::Store;

use super::session::Session;
use super::{LOOKUP_TIMEOUT, Settle, Shared, Want, emit, note, now};

/// The side of the square picture a group gets, as WhatsApp's own apps send it.
const PICTURE_SIDE: u32 = 640;

impl Session {
    /// Carries out what the window asked of a group, beside the send queue.
    pub(super) fn group(&self, action: Action) {
        let work = Work {
            client: self.client.clone(),
            handle: self.handle.clone(),
            store: self.store.clone(),
            shared: self.shared.clone(),
        };
        self.shared
            .spawn(async move { work.carry_out(action).await });
    }

    /// WhatsApp says a group changed: a line in its chat, a new name, and its members asked
    /// for again where they change.
    pub(super) async fn group_update(&mut self, group: &GroupUpdate) {
        let chat = group.group_jid.to_non_ad_string();
        let by = match &group.participant {
            Some(who) => Some(self.member(who, group.participant_pn.as_ref()).await),
            None => None,
        };
        let mut updates = Vec::new();
        let mut refetch = true;
        let change = match &*group.action {
            GroupNotificationAction::Add { participants, .. } => Some(Change::Added {
                who: self.members(participants).await,
            }),
            GroupNotificationAction::Remove { participants, .. } => {
                let who = self.members(participants).await;
                Some(match (&by, who.as_slice()) {
                    (Some(by), [one]) if by == one => Change::Left { who },
                    _ => Change::Removed { who },
                })
            }
            GroupNotificationAction::Promote { participants, .. } => Some(Change::Promoted {
                who: self.members(participants).await,
            }),
            GroupNotificationAction::Demote { participants, .. } => Some(Change::Demoted {
                who: self.members(participants).await,
            }),
            GroupNotificationAction::Subject { subject, .. } => {
                refetch = false;
                updates.push(Update::Chat {
                    id: chat.clone(),
                    name: Some(subject.clone()),
                    unread: None,
                });
                Some(Change::Renamed {
                    name: subject.clone(),
                })
            }
            GroupNotificationAction::Description { .. } => Some(Change::Described),
            GroupNotificationAction::Create { .. } => Some(Change::Created),
            GroupNotificationAction::Invite { .. } => None,
            GroupNotificationAction::Locked { .. }
            | GroupNotificationAction::Unlocked
            | GroupNotificationAction::MemberAddMode { .. } => None,
            _ => {
                refetch = false;
                None
            }
        };
        // Someone joining with the link is the one the notice names.
        let (by, change) = match (&*group.action, by) {
            (GroupNotificationAction::Invite { .. }, Some(who)) => {
                (None, Some(Change::Joined { who: vec![who] }))
            }
            (_, by) => (by, change),
        };
        if let Some(change) = change {
            let ts = group.timestamp.as_secs();
            let notice = group
                .notification_id
                .clone()
                .unwrap_or_else(|| ts.to_string());
            updates.push(Update::GroupEvent {
                chat: chat.clone(),
                id: format!("group-{notice}-{}", group.action_index),
                ts,
                by,
                change,
            });
        }
        self.emit(updates);
        if refetch {
            self.handle.update(move |s, _| s.group_changed(&chat));
        }
    }

    /// A group's picture changed: who changed it says so in the chat.
    pub(super) async fn group_picture(&mut self, picture: &PictureUpdate) {
        let (true, Some(author)) = (picture.jid.is_group(), picture.author.as_ref()) else {
            return;
        };
        let by = self.member(author, None).await;
        let ts = picture.timestamp.as_secs();
        let seen = picture.picture_id.clone().unwrap_or_else(|| ts.to_string());
        self.emit(vec![Update::GroupEvent {
            chat: picture.jid.to_non_ad_string(),
            id: format!("picture-{seen}"),
            ts,
            by: Some(by),
            change: Change::Picture {
                removed: picture.removed,
            },
        }]);
    }

    async fn members(&mut self, participants: &[GroupParticipantInfo]) -> Vec<String> {
        let mut who = Vec::with_capacity(participants.len());
        for p in participants {
            who.push(self.member(&p.jid, p.phone_number.as_ref()).await);
        }
        who
    }

    /// The address the app uses for someone in a group, this account's own included.
    async fn member(&mut self, jid: &Jid, phone: Option<&Jid>) -> String {
        if let Some(own) = own_number(&self.client, jid) {
            return own;
        }
        self.person(jid, phone).await
    }
}

/// This account's phone-number address, when `jid` is its hidden one.
fn own_number(client: &Client, jid: &Jid) -> Option<String> {
    client
        .lid()
        .filter(|own| jid.is_lid() && own.user == jid.user)?;
    client.pn().map(|pn| pn.to_non_ad_string())
}

/// What one group action needs, apart from the session.
struct Work {
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
}

impl Work {
    async fn carry_out(&self, action: Action) {
        match action {
            Action::Fetch { chat } => self.fetch(&chat).await,
            Action::Create {
                local,
                name,
                people,
                picture,
            } => self.create(local, name, people, picture.as_deref()).await,
            Action::Rename { chat, name } => {
                let Some(jid) = group_jid(&chat) else { return };
                let done = match GroupSubject::new(name.clone()) {
                    Ok(subject) => matches!(
                        timeout(
                            LOOKUP_TIMEOUT,
                            self.client.groups().set_subject(jid, subject)
                        )
                        .await,
                        Ok(Ok(()))
                    ),
                    Err(_) => false,
                };
                self.told(done, &chat, Change::Renamed { name }, "rename");
                // A refused name comes back as WhatsApp has it.
                self.fetch(&chat).await;
            }
            Action::Describe { chat, text } => {
                let Some(jid) = group_jid(&chat) else { return };
                let description = match text.trim() {
                    "" => Ok(None),
                    text => GroupDescription::new(text).map(Some),
                };
                let done = match description {
                    Ok(description) => matches!(
                        timeout(
                            LOOKUP_TIMEOUT,
                            self.client.groups().set_description(
                                jid,
                                description,
                                PreviousDescription::Resolve
                            )
                        )
                        .await,
                        Ok(Ok(()))
                    ),
                    Err(_) => false,
                };
                self.told(done, &chat, Change::Described, "description");
                self.fetch(&chat).await;
            }
            Action::Picture { chat, path } => {
                let Some(jid) = group_jid(&chat) else { return };
                let done = self.set_picture(&jid, &path).await;
                self.told(done, &chat, Change::Picture { removed: false }, "picture");
            }
            Action::Members {
                chat,
                change,
                people,
            } => self.members(&chat, change, people).await,
            Action::Leave { chat } => {
                let Some(jid) = group_jid(&chat) else { return };
                let done = matches!(
                    timeout(LOOKUP_TIMEOUT, self.client.groups().leave(jid)).await,
                    Ok(Ok(()))
                );
                let me = self.me();
                self.told(done, &chat, Change::Left { who: vec![me] }, "leave");
            }
            Action::Invite { chat, reset } => {
                let answered = {
                    let (handle, chat) = (self.handle.clone(), chat.clone());
                    Settle::new(move || {
                        handle.update(move |s, tx| s.invite_arrived(&chat, None, tx))
                    })
                };
                let Some(jid) = group_jid(&chat) else { return };
                let groups = self.client.groups();
                let link = match timeout(LOOKUP_TIMEOUT, groups.get_invite_link(jid, reset)).await {
                    Ok(Ok(link)) => Some(link),
                    _ => {
                        note("invite link failed");
                        None
                    }
                };
                answered.defuse();
                self.handle
                    .update(move |s, tx| s.invite_arrived(&chat, link, tx));
            }
        }
    }

    /// Asks for a group's members, roles, name and description, and hands them to the window.
    async fn fetch(&self, chat: &str) {
        let Some(jid) = group_jid(chat) else { return };
        let groups = self.client.groups();
        let Ok(Ok(mut meta)) = timeout(LOOKUP_TIMEOUT, groups.fetch_metadata(&jid)).await else {
            note("group info failed");
            return;
        };
        groups.resolve_participant_addresses(&mut meta).await;
        let fetched = self.fetched(&meta);
        let chat = chat.to_owned();
        self.handle
            .update(move |s, _| s.group_fetched(&chat, fetched));
    }

    /// A group's members by the addresses the app uses: a hidden one becomes its phone number
    /// wherever WhatsApp knows it, and that is kept as an alias.
    fn fetched(&self, meta: &GroupMetadata) -> Fetched {
        let mut ids = Vec::with_capacity(meta.participants.len());
        let mut aliases = Vec::new();
        for p in &meta.participants {
            let own = own_number(&self.client, &p.jid);
            let phone = p.phone_number.as_ref().filter(|j| j.is_pn());
            let (id, alias) = match own {
                Some(own) => (own.clone(), Some((p.jid.to_non_ad_string(), own))),
                None => address(&p.jid, phone),
            };
            if let Ok(mut wire) = self.shared.wire.lock() {
                wire.entry(id.clone()).or_insert_with(|| p.jid.to_non_ad());
            }
            aliases.extend(alias);
            ids.push(id);
        }
        Fetched {
            group: group_of(meta, ids),
            name: meta.subject.clone(),
            aliases,
        }
    }

    async fn create(
        &self,
        local: String,
        name: String,
        people: Vec<String>,
        picture: Option<&Path>,
    ) {
        // Stopped with the session, or refused: the window gets the name back to try again.
        let failed = {
            let (handle, local) = (self.handle.clone(), local.clone());
            Settle::new(move || handle.update(move |s, _| s.group_created(&local, None)))
        };
        let participants = people
            .iter()
            .filter_map(|id| self.shared.wire(id))
            .map(|jid| GroupParticipantOptions::new(jid.to_non_ad()))
            .collect();
        let options = GroupCreateOptions::new(name.clone()).with_participants(participants);
        let made = timeout(LOOKUP_TIMEOUT, self.client.groups().create_group(options)).await;
        let Ok(Ok(made)) = made else {
            note("group not created");
            return;
        };
        let mut meta = made.metadata;
        let chat = meta.id.to_non_ad_string();
        self.client
            .groups()
            .resolve_participant_addresses(&mut meta)
            .await;
        let fetched = self.fetched(&meta);
        emit(
            &self.handle,
            &self.store,
            vec![
                Update::Chat {
                    id: chat.clone(),
                    name: Some(name),
                    unread: None,
                },
                self.mine(&chat, Change::Created),
            ],
        );
        failed.defuse();
        let opened = chat.clone();
        self.handle.update(move |s, _| {
            s.group_fetched(&opened, fetched);
            s.group_created(&local, Some(opened.clone()));
        });
        if let Some(path) = picture {
            let done = self.set_picture(&meta.id, path).await;
            self.told(done, &chat, Change::Picture { removed: false }, "picture");
        }
    }

    /// Makes the file at `path` the group's picture. True once WhatsApp has it.
    async fn set_picture(&self, jid: &Jid, path: &Path) -> bool {
        let path = path.to_owned();
        let jpeg = tokio::task::spawn_blocking(move || square_jpeg(&path))
            .await
            .ok()
            .flatten();
        let Some(jpeg) = jpeg else {
            note("group picture unreadable");
            return false;
        };
        let groups = self.client.groups();
        let set = groups.set_profile_picture(jid.clone(), jpeg);
        let done = matches!(timeout(LOOKUP_TIMEOUT, set).await, Ok(Ok(_)));
        if done {
            let _ = self.shared.avatars.send(Want {
                id: jid.to_non_ad_string(),
                changed: true,
            });
        }
        done
    }

    async fn members(&self, chat: &str, change: Membership, people: Vec<String>) {
        let Some(jid) = group_jid(chat) else { return };
        let targets = match change {
            Membership::Add => people
                .iter()
                .filter_map(|id| Some((id.clone(), self.shared.wire(id)?.to_non_ad())))
                .collect(),
            _ => self.in_group(&jid, &people).await,
        };
        if targets.is_empty() {
            return;
        }
        let jids: Vec<Jid> = targets.iter().map(|(_, jid)| jid.clone()).collect();
        let groups = self.client.groups();
        let answer = match change {
            Membership::Add => timeout(LOOKUP_TIMEOUT, groups.add_participants(jid, &jids)).await,
            Membership::Remove => {
                timeout(LOOKUP_TIMEOUT, groups.remove_participants(jid, &jids)).await
            }
            Membership::Promote => {
                timeout(LOOKUP_TIMEOUT, groups.promote_participants(jid, &jids)).await
            }
            Membership::Demote => {
                timeout(LOOKUP_TIMEOUT, groups.demote_participants(jid, &jids)).await
            }
        };
        let done = match answer {
            Ok(Ok(answers)) => {
                let answers: Vec<(Jid, Option<Jid>, bool)> = answers
                    .into_iter()
                    .map(|a| (a.jid.clone(), a.phone_number.clone(), a.is_ok()))
                    .collect();
                accepted(&targets, &answers)
            }
            _ => Vec::new(),
        };
        if done.len() < targets.len() {
            note("some group members unchanged");
        }
        if !done.is_empty() {
            let change = match change {
                Membership::Add => Change::Added { who: done },
                Membership::Remove => Change::Removed { who: done },
                Membership::Promote => Change::Promoted { who: done },
                Membership::Demote => Change::Demoted { who: done },
            };
            emit(&self.handle, &self.store, vec![self.mine(chat, change)]);
        }
        self.fetch(chat).await;
    }

    /// The addresses WhatsApp knows these members of the group by. Whoever the group's own list
    /// doesn't name goes by the address the app last saw them with.
    async fn in_group(&self, jid: &Jid, people: &[String]) -> Vec<(String, Jid)> {
        let groups = self.client.groups();
        let mut listed: Vec<(String, Jid)> = Vec::new();
        if let Ok(Ok(mut meta)) = timeout(LOOKUP_TIMEOUT, groups.fetch_metadata(jid)).await {
            groups.resolve_participant_addresses(&mut meta).await;
            let ids = self.fetched(&meta).group.members;
            listed = meta
                .participants
                .iter()
                .zip(ids)
                .map(|(p, m)| (m.id, p.jid.to_non_ad()))
                .collect();
        }
        people
            .iter()
            .filter_map(|id| match listed.iter().find(|(m, _)| m == id) {
                Some((_, jid)) => Some((id.clone(), jid.clone())),
                None => Some((id.clone(), self.shared.wire(id)?.to_non_ad())),
            })
            .collect()
    }

    fn me(&self) -> String {
        self.client
            .pn()
            .map_or_else(|| ME.to_owned(), |pn| pn.to_non_ad_string())
    }

    /// A line for what this account just did in a group.
    fn mine(&self, chat: &str, change: Change) -> Update {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let ts = now();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        Update::GroupEvent {
            chat: chat.to_owned(),
            id: format!("group-mine-{ts}-{n}"),
            ts,
            by: Some(self.me()),
            change,
        }
    }

    /// Says in the chat what was done, once WhatsApp has it.
    fn told(&self, done: bool, chat: &str, change: Change, what: &str) {
        if done {
            emit(&self.handle, &self.store, vec![self.mine(chat, change)]);
        } else {
            note(&format!("group {what} failed"));
        }
    }
}

fn group_jid(chat: &str) -> Option<Jid> {
    chat.parse::<Jid>().ok().filter(|jid| jid.is_group())
}

/// The address the app uses for a group member, and the alias that says a hidden one is a
/// phone number's.
fn address(jid: &Jid, phone: Option<&Jid>) -> (String, Option<(String, String)>) {
    match phone {
        Some(phone) if jid.is_lid() => {
            let id = phone.to_non_ad_string();
            (id.clone(), Some((jid.to_non_ad_string(), id)))
        }
        _ => (jid.to_non_ad_string(), None),
    }
}

fn role(kind: ParticipantType) -> Role {
    match kind {
        ParticipantType::Member => Role::Member,
        ParticipantType::Admin => Role::Admin,
        ParticipantType::SuperAdmin => Role::Creator,
    }
}

/// A group as the window keeps it, from what WhatsApp said: `ids` are the members' addresses,
/// in the order of its participants.
fn group_of(meta: &GroupMetadata, ids: Vec<String>) -> Group {
    let members: Vec<Member> = meta
        .participants
        .iter()
        .zip(ids)
        .map(|(p, id)| Member {
            id,
            role: role(p.participant_type),
        })
        .collect();
    Group {
        size: meta.participant_count.unwrap_or(members.len() as u32),
        members,
        description: meta
            .description
            .clone()
            .filter(|text| !text.trim().is_empty()),
        locked: meta.is_locked,
        open: meta.member_add_mode == Some(MemberAddMode::AllMemberAdd),
    }
}

/// The people a change was made for, of those asked. WhatsApp answers for each one: by the
/// address it knows them by, maybe their number too, and whether it was done.
fn accepted(targets: &[(String, Jid)], answers: &[(Jid, Option<Jid>, bool)]) -> Vec<String> {
    targets
        .iter()
        .filter(|(_, jid)| {
            answers.iter().any(|(who, phone, ok)| {
                *ok && (who.user == jid.user || phone.as_ref().is_some_and(|p| p.user == jid.user))
            })
        })
        .map(|(id, _)| id.clone())
        .collect()
}

/// The picture at `path` as WhatsApp takes a group's: the middle square, 640 points a side,
/// upright, as a JPEG, on white where it is see-through.
fn square_jpeg(path: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);
    let (w, h) = (picture.width(), picture.height());
    let side = w.min(h);
    if side == 0 {
        return None;
    }
    let square = picture
        .crop_imm((w - side) / 2, (h - side) / 2, side, side)
        .resize_exact(PICTURE_SIDE, PICTURE_SIDE, FilterType::Lanczos3)
        .to_rgba8();
    let flat = RgbImage::from_fn(PICTURE_SIDE, PICTURE_SIDE, |x, y| {
        let [r, g, b, a] = square.get_pixel(x, y).0;
        let over = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    });
    let mut out = Vec::new();
    flat.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
        &mut out, 86,
    ))
    .ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::GroupParticipant;

    fn participant(jid: &str, kind: ParticipantType, phone: Option<&str>) -> GroupParticipant {
        let mut p = GroupParticipant::new(jid.parse().expect("an address"));
        p.participant_type = kind;
        p.phone_number = phone.map(|p| p.parse().expect("a number"));
        p
    }

    #[test]
    fn members_come_from_the_metadata_with_their_roles() {
        let mut meta = GroupMetadata::new("120363041234567890@g.us".parse().expect("a group"));
        meta.participants = vec![
            participant(
                "4526778899@s.whatsapp.net",
                ParticipantType::SuperAdmin,
                None,
            ),
            participant(
                "111222333@lid",
                ParticipantType::Admin,
                Some("4528901234@s.whatsapp.net"),
            ),
            participant("444555666@lid", ParticipantType::Member, None),
        ];
        meta.description = Some("Søndage kl. 9.30".into());
        meta.is_locked = true;
        meta.member_add_mode = Some(MemberAddMode::AllMemberAdd);

        let mut aliases = Vec::new();
        let ids: Vec<String> = meta
            .participants
            .iter()
            .map(|p| {
                let (id, alias) = address(&p.jid, p.phone_number.as_ref());
                aliases.extend(alias);
                id
            })
            .collect();
        let group = group_of(&meta, ids);
        let roles: Vec<(&str, Role)> = group
            .members
            .iter()
            .map(|m| (m.id.as_str(), m.role))
            .collect();
        assert_eq!(
            roles,
            vec![
                ("4526778899@s.whatsapp.net", Role::Creator),
                ("4528901234@s.whatsapp.net", Role::Admin),
                ("444555666@lid", Role::Member),
            ],
            "a hidden member goes by their number where it is known"
        );
        assert_eq!(
            aliases,
            vec![("111222333@lid".into(), "4528901234@s.whatsapp.net".into())]
        );
        assert_eq!(group.description.as_deref(), Some("Søndage kl. 9.30"));
        assert!(group.locked && group.open);
        assert_eq!(group.size, 3);
        assert_eq!(group.count(), 3);
    }

    #[test]
    fn only_the_people_whatsapp_accepted_were_changed() {
        let astrid: Jid = "4520112233@s.whatsapp.net".parse().expect("an address");
        let mads: Jid = "4526778899@s.whatsapp.net".parse().expect("an address");
        let targets = vec![
            ("astrid".to_owned(), astrid.clone()),
            ("mads".to_owned(), mads.clone()),
        ];
        // Astrid answered by her hidden address and her number; Mads only lets contacts add him.
        let hidden: Jid = "111222333@lid".parse().expect("an address");
        let answers = vec![
            (hidden, Some(astrid.clone()), true),
            (mads.clone(), None, false),
        ];
        assert_eq!(accepted(&targets, &answers), vec!["astrid".to_owned()]);
    }

    #[test]
    fn a_group_picture_is_a_square_jpeg() {
        let dir = std::env::temp_dir().join(format!("whatsapp-rune-group-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let path = dir.join("wide.png");
        RgbImage::from_pixel(900, 300, image::Rgb([200, 120, 40]))
            .save(&path)
            .expect("a picture");
        let jpeg = square_jpeg(&path).expect("a square");
        let back = image::load_from_memory(&jpeg).expect("decodes");
        assert_eq!((back.width(), back.height()), (PICTURE_SIDE, PICTURE_SIDE));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(square_jpeg(&dir.join("missing.png")).is_none());
    }
}
