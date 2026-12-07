//! Link previews on the wire and on the web: the preview a text message carries, read from
//! what arrived and written into what is sent, and the fetch of a page for the draft's link.
//!
//! WhatsApp's text message has no field for a page's canonical address: its `matched_text`
//! (the link as the words have it) is what every phone opens, so that is what is sent.

use std::io::Read;
use std::time::Duration;

use ureq::ResponseExt;
use whatsapp_rust::waproto::protobuf::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::links::{Preview, web_address};
use crate::pictures::{from_base64, to_base64};

/// How long one fetch may take, all of it, and its connection.
const TIMEOUT: Duration = Duration::from_secs(6);
const CONNECT: Duration = Duration::from_secs(3);
/// How much of a page is read: its head is near the start.
const PAGE_BYTES: u64 = 512 * 1024;
/// The largest picture fetched for a thumbnail.
const PICTURE_BYTES: u64 = 4 * 1024 * 1024;
/// The longest side of the thumbnail sent, in pixels, and its JPEG quality.
const THUMB: u32 = 192;
const QUALITY: u8 = 72;
/// The largest thumbnail kept from a message that arrived.
const KEPT_THUMB: usize = 96 * 1024;
/// Sites answer a client that says it fetches previews for WhatsApp with their preview tags.
const AGENT: &str = "WhatsApp/2.24 (whatsapp-rune link preview)";

/// The preview an arriving text message carries: what the sender's phone attached. `None`
/// when it has no title or description to show.
pub(super) fn preview_of(message: &wa::Message) -> Option<Preview> {
    let text = message.extended_text_message.as_option()?;
    let words = |s: &Option<String>| s.as_deref().unwrap_or_default().trim().to_owned();
    let (title, description) = (words(&text.title), words(&text.description));
    if title.is_empty() && description.is_empty() {
        return None;
    }
    let matched = words(&text.matched_text);
    Some(Preview {
        url: if matched.is_empty() {
            String::new()
        } else {
            web_address(&matched)
        },
        matched,
        title,
        description,
        thumb: text
            .jpeg_thumbnail
            .as_deref()
            .filter(|t| !t.is_empty() && t.len() <= KEPT_THUMB)
            .map(to_base64),
    })
}

/// A text message with its link's preview, and the reply or forward it is part of.
pub(super) fn text_message(
    text: &str,
    preview: &Preview,
    context: Option<wa::ContextInfo>,
) -> wa::Message {
    use wa::message::extended_text_message::PreviewType;
    let some = |s: &str| Some(s.to_owned()).filter(|s| !s.is_empty());
    let mut body = wa::message::ExtendedTextMessage::default().with_text(text);
    body.matched_text = some(&preview.matched);
    body.title = some(&preview.title);
    body.description = some(&preview.description);
    body.jpeg_thumbnail = preview.thumb.as_deref().and_then(from_base64);
    body.preview_type = Some(PreviewType::NONE);
    body.context_info = context.map(MessageField::some).unwrap_or_default();
    let mut message = wa::Message::default();
    message.extended_text_message = MessageField::some(body);
    message
}

/// Fetches a page's preview: its title, description, address and a small JPEG of its
/// picture. Blocks; call it off the window's thread. Only web pages are read, only so much
/// of them, and nothing at all takes long. `None` when there is nothing to show.
pub fn fetch(url: &str) -> Option<Preview> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return None;
    }
    let web: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .timeout_connect(Some(CONNECT))
        .max_redirects(5)
        .user_agent(AGENT)
        .build()
        .into();
    let mut answer = web
        .get(url)
        .header("Accept", "text/html,application/xhtml+xml")
        .call()
        .ok()?;
    let html = answer.body().mime_type().is_some_and(|m| {
        m.eq_ignore_ascii_case("text/html") || m.eq_ignore_ascii_case("application/xhtml+xml")
    });
    if !html {
        return None;
    }
    let at = answer.get_uri().to_string();
    let mut bytes = Vec::new();
    // What arrived before a broken connection is still worth reading.
    let _ = answer
        .body_mut()
        .as_reader()
        .take(PAGE_BYTES)
        .read_to_end(&mut bytes);
    let page = crate::links::page(&String::from_utf8_lossy(&bytes), &at);
    if page.title.is_empty() && page.description.is_empty() {
        return None;
    }
    let thumb = page
        .image
        .as_deref()
        .and_then(|src| picture(&web, src))
        .map(|jpeg| to_base64(&jpeg));
    Some(Preview {
        matched: String::new(),
        url: page.url.unwrap_or(at),
        title: page.title,
        description: page.description,
        thumb,
    })
}

