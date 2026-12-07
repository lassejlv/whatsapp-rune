//! Profile pictures: checked with WhatsApp, fetched when new, and kept in the avatars folder.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::AppHandle;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{sleep, timeout};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore_binary::JidExt;
use whatsapp_rust::{
    ProfilePictureLookup, ProfilePictureRequest, ProfilePictureTarget, ProfilePictureType,
};

use crate::files;
use crate::model::{Avatar, State, Update};
use crate::store::Store;

use super::{LOOKUP_TIMEOUT, Shared, Want, emit, now, write_file};

/// A profile picture is checked again after this long.
const AVATAR_FRESH: i64 = 86_400;
/// Profile pictures are asked for this far apart, and at most this many in one session.
const AVATAR_GAP: Duration = Duration::from_millis(500);
const AVATAR_CAP: usize = 400;

/// Keeps profile pictures current: asks WhatsApp for each wanted chat's picture, fetches
/// one that is new, and leaves alone what was checked within a day.
pub(super) async fn avatars(
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
    known: Arc<Mutex<HashMap<String, Avatar>>>,
    mut wanted: UnboundedReceiver<Want>,
) {
    let web: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(LOOKUP_TIMEOUT))
        .build()
        .into();
    let folder = &shared.folders.avatars;
    let mut asked = 0;
    while let Some(want) = wanted.recv().await {
        let had = known.lock().ok().and_then(|k| k.get(&want.id).cloned());
        let fresh = had.as_ref().is_some_and(|a| now() - a.at < AVATAR_FRESH);
        if (fresh && !want.changed) || asked >= AVATAR_CAP {
            continue;
        }
        let Some(jid) = shared.wire(&want.id) else {
            continue;
        };
        asked += 1;
        let target = if jid.is_group() {
            ProfilePictureTarget::Group(&jid)
        } else {
            ProfilePictureTarget::Contact(&jid)
        };
        // Only a picture that is still on disk can be "unchanged".
        let here = had
            .as_ref()
            .filter(|a| a.file.as_ref().is_some_and(|f| folder.join(f).exists()));
        let request = ProfilePictureRequest::new(target, ProfilePictureType::Preview)
            .existing_id(here.and_then(|a| a.pic.as_deref()));
        let answer = timeout(LOOKUP_TIMEOUT, client.pictures().lookup(request)).await;
        let next = match answer {
            Ok(Ok(ProfilePictureLookup::Found(picture))) => {
                let (web, url) = (web.clone(), picture.url.clone());
                let bytes = tokio::task::spawn_blocking(move || {
                    let mut answer = web.get(&url).call().ok()?;
                    answer
                        .body_mut()
                        .with_config()
                        .limit(4 * 1024 * 1024)
                        .read_to_vec()
                        .ok()
                })
                .await
                .ok()
                .flatten();
                let name = format!("{}-{}.jpg", files::safe(&want.id), files::safe(&picture.id));
                match bytes {
                    Some(bytes) if write_file(&folder.join(&name), &bytes).is_ok() => {
                        Some(Avatar {
                            file: Some(name),
                            pic: Some(picture.id),
                            at: now(),
                        })
                    }
                    _ => None,
                }
            }
            Ok(Ok(ProfilePictureLookup::Unchanged)) => {
                here.cloned().map(|a| Avatar { at: now(), ..a })
            }
            Ok(Ok(ProfilePictureLookup::NotFound | ProfilePictureLookup::NotAuthorized)) => {
                Some(Avatar {
                    file: None,
                    pic: None,
                    at: now(),
                })
            }
            _ => {
                // No answer: leave what there is, and ask again in an hour at the earliest.
                if let Ok(mut known) = known.lock() {
                    let kept = known.entry(want.id.clone()).or_default();
                    kept.at = now() - AVATAR_FRESH + 3600;
                }
                None
            }
        };
        if let Some(next) = next {
            if let Some(old) = had.as_ref().and_then(|a| a.file.as_ref())
                && next.file.as_ref() != Some(old)
            {
                let _ = tokio::fs::remove_file(folder.join(old)).await;
            }
            if let Ok(mut known) = known.lock() {
                known.insert(want.id.clone(), next.clone());
            }
            emit(
                &handle,
                &store,
                vec![Update::Avatar {
                    id: want.id,
                    file: next.file,
                    pic: next.pic,
                    at: next.at,
                }],
            );
        }
        sleep(AVATAR_GAP).await;
    }
}
