//! Links in message words, and previews of the pages they lead to.
//!
//! A link is a web address with its scheme, one that starts with "www.", a bare domain with a
//! known ending ("tivoli.dk"), or an email address. Pressing one opens it in the browser.
//!
//! A preview is read from a page's Open Graph, Twitter and title tags. Only the draft's first
//! link is ever fetched, off the window's thread: a link in a message someone else sent is never
//! fetched, so a sender can't learn from this computer that the message was read. What comes
//! in with a message is only what the sender's phone attached.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model::{Detail, State};

/// What a pressed link in message words reports when it is a web or mail address; any other
/// id is a person's address, as a mention reports it.
pub const WEB: &str = "web:";

/// How long the draft's link has to stay as it is before its page is fetched.
const SETTLE: Duration = Duration::from_millis(450);
/// How many fetched previews are kept for links typed again.
const KEPT: usize = 32;

/// A link's preview, as a message carries it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Preview {
    /// The link as the words have it ("dr.dk/nyheder").
    #[serde(default)]
    pub matched: String,
    /// Where it opens: the page's own address, when it gave one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// A small JPEG, base64.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumb: Option<String>,
}

impl Preview {
    /// Where pressing the preview goes.
    pub fn address(&self) -> String {
        if self.url.is_empty() {
            web_address(&self.matched)
        } else {
            self.url.clone()
        }
    }

    /// The site, for one quiet line: "dr.dk".
    pub fn site(&self) -> String {
        site(&self.address())
    }
}

/// A link found in words: its bytes, and the address it opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub range: Range<usize>,
    pub url: String,
}

/// Domain endings a bare domain ("tivoli.dk") is a link with. An address with its scheme or
/// "www." is one whatever its ending.
const ENDINGS: &[&str] = &[
    "com", "net", "org", "edu", "gov", "int", "info", "biz", "io", "co", "ai", "app", "dev", "me",
    "tv", "fm", "gg", "ly", "sh", "to", "cc", "xyz", "online", "site", "store", "shop", "blog",
    "news", "page", "link", "live", "cloud", "tech", "design", "art", "studio", "email", "today",
    "world", "life", "space", "website", "media", "music", "video", "photo", "agency", "digital",
    "group", "health", "travel", "film", "games", "eu", "dk", "se", "no", "fi", "is", "fo", "gl",
    "de", "at", "ch", "nl", "be", "lu", "fr", "es", "pt", "it", "ie", "uk", "pl", "cz", "sk", "hu",
    "si", "hr", "ro", "bg", "gr", "tr", "ee", "lv", "lt", "ua", "us", "ca", "mx", "br", "ar", "cl",
    "au", "nz", "jp", "cn", "kr", "in", "sg", "hk", "tw", "za", "ae", "il",
];

/// What may trail a link in a sentence without being part of it.
const TRAILING: &[char] = &[
    '.', ',', ':', ';', '!', '?', '\'', '"', '*', '_', '~', '`', '>', '…',
];