/// A page's picture, fetched and made a thumbnail.
fn picture(web: &ureq::Agent, url: &str) -> Option<Vec<u8>> {
    let mut answer = web.get(url).header("Accept", "image/*").call().ok()?;
    let image = answer
        .body()
        .mime_type()
        .is_some_and(|m| m.to_ascii_lowercase().starts_with("image/"));
    if !image {
        return None;
    }
    let bytes = answer
        .body_mut()
        .with_config()
        .limit(PICTURE_BYTES)
        .read_to_vec()
        .ok()?;
    thumbnail(&bytes)
}

/// A small JPEG of a picture, at most [`THUMB`] pixels on its longest side. Pictures too
/// large to decode safely are refused.
pub(crate) fn thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let picture = reader.decode().ok()?;
    let small = picture.thumbnail(THUMB, THUMB).to_rgb8();
    let mut out = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, QUALITY);
    small.write_with_encoder(encoder).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::protocol::{Content, content};
    use crate::model::{Detail, Kind};

    fn sample() -> Preview {
        let jpeg = {
            let picture = image::RgbImage::from_fn(400, 300, |x, _| image::Rgb([x as u8, 90, 60]));
            let mut out = Vec::new();
            picture
                .write_with_encoder(image::codecs::jpeg::JpegEncoder::new(&mut out))
                .expect("encodes");
            out
        };
        Preview {
            matched: "dr.dk/nyheder".into(),
            url: "https://www.dr.dk/nyheder".into(),
            title: "Nyheder fra DR".into(),
            description: "Seneste nyt fra ind- og udland".into(),
            thumb: thumbnail(&jpeg).map(|t| to_base64(&t)),
        }
    }

    #[test]
    fn a_thumbnail_is_small() {
        let thumb = sample()
            .thumb
            .and_then(|t| from_base64(&t))
            .expect("a JPEG");
        let back = image::load_from_memory(&thumb).expect("decodes");
        assert_eq!((back.width(), back.height()), (THUMB, 144));
        assert!(thumbnail(b"not a picture").is_none());
    }

    #[test]
    fn a_sent_preview_reads_back_the_same() {
        let preview = sample();
        let wire = text_message("Læs dr.dk/nyheder i dag", &preview, None);
        let body = wire.extended_text_message.as_option().expect("set");
        assert_eq!(body.matched_text.as_deref(), Some("dr.dk/nyheder"));
        assert!(body.jpeg_thumbnail.is_some());
        let Some(Content::New {
            kind, text, detail, ..
        }) = content(&wire)
        else {
            panic!("a new message");
        };
        assert_eq!(
            (kind, text.as_str()),
            (Kind::Text, "Læs dr.dk/nyheder i dag")
        );
        // The page's own address doesn't travel: the link as written does.
        let expected = Preview {
            url: "https://dr.dk/nyheder".into(),
            ..preview
        };
        assert_eq!(detail.map(|d| *d), Some(Detail::Link(expected)));
    }

    #[test]
    fn a_text_without_a_title_or_description_has_no_preview() {
        let mut body = wa::message::ExtendedTextMessage::default().with_text("se dr.dk");
        body.matched_text = Some("dr.dk".into());
        let mut wire = wa::Message::default();
        wire.extended_text_message = MessageField::some(body);
        assert!(preview_of(&wire).is_none());
        let mut plain = wa::Message::default();
        plain.conversation = Some("se dr.dk".into());
        assert!(preview_of(&plain).is_none());
        assert!(matches!(
            content(&plain),
            Some(Content::New { detail: None, .. })
        ));
    }

    #[test]
    fn only_web_addresses_are_fetched() {
        assert!(fetch("file:///etc/passwd").is_none());
        assert!(fetch("mailto:a@b.dk").is_none());
    }
}
