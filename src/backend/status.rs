//! Status updates: read from WhatsApp's status feed (`status@broadcast`) as they arrive and from
//! history, their files fetched when one is viewed, and a read receipt for each one viewed. This
//! account's own are posted and deleted here too, to the people its status privacy names; who
//! viewed them comes back as receipts.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use rune::AppHandle;
use tokio::time::{sleep, timeout};
use whatsapp_rust::download::{DownloadLimits, DownloadParams};
use whatsapp_rust::media::{ImageOptions, VideoOptions, image_message, video_message};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::proto_helpers::MessageExt;
use whatsapp_rust::wacore::types::events::{ContactRemoved, ContactUpdate, Receipt};
use whatsapp_rust::wacore::types::message::MessageInfo;
use whatsapp_rust::wacore::types::presence::ReceiptType;
use whatsapp_rust::waproto::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::waproto::whatsapp::sync_action_value::StatusPrivacyAction;
use whatsapp_rust::{
    AppStateResyncMode, Jid, MessageId, StatusPrivacySetting, StatusSendOptions, UploadOptions,
    WAPatchName,
};

use crate::files;
use crate::model::{Kind, ME, Media, State, Update};
use crate::pictures::{from_base64, to_base64};
use crate::status::{Ask, Change, FILE_PREFIX, Font, Privacy, Story};
use crate::store::Store;

use super::protocol::{Content, content, unix_secs};
use super::session::Session;
use super::{FILE_TIMEOUT, LOOKUP_TIMEOUT, Settle, Shared, emit, note, write_file};

