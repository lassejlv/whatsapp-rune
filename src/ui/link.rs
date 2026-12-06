//! Linking this device: one focal element, the code, and one line that says what to do with it.

use rune::{Color, Cx, El, col, el, row, text};
use rune_kit::Spinner;

use super::theme::Theme;
use crate::model::{Link, State};

const TILE: f32 = 248.0;
const CODE: f32 = 208.0;

pub fn screen(s: &State, cx: &mut Cx<State>, t: &Theme) -> El {
    let [near, far] = t.stone_shadow();
    let paper = Color::WHITE;
    let mut tile = row()
        .key("code-tile")
        .size(TILE, TILE)
        .radius(24.0)
        .center()
        .fill(paper)
        .border(1.0, t.edge)
        .box_shadow(near)
        .box_shadow(far);
    tile = match &s.link {
        Link::Code(qr) => tile.child(
            el().key("code")
                .size(CODE, CODE)
                .pixels(&qr.pixels)
                .role("img")
                .label("Linking code"),
        ),
        _ => tile.child(
            Spinner::new()
                .size(18.0)
                .color(rune::color::hex("#8A8A8A").unwrap_or(Color::BLACK))
                .build(&t.k)
                .key("code-loading"),
        ),
    };
    let line = match &s.link {
        _ if s.problem.is_some() => s.problem.unwrap_or_default(),
        Link::Code(_) => "On your phone, open WhatsApp, go to Linked devices and scan this code",
        _ => "Connecting to WhatsApp",
    };
    col()
        .key("link")
        .w_full()
        .h_full()
        .fill(t.frame)
        // The whole top band moves the window, clear of the traffic lights.
        .child(
            row()
                .key("drag")
                .w_full()
                .h(48.0 + cx.titlebar_inset() * 0.0)
                .window_drag(),
        )
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .center()
                .gap(28.0)
                .pb(48.0)
                .child(tile)
                .child(
                    col()
                        .gap(8.0)
                        .items_center()
                        .child(
                            text("Link WhatsApp to this computer")
                                .key("link-title")
                                .font(t.font(20.0, 500.0).tracking(-0.2))
                                .color(t.text),
                        )
                        .child(
                            text(line)
                                .key("link-line")
                                .font(t.font(13.0, 400.0).lh(19.0))
                                .color(t.text_2)
                                .max_w(320.0)
                                .wrap()
                                .align(rune::Align::Center),
                        ),
                ),
        )
}
