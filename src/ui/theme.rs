//! The app's palette and its rune-kit theme: clean neutral grays in both appearances, layered
//! so content sits one step above the window frame, with a stone finish on primary actions.
//! Hue lives only in identity avatars.

use rune::color::hex;
use rune::{Color, Shadow, TextStyle};
use rune_kit::{Kit, PaletteFocus, PaletteSeed, SwitchLook};

/// Everything a view paints with: the kit for components, and the app's own surfaces.
pub struct Theme {
    pub k: Kit,
    pub dark: bool,
    /// Window frame and sidebar.
    pub frame: Color,
    /// Cards on the panel: the composer, incoming bubbles.
    pub card: Color,
    /// Outgoing bubbles, one step above a card.
    pub raised: Color,
    /// Menus and popovers.
    pub popover: Color,
    /// A 1 point edge on raised surfaces: ink at 8%.
    pub edge: Color,
    pub text: Color,
    pub text_2: Color,
    pub text_3: Color,
    /// The primary action: warm stone on dark, near-black on light.
    pub primary: Color,
    pub primary_edge: Color,
    pub primary_ink: Color,
    /// Hover and press steps on the frame.
    pub hover: Color,
    pub selected: Color,
    pub shadow_near: Color,
    pub shadow_far: Color,
}

fn c(s: &str) -> Color {
    hex(s).expect("a valid hex colour")
}

impl Theme {
    pub fn new(dark: bool) -> Theme {
        let (frame, panel, card, raised, popover) = if dark {
            ("#0C0C0C", "#161616", "#202020", "#2C2C2C", "#2A2A2A")
        } else {
            ("#F3F3F2", "#FFFFFF", "#F3F3F2", "#E6E6E4", "#FFFFFF")
        };
        let (text, text_2) = if dark {
            ("#EDEDED", "#A1A1A1")
        } else {
            ("#171717", "#5E5E5E")
        };
        let (frame, panel, card, raised, popover) =
            (c(frame), c(panel), c(card), c(raised), c(popover));
        let (text, text_2) = (c(text), c(text_2));
        let ink = |a: f32| text.alpha(a);

        // Focus is a neutral step of the ink, never a blue ring.
        let mut k = Kit::from_palette_focus(
            PaletteSeed {
                bg: panel,
                fg: text,
                accent: text,
            },
            PaletteFocus::Custom(ink(if dark { 0.46 } else { 0.40 })),
        );
        k.c.page = frame;
        k.c.bg_deep = frame;
        k.c.bg_base = panel;
        k.c.layer_01 = card;
        k.c.layer_02 = popover;
        k.c.bg_button_neutral = card;
        k.c.text_muted = text_2;
        k.c.icon_muted = text_2;
        k.c.text_faint = ink(0.52);
        k.c.icon_faint = ink(0.52);
        k.c.border_muted = ink(0.08);
        k.c.border_base = ink(0.10);
        k.c.hover = ink(if dark { 0.05 } else { 0.04 });
        k.c.pressed = ink(if dark { 0.08 } else { 0.07 });
        k.radius.md = 8.0;
        k.radius.lg = 12.0;

        let (primary, primary_edge, primary_ink) = if dark {
            (c("#EEEDE9"), c("#D5D3CD"), c("#171717"))
        } else {
            (c("#171717"), c("#000000"), c("#FFFFFF"))
        };
        // A switch that is on is a stone track with a 1 point stone edge and a knob in the
        // primary's ink; off, it is the control fill with the quiet edge. Flat: no sheen.
        k.c.bg_accent = primary;
        k.c.knob_on = primary_ink;
        k.metrics.switch_look = Some(SwitchLook {
            sheen: false,
            knob_depth: false,
            track_border: 1.0,
            track_border_off: ink(0.10),
            track_border_on: primary_edge,
        });

        Theme {
            dark,
            frame,
            card,
            raised,
            popover,
            edge: ink(0.08),
            text,
            text_2,
            text_3: ink(0.52),
            primary,
            primary_edge,
            primary_ink,
            hover: k.c.hover,
            selected: k.c.pressed,
            shadow_near: Color::BLACK.alpha(if dark { 0.50 } else { 0.08 }),
            shadow_far: Color::BLACK.alpha(if dark { 0.32 } else { 0.06 }),
            k,
        }
    }

    /// The two-layer soft shadow of a stone control.
    pub fn stone_shadow(&self) -> [Shadow; 2] {
        [
            Shadow {
                x: 0.0,
                y: 1.0,
                blur: 2.0,
                spread: 0.0,
                color: self.shadow_near,
                inset: false,
            },
            Shadow {
                x: 0.0,
                y: 4.0,
                blur: 12.0,
                spread: 0.0,
                color: self.shadow_far,
                inset: false,
            },
        ]
    }

    /// The soft drop under a card (the composer).
    pub fn card_shadow(&self) -> Shadow {
        Shadow {
            x: 0.0,
            y: 12.0,
            blur: 28.0,
            spread: -12.0,
            color: Color::BLACK.alpha(if self.dark { 0.45 } else { 0.10 }),
            inset: false,
        }
    }

    /// The UI sans at `size`, with tabular numerals where `tabular`.
    pub fn font(&self, size: f32, weight: f32) -> TextStyle {
        TextStyle {
            size,
            weight,
            ..self.k.ty.ui
        }
    }

    pub fn numeric(&self, size: f32, weight: f32) -> TextStyle {
        TextStyle {
            features: "'tnum' 1",
            ..self.font(size, weight)
        }
    }
}

/// The identity hue a chat or person has: the one chosen here (an index of
/// [`crate::profile::HUES`]), else one their address picks, so it never changes by itself.
pub fn hue(seed: &str, chosen: Option<u8>) -> f32 {
    let index = chosen.map(u32::from).unwrap_or_else(|| {
        seed.bytes().fold(0x811c9dc5u32, |h, b| {
            (h ^ b as u32).wrapping_mul(0x01000193)
        }) % u32::from(crate::profile::HUES)
    });
    index as f32 * 30.0 + 15.0
}

/// The index of the hue an address picks by itself.
pub fn own_hue(seed: &str) -> u8 {
    ((hue(seed, None) - 15.0) / 30.0).round() as u8
}

/// An identity colour for an avatar at `hue`. The only hue in the app.
pub fn identity(hue: f32, dark: bool) -> Color {
    rune::oklch(
        if dark { 0.42 } else { 0.86 },
        if dark { 0.055 } else { 0.05 },
        hue,
    )
}

/// The ink on an [`identity`] fill, and a name written in that hue.
pub fn identity_ink(hue: f32, dark: bool) -> Color {
    rune::oklch(if dark { 0.90 } else { 0.36 }, 0.06, hue)
}
