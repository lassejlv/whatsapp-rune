//! Decoded pictures: profile pictures, and the photos and stickers of the messages on screen.
//! Decoding happens on Rune's image worker; a handle paints nothing until its picture is
//! ready, and the window wakes when it is. The view only ever reads handles from here.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use base64::Engine;
use rune::image::Image;
use rune::{ImageCache, Pixels, Waker};

/// How many messages' pictures stay decoded. More than a window ever shows at once.
const KEPT: usize = 80;
/// The longest side a photo is decoded to, in points, and the scale it is decoded for.
const PHOTO: f32 = 360.0;
const AVATAR: f32 = 48.0;
const SCALE: f32 = 2.0;

#[derive(Default)]
struct Shown {
    /// The small stand-in that came with the message.
    thumb: Option<Image>,
    /// The fetched file, and the path it was decoded from.
    full: Option<(PathBuf, Image)>,
}

pub struct Pictures {
    cache: ImageCache,
    avatars: HashMap<String, Image>,
    media: HashMap<String, Shown>,
    /// Message ids in the order their pictures were first asked for.
    order: VecDeque<String>,
}

pub fn from_base64(text: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD.decode(text).ok()
}

pub fn to_base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

impl Pictures {
    pub fn new(waker: Waker) -> Pictures {
        Pictures {
            cache: ImageCache::new(waker),
            avatars: HashMap::new(),
            media: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Sets a chat's profile picture to the file at `path`, or to none.
    pub fn avatar(&mut self, id: &str, path: Option<PathBuf>) {
        match path {
            Some(path) => {
                let image = self.cache.file_scaled(path, AVATAR, SCALE);
                self.avatars.insert(id.to_owned(), image);
            }
            None => {
                self.avatars.remove(id);
            }
        }
    }

    /// A profile picture from bytes in memory, for scenes.
    pub fn avatar_bytes(&mut self, id: &str, bytes: Vec<u8>) {
        let image = self.cache.load_scaled(bytes, AVATAR, SCALE);
        self.avatars.insert(id.to_owned(), image);
    }

    /// A chat's profile picture, unless it has none or the file couldn't be read.
    pub fn avatar_of(&self, id: &str) -> Option<&Pixels> {
        self.avatars
            .get(id)
            .filter(|image| image.error().is_none())
            .map(Image::pixels)
    }

    /// Makes a message's pictures ready to draw: the stand-in from its base64 JPEG, and the
    /// file itself when it is on this computer.
    pub fn media(&mut self, id: &str, thumb: Option<&str>, full: Option<PathBuf>) {
        if !self.media.contains_key(id) {
            self.order.push_back(id.to_owned());
            while self.order.len() > KEPT {
                if let Some(old) = self.order.pop_front() {
                    self.media.remove(&old);
                }
            }
        }
        let shown = self.media.entry(id.to_owned()).or_default();
        if shown.thumb.is_none()
            && let Some(bytes) = thumb.and_then(from_base64)
        {
            shown.thumb = Some(self.cache.load(bytes));
        }
        match full {
            Some(path) if shown.full.as_ref().is_none_or(|(at, _)| *at != path) => {
                let image = self.cache.file_scaled(&path, PHOTO, SCALE);
                shown.full = Some((path, image));
            }
            _ => {}
        }
    }

    /// A message's stand-in and its fetched picture, whichever exist.
    pub fn media_of(&self, id: &str) -> (Option<&Pixels>, Option<&Pixels>) {
        let Some(shown) = self.media.get(id) else {
            return (None, None);
        };
        let ok = |image: &&Image| image.error().is_none();
        (
            shown.thumb.as_ref().filter(ok).map(Image::pixels),
            shown
                .full
                .as_ref()
                .map(|(_, image)| image)
                .filter(ok)
                .map(Image::pixels),
        )
    }

    /// A sent message got its server id.
    pub fn rename(&mut self, local: &str, id: &str) {
        if let Some(shown) = self.media.remove(local) {
            if !self.media.contains_key(id) {
                self.media.insert(id.to_owned(), shown);
                for kept in &mut self.order {
                    if kept == local {
                        *kept = id.to_owned();
                    }
                }
            } else {
                self.order.retain(|kept| kept != local);
            }
        }
    }

    pub fn clear(&mut self) {
        self.avatars.clear();
        self.media.clear();
        self.order.clear();
    }

    /// Blocks until everything asked for so far is decoded, so a rendered scene shows it.
    pub fn wait(&self) {
        for image in self.avatars.values() {
            let _ = image.wait();
        }
        for shown in self.media.values() {
            for image in shown
                .thumb
                .iter()
                .chain(shown.full.iter().map(|(_, image)| image))
            {
                let _ = image.wait();
            }
        }
    }
}