/// Every link in `text`, first to last.
pub fn find(text: &str) -> Vec<Found> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in text.char_indices().chain([(text.len(), ' ')]) {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                if let Some((range, url)) = in_word(&text[s..i]) {
                    out.push(Found {
                        range: s + range.start..s + range.end,
                        url,
                    });
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// The draft's first web address: the one its preview is for.
pub fn first_web(text: &str) -> Option<Found> {
    find(text).into_iter().find(|f| f.url.starts_with("http"))
}

/// The link in one run of text between spaces, if there is one.
fn in_word(word: &str) -> Option<(Range<usize>, String)> {
    let lower = word.to_ascii_lowercase();
    let schemed = ["https://", "http://"]
        .iter()
        .filter_map(|s| lower.find(s))
        .min();
    if let Some(at) = schemed {
        if word[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
        {
            return None;
        }
        let end = at + kept(&word[at..]);
        let body = &word[at..end];
        let host = host_of(&body[body.find("://")? + 3..]);
        return (!host.is_empty()).then(|| (at..end, body.to_owned()));
    }
    let at = word.find(char::is_alphanumeric)?;
    let end = at + kept(&word[at..]);
    let body = &word[at..end];
    if let Some((local, domain)) = body.split_once('@')
        && !local.contains('/')
    {
        let fits = !local.is_empty()
            && local
                .chars()
                .all(|c| c.is_alphanumeric() || "._%+-".contains(c))
            && host_of(domain) == domain
            && is_domain(domain);
        return fits.then(|| (at..end, format!("mailto:{body}")));
    }
    let host = host_of(body);
    let www = host
        .get(..4)
        .is_some_and(|w| w.eq_ignore_ascii_case("www."))
        && host[4..].split('.').count() >= 2
        && host[4..].split('.').all(|l| !l.is_empty());
    (www || is_domain(host)).then(|| (at..end, format!("https://{body}")))
}

/// How much of `s` is the link: what trails it in the sentence is left off, and a closing
/// bracket only stays when the link opened it.
fn kept(s: &str) -> usize {
    let mut end = s.len();
    while let Some(c) = s[..end].chars().next_back() {
        let unopened = |open: char, close: char| {
            c == close && s[..end].matches(open).count() < s[..end].matches(close).count()
        };
        if TRAILING.contains(&c) || unopened('(', ')') || unopened('[', ']') {
            end -= c.len_utf8();
        } else {
            break;
        }
    }
    end
}

/// The host of an address without its scheme: up to its path, query, fragment or port.
fn host_of(s: &str) -> &str {
    &s[..s.find(['/', '?', '#', ':']).unwrap_or(s.len())]
}

/// Whether `host` is a domain with an ending a bare link is known by.
fn is_domain(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let well_formed = labels.iter().all(|l| {
        !l.is_empty()
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_alphanumeric() || c == '-')
    });
    let ending = labels.last().map(|l| l.to_ascii_lowercase());
    labels.len() >= 2 && well_formed && ending.is_some_and(|e| ENDINGS.contains(&e.as_str()))
}

/// The address a link as written opens: given its scheme when it has none.
pub fn web_address(written: &str) -> String {
    if written.contains("://") || written.starts_with("mailto:") {
        written.to_owned()
    } else {
        format!("https://{written}")
    }
}

/// A site's name as one quiet line shows it: its host, without "www.".
pub fn site(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = host_of(rest).to_lowercase();
    host.strip_prefix("www.").unwrap_or(&host).to_owned()
}

/// What a page says about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub title: String,
    pub description: String,
    /// Its picture, as an absolute web address.
    pub image: Option<String>,
    /// Its own address (Open Graph's, or the canonical link), absolute.
    pub url: Option<String>,
}

/// The longest title and description kept, in characters.
const TITLE_CHARS: usize = 200;
const DESCRIPTION_CHARS: usize = 300;

/// Reads a page's title, description, picture and own address from its head: Open Graph tags
/// first, then Twitter's, then the plain `<title>` and description. `at` is where the page was
/// fetched from, which relative addresses are read against.
pub fn page(html: &str, at: &str) -> Page {
    let lower = html.to_ascii_lowercase();
    let mut meta: HashMap<String, String> = HashMap::new();
    let (mut title, mut canonical) = (None, None);
    let mut i = 0;
    while let Some(open) = lower[i..].find('<').map(|k| i + k) {
        let rest = &lower[open..];
        if rest.starts_with("<!--") {
            i = lower[open..]
                .find("-->")
                .map_or(html.len(), |k| open + k + 3);
            continue;
        }
        if rest.starts_with("</head") {
            break;
        }
        let name_len = rest[1..]
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(rest.len() - 1);
        let name = &rest[1..1 + name_len];
        let end = tag_end(html, open + 1 + name_len);
        let attrs = || attributes(&html[open + 1 + name_len..end]);
        match name {
            "meta" => {
                let attrs = attrs();
                let get = |key: &str| attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v);
                if let (Some(key), Some(content)) =
                    (get("property").or_else(|| get("name")), get("content"))
                {
                    meta.entry(key.to_ascii_lowercase())
                        .or_insert_with(|| content.clone());
                }
            }
            "link" => {
                let attrs = attrs();
                let get = |key: &str| attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v);
                let rel = get("rel").map(|r| r.to_ascii_lowercase());
                if rel.is_some_and(|r| r.split_whitespace().any(|w| w == "canonical")) {
                    canonical = canonical.or_else(|| get("href").cloned());
                }
            }
            "title" if title.is_none() => {
                let words_end = lower[end..].find("</title").map_or(html.len(), |k| end + k);
                title = Some(decode(&html[(end + 1).min(words_end)..words_end]));
                i = words_end;
                continue;
            }
            // Their words are never the page's; skip past them.
            "script" | "style" | "noscript" | "template" => {
                let close = format!("</{name}");
                i = lower[end..].find(&close).map_or(html.len(), |k| end + k);
                continue;
            }
            _ => {}
        }
        i = (end + 1).min(html.len());
    }
    let first = |keys: &[&str]| {
        keys.iter()
            .filter_map(|k| meta.get(*k))
            .map(|v| v.trim())
            .find(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let title = first(&["og:title", "twitter:title"])
        .or(title)
        .unwrap_or_default();
    let description =
        first(&["og:description", "twitter:description", "description"]).unwrap_or_default();
    let image = first(&[
        "og:image:secure_url",
        "og:image",
        "og:image:url",
        "twitter:image",
        "twitter:image:src",
    ])
    .and_then(|src| absolute(&src, at));
    let url = first(&["og:url"])
        .or(canonical)
        .and_then(|u| absolute(u.trim(), at));
    Page {
        title: clipped(&title, TITLE_CHARS),
        description: clipped(&description, DESCRIPTION_CHARS),
        image,
        url,
    }
}

/// Words on one line, at most `chars` long.
fn clipped(words: &str, chars: usize) -> String {
    let flat = words.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(chars) {
        Some((cut, _)) => format!("{}…", flat[..cut].trim_end()),
        None => flat,
    }
}

/// Where the tag whose attributes start at `from` ends: its `>`, outside quotes.
fn tag_end(html: &str, from: usize) -> usize {
    let mut quote = None;
    for (k, b) in html.as_bytes()[from..].iter().enumerate() {
        match (quote, b) {
            (None, b'"' | b'\'') => quote = Some(*b),
            (Some(q), _) if q == *b => quote = None,
            (None, b'>') => return from + k,
            _ => {}
        }
    }
    html.len()
}

/// A tag's attributes: names lowercased, values decoded.
fn attributes(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = s;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        let name_len = rest
            .find(|c: char| c.is_whitespace() || c == '=' || c == '>' || c == '/')
            .unwrap_or(rest.len());
        if name_len == 0 {
            return out;
        }
        let name = rest[..name_len].to_ascii_lowercase();
        rest = rest[name_len..].trim_start();
        let mut value = String::new();
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let (raw, left) = match after.chars().next() {
                Some(q @ ('"' | '\'')) => {
                    let inner = &after[1..];
                    let close = inner.find(q).unwrap_or(inner.len());
                    (&inner[..close], &inner[(close + 1).min(inner.len())..])
                }
                _ => {
                    let close = after
                        .find(|c: char| c.is_whitespace() || c == '>')
                        .unwrap_or(after.len());
                    (&after[..close], &after[close..])
                }
            };
            value = decode(raw);
            rest = left;
        }
        out.push((name, value));
    }
}

