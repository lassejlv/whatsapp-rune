//! Files on their way out and in: what a picked file is sent as, and what a fetched one is
//! saved as. Everything here reads or decodes, so it runs off the UI thread.

use std::io::Cursor;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};

use crate::model::Kind;

/// A photo's longest side as sent; anything larger is scaled down, as the phone apps do.
const LONGEST: u32 = 2048;
/// The stand-in that travels inside the message.
const THUMB: u32 = 160;

/// A file read and made ready to send.
pub struct Outgoing {
    pub bytes: Vec<u8>,
    pub mime: String,
    /// The extension the copy in the media folder gets.
    pub ext: String,
    pub w: u32,
    pub h: u32,
    /// A small JPEG, for a photo.
    pub thumb: Option<Vec<u8>>,
    /// What it goes as: the kind asked for, except that a photo which can't be decoded goes
    /// as a document, since a photo message needs a size and a preview.
    pub kind: Kind,
    /// The file's own name, for a photo that goes as a document after all.
    pub name: Option<String>,
}

/// Reads the file at `path` as a message of `kind`. A photo is drawn again as a JPEG, which
/// leaves its metadata behind, unless it is an upright PNG no larger than [`LONGEST`]; that one
/// goes as it is, less its metadata chunks. A photo that doesn't decode goes as a document.
pub fn outgoing(path: &Path, kind: Kind) -> Option<Outgoing> {
    let bytes = std::fs::read(path).ok()?;
    let ext = extension_of(path);
    let (kind, name) = if kind == Kind::Photo {
        match photo(&bytes) {
            Some(photo) => return Some(photo),
            None => (
                Kind::Document,
                path.file_name().map(|n| n.to_string_lossy().into_owned()),
            ),
        }
    } else {
        (kind, None)
    };
    Some(Outgoing {
        mime: mime(&ext, kind).to_owned(),
        ext: if ext.is_empty() { "bin".into() } else { ext },
        bytes,
        w: 0,
        h: 0,
        thumb: None,
        kind,
        name,
    })
}

fn photo(original: &[u8]) -> Option<Outgoing> {
    let reader = ImageReader::new(Cursor::new(original))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);
    let (w, h) = (picture.width(), picture.height());
    if w == 0 || h == 0 {
        return None;
    }
    let thumb = jpeg(&fit(&picture, THUMB), 60);
    // Only a PNG goes as it is, and then without its metadata chunks. A JPEG is always drawn
    // again, so its EXIF/XMP (location, camera serial) never leaves the machine.
    let as_is = orientation == Orientation::NoTransforms
        && w.max(h) <= LONGEST
        && format == ImageFormat::Png;
    if as_is && let Some(bytes) = png_without_metadata(original) {
        return Some(Outgoing {
            bytes,
            mime: "image/png".into(),
            ext: "png".into(),
            w,
            h,
            thumb,
            kind: Kind::Photo,
            name: None,
        });
    }
    let scaled = fit(&picture, LONGEST);
    Some(Outgoing {
        w: scaled.width(),
        h: scaled.height(),
        bytes: jpeg(&scaled, 86)?,
        mime: "image/jpeg".into(),
        ext: "jpg".into(),
        thumb,
        kind: Kind::Photo,
        name: None,
    })
}

/// The PNG `original` without the chunks that carry metadata (EXIF, text, time), or `None`
/// if it isn't a well-formed PNG. Every other chunk is copied byte for byte, CRC included.
fn png_without_metadata(original: &[u8]) -> Option<Vec<u8>> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    const DROPPED: [&[u8; 4]; 5] = [b"eXIf", b"tEXt", b"iTXt", b"zTXt", b"tIME"];
    let mut rest = original.strip_prefix(SIGNATURE)?;
    let mut out = Vec::with_capacity(original.len());
    out.extend_from_slice(SIGNATURE);
    loop {
        let len = u32::from_be_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        let total = len.checked_add(12)?;
        let chunk = rest.get(..total)?;
        let kind = &chunk[4..8];
        if !DROPPED.iter().any(|d| d.as_slice() == kind) {
            out.extend_from_slice(chunk);
        }
        rest = &rest[total..];
        if kind == b"IEND" {
            return Some(out);
        }
    }
}

