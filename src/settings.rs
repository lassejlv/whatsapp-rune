//! What this person chose in Settings. Kept on this computer only, in a file beside the chat
//! log, and never sent to WhatsApp. A logout keeps them: they belong to the computer, not to the
//! account.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// The file the settings are kept in, in the app's data folder.
pub const FILE: &str = "settings.json";

/// Light or dark, or whatever the system is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }

    /// Whether the app draws dark, given what the system is.
    pub fn dark(self, system_dark: bool) -> bool {
        match self {
            Appearance::System => system_dark,
            Appearance::Light => false,
            Appearance::Dark => true,
        }
    }

    /// The window's native appearance: its title bar, sidebar material and menus.
    pub fn scheme(self) -> rune::ColorScheme {
        match self {
            Appearance::System => rune::ColorScheme::System,
            Appearance::Light => rune::ColorScheme::Light,
            Appearance::Dark => rune::ColorScheme::Dark,
        }
    }
}

/// How large message text is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextSize {
    Small,
    #[default]
    Default,
    Large,
}

impl TextSize {
    pub const ALL: [TextSize; 3] = [TextSize::Small, TextSize::Default, TextSize::Large];

    pub fn label(self) -> &'static str {
        match self {
            TextSize::Small => "Small",
            TextSize::Default => "Default",
            TextSize::Large => "Large",
        }
    }

    /// A message's text size and line height, in points.
    pub fn body(self) -> (f32, f32) {
        match self {
            TextSize::Small => (13.0, 18.0),
            TextSize::Default => (14.0, 20.0),
            TextSize::Large => (16.0, 23.0),
        }
    }
}

/// How much room the messages of a conversation get.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Density {
    #[default]
    Comfortable,
    Compact,
}

impl Density {
    pub const ALL: [Density; 2] = [Density::Comfortable, Density::Compact];

    pub fn label(self) -> &'static str {
        match self {
            Density::Comfortable => "Comfortable",
            Density::Compact => "Compact",
        }
    }
}

/// A microphone or speaker chosen for calls: the system's id for it, and its name to show while
/// it isn't plugged in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
}

/// The microphones, speakers and cameras there are, as Settings lists them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Devices {
    pub microphones: Vec<AudioDevice>,
    pub speakers: Vec<AudioDevice>,
    pub cameras: Vec<String>,
}

/// Every setting. A field the file doesn't have yet takes its default, so a file from an
/// older version still loads.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// A notification for each message that arrives while the window is in the background.
    pub notifications: bool,
    /// The message's words in the notification, or only who it is from.
    pub previews: bool,
    pub sound: bool,
    /// The unread count on the app's icon.
    pub badge: bool,
    /// Others see "typing" while a message is written here.
    pub typing: bool,
    /// Others see this account online while the window is in front.
    pub online: bool,
    /// Photos, stickers and voice messages are fetched as they come on screen; otherwise
    /// only when pressed.
    pub auto_download: bool,
    /// Return sends; otherwise Return breaks the line and ⌘Return sends.
    pub enter_sends: bool,
    pub appearance: Appearance,
    pub text_size: TextSize,
    pub density: Density,
    /// "14:05" rather than "2:05 PM".
    pub clock_24h: bool,
    /// The microphone and speaker calls use; none for the system's own choice.
    pub microphone: Option<AudioDevice>,
    pub speaker: Option<AudioDevice>,
    /// The camera video calls use, by name; none for the first there is.
    pub camera: Option<String>,
    /// The microphone is turned down while only the other side speaks, so a laptop's speaker
    /// isn't heard back as an echo. Not needed with headphones.
    pub reduce_echo: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            notifications: true,
            previews: true,
            sound: true,
            badge: true,
            typing: true,
            online: true,
            auto_download: true,
            enter_sends: true,
            appearance: Appearance::System,
            text_size: TextSize::Default,
            density: Density::Comfortable,
            clock_24h: true,
            microphone: None,
            speaker: None,
            camera: None,
            reduce_echo: true,
        }
    }
}

impl Settings {
    /// The settings kept in `dir`, or the defaults when there are none or they don't read.
    pub fn load(dir: &Path) -> Settings {
        std::fs::read(dir.join(FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_from_an_older_version_keeps_what_it_has_and_defaults_the_rest() {
        let old: Settings = serde_json::from_str(r#"{"sound":false,"enter_sends":false}"#)
            .expect("an older file reads");
        assert!(!old.sound && !old.enter_sends);
        assert!(old.notifications && old.clock_24h);
        assert_eq!(old.appearance, Appearance::System);
    }

    #[test]
    fn settings_read_back_as_written() {
        let settings = Settings {
            previews: false,
            appearance: Appearance::Dark,
            text_size: TextSize::Large,
            density: Density::Compact,
            ..Settings::default()
        };
        let back: Settings = serde_json::from_slice(&settings.to_json()).expect("it reads");
        assert_eq!(back, settings);
    }

    #[test]
    fn a_missing_or_broken_file_gives_the_defaults() {
        let dir =
            std::env::temp_dir().join(format!("whatsapp-rune-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Settings::load(&dir), Settings::default());
        std::fs::create_dir_all(&dir).expect("a folder");
        std::fs::write(dir.join(FILE), b"{ not json").expect("a file");
        assert_eq!(Settings::load(&dir), Settings::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
