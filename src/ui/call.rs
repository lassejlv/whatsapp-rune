//! The call bar: one quiet card at the top of the conversation while a call rings, goes, or
//! has just ended: who it is with, one line of where it stands, and its round buttons. With
//! video, the pictures sit under it: the other person large with this side's camera or screen in
//! a corner; or in a group, a picture for each person sending one, and a shared screen large
//! above them.

use rune::{Color, El, ScrollSpec, SurfaceFit, Tx, col, icon, row, text};

use super::parts::{self, avatar};
use super::theme::Theme;
use crate::calls::{Call, Phase};
use crate::model::{self, State};

/// The pictures' height with one person: room for a face, the conversation still under it.
const STAGE: f32 = 340.0;
/// This side's camera in the corner, with one person.
const CORNER: (f32, f32) = (144.0, 108.0);
/// The gap between a group's pictures.
const GAP: f32 = 8.0;
/// A group's pictures, each, beside a shared screen: a row of small ones.
const BESIDE_SCREEN: (f32, f32) = (132.0, 99.0);

pub fn bar(s: &State, t: &Theme) -> Option<El> {
    let call = s.call.as_ref()?;
    let name = chat_name(s, &call.chat);
    let card = card(s, t, call, &name);
    let mut bar = col()
        .key("call")
        .w_full()
        .px(16.0)
        .pt(8.0)
        .pb(4.0)
        .gap(8.0)
        .child(card);
    if call.has_pictures() {
        bar = bar.child(if call.group() {
            tiles(s, t, call)
        } else {
            stage(s, t, call, &name)
        });
    }
    Some(bar)
}

fn chat_name(s: &State, id: &str) -> String {
    match s.chats.get(id) {
        Some(chat) => s.chat_name(chat),
        None => s.person(id),
    }
}

/// Who sends a group picture, by name: the address it came from, without its device, and the
/// phone number a hidden address stands for.
fn sender_name(s: &State, who: &str) -> String {
    let id = crate::calls::bare(who);
    let id = s.aliases.get(&id).cloned().unwrap_or(id);
    s.person(&id)
}

/// Where the call stands, in a few words.
fn line(s: &State, call: &Call) -> String {
    if let Some(notice) = &call.notice {
        return notice.clone();
    }
    let what = if call.video {
        "video call"
    } else {
        "voice call"
    };
    let mut words = match &call.phase {
        Phase::Ringing if call.group() => {
            format!("{} is calling, group {what}", s.person(&call.from))
        }
        Phase::Ringing => format!("Incoming {what}"),
        Phase::Calling if call.group() => "Calling the group".to_owned(),
        Phase::Calling => "Calling".to_owned(),
        Phase::Connecting => "Connecting".to_owned(),
        Phase::Connected => model::length_words(call.secs as f64),
        Phase::Ended(words) => return words.clone(),
    };
    if call.phase == Phase::Connected && call.group() {
        words.push_str(&format!(", {} in call", call.connected()));
    }
    if call.muted {
        words.push_str(", muted");
    }
    if call.sharing {
        words.push_str(", sharing your screen");
    } else if let Some(who) = call.shared_by.as_deref().filter(|_| call.group()) {
        words.push_str(&format!(", {} is sharing", sender_name(s, who)));
    }
    if call.video_asked {
        words.push_str(", asks to turn on video");
    }
    words
}

