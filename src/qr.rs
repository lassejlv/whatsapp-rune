//! The linking code as pixels. Built in a handler when the code arrives, never in the view.

use qrcode::{Color, QrCode};
use rune::Pixels;

use crate::model::Qr;

/// Pixels per module: enough that the code stays sharp at 2x in a 200 point tile.
const MODULE: u32 = 12;
const INK: [u8; 4] = [0x17, 0x17, 0x17, 0xff];
const PAPER: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

pub fn qr(text: &str) -> Option<Qr> {
    let code = QrCode::new(text.as_bytes()).ok()?;
    let modules = code.width() as u32;
    let colors = code.to_colors();
    let side = modules * MODULE;
    let mut rgba = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let dark = colors[((y / MODULE) * modules + x / MODULE) as usize] == Color::Dark;
            rgba.extend_from_slice(if dark { &INK } else { &PAPER });
        }
    }
    Some(Qr {
        text: text.to_owned(),
        pixels: Pixels::from_rgba(side, side, rgba),
    })
}