/// The picture no larger than `side` on its longest side, on white where it is see-through.
fn fit(picture: &DynamicImage, side: u32) -> RgbImage {
    let scaled = if picture.width().max(picture.height()) > side {
        picture.thumbnail(side, side)
    } else {
        picture.clone()
    };
    let rgba = scaled.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over = |c: u8| ((c as u32 * a as u32 + 255 * (255 - a as u32)) / 255) as u8;
        image::Rgb([over(r), over(g), over(b)])
    })
}

fn jpeg(picture: &RgbImage, quality: u8) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    picture
        .write_with_encoder(JpegEncoder::new_with_quality(&mut out, quality))
        .ok()?;
    Some(out)
}

/// Kinds of file that run code, install something or point somewhere else when opened, on a
/// Mac or on Windows. Pressing one of these shows it in its folder rather than opening it.
const RUNNABLE: &[&str] = &[
    "app",
    "command",
    "terminal",
    "tool",
    "sh",
    "bash",
    "zsh",
    "csh",
    "fileloc",
    "webloc",
    "inetloc",
    "url",
    "scpt",
    "scptd",
    "applescript",
    "workflow",
    "action",
    "shortcut",
    "pkg",
    "mpkg",
    "dmg",
    "jar",
    "jnlp",
    "prefpane",
    "mobileconfig",
    "osax",
    "kext",
    "plugin",
    "xpc",
    // Windows.
    "exe",
    "com",
    "scr",
    "pif",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "msi",
    "msp",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appinstaller",
    "application",
    "lnk",
    "reg",
    "cpl",
    "inf",
    "chm",
    "iso",
    "img",
    "vhd",
    "vhdx",
    "library-ms",
    "search-ms",
    "settingcontent-ms",
];

/// Whether opening the file at `path` might run something rather than show it.
pub fn runs_code(path: &Path) -> bool {
    RUNNABLE.contains(&extension_of(path).as_str())
}

/// Marks a fetched file as downloaded from the internet, so the system warns before anything in
/// it runs, as it does for a browser download: `com.apple.quarantine` for Gatekeeper on a Mac,
/// the Mark of the Web (a `Zone.Identifier` stream, the Internet zone) for SmartScreen and Office
/// on Windows.
pub fn quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command, Stdio};
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let _ = Command::new("/usr/bin/xattr")
            .args(["-w", "com.apple.quarantine"])
            .arg(quarantine_value(now))
            .arg(path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(windows)]
    {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let _ = std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = path;
}

/// The quarantine flag's value: flags, time (hex Unix seconds), the app that fetched it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn quarantine_value(now: u64) -> String {
    format!("0081;{now:x};WhatsApp Rune;")
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// The type a file is sent as, by its extension.
fn mime(ext: &str, kind: Kind) -> &'static str {
    match ext {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "ogg" | "opus" => "audio/ogg; codecs=opus",
        "pdf" => "application/pdf",
        "txt" | "md" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ if kind == Kind::Video => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// The extension a fetched file is saved with: a document keeps its own, the rest go by type.
pub fn extension(kind: Kind, mime: &str, name: Option<&str>) -> String {
    let named = name
        .map(Path::new)
        .map(extension_of)
        .filter(|e| !e.is_empty() && e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()));
    if let Some(ext) = named {
        return ext;
    }
    let kind_of = mime.split(';').next().unwrap_or(mime).trim();
    match kind_of {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" => "m4a",
        "audio/aac" => "aac",
        "audio/wav" => "wav",
        "application/pdf" => "pdf",
        _ => match kind {
            Kind::Photo => "jpg",
            Kind::Sticker => "webp",
            Kind::Video => "mp4",
            Kind::Voice | Kind::Audio => "ogg",
            _ => "bin",
        },
    }
    .to_owned()
}