/// Text with its character references read: "&amp;" as "&", "&#248;" as "ø".
fn decode(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        let semi = tail.bytes().take(12).position(|b| b == b';');
        if let Some(c) = semi.and_then(|semi| entity(&tail[1..semi])) {
            out.push(c);
            rest = &tail[semi.unwrap_or(0) + 1..];
        } else {
            out.push('&');
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code);
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "ndash" => '–',
        "mdash" => '—',
        "hellip" => '…',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "laquo" => '«',
        "raquo" => '»',
        "middot" => '·',
        "bull" => '•',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "aelig" => 'æ',
        "AElig" => 'Æ',
        "oslash" => 'ø',
        "Oslash" => 'Ø',
        "aring" => 'å',
        "Aring" => 'Å',
        "auml" => 'ä',
        "Auml" => 'Ä',
        "ouml" => 'ö',
        "Ouml" => 'Ö',
        "uuml" => 'ü',
        "Uuml" => 'Ü',
        "eacute" => 'é',
        "egrave" => 'è',
        _ => return None,
    })
}

/// `src` as an absolute web address, read against the page at `base`. Only web addresses
/// come back: never `data:` or `javascript:`.
fn absolute(src: &str, base: &str) -> Option<String> {
    let src = src.trim();
    let lower = src.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some(src.to_owned());
    }
    let (scheme, rest) = base.split_once("://")?;
    if let Some(net) = src.strip_prefix("//") {
        return Some(format!("{scheme}://{net}"));
    }
    if src.is_empty() || (src.contains(':') && !src.starts_with('/')) {
        return None;
    }
    let host = host_and_port(rest);
    if src.starts_with('/') {
        return Some(format!("{scheme}://{host}{src}"));
    }
    let path = &rest[host.len()..];
    let path = &path[..path.find(['?', '#']).unwrap_or(path.len())];
    let folder = &path[..path.rfind('/').map_or(0, |k| k + 1)];
    let folder = if folder.is_empty() { "/" } else { folder };
    Some(format!("{scheme}://{host}{folder}{src}"))
}

