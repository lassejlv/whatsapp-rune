//! Message files: uploaded before a message goes out, fetched on request, and kept in the media
//! folder.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::AppHandle;
use tokio::time::timeout;
use whatsapp_rust::UploadOptions;
use whatsapp_rust::download::{DownloadLimits, DownloadParams};
use whatsapp_rust::media::{
    AudioOptions, DocumentOptions, ImageOptions, VideoOptions, audio_message, document_message,
    image_message, video_message,
};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::files;
use crate::model::{Kind, Media, Message, State, Update};
use crate::pictures::{from_base64, to_base64};
use crate::store::Store;

use super::{FILE_TIMEOUT, Settle, Shared, emit, note, write_file};

/// The largest file this app sends: it is held in memory while it goes out.
const LARGEST: usize = 100 * 1024 * 1024;

/// Removes a temporary pasted image once its uploaded copy is kept in the media folder.
pub(super) fn remove_pasted(media_dir: &Path, path: &Path) {
    if path.parent() == Some(media_dir)
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(crate::model::PASTED_PREFIX))
    {
        let _ = std::fs::remove_file(path);
    }
}

/// Uploads a message's file and builds the message around it.
pub(super) async fn attach(
    client: &Arc<Client>,
    shared: &Shared,
    chat: &str,
    message: &Message,
    media: &Media,
    context: Option<wa::ContextInfo>,
) -> Option<(wa::Message, Media)> {
    let path = PathBuf::from(media.file.as_ref()?);
    let path = if path.is_absolute() {
        path
    } else {
        shared.folders.media.join(path)
    };
    // Checked before the file is read: one too large to send is never loaded whole.
    let size = tokio::fs::metadata(&path).await.ok()?.len();
    if size > LARGEST as u64 {
        return None;
    }
    let kind = message.kind;
    let out = tokio::task::spawn_blocking(move || files::outgoing(&path, kind))
        .await
        .ok()??;
    // A photo that doesn't decode goes as a document, under its own name.
    let (kind, name) = (out.kind, media.name.clone().or_else(|| out.name.clone()));
    if out.bytes.len() > LARGEST {
        return None;
    }
    // A copy stays in the media folder, so the message still opens if the original moves.
    // If the copy can't be written, the message keeps pointing at the original.
    let kept = media_name(chat, &message.id, &out.ext);
    let kept = match write_file(&shared.folders.media.join(&kept), &out.bytes) {
        Ok(()) => Some(kept),
        Err(_) => media.file.clone(),
    };

    let kind_of = match kind {
        Kind::Photo => MediaType::Image,
        Kind::Video => MediaType::Video,
        Kind::Voice | Kind::Audio => MediaType::Audio,
        _ => MediaType::Document,
    };
    let upload = client
        .upload(out.bytes, kind_of, UploadOptions::default())
        .await
        .ok()?;
    let mut stored = Media {
        path: upload.direct_path.clone(),
        key: to_base64(&upload.media_key),
        sha: to_base64(&upload.file_sha256),
        enc: to_base64(&upload.file_enc_sha256),
        size: upload.file_length,
        mime: out.mime.clone(),
        w: out.w,
        h: out.h,
        secs: media.secs,
        name: name.clone(),
        thumb: out.thumb.as_deref().map(to_base64).or(media.thumb.clone()),
        file: kept,
        gif: media.gif,
        waveform: media.waveform.clone(),
    };
    let caption = Some(message.text.clone()).filter(|t| !t.is_empty());
    let context = context.map(Box::new);
    let mut wire = match kind {
        Kind::Photo => {
            let mut options = ImageOptions::default().with_mimetype(out.mime);
            if let Some(caption) = caption {
                options = options.with_caption(caption);
            }
            if let Some(thumb) = out.thumb {
                options = options.with_jpeg_thumbnail(thumb);
            }
            if let Some(context) = context {
                options = options.with_context_info(context);
            }
            let mut wire = image_message(upload, options);
            if let Some(image) = wire.image_message.as_option_mut() {
                image.width = Some(out.w);
                image.height = Some(out.h);
            }
            wire
        }
        Kind::Video => {
            let mut options = VideoOptions::default()
                .with_mimetype(out.mime)
                .with_gif_playback(media.gif);
            if let Some(caption) = caption {
                options = options.with_caption(caption);
            }
            if let Some(thumb) = media.thumb.as_deref().and_then(from_base64) {
                options = options.with_jpeg_thumbnail(thumb);
            }
            if let Some(context) = context {
                options = options.with_context_info(context);
            }
            video_message(upload, options)
        }
        Kind::Voice | Kind::Audio => {
            let mut options = AudioOptions::default()
                .with_mimetype(out.mime)
                .with_ptt(kind == Kind::Voice);
            if media.secs > 0 {
                options = options.with_duration_seconds(media.secs);
            }
            if let Some(waveform) = media.waveform.as_deref().and_then(from_base64) {
                options = options.with_waveform(waveform);
            }
            if let Some(context) = context {
                options = options.with_context_info(context);
            }
            audio_message(upload, options)
        }
        _ => {
            let mut options = DocumentOptions::default().with_mimetype(out.mime);
            if let Some(name) = &name {
                options = options
                    .with_file_name(name.clone())
                    .with_title(name.clone());
            }
            if let Some(caption) = caption {
                options = options.with_caption(caption);
            }
            if let Some(context) = context {
                options = options.with_context_info(context);
            }
            document_message(upload, options)
        }
    };
    if message.is_view_once() && matches!(kind, Kind::Photo | Kind::Video | Kind::Voice) {
        super::ephemeral::seal(&mut wire, &mut stored, &shared.folders.media);
    }
    Some((wire, stored))
}