/// An id as a file name: letters, digits, dashes and underscores.
pub fn safe(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_photo_is_scaled_down_and_gets_a_stand_in() {
        let big = RgbImage::from_pixel(3000, 1500, image::Rgb([200, 120, 40]));
        let bytes = jpeg(&big, 80).expect("a jpeg");
        let out = photo(&bytes).expect("a photo");
        assert_eq!((out.w, out.h), (2048, 1024));
        assert_eq!(out.mime, "image/jpeg");
        let thumb = image::load_from_memory(&out.thumb.expect("a stand-in")).expect("decodes");
        assert_eq!((thumb.width(), thumb.height()), (160, 80));
    }

    #[test]
    fn a_small_jpeg_is_drawn_again_without_its_metadata() {
        let small = RgbImage::from_pixel(640, 480, image::Rgb([10, 20, 30]));
        let plain = jpeg(&small, 80).expect("a jpeg");
        // An APP1 "Exif" segment right after SOI, as a camera writes it.
        let mut tagged = plain[..2].to_vec();
        let app1 = b"Exif\0\0secret-gps";
        tagged.extend_from_slice(&[0xFF, 0xE1]);
        tagged.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        tagged.extend_from_slice(app1);
        tagged.extend_from_slice(&plain[2..]);
        let out = photo(&tagged).expect("a photo");
        assert_ne!(out.bytes, tagged);
        assert!(!out.bytes.windows(10).any(|w| w == b"secret-gps"));
        assert_eq!((out.w, out.h), (640, 480));
        assert_eq!((out.mime.as_str(), out.ext.as_str()), ("image/jpeg", "jpg"));
    }

    #[test]
    fn a_small_png_is_sent_without_its_metadata_chunks() {
        let small = RgbImage::from_pixel(64, 48, image::Rgb([10, 20, 30]));
        let mut plain = Vec::new();
        small
            .write_to(&mut Cursor::new(&mut plain), ImageFormat::Png)
            .expect("a png");
        // A tEXt chunk right after IHDR (8 signature + 25 IHDR bytes); its CRC isn't checked here.
        let text = b"tEXtComment\0secret-gps";
        let mut tagged = plain[..33].to_vec();
        tagged.extend_from_slice(&((text.len() - 4) as u32).to_be_bytes());
        tagged.extend_from_slice(text);
        tagged.extend_from_slice(&[0, 0, 0, 0]);
        tagged.extend_from_slice(&plain[33..]);
        assert_eq!(png_without_metadata(&tagged).expect("a png"), plain);
        let out = photo(&plain).expect("a photo");
        assert_eq!(out.bytes, plain);
        assert_eq!((out.w, out.h), (64, 48));
        assert_eq!(out.mime, "image/png");
    }

    #[test]
    fn a_fetched_file_gets_a_fitting_extension() {
        assert_eq!(
            extension(Kind::Document, "application/pdf", Some("Tilbud æøå.PDF")),
            "pdf"
        );
        assert_eq!(
            extension(Kind::Voice, "audio/ogg; codecs=opus", None),
            "ogg"
        );
        assert_eq!(extension(Kind::Sticker, "", None), "webp");
        assert_eq!(safe("4512@s.whatsapp.net"), "4512_s_whatsapp_net");
    }

    #[test]
    fn a_photo_that_does_not_decode_goes_as_a_document() {
        let dir = std::env::temp_dir().join(format!("whatsapp-rune-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let broken = dir.join("Tegning.png");
        std::fs::write(&broken, b"not really a png").expect("a file");
        let out = outgoing(&broken, Kind::Photo).expect("still sent");
        assert_eq!(out.kind, Kind::Document);
        assert_eq!(out.name.as_deref(), Some("Tegning.png"));
        assert_eq!(out.bytes, b"not really a png");
        assert!(out.thumb.is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn files_that_run_something_are_shown_not_opened() {
        for name in [
            "Run me.command",
            "x.TERMINAL",
            "a.app",
            "b.webloc",
            "c.fileloc",
            "d.pkg",
            "Faktura.EXE",
            "invoice.pdf.scr",
            "setup.msi",
            "Genvej.lnk",
            "run.ps1",
        ] {
            assert!(runs_code(Path::new(name)), "{name}");
        }
        for name in ["Noter.pdf", "photo.jpg", "plain", "archive.zip"] {
            assert!(!runs_code(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn quarantine_value_names_the_app() {
        assert_eq!(
            quarantine_value(0x65a1_b2c3),
            "0081;65a1b2c3;WhatsApp Rune;"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fetched_files_get_the_quarantine_flag() {
        let dir = std::env::temp_dir().join(format!("whatsapp-rune-qtn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let file = dir.join("Run me.command");
        std::fs::write(&file, b"echo hi").expect("a file");
        quarantine(&file);
        let read = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine"])
            .arg(&file)
            .output()
            .expect("xattr runs");
        let value = String::from_utf8_lossy(&read.stdout);
        assert!(value.starts_with("0081;"), "{value}");
        assert!(value.trim_end().ends_with(";WhatsApp Rune;"), "{value}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