fn host_and_port(rest: &str) -> &str {
    &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())]
}

/// What the draft's link preview shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Shown {
    /// The page is being fetched.
    Loading,
    Ready(Preview),
    /// The page had nothing to show, or couldn't be fetched: no strip.
    Failed,
}

/// The draft's link preview: what it is for, what it shows, and the fetches behind it.
#[derive(Default)]
pub struct Composing {
    /// The draft's first web address, and what there is to show for it.
    pub link: Option<(Found, Shown)>,
    /// The address whose preview was taken away: the draft goes without one.
    pub dismissed: Option<String>,
    /// Previews fetched before, by address; `None` for a page with nothing to show.
    kept: HashMap<String, Option<Preview>>,
    /// Addresses to fetch, to the thread that fetches them.
    asks: Option<Sender<String>>,
    /// Fetches that finished, waiting for the window to take them.
    done: Fetched,
}

/// Fetched previews by address, from the fetching thread to the window.
type Fetched = Arc<Mutex<Vec<(String, Option<Preview>)>>>;

/// The key a link preview's picture is decoded under: a message's, or the draft's for an
/// address.
pub fn picture_key(message: &str) -> String {
    format!("link:{message}")
}

pub fn draft_picture_key(url: &str) -> String {
    format!("draft-link:{url}")
}

impl State {
    /// The draft changed: its first web address gets a preview, fetched once the address has
    /// stayed as it is for a moment, unless it was taken away. An edit has none.
    pub fn draft_links(&mut self) {
        let found = if self.editing.is_some() {
            None
        } else {
            first_web(&self.draft.text)
        };
        let composing = &mut self.link_preview;
        let Some(found) = found.filter(|f| composing.dismissed.as_ref() != Some(&f.url)) else {
            composing.link = None;
            return;
        };
        if let Some((now, _)) = &mut composing.link
            && now.url == found.url
        {
            now.range = found.range;
            return;
        }
        let shown = match composing.kept.get(&found.url) {
            Some(Some(preview)) => Shown::Ready(preview.clone()),
            Some(None) => Shown::Failed,
            None => {
                self.ask_preview(found.url.clone());
                Shown::Loading
            }
        };
        self.link_preview.link = Some((found, shown));
    }

    /// Asks the fetching thread for an address's preview; it starts with the first ask. Never
    /// in a test or a rendered scene.
    fn ask_preview(&mut self, url: String) {
        if self.backend.is_none() {
            return;
        }
        let wake = self.waker();
        let composing = &mut self.link_preview;
        if composing.asks.is_none() {
            let (asks, wanted) = mpsc::channel::<String>();
            let done = composing.done.clone();
            let spawned = std::thread::Builder::new()
                .name("link previews".into())
                .spawn(move || {
                    while let Ok(mut url) = wanted.recv() {
                        // The address typed last is the one fetched.
                        loop {
                            match wanted.recv_timeout(SETTLE) {
                                Ok(newer) => url = newer,
                                Err(RecvTimeoutError::Timeout) => break,
                                Err(RecvTimeoutError::Disconnected) => return,
                            }
                        }
                        let preview = crate::backend::links::fetch(&url);
                        if let Ok(mut done) = done.lock() {
                            done.push((url, preview));
                        }
                        if let Some(wake) = &wake {
                            wake();
                        }
                    }
                });
            if spawned.is_ok() {
                composing.asks = Some(asks);
            }
        }
        if let Some(asks) = &composing.asks {
            let _ = asks.send(url);
        }
    }

    /// Takes the previews fetched since the last frame. True when the draft's changed.
    pub fn take_link_previews(&mut self) -> bool {
        let done = match self.link_preview.done.lock() {
            Ok(mut done) => std::mem::take(&mut *done),
            Err(_) => return false,
        };
        let mut changed = false;
        for (url, preview) in done {
            self.preview_fetched(url, preview);
            changed = true;
        }
        changed
    }