/// The largest photo or video posted: it is held in memory while it goes out.
const LARGEST: u64 = 100 * 1024 * 1024;
/// How long the session may take to hand the window every contact the phone sent, once they
/// all came.
const CONTACTS_SETTLE: Duration = Duration::from_secs(60);
/// How many phone numbers are asked about at once for their hidden address.
const LOOKUP_BATCH: usize = 100;
/// How long deleting an update for everyone it went to may take.
const REVOKE_TIMEOUT: Duration = Duration::from_secs(60);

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
    /// A message on the status feed arriving now. One this account posted from the phone is
    /// listed as its own.
    pub(super) async fn status(
        &mut self,
        message: &wa::Message,
        info: &MessageInfo,
        out: &mut Vec<Update>,
    ) {
        let source = &info.source;
        let Some(read) = read(message) else {
            return;
        };
        let who = if source.is_from_me {
            ME.to_owned()
        } else {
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
            who
        };
        out.push(Update::Story(match read {
            Read::Posted(mut story) => {
                if who != ME {
                    self.want(who.clone(), false);
                }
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
            let poster = key.participant.as_deref().or(info.participant.as_deref());
            let Some(id) = key.id.clone() else {
                continue;
            };
            let Some(read) = read(message) else {
                continue;
            };
            // This account's own, posted from the phone, are listed as its own.
            let who = if key.from_me == Some(true) {
                ME.to_owned()
            } else {
                let Some(poster) = poster else {
                    continue;
                };
                let Some(who) = self.address(poster).await else {
                    continue;
                };
                who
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

    /// A receipt on the status feed: this account viewed an update on another device, or
    /// someone viewed one of this account's own.
    pub(super) async fn status_receipt(&mut self, receipt: &Receipt) {
        let viewed = matches!(
            receipt.r#type,
            ReceiptType::ReadSelf
                | ReceiptType::PlayedSelf
                | ReceiptType::Read
                | ReceiptType::Played
        );
        if !viewed {
            return;
        }
        let ids = receipt.message_ids.iter().map(|id| id.to_string());
        if receipt.source.is_from_me {
            let ids = ids.collect();
            self.emit(vec![Update::Story(Change::Seen { ids })]);
            return;
        }
        let source = &receipt.source;
        let who = self
            .person(&source.sender, source.sender_alt.as_ref())
            .await;
        let views = ids
            .map(|id| {
                Update::Story(Change::Viewed {
                    id,
                    who: who.clone(),
                })
            })
            .collect();
        self.emit(views);
    }

    /// The phone said who this account's updates are shown to (or, `None`, it has said nothing
    /// to this computer): the window hears it with each list as the addresses the app uses.
    pub(super) async fn status_privacy(&mut self, action: Option<&StatusPrivacyAction>) {
        let privacy = match action.map(read_privacy) {
            Some(Privacy::Except(list)) => Some(Privacy::Except(self.addresses(list).await)),
            Some(Privacy::Only(list)) => Some(Privacy::Only(self.addresses(list).await)),
            other => other,
        };
        self.handle.update(move |s, _| s.set_privacy(privacy));
    }

    async fn addresses(&mut self, list: Vec<String>) -> Vec<String> {
        let mut out = Vec::new();
        for jid in list {
            if let Some(id) = self.address(&jid).await {
                out.push(id);
            }
        }
        out
    }

    /// A contact saved or changed on the phone. It counts toward "My contacts" while it has a
    /// name: without one it isn't in the address book.
    pub(super) async fn contact_saved(&mut self, contact: &ContactUpdate) {
        if !(contact.jid.is_pn() || contact.jid.is_lid()) {
            return;
        }
        let action = &contact.action;
        let named = [&action.full_name, &action.first_name]
            .iter()
            .any(|n| n.as_deref().is_some_and(|n| !n.trim().is_empty()));
        let phone = action.pn_jid.as_deref().and_then(|p| p.parse::<Jid>().ok());
        let id = self.person(&contact.jid, phone.as_ref()).await;
        self.contact(Change::Contact { id, saved: named });
    }

    /// A contact was deleted on the phone.
    pub(super) async fn contact_removed(&mut self, removed: &ContactRemoved) {
        if !(removed.jid.is_pn() || removed.jid.is_lid()) {
            return;
        }
        let id = self.person(&removed.jid, None).await;
        self.contact(Change::Contact { id, saved: false });
    }

    /// Hands the window a change to the contacts. It isn't logged: the contacts are loaded
    /// again, whole, every run before anything is posted, so a change missed while the app
    /// wasn't running can't linger.
    fn contact(&self, change: Change) {
        self.handle
            .update(move |s, _| s.apply(Update::Story(change)));
    }

    /// Loads the saved contacts again: those known are forgotten, the phone's whole list is
    /// asked of WhatsApp, and once every contact in it has reached the window the list counts
    /// as complete. If that can't be finished, the window hears so, and posting stays off.
    fn reload_contacts(&self) {
        self.contact(Change::Contacts { complete: false });
        let (client, handle, shared) = (
            self.client.clone(),
            self.handle.clone(),
            self.shared.clone(),
        );
        self.shared.spawn(async move {
            // Also when stopped with the session.
            let failed = {
                let handle = handle.clone();
                Settle::new(move || handle.update(|s, _| s.contacts_failed()))
            };
            let report = client
                .resync_app_state(
                    [WAPatchName::CriticalUnblockLow],
                    AppStateResyncMode::Snapshot,
                )
                .await;
            if !report.is_ok_and(|r| r.synced.contains(&WAPatchName::CriticalUnblockLow)) {
                note("the contacts couldn't be loaded");
                return;
            }
            // Every contact the phone sent was handed to the session before the call returned:
            // once the session has handled that many events, the window has them all.
            let reported = shared.reported.load(Ordering::Acquire);
            let settled = timeout(CONTACTS_SETTLE, async {
                while shared.handled.load(Ordering::Acquire) < reported {
                    sleep(Duration::from_millis(50)).await;
                }
            })
            .await;
            if settled.is_err() {
                note("the contacts took too long to settle");
                return;
            }
            failed.defuse();
            handle.update(|s, _| s.apply(Update::Story(Change::Contacts { complete: true })));
        });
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
            Ask::Post {
                story,
                audience,
                privacy,
            } => {
                let (store, shared) = (self.store.clone(), self.shared.clone());
                self.shared.spawn(post(
                    client,
                    handle,
                    store,
                    shared,
                    (story, audience, privacy),
                ));
            }
            Ask::Revoke { id, audience } => self.shared.spawn(revoke(client, id, audience)),
            Ask::Contacts => self.reload_contacts(),
        }
    }
}

/// The account's status privacy as WhatsApp keeps it, each list as the addresses it names.
/// Only a plain "My contacts", "My contacts except…" or "Only share with…" is followed: close
/// friends, a custom list, several modes at once, or one this app doesn't know is
/// [`Privacy::Other`]. So is a list of people left out that names someone it can't read.
pub(super) fn read_privacy(action: &StatusPrivacyAction) -> Privacy {
    use wa::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
    let Some(mode) = action.mode.as_ref().and_then(|m| m.as_known()) else {
        return Privacy::Other;
    };
    if action.modes.iter().any(|m| m.as_known() != Some(mode))
        || action
            .custom_lists
            .iter()
            .any(|l| l.is_selected == Some(true))
    {
        return Privacy::Other;
    }
    let people: Vec<Option<String>> = action
        .user_jid
        .iter()
        .map(|j| {
            j.parse::<Jid>()
                .ok()
                .filter(|j| j.is_pn() || j.is_lid())
                .map(|j| j.to_non_ad_string())
        })
        .collect();
    match mode {
        Mode::CONTACTS => Privacy::Contacts,
        Mode::DENY_LIST if people.iter().all(Option::is_some) => {
            Privacy::Except(people.into_iter().flatten().collect())
        }
        Mode::ALLOW_LIST => Privacy::Only(people.into_iter().flatten().collect()),
        _ => Privacy::Other,
    }
}

/// What WhatsApp is told the update's privacy was.
fn setting_of(privacy: &Privacy) -> StatusPrivacySetting {
    match privacy {
        Privacy::Except(_) => StatusPrivacySetting::DenyList,
        Privacy::Only(_) => StatusPrivacySetting::AllowList,
        _ => StatusPrivacySetting::Contacts,
    }
}

/// One person, by the parts of the two addresses WhatsApp may know them by that this device
/// knows: their phone number, and their hidden address (LID).
#[derive(Clone, Debug, Default, PartialEq)]
struct Who {
    pn: Option<String>,
    lid: Option<String>,
}

impl Who {
    /// Certainly the same person: an address they share.
    fn surely(&self, other: &Who) -> bool {
        let same = |a: &Option<String>, b: &Option<String>| a.is_some() && a == b;
        same(&self.pn, &other.pn) || same(&self.lid, &other.lid)
    }

    /// Perhaps the same person: certainly, or no address of one can be held against the
    /// other's.
    fn maybe(&self, other: &Who) -> bool {
        let comparable = (self.pn.is_some() && other.pn.is_some())
            || (self.lid.is_some() && other.lid.is_some());
        self.surely(other) || !comparable
    }
}

/// Addresses as WhatsApp's, a person's only.
fn jids(list: &[String]) -> Vec<Jid> {
    list.iter()
        .filter_map(|a| a.parse::<Jid>().ok())
        .filter(|j| j.is_pn() || j.is_lid())
        .map(|j| j.to_non_ad())
        .collect()
}

/// Each person's two addresses, as far as this device knows them.
async fn identities(client: &Client, people: &[Jid]) -> Vec<Who> {
    let mut out = Vec::with_capacity(people.len());
    for jid in people {
        let entry = client.get_lid_pn_entry(jid).await.ok().flatten();
        out.push(if jid.is_lid() {
            Who {
                lid: Some(jid.user.to_string()),
                pn: entry.map(|e| e.phone_number.to_string()),
            }
        } else {
            Who {
                pn: Some(jid.user.to_string()),
                lid: entry.map(|e| e.lid.to_string()),
            }
        });
    }
    out
}

/// Asks WhatsApp for the hidden address of each phone number this device hasn't matched to
/// one yet; the library keeps what it answers. Those it doesn't answer for stay unmatched.
async fn learn_lids<'a>(client: &Client, people: impl Iterator<Item = &'a Jid>) {
    let mut unknown = Vec::new();
    let mut seen = HashSet::new();
    for jid in people.filter(|j| j.is_pn()) {
        if seen.insert(jid.user.to_string())
            && matches!(client.get_lid_pn_entry(jid).await, Ok(None))
        {
            unknown.push(jid.clone());
        }
    }
    for batch in unknown.chunks(LOOKUP_BATCH) {
        if !matches!(
            timeout(LOOKUP_TIMEOUT, client.contacts().is_on_whatsapp(batch)).await,
            Ok(Ok(_))
        ) {
            note("hidden addresses couldn't be looked up");
        }
    }
}

/// Who an update goes to: the people the window chose, less anyone the status privacy
/// WhatsApp has now leaves out and anyone this account blocked, each by the hidden address a
/// status goes to. Where it can't be told whether someone is left out, they are. `None` when
/// the privacy changed since the window chose, or the block list can't be had.
async fn recipients(client: &Client, audience: &[String], chosen: &Privacy) -> Option<Vec<Jid>> {
    let now = client.status().audience().map(|a| read_privacy(&a))?;
    let list = match (&now, chosen) {
        (Privacy::Contacts, Privacy::Contacts) => Vec::new(),
        (Privacy::Except(list), Privacy::Except(_)) | (Privacy::Only(list), Privacy::Only(_)) => {
            jids(list)
        }
        _ => return None,
    };
    let blocked: Vec<Jid> = timeout(LOOKUP_TIMEOUT, client.blocking().get_blocklist())
        .await
        .ok()?
        .ok()?
        .into_iter()
        .map(|entry| entry.jid.to_non_ad())
        .filter(|j| j.is_pn() || j.is_lid())
        .collect();
    let people = jids(audience);
    learn_lids(client, people.iter().chain(&list).chain(&blocked)).await;
    let (people, list, blocked) = (
        identities(client, &people).await,
        identities(client, &list).await,
        identities(client, &blocked).await,
    );
    let mut out = Vec::new();
    let mut kept = HashSet::new();
    for person in &people {
        // A status reaches hidden addresses only.
        let Some(lid) = &person.lid else {
            continue;
        };
        let allowed = match &now {
            Privacy::Except(_) => !list.iter().any(|o| person.maybe(o)),
            Privacy::Only(_) => list.iter().any(|o| person.surely(o)),
            _ => true,
        };
        if allowed && !blocked.iter().any(|o| person.maybe(o)) && kept.insert(lid.clone()) {
            out.push(Jid::lid(lid.as_str()));
        }
    }
    Some(out)
}

/// A text update's message: its words on its colour, in its ink.
fn written(story: &Story) -> wa::Message {
    let mut text = wa::message::ExtendedTextMessage::default();
    text.text = Some(story.text.clone());
    text.background_argb = story.background;
    text.text_argb = story.ink;
    text.font = Some(wa::message::extended_text_message::FontType::SYSTEM);
    let mut message = wa::Message::default();
    message.extended_text_message = MessageField::some(text);
    message
}

/// Uploads an update's photo or video and builds its message. A copy is kept in the media
/// folder under the status prefix, so it goes with the update. Gives the message, the file as
/// WhatsApp keeps it, and where the copy is.
async fn upload(
    client: &Client,
    shared: &Shared,
    story: &Story,
) -> Option<(wa::Message, Media, PathBuf)> {
    let path = PathBuf::from(story.media.as_ref()?.file.as_ref()?);
    let path = if path.is_absolute() {
        path
    } else {
        shared.folders.media.join(path)
    };
    // Checked before the file is read: one too large is never loaded whole.
    if tokio::fs::metadata(&path).await.ok()?.len() > LARGEST {
        return None;
    }
    let kind = story.kind;
    let out = tokio::task::spawn_blocking(move || files::outgoing(&path, kind))
        .await
        .ok()??;
    // A photo that doesn't decode can't be a status.
    if out.kind != kind {
        return None;
    }
    let name = file_name(ME, &story.id, &out.ext);
    let kept = shared.folders.media.join(&name);
    write_file(&kept, &out.bytes).ok()?;
    let kind_of = if kind == Kind::Video {
        MediaType::Video
    } else {
        MediaType::Image
    };
    let Ok(upload) = client
        .upload(out.bytes, kind_of, UploadOptions::default())
        .await
    else {
        let _ = std::fs::remove_file(&kept);
        return None;
    };
    let stored = Media {
        path: upload.direct_path.clone(),
        key: to_base64(&upload.media_key),
        sha: to_base64(&upload.file_sha256),
        enc: to_base64(&upload.file_enc_sha256),
        size: upload.file_length,
        mime: out.mime.clone(),
        w: out.w,
        h: out.h,
        thumb: out.thumb.as_deref().map(to_base64),
        file: Some(name),
        ..Media::default()
    };
    let caption = Some(story.text.clone()).filter(|t| !t.is_empty());
    let message = if kind == Kind::Photo {
        let mut options = ImageOptions::default().with_mimetype(out.mime);
        if let Some(caption) = caption {
            options = options.with_caption(caption);
        }
        if let Some(thumb) = out.thumb {
            options = options.with_jpeg_thumbnail(thumb);
        }
        let mut message = image_message(upload, options);
        if let Some(image) = message.image_message.as_option_mut() {
            image.width = Some(out.w);
            image.height = Some(out.h);
        }
        message
    } else {
        let mut options = VideoOptions::default().with_mimetype(out.mime);
        if let Some(caption) = caption {
            options = options.with_caption(caption);
        }
        video_message(upload, options)
    };
    Some((message, stored, kept))
}

/// Posts one of this account's updates. The window hears the id WhatsApp gave it and who it
/// went to, or that it didn't go out.
async fn post(
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
    (story, audience, privacy): (Story, Vec<String>, Privacy),
) {
    let local = story.id.clone();
    // If this is stopped with its session, the update shows as not posted.
    let failed = {
        let (handle, local) = (handle.clone(), local.clone());
        Settle::new(move || handle.update(move |s, _| s.story_post_failed(&local)))
    };
    let mut kept = None;
    let posted = timeout(FILE_TIMEOUT, async {
        let recipients = recipients(&client, &audience, &privacy).await?;
        if recipients.is_empty() {
            return None;
        }
        let (message, media) = if story.kind == Kind::Text {
            (written(&story), None)
        } else {
            let (message, media, copy) = upload(&client, &shared, &story).await?;
            kept = Some(copy);
            (message, Some(media))
        };
        let options = StatusSendOptions::default().with_privacy(setting_of(&privacy));
        let sent = client
            .status()
            .send_raw(message, &recipients, options)
            .await
            .ok()?;
        let recipients = recipients.iter().map(|j| j.to_non_ad_string()).collect();
        Some((sent.message_id.to_string(), recipients, media))
    })
    .await
    .ok()
    .flatten();
    match posted {
        Some((id, audience, media)) => {
            failed.defuse();
            emit(
                &handle,
                &store,
                vec![Update::Story(Change::Sent {
                    local,
                    id,
                    audience,
                    media,
                })],
            );
        }
        None => {
            // Dropping `failed` says so; the copy goes, as nothing points at it.
            if let Some(copy) = kept {
                let _ = std::fs::remove_file(copy);
            }
            note("a status update couldn't be posted");
        }
    }
}

/// Deletes one of this account's updates for the people it went to.
async fn revoke(client: Arc<Client>, id: String, audience: Vec<String>) {
    let people = jids(&audience);
    learn_lids(&client, people.iter()).await;
    let mut kept = HashSet::new();
    let lids: Vec<Jid> = identities(&client, &people)
        .await
        .into_iter()
        .filter_map(|who| who.lid)
        .filter(|lid| kept.insert(lid.clone()))
        .map(|lid| Jid::lid(lid.as_str()))
        .collect();
    let Ok(id) = MessageId::new(id.as_str()) else {
        return;
    };
    if lids.is_empty() {
        note("a status update had no one to be deleted for");
        return;
    }
    let status = client.status();
    let revoke = status.revoke(id, &lids, StatusSendOptions::default());
    if !matches!(timeout(REVOKE_TIMEOUT, revoke).await, Ok(Ok(_))) {
        note("a status update couldn't be deleted");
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

    fn privacy(
        mode: wa::sync_action_value::status_privacy_action::StatusDistributionMode,
        people: &[&str],
    ) -> StatusPrivacyAction {
        let mut action = StatusPrivacyAction::default();
        action.mode = Some(mode.into());
        action.user_jid = people.iter().map(|p| p.to_string()).collect();
        action
    }

    #[test]
    fn the_status_privacy_is_followed_only_where_it_is_plain() {
        use wa::sync_action_value::status_privacy_action::{CustomList, StatusDistributionMode};
        let (astrid, mads) = ("4520112233@s.whatsapp.net", "88112233445566@lid");
        assert_eq!(
            read_privacy(&privacy(StatusDistributionMode::CONTACTS, &[astrid])),
            Privacy::Contacts,
            "the list means nothing for My contacts"
        );
        assert_eq!(
            read_privacy(&privacy(StatusDistributionMode::DENY_LIST, &[astrid, mads])),
            Privacy::Except(vec![astrid.into(), mads.into()])
        );
        assert_eq!(
            read_privacy(&privacy(StatusDistributionMode::ALLOW_LIST, &[astrid])),
            Privacy::Only(vec![astrid.into()])
        );
        // Who is left out must all be read, or nothing is followed.
        assert_eq!(
            read_privacy(&privacy(
                StatusDistributionMode::DENY_LIST,
                &[astrid, "not an address"]
            )),
            Privacy::Other
        );
        for other in [
            StatusDistributionMode::CLOSE_FRIENDS,
            StatusDistributionMode::CUSTOM_LIST,
        ] {
            assert_eq!(read_privacy(&privacy(other, &[])), Privacy::Other);
        }
        let mut unknown = StatusPrivacyAction::default();
        unknown.mode = Some(99.into());
        assert_eq!(read_privacy(&unknown), Privacy::Other);
        assert_eq!(
            read_privacy(&StatusPrivacyAction::default()),
            Privacy::Other,
            "no mode"
        );
        let mut several = privacy(StatusDistributionMode::CONTACTS, &[]);
        several.modes = vec![
            StatusDistributionMode::CONTACTS.into(),
            StatusDistributionMode::CLOSE_FRIENDS.into(),
        ];
        assert_eq!(read_privacy(&several), Privacy::Other);
        let mut listed = privacy(StatusDistributionMode::CONTACTS, &[]);
        let mut list = CustomList::default();
        list.is_selected = Some(true);
        listed.custom_lists = vec![list];
        assert_eq!(read_privacy(&listed), Privacy::Other);
    }

    #[test]
    fn someone_is_left_out_unless_they_are_surely_someone_else() {
        let who = |pn: Option<&str>, lid: Option<&str>| Who {
            pn: pn.map(Into::into),
            lid: lid.map(Into::into),
        };
        let astrid = who(Some("4520112233"), Some("881"));
        assert!(astrid.surely(&who(None, Some("881"))));
        assert!(astrid.surely(&who(Some("4520112233"), None)));
        assert!(
            !astrid.maybe(&who(Some("4526778899"), None)),
            "another number"
        );
        assert!(
            !astrid.maybe(&who(None, Some("882"))),
            "another hidden address"
        );
        // Known only by a hidden address, against someone known only by a number: they might
        // be one person, so the left-out list wins.
        let hidden = who(None, Some("883"));
        assert!(hidden.maybe(&who(Some("4520112233"), None)));
        assert!(!hidden.surely(&who(Some("4520112233"), None)));
    }

    #[test]
    fn a_written_update_goes_out_as_it_reads_back() {
        let story = Story {
            kind: Kind::Text,
            text: "God søndag fra Amager".into(),
            background: Some(0xFF1E6E4F),
            ink: Some(0xFFFFFFFF),
            ..Story::default()
        };
        let Some(Read::Posted(back)) = read(&written(&story)) else {
            panic!("a text update");
        };
        assert_eq!(
            (back.text.as_str(), back.background, back.ink),
            ("God søndag fra Amager", Some(0xFF1E6E4F), Some(0xFFFFFFFF))
        );
    }

    #[test]
    fn files_of_different_posters_never_share_a_name() {
        let a = file_name("4520112233@s.whatsapp.net", "3EB0", "jpg");
        let b = file_name("4526778899@s.whatsapp.net", "3EB0", "jpg");
        assert_ne!(a, b);
        assert!(a.starts_with(FILE_PREFIX));
    }
}
