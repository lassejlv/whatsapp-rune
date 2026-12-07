//! Small pieces every screen shares: the icon set, identity avatars and delivery marks.

use rune::{El, Icon, SurfaceFit, icon, row, text};

use super::theme::{self, Theme, identity, identity_ink};
use crate::model::{Kind, State, Status};

/// One icon set (Lunicons, added via `lunicons` CLI into `assets/icons`), drawn on a 24 point
/// grid with a 2 point round stroke, shown at 16 or 18 points.
macro_rules! icons {
    ($($name:ident = $id:literal, $body:literal;)*) => {
        $(pub static $name: Icon = Icon {
            name: $id,
            view: 24.0,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>"
            ),
        };)*
    };
}

macro_rules! solid_icons {
    ($($name:ident = $id:literal, $body:literal;)*) => {
        $(pub static $name: Icon = Icon {
            name: $id,
            view: 24.0,
            body: concat!(r#"<g fill="currentColor">"#, $body, "</g>"),
        };)*
    };
}

icons! {
    SEARCH = "wa-search", r#"<circle cx="11" cy="11" r="7"/><path d="M8.1 10.22A3 3 0 0 1 10.22 8.1"/><path d="M16 16L20 20"/>"#;
    ARROW_UP = "wa-arrow-up", r#"<path d="M12 20V4"/><path d="M6 10L12 4L18 10"/>"#;
    CHECK = "wa-check", r#"<path d="M4 12L9 17L20 6"/>"#;
    CHECK_CHECK = "wa-check-check", r#"<path d="M3 12L7 16L15 8"/><path d="M12 15L13 16L21 8"/>"#;
    CLOCK = "wa-clock", r#"<circle cx="12" cy="12" r="9"/><path d="M12 7V12L15 14"/>"#;
    ALERT = "wa-alert", r#"<circle cx="12" cy="12" r="9"/><path d="M12 7V13"/><path d="M12 17h0"/>"#;
    IMAGE = "wa-image", r#"<rect x="3" y="4" width="18" height="16" rx="3"/><circle cx="8" cy="10" r="2"/><path d="M7 20L13.73 13.27A2 2 0 0 1 16.4 13.12L21 16.8"/>"#;
    VIDEO = "wa-video", r#"<rect x="3" y="6" width="12" height="12" rx="3"/><path d="M15 10L18.83 8.09A1.5 1.5 0 0 1 21 9.43V14.57A1.5 1.5 0 0 1 18.83 15.91L15 14"/><path d="M7 10h0"/>"#;
    MIC = "wa-mic", r#"<rect x="9" y="3" width="6" height="11" rx="3"/><path d="M9 8H15"/><path d="M5 11a7 7 0 0 0 14 0"/><path d="M12 18V21"/>"#;
    EYE = "wa-eye", r#"<path d="M3 12c2-4.3 5.3-7 9-7s7 2.7 9 7c-2 4.3-5.3 7-9 7s-7-2.7-9-7Z"/><circle cx="12" cy="12" r="3"/>"#;
    PALETTE = "wa-palette", r#"<path d="M12 3C17.5 3 21 6.8 21 11C21 13.8 19 15 17 15H16C14.6 15 13.7 16.2 14.6 17.4C15.2 18.8 14.8 21 12 21C7 21 3 17 3 12C3 7 7 3 12 3Z"/><path d="M8 9h0"/><path d="M12 7h0"/><path d="M16 9h0"/><path d="M8 14h0"/>"#;
    PENCIL = "wa-pencil", r#"<path d="M4 20L5.77 14.7L15.67 4.8A2.5 2.5 0 0 1 19.2 8.33L9.3 18.23Z"/><path d="M12.84 7.63L16.37 11.16"/><path d="M5.77 14.7L9.3 18.23"/>"#;
    FILE = "wa-file", r#"<path d="M8 3H13.38A1.5 1.5 0 0 1 14.44 3.44L18.56 7.56A1.5 1.5 0 0 1 19 8.62V18A3 3 0 0 1 16 21H8A3 3 0 0 1 5 18V6A3 3 0 0 1 8 3Z"/><path d="M14 3V6a2 2 0 0 0 2 2H19"/>"#;
    ARCHIVE = "wa-archive", r#"<rect x="3" y="4" width="18" height="4" rx="1"/><path d="M5 8V18a2 2 0 0 0 2 2H17a2 2 0 0 0 2-2V8"/><path d="M10 12H14"/>"#;
    ARROW_LEFT = "wa-arrow-left", r#"<path d="M20 12H4"/><path d="M10 6L4 12L10 18"/>"#;
    PINNED = "wa-pinned", r#"<path d="M12 17V22"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1a2 2 0 0 0 0-4H8a2 2 0 0 0 0 4a1 1 0 0 1 1 1Z"/>"#;
    PIN = "wa-pin", r#"<path d="M12 21c-3.5-3.2-7-6.9-7-11a7 7 0 0 1 14 0c0 4.1-3.5 7.8-7 11Z"/><circle cx="12" cy="10" r="3"/>"#;
    USER = "wa-user", r#"<circle cx="12" cy="7" r="4"/><path d="M4 21v-1a5 5 0 0 1 5-5h6a5 5 0 0 1 5 5v1"/>"#;
    USERS = "wa-users", r#"<circle cx="9" cy="7" r="4"/><path d="M3 21v-1a5 5 0 0 1 5-5h2a5 5 0 0 1 5 5v1"/><path d="M16 3A4 4 0 0 1 16 11"/><path d="M18 15a3 3 0 0 1 3 3v3"/>"#;
    CHART = "wa-chart", r#"<path d="M3 3v15a3 3 0 0 0 3 3h15"/><path d="M8 12V16"/><path d="M13 8V16"/><path d="M18 5V16"/>"#;
    PHONE = "wa-phone", r#"<path d="M8 3H6a3 3 0 0 0-3 3c0 8.3 6.7 15 15 15a3 3 0 0 0 3-3v-1.6a2 2 0 0 0-1.4-1.9l-2.9-.9a2 2 0 0 0-2 .5l-1.4 1.4a12 12 0 0 1-5.8-5.8l1.4-1.4A2 2 0 0 0 10 6.9V5a2 2 0 0 0-2-2Z"/>"#;
    BAN = "wa-ban", r#"<circle cx="12" cy="12" r="9"/><path d="M5.64 5.64L18.36 18.36"/>"#;
    CHEVRONS = "wa-chevrons", r#"<path d="M7 15L12 20L17 15"/><path d="M7 9L12 4L17 9"/>"#;
    PAPERCLIP = "wa-paperclip", r#"<path d="M13.77 10.73L8.11 16.39C7.33 17.17 7.33 18.44 8.11 19.22C8.89 20 10.16 20 10.94 19.22L17.3 12.85C18.87 11.29 18.87 8.76 17.3 7.2C15.74 5.63 13.21 5.63 11.65 7.2L4.58 14.27"/>"#;
    PLUS = "wa-plus", r#"<path d="M12 5V19"/><path d="M5 12H19"/>"#;
    X = "wa-x", r#"<path d="M6 6L18 18"/><path d="M18 6L6 18"/>"#;
    DOWNLOAD = "wa-download", r#"<path d="M4 14v3a3 3 0 0 0 3 3h10a3 3 0 0 0 3-3v-3"/><path d="M12 3V15"/><path d="M7 10L12 15L17 10"/>"#;
    SETTINGS = "wa-settings", r#"<path d="M10.39 4.84L10.44 3.85A.9.9 0 0 1 11.34 3H12.66A.9.9 0 0 1 13.56 3.85L13.61 4.84A.9.9 0 0 0 14.17 5.62L14.98 5.96A.9.9 0 0 0 15.92 5.8L16.66 5.14A.9.9 0 0 1 17.9 5.17L18.83 6.1A.9.9 0 0 1 18.86 7.34L18.2 8.08A.9.9 0 0 0 18.04 9.02L18.38 9.83A.9.9 0 0 0 19.16 10.39L20.15 10.44A.9.9 0 0 1 21 11.34V12.66A.9.9 0 0 1 20.15 13.56L19.16 13.61A.9.9 0 0 0 18.38 14.17L18.04 14.98A.9.9 0 0 0 18.2 15.92L18.86 16.66A.9.9 0 0 1 18.83 17.9L17.9 18.83A.9.9 0 0 1 16.66 18.86L15.92 18.2A.9.9 0 0 0 14.98 18.04L14.17 18.38A.9.9 0 0 0 13.61 19.16L13.56 20.15A.9.9 0 0 1 12.66 21H11.34A.9.9 0 0 1 10.44 20.15L10.39 19.16A.9.9 0 0 0 9.83 18.38L9.02 18.04A.9.9 0 0 0 8.08 18.2L7.34 18.86A.9.9 0 0 1 6.1 18.83L5.17 17.9A.9.9 0 0 1 5.14 16.66L5.8 15.92A.9.9 0 0 0 5.96 14.98L5.62 14.17A.9.9 0 0 0 4.84 13.61L3.85 13.56A.9.9 0 0 1 3 12.66V11.34A.9.9 0 0 1 3.85 10.44L4.84 10.39A.9.9 0 0 0 5.62 9.83L5.96 9.02A.9.9 0 0 0 5.8 8.08L5.14 7.34A.9.9 0 0 1 5.17 6.1L6.1 5.17A.9.9 0 0 1 7.34 5.14L8.08 5.8A.9.9 0 0 0 9.02 5.96L9.83 5.62A.9.9 0 0 0 10.39 4.84Z"/><circle cx="12" cy="12" r="3"/>"#;
    STICKER = "wa-sticker", r#"<path d="M8 3H16A5 5 0 0 1 21 8V13.38A1.5 1.5 0 0 1 20.56 14.44L14.44 20.56A1.5 1.5 0 0 1 13.38 21H8A5 5 0 0 1 3 16V8A5 5 0 0 1 8 3Z"/><path d="M21 14h-4a3 3 0 0 0-3 3v4"/><path d="M8 7h0"/><path d="M13 7h0"/><path d="M12.43 11.3A3 3 0 0 1 8.57 11.3"/>"#;
    MIC_OFF = "wa-mic-off", r#"<path d="M9.71 4.06C10.26 3.41 11.08 3 12 3L12 3C13.66 3 15 4.34 15 6L15 9.34M12.54 13.95C12.36 13.98 12.18 14 12 14L12 14C10.34 14 9 12.66 9 11L9 10.41"/><path d="M5 11C5 14.87 8.13 18 12 18C12.11 18 12.22 18 12.34 17.99M12.34 17.99C13.52 17.94 14.63 17.58 15.59 17.01"/><path d="M12 18V21"/><path d="M3 3L21 21"/>"#;
    VIDEO_OFF = "wa-video-off", r#"<path d="M11.66 6L12 6C13.66 6 15 7.34 15 9L15 9.34M14.76 16.18C14.34 17.15 13.42 17.86 12.33 17.98M12.33 17.98C12.22 17.99 12.11 18 12 18L6 18C4.34 18 3 16.66 3 15L3 9C3 8.89 3.01 8.78 3.02 8.67M3.02 8.67C3.14 7.58 3.85 6.66 4.82 6.24"/><path d="M15.44 9.78L18.83 8.09C19.29 7.86 19.85 7.88 20.29 8.16C20.73 8.43 21 8.91 21 9.43L21 14.57C21 14.79 20.95 15.01 20.86 15.2"/><path d="M3 3L21 21"/>"#;
    SCREEN_SHARE = "wa-screen-share", r#"<rect x="3" y="3" width="18" height="13" rx="3"/><path d="M12 16V20"/><path d="M8 20H16"/><path d="M12 12V7"/><path d="M9 10L12 7L15 10"/>"#;
    LOG_OUT = "wa-log-out", r#"<path d="M10 4H7a3 3 0 0 0-3 3v10a3 3 0 0 0 3 3h3"/><path d="M10 12H20"/><path d="M16 8L20 12L16 16"/>"#;
    MORE = "wa-more", r#"<circle cx="5" cy="12" r="1"/><circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/>"#;
    LINK = "wa-link", r#"<path d="M6.34 10.59L5.64 11.29C3.68 13.25 3.68 16.41 5.64 18.36C7.59 20.32 10.75 20.32 12.71 18.36L13.41 17.66"/><path d="M10.59 6.34L11.29 5.64C13.25 3.68 16.41 3.68 18.36 5.64C20.32 7.59 20.32 10.75 18.36 12.71L17.66 13.41"/><path d="M9.17 14.83L14.83 9.17"/>"#;
    USER_PLUS = "wa-user-plus", r#"<circle cx="9" cy="7" r="4"/><path d="M3 21v-1a5 5 0 0 1 5-5h2a5 5 0 0 1 5 5v1"/><path d="M19 10V14"/><path d="M17 12H21"/>"#;
    CAMERA = "wa-camera", r#"<path d="M3 17V9A2 2 0 0 1 5 7H6.46A1 1 0 0 0 7.3 6.55L8.55 4.67A1.5 1.5 0 0 1 9.8 4H14.2A1.5 1.5 0 0 1 15.45 4.67L16.7 6.55A1 1 0 0 0 17.54 7H19A2 2 0 0 1 21 9V17A3 3 0 0 1 18 20H6A3 3 0 0 1 3 17Z"/><circle cx="12" cy="12" r="3"/>"#;
    TRASH = "wa-trash", r#"<path d="M4 6H20"/><path d="M9 6V5a2 2 0 0 1 2-2h2a2 2 0 0 1 2 2v1"/><path d="M6 6v11a3 3 0 0 0 3 3h6a3 3 0 0 0 3-3V6"/>"#;
    STORY = "wa-story", r#"<path d="M14.33 3.31A9 9 0 0 1 20.69 9.67"/><path d="M20.69 14.33A9 9 0 0 1 14.33 20.69"/><path d="M9.67 20.69A9 9 0 0 1 3.31 14.33"/><path d="M3.31 9.67A9 9 0 0 1 9.67 3.31"/><circle cx="12" cy="12" r="5"/>"#;
    TIMER = "wa-timer", r#"<circle cx="12" cy="14" r="7"/><path d="M10 3H14"/><path d="M12 3V7"/><path d="M12 14L14.5 11.5"/>"#;
    ONCE = "wa-once", r#"<circle cx="12" cy="12" r="9"/><path d="M10 9L12 7V17"/>"#;
}

solid_icons! {
    PLAY = "wa-play", r#"<path d="M10.23 5.27L17.46 9.39Q18.16 9.79 18.57 10.49Q18.97 11.19 18.97 12Q18.97 12.81 18.57 13.51Q18.16 14.21 17.45 14.61L10.24 18.73Q9.42 19.19 8.49 19.19Q7.55 19.19 6.74 18.72Q5.93 18.25 5.47 17.44Q5 16.63 5 15.69V8.31Q5 7.37 5.47 6.56Q5.93 5.75 6.74 5.28Q7.55 4.81 8.49 4.81Q9.42 4.81 10.23 5.27Z"/>"#;
    PAUSE = "wa-pause", r#"<path d="M16 3Q17.24 3 18.12 3.88Q19 4.76 19 6V18Q19 19.24 18.12 20.12Q17.24 21 16 21Q14.76 21 13.88 20.12Q13 19.24 13 18V6Q13 4.76 13.88 3.88Q14.76 3 16 3ZM8 3Q9.24 3 10.12 3.88Q11 4.76 11 6V18Q11 19.24 10.12 20.12Q9.24 21 8 21Q6.76 21 5.88 20.12Q5 19.24 5 18V6Q5 4.76 5.88 3.88Q6.76 3 8 3Z"/>"#;
}

/// The icon in front of a message that isn't plain text.
pub fn kind_icon(kind: Kind) -> Option<&'static Icon> {
    Some(match kind {
        Kind::Text | Kind::Info => return None,
        Kind::Photo | Kind::Sticker => &IMAGE,
        Kind::Video => &VIDEO,
        Kind::Voice | Kind::Audio => &MIC,
        Kind::Document | Kind::Other => &FILE,
        Kind::Location => &PIN,
        Kind::Contact => &USER,
        Kind::Poll => &CHART,
        Kind::Call => &PHONE,
        Kind::Deleted => &BAN,
    })
}