    /// A preview for an address arrived: kept, and shown when the draft's link is that one.
    pub fn preview_fetched(&mut self, url: String, preview: Option<Preview>) {
        if let Some(thumb) = preview.as_ref().and_then(|p| p.thumb.as_deref()) {
            self.pictures
                .media(&draft_picture_key(&url), Some(thumb), None);
        }
        let composing = &mut self.link_preview;
        if composing.kept.len() >= KEPT {
            composing.kept.clear();
        }
        composing.kept.insert(url.clone(), preview.clone());
        if let Some((found, shown)) = &mut composing.link
            && found.url == url
        {
            *shown = preview.map_or(Shown::Failed, Shown::Ready);
        }
    }

    /// The draft's preview, while the draft still has its link and isn't an edit.
    pub fn draft_preview(&self) -> Option<&(Found, Shown)> {
        if self.editing.is_some() || !self.staged.is_empty() {
            return None;
        }
        let link = self.link_preview.link.as_ref()?;
        (first_web(&self.draft.text)?.url == link.0.url).then_some(link)
    }

    /// Takes the draft's preview away: the message goes without one.
    pub fn dismiss_link_preview(&mut self) {
        if let Some((found, _)) = self.link_preview.link.take() {
            self.link_preview.dismissed = Some(found.url);
        }
        self.draft.focused = true;
    }

    /// The preview that goes with a message of `text` being sent, when it still has the link
    /// the preview is for. The draft's preview is done with either way.
    pub(crate) fn take_draft_preview(&mut self, text: &str) -> Option<Box<Detail>> {
        let link = self.link_preview.link.take();
        self.link_preview.dismissed = None;
        let (found, Shown::Ready(mut preview)) = link? else {
            return None;
        };
        let now = first_web(text).filter(|f| f.url == found.url)?;
        preview.matched = text[now.range].to_owned();
        Some(Box::new(Detail::Link(preview)))
    }

    /// A link in message words was pressed: a web or mail address opens in the browser or
    /// the mail app; anything else is a person, whose profile opens.
    pub fn follow_link(&mut self, id: &str, tx: &mut rune::Tx) {
        match id.strip_prefix(WEB) {
            Some(url) => {
                let _ = tx.open_url(url);
            }
            None => self.open_profile(id),
        }
    }