/// What a message's file is called in the media folder. Message ids are only unique within
/// a chat, so the chat is part of the name. Files saved under the older name (the id alone)
/// still open: a message keeps the name its file was saved under.
fn media_name(chat: &str, id: &str, ext: &str) -> String {
    format!("{}-{}.{ext}", files::safe(chat), files::safe(id))
}

/// Fetches a favourite sticker's (or GIF's) file into the media folder, named after its
/// checksum, so every chat's copy and the favourite share it.
pub(super) async fn fetch_favorite(
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
    kind: Kind,
    media: Media,
) {
    let identity = media.identity().to_owned();
    let failed = {
        let (handle, identity) = (handle.clone(), identity.clone());
        Settle::new(move || handle.update(move |s, _| s.favorite_fetch_failed(&identity)))
    };
    let _turn = shared.fetches.acquire().await;
    let saved = timeout(FILE_TIMEOUT, async {
        let bytes = download(&client, kind, &media).await?;
        let ext = files::extension(kind, &media.mime, None);
        let name = format!("favorite-{}.{ext}", files::safe(&identity));
        write_file(&shared.folders.media.join(&name), &bytes).ok()?;
        files::quarantine(&shared.folders.media.join(&name));
        Some(name)
    })
    .await
    .ok()
    .flatten();
    match saved {
        Some(file) => {
            failed.defuse();
            emit(
                &handle,
                &store,
                vec![Update::FavoriteFile { identity, file }],
            );
        }
        None => note("a favourite couldn't be fetched"),
    }
}

/// A message's file, downloaded and decrypted.
async fn download(client: &Client, kind: Kind, media: &Media) -> Option<Vec<u8>> {
    let (key, sha, enc) = (
        from_base64(&media.key)?,
        from_base64(&media.sha)?,
        from_base64(&media.enc)?,
    );
    let kind_of = match kind {
        Kind::Photo => MediaType::Image,
        Kind::Video => MediaType::Video,
        Kind::Voice | Kind::Audio => MediaType::Audio,
        Kind::Sticker => MediaType::Sticker,
        _ => MediaType::Document,
    };
    let from = DownloadParams::encrypted(media.path.clone(), &key, &sha, &enc, media.size, kind_of)
        .ok()?;
    client.download(&from, DownloadLimits::default()).await.ok()
}

/// Fetches a message's file and saves it in the media folder.
pub(super) async fn fetch(
    client: Arc<Client>,
    handle: AppHandle<State>,
    store: Store,
    shared: Arc<Shared>,
    (chat, id, kind, media): (String, String, Kind, Media),
) {
    // If this is stopped with its session, the message is shown as not fetched.
    let failed = {
        let (handle, chat, id) = (handle.clone(), chat.clone(), id.clone());
        Settle::new(move || handle.update(move |s, _| s.fetch_failed(&chat, &id)))
    };
    let _turn = shared.fetches.acquire().await;
    let saved = timeout(FILE_TIMEOUT, async {
        let bytes = download(&client, kind, &media).await?;
        let name = media_name(
            &chat,
            &id,
            &files::extension(kind, &media.mime, media.name.as_deref()),
        );
        write_file(&shared.folders.media.join(&name), &bytes).ok()?;
        files::quarantine(&shared.folders.media.join(&name));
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
                vec![Update::Media {
                    chat,
                    id: id.clone(),
                    media,
                }],
            );
            handle.update(move |s, tx| s.arrived(&id, tx));
        }
        // Dropping `failed` says so.
        None => note("a file couldn't be fetched"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_names_differ_between_chats() {
        let a = media_name("4512@s.whatsapp.net", "3EB0ABC", "jpg");
        let b = media_name("4513@s.whatsapp.net", "3EB0ABC", "jpg");
        assert_ne!(a, b);
        assert_eq!(a, "4512_s_whatsapp_net-3EB0ABC.jpg");
    }
}