/// Up to two initials of a name; empty for a phone number or a name without letters.
pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter_map(|w| w.chars().find(|c| c.is_alphabetic()))
        .take(2)
        .flat_map(|c| c.to_uppercase())
        .collect()
}

/// A chat's round mark: its profile picture when it has one, drawn over the identity mark
/// that shows until the picture is decoded and whenever there is none.
pub fn avatar(s: &State, t: &Theme, seed: &str, name: &str, group: bool, size: f32) -> El {
    let mark = identity_mark(s, t, seed, name, group, size);
    match s.pictures.avatar_of(seed) {
        Some(picture) => mark.child(
            row()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .radius(size / 2.0)
                .pixels_fit(picture, SurfaceFit::Fill),
        ),
        None => mark,
    }
}

/// The identity hue of a chat or person: the colour chosen in their profile, else their own.
pub fn hue_of(s: &State, seed: &str) -> f32 {
    theme::hue(seed, s.custom.get(seed).and_then(|c| c.hue))
}

/// A round identity mark: initials on the chat's own muted hue, or a person or group glyph when
/// the name has no letters. `seed` is the chat's address, so the colour never changes unless
/// one is chosen in the profile.
fn identity_mark(s: &State, t: &Theme, seed: &str, name: &str, group: bool, size: f32) -> El {
    let hue = hue_of(s, seed);
    let (fill, ink) = (identity(hue, t.dark), identity_ink(hue, t.dark));
    let letters = initials(name);
    let mark = if letters.is_empty() {
        icon(if group { &USERS } else { &USER }, (size * 0.45).round()).color(ink)
    } else {
        text(letters)
            .font(t.font((size * 0.36).round().max(10.0), 500.0))
            .color(ink)
    };
    row()
        .size(size, size)
        .radius(size / 2.0)
        .center()
        .fill(fill)
        .child(mark)
        .a11y_hidden()
}

/// The delivery mark on a message this account sent.
pub fn status_mark(t: &Theme, status: Status, size: f32) -> El {
    let (glyph, ink) = match status {
        Status::Pending => (&CLOCK, t.text_3),
        Status::Sent => (&CHECK, t.text_3),
        Status::Delivered => (&CHECK_CHECK, t.text_3),
        Status::Read => (&CHECK_CHECK, t.text),
        Status::Failed => (&ALERT, t.k.c.danger.fg),
    };
    icon(glyph, size).color(ink).a11y_hidden()
}

/// What a delivery mark says, for assistive technology.
pub fn status_words(status: Status) -> &'static str {
    match status {
        Status::Pending => "Sending",
        Status::Sent => "Sent",
        Status::Delivered => "Delivered",
        Status::Read => "Read",
        Status::Failed => "Not sent",
    }
}