    /// A message's link preview came on screen: its picture is decoded.
    pub fn link_shown(&mut self, chat: &str, id: &str) {
        let thumb = self
            .message_in(chat, id)
            .and_then(|m| match m.detail.as_deref() {
                Some(Detail::Link(p)) => p.thumb.clone(),
                _ => None,
            });
        if let Some(thumb) = thumb {
            self.pictures.media(&picture_key(id), Some(&thumb), None);
            self.bump(chat);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(text: &str) -> Vec<(&str, String)> {
        find(text)
            .into_iter()
            .map(|f| (&text[f.range], f.url))
            .collect()
    }

    #[test]
    fn web_addresses_domains_and_mail_are_links() {
        assert_eq!(
            links("Se https://dr.dk/nyheder, www.tivoli.dk og blåbær.dk/kurv i dag."),
            [
                ("https://dr.dk/nyheder", "https://dr.dk/nyheder".to_owned()),
                ("www.tivoli.dk", "https://www.tivoli.dk".to_owned()),
                ("blåbær.dk/kurv", "https://blåbær.dk/kurv".to_owned()),
            ]
        );
        assert_eq!(
            links("Skriv til mads@eksempel.dk!"),
            [("mads@eksempel.dk", "mailto:mads@eksempel.dk".to_owned())]
        );
        assert_eq!(
            links("HTTP://EXAMPLE.COM/A?b=1#c"),
            [(
                "HTTP://EXAMPLE.COM/A?b=1#c",
                "HTTP://EXAMPLE.COM/A?b=1#c".to_owned()
            )]
        );
    }

    #[test]
    fn what_trails_a_link_is_left_off() {
        assert_eq!(
            links("(se dr.dk) og *tivoli.dk* og <https://a.io/x>."),
            [
                ("dr.dk", "https://dr.dk".to_owned()),
                ("tivoli.dk", "https://tivoli.dk".to_owned()),
                ("https://a.io/x", "https://a.io/x".to_owned()),
            ]
        );
        // A bracket the link opened stays.
        assert_eq!(
            links("https://da.wikipedia.org/wiki/Fyr_(bygning)")[0].0,
            "https://da.wikipedia.org/wiki/Fyr_(bygning)"
        );
    }

    #[test]
    fn words_with_dots_are_not_links() {
        for words in [
            "f.eks.",
            "kl.15.30",
            "fil.txt",
            "hej.verden",
            "v1.2.3",
            "@4512345678",
            "xhttps://a.dk",
            "https://",
            "mads@",
            "-a.dk-",
        ] {
            assert!(find(words).is_empty(), "{words:?}: {:?}", find(words));
        }
    }

    #[test]
    fn the_first_web_address_is_the_one_previewed() {
        let found = first_web("Mail mig@x.dk eller se dr.dk og tivoli.dk").expect("a link");
        assert_eq!(found.url, "https://dr.dk");
        assert_eq!(site("https://WWW.Tivoli.dk:443/a?b"), "tivoli.dk");
        assert_eq!(web_address("dr.dk"), "https://dr.dk");
    }

    const PAGE: &str = r#"<!doctype html>
<html lang="da"><head>
<meta charset="utf-8">
<title>Fallback &ndash; titel</title>
<!-- <meta property="og:title" content="I en kommentar"> -->
<script>var s = '<meta property="og:title" content="I et script">';</script>
<meta name="description" content="Den almindelige beskrivelse">
<meta property='og:title' content='Fyrtårnet ved Rubjerg Knude &amp; klitten'>
<meta content="Flyttet 70 m ind i landet &#8211; uden nedetid." property="og:description">
<meta property="og:image" content="/billeder/fyr.jpg?w=1200">
<meta property="og:url" content="https://www.eksempel.dk/fyr">
<meta name=twitter:title content=Ignoreret>
<link rel="canonical" href="https://eksempel.dk/kanonisk">
</head><body><meta property="og:title" content="I kroppen"></body></html>"#;

    #[test]
    fn a_page_says_what_it_is_in_open_graph_first() {
        let read = page(PAGE, "https://www.eksempel.dk/artikler/fyr?ref=x");
        assert_eq!(read.title, "Fyrtårnet ved Rubjerg Knude & klitten");
        assert_eq!(
            read.description,
            "Flyttet 70 m ind i landet – uden nedetid."
        );
        assert_eq!(
            read.image.as_deref(),
            Some("https://www.eksempel.dk/billeder/fyr.jpg?w=1200")
        );
        assert_eq!(read.url.as_deref(), Some("https://www.eksempel.dk/fyr"));
    }

    #[test]
    fn a_page_without_open_graph_falls_back_to_twitter_and_its_title() {
        let twitter = r#"<head><TITLE>Plain</TITLE>
            <META NAME="twitter:title" CONTENT="Fra Twitter">
            <meta name="twitter:image" content="pic.png">
            <meta name="description" content="  Mange
              linjer  ">"#;
        let read = page(twitter, "https://a.dk/b/c.html");
        assert_eq!(read.title, "Fra Twitter");
        assert_eq!(read.description, "Mange linjer");
        assert_eq!(read.image.as_deref(), Some("https://a.dk/b/pic.png"));
        assert_eq!(read.url, None);
        let bare = page("<title>\n  Kun en titel \n</title>", "https://a.dk");
        assert_eq!(bare.title, "Kun en titel");
        assert_eq!(bare.description, "");
    }

    #[test]
    fn page_addresses_are_made_absolute_and_only_web_ones_kept() {
        let base = "https://a.dk/x/y.html?q=1";
        assert_eq!(
            absolute("//cdn.a.dk/p.jpg", base).as_deref(),
            Some("https://cdn.a.dk/p.jpg")
        );
        assert_eq!(
            absolute("p.jpg", base).as_deref(),
            Some("https://a.dk/x/p.jpg")
        );
        assert_eq!(
            absolute("p.jpg", "https://a.dk").as_deref(),
            Some("https://a.dk/p.jpg")
        );
        assert_eq!(absolute("data:image/png;base64,AA", base), None);
        assert_eq!(absolute("javascript:alert(1)", base), None);
    }

    #[test]
    fn long_titles_are_clipped_on_a_character() {
        let long = "æ".repeat(TITLE_CHARS + 20);
        let html = format!(r#"<meta property="og:title" content="{long}">"#);
        let title = page(&html, "https://a.dk").title;
        assert_eq!(title.chars().count(), TITLE_CHARS + 1);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn a_preview_round_trips_through_the_log() {
        let detail = Detail::Link(Preview {
            matched: "dr.dk".into(),
            url: "https://www.dr.dk/".into(),
            title: "DR".into(),
            description: String::new(),
            thumb: Some("AAAA".into()),
        });
        let json = serde_json::to_string(&detail).expect("serializes");
        assert!(json.contains(r#""type":"link""#), "{json}");
        let back: Detail = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(back, detail);
    }
}