fn card(s: &State, t: &Theme, call: &Call, name: &str) -> El {
    let line = line(s, call);
    let mut buttons = row().key("call-buttons").gap(8.0).center_y();
    match call.phase {
        Phase::Ringing => {
            buttons = buttons.child(
                round(t, "call-decline", "Decline", Look::End)
                    .on_press(|s: &mut State| s.hang_up()),
            );
            buttons = if call.video {
                buttons
                    .child(
                        round(
                            t,
                            "call-answer",
                            "Answer with voice",
                            Look::Quiet(&parts::PHONE),
                        )
                        .on_press(|s: &mut State| s.answer_call(false)),
                    )
                    .child(
                        round(
                            t,
                            "call-answer-video",
                            "Answer with video",
                            Look::Answer(&parts::VIDEO),
                        )
                        .on_press(|s: &mut State| s.answer_call(true)),
                    )
            } else {
                buttons.child(
                    round(t, "call-answer", "Answer", Look::Answer(&parts::PHONE))
                        .on_press(|s: &mut State| s.answer_call(false)),
                )
            };
        }
        Phase::Calling | Phase::Connecting | Phase::Connected => {
            let (muted, camera) = (call.muted, call.camera);
            let camera_look = if call.video_asked {
                Look::Answer(&parts::VIDEO)
            } else if camera {
                Look::Quiet(&parts::VIDEO)
            } else {
                Look::Quiet(&parts::VIDEO_OFF)
            };
            buttons = buttons
                .child(
                    round(
                        t,
                        "call-mute",
                        if muted { "Unmute" } else { "Mute" },
                        if muted {
                            Look::On(&parts::MIC_OFF)
                        } else {
                            Look::Quiet(&parts::MIC)
                        },
                    )
                    .checked(muted)
                    .on_press(|s: &mut State| s.toggle_mute()),
                )
                .child(
                    round(
                        t,
                        "call-camera",
                        if camera {
                            "Turn camera off"
                        } else {
                            "Turn camera on"
                        },
                        camera_look,
                    )
                    .checked(camera)
                    .on_press(|s: &mut State| s.toggle_camera()),
                );
            if s.can_share_screen() {
                buttons = buttons.child(share_button(t, call.sharing));
            }
            buttons = buttons.child(
                round(t, "call-end", "End call", Look::End).on_press(|s: &mut State| s.hang_up()),
            );
        }
        Phase::Ended(_) => {}
    }
    row()
        .key("call-card")
        .role("region")
        .label(format!("Call with {name}, {line}"))
        .live_region(rune::LiveRegion::Polite)
        .w_full()
        .h(60.0)
        .pl(12.0)
        .pr(12.0)
        .gap(12.0)
        .center_y()
        .radius(16.0)
        .fill(t.card)
        .border(1.0, t.edge)
        .box_shadow(t.card_shadow())
        .child(avatar(s, t, &call.chat, name, call.group(), 36.0))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .a11y_hidden()
                .child(
                    text(name.to_owned())
                        .key("call-name")
                        .font(t.font(14.0, 500.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(line)
                        .key("call-line")
                        .font(t.numeric(12.0, 400.0))
                        .color(if call.ended() { t.text_3 } else { t.text_2 })
                        .truncate(),
                ),
        )
        .child(buttons)
}

/// The ground pictures sit on: near black in both appearances, as a screen is.
fn screen() -> Color {
    rune::color::hex("#0C0C0C").expect("a valid hex colour")
}

/// With one person: their picture large, or their avatar while they send none, and what this
/// side sends in the corner.
fn stage(s: &State, t: &Theme, call: &Call, name: &str) -> El {
    let mut stage = row()
        .key("call-stage")
        .role("img")
        .label(format!("Video call with {name}"))
        .w_full()
        .h(STAGE)
        .radius(16.0)
        .center()
        .fill(screen())
        .clip_rounded(16.0);
    match call.pictures.first() {
        Some((_, pixels)) => {
            stage = stage.child(
                row()
                    .key("call-picture")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .pixels_fit(pixels, SurfaceFit::Fit),
            );
        }
        None => {
            let mut waiting = col()
                .gap(10.0)
                .items_center()
                .a11y_hidden()
                .child(avatar(s, t, &call.chat, name, false, 72.0));
            if call.phase == Phase::Connected {
                waiting = waiting.child(
                    text("Camera off")
                        .font(t.font(12.0, 400.0))
                        .color(Color::WHITE.alpha(0.6)),
                );
            }
            stage = stage.child(waiting);
        }
    }
    if let Some(preview) = &call.preview {
        stage = stage.child(
            row()
                .key("call-preview")
                .pin(None, None, Some(12.0), Some(12.0))
                .size(CORNER.0, CORNER.1)
                .radius(10.0)
                .clip_rounded(10.0)
                .border(1.0, Color::WHITE.alpha(0.18))
                .fill(screen())
                .pixels_fit(preview, own_fit(call))
                .a11y_hidden(),
        );
    }
    stage
}

/// How this side's picture fills its frame: a camera's fills it, a screen's shows whole.
fn own_fit(call: &Call) -> SurfaceFit {
    if call.sharing {
        SurfaceFit::Fit
    } else {
        SurfaceFit::Fill
    }
}

/// How big each of a group's pictures is, and how many rows show before the rest scroll:
/// smaller as more people send one, so a dozen still fit at once.
fn tile_size(count: usize) -> ((f32, f32), f32) {
    match count {
        0..=2 => ((280.0, 210.0), 1.0),
        3..=4 => ((220.0, 165.0), 2.0),
        5..=9 => ((168.0, 126.0), 2.0),
        _ => ((112.0, 84.0), 3.0),
    }
}

/// In a group: a picture for each person sending one, and this side's, each named; a shared
/// screen large above them. However many there are, all of them are there: past a few rows (one
/// under a screen) the pictures scroll.
fn tiles(s: &State, t: &Theme, call: &Call) -> El {
    let mut shared = None;
    let mut small: Vec<(String, String, &rune::Pixels, SurfaceFit)> = Vec::new();
    if let Some(preview) = &call.preview {
        let name = if call.sharing { "Your screen" } else { "You" };
        small.push(("tile-you".into(), name.into(), preview, own_fit(call)));
    }
    for (who, pixels) in &call.pictures {
        let name = who
            .as_deref()
            .map_or_else(|| "Someone".to_owned(), |w| sender_name(s, w));
        if shared.is_none() && call.shares_screen(who.as_deref()) {
            shared = Some(shared_screen(t, &name, pixels));
            continue;
        }
        let key = format!("tile-{}", who.as_deref().unwrap_or("peer"));
        small.push((key, name, pixels, SurfaceFit::Fill));
    }
    let ((w, h), rows) = match shared {
        Some(_) => (BESIDE_SCREEN, 1.0),
        None => tile_size(small.len()),
    };
    let mut grid = row()
        .key("call-tiles")
        .role("list")
        .label(format!("Pictures, {}", small.len()))
        .w_full()
        .gap(GAP)
        .flex_wrap()
        .justify_center();
    for (key, name, pixels, fit) in &small {
        grid = grid.child(tile(t, key, name, pixels, *fit, (w, h)));
    }
    let mut pictures = col().key("call-pictures").w_full().gap(GAP);
    if let Some(shared) = shared {
        pictures = pictures.child(shared);
    }
    if !small.is_empty() {
        pictures = pictures.child(
            col()
                .key("call-tiles-scroll")
                .w_full()
                .max_h(rows * h + (rows - 1.0) * GAP)
                .scroll(ScrollSpec::default())
                .scroll_edge_fade(8.0)
                .child(grid),
        );
    }
    pictures
}

/// Someone's shared screen, large and whole, with their name on it.
fn shared_screen(t: &Theme, name: &str, pixels: &rune::Pixels) -> El {
    let label = format!("{name}'s screen");
    row()
        .key("call-shared-screen")
        .role("img")
        .label(label.clone())
        .w_full()
        .h(STAGE)
        .radius(16.0)
        .clip_rounded(16.0)
        .fill(screen())
        .child(
            row()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_fit(pixels, SurfaceFit::Fit),
        )
        .child(name_tag(t, &label))
}

fn tile(
    t: &Theme,
    key: &str,
    name: &str,
    pixels: &rune::Pixels,
    fit: SurfaceFit,
    (w, h): (f32, f32),
) -> El {
    row()
        .key(key.to_owned())
        .role("listitem")
        .label(name.to_owned())
        .size(w, h)
        .radius(12.0)
        .clip_rounded(12.0)
        .fill(screen())
        .child(
            row()
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .pixels_fit(pixels, fit),
        )
        .child(name_tag(t, name))
}

/// A name on a picture, in its lower corner.
fn name_tag(t: &Theme, name: &str) -> El {
    row()
        .pin(Some(8.0), None, None, Some(8.0))
        .h(20.0)
        .px(8.0)
        .radius(10.0)
        .center()
        .fill(Color::BLACK.alpha(0.5))
        .a11y_hidden()
        .child(
            text(name.to_owned())
                .font(t.font(11.0, 500.0))
                .color(Color::WHITE.alpha(0.92))
                .truncate(),
        )
}

/// Shares the screen, asking which one when there are several; or stops sharing it.
fn share_button(t: &Theme, sharing: bool) -> El {
    let (label, look) = if sharing {
        ("Stop sharing your screen", Look::On(&parts::SCREEN_SHARE))
    } else {
        ("Share your screen", Look::Quiet(&parts::SCREEN_SHARE))
    };
    round(t, "call-share", label, look)
        .checked(sharing)
        .on_press_tx(|s: &mut State, tx: &mut Tx| {
            if s.call.as_ref().is_some_and(|c| c.sharing) {
                return s.stop_sharing();
            }
            let screens = s.screens_to_share();
            if screens.len() < 2 {
                return s.share_screen(None);
            }
            let items: Vec<(String, String)> = screens
                .into_iter()
                .map(|(id, name)| (id.to_string(), name))
                .collect();
            let choices: Vec<(&str, &str)> = items
                .iter()
                .map(|(id, name)| (id.as_str(), name.as_str()))
                .collect();
            let menu = rune::PopupMenu::picker(choices, "");
            tx.popup_menu(menu, "call-share", |s: &mut State, picked, _| {
                if let Some(id) = picked.and_then(|p| p.parse().ok()) {
                    s.share_screen(Some(id));
                }
            });
        })
}

#[derive(Clone, Copy)]
enum Look {
    /// The one primary action: stone.
    Answer(&'static rune::Icon),
    /// A second way to answer, or a control: dark stone.
    Quiet(&'static rune::Icon),
    /// Hanging up or declining: the one red in the app, because it ends something.
    End,
    /// A control that is on: muted, or sharing the screen. The colours turn round.
    On(&'static rune::Icon),
}

/// The red of ending a call: the same in both appearances, deep enough for a white glyph.
fn end_red() -> Color {
    rune::color::hex("#D93A3F").expect("a valid hex colour")
}

fn round(t: &Theme, key: &str, label: &str, look: Look) -> El {
    const SIZE: f32 = 36.0;
    let [near, far] = t.stone_shadow();
    let (glyph, fill, edge, ink, turn) = match look {
        Look::Answer(glyph) => (glyph, t.primary, t.primary_edge, t.primary_ink, 0.0),
        Look::Quiet(glyph) => (glyph, t.raised, t.edge, t.text, 0.0),
        Look::End => (
            &parts::PHONE,
            end_red(),
            end_red(),
            Color::WHITE,
            // The receiver put down.
            std::f32::consts::FRAC_PI_4 * 3.0,
        ),
        Look::On(glyph) => (glyph, t.text, t.text, t.frame, 0.0),
    };
    t.k.interactive(
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .size(SIZE, SIZE)
            .radius(SIZE / 2.0)
            .center()
            .focusable(true)
            .fill(fill)
            .border(1.0, edge)
            .box_shadow(near)
            .box_shadow(far)
            .focus_ring(2.0, 2.0, t.text)
            .child(
                icon(glyph, 16.0)
                    .color(ink)
                    .icon_rotation(turn)
                    .a11y_hidden(),
            ),
    )
}
