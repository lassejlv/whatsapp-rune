//! Disappearing messages and view-once media in the view: the timer on the header's role
//! line, the chip a view-once message shows instead of its picture, the view-once switch on a
//! staged photo or video, the timer row in the profile panel, and the quiet viewer a
//! view-once message opens in.

use rune::{El, SurfaceFit, Tx, col, icon, row, text};
use rune_kit::{IconButton, IconButtonVariant};

use super::parts;
use super::theme::Theme;
use crate::ephemeral::{Once, TIMERS, timer_words};
use crate::model::{Chat, Kind, Message, Staged, State};

/// The header's muted line, with the timer before it while the chat has one. `None` when
/// there is nothing to say.
pub fn role_line(t: &Theme, chat: &Chat, line: String) -> Option<El> {
    let words = (!line.is_empty()).then(|| {
        text(line)
            .key("chat-line")
            .font(t.numeric(12.0, 400.0))
            .color(t.text_3)
            .truncate()
            .min_w(0.0)
            .shrink()
    });
    if chat.timer == 0 {
        return words;
    }
    let mut role = row().gap(4.0).center_y().min_w(0.0).child(
        icon(&parts::TIMER, 12.0)
            .key("chat-timer")
            .color(t.text_3)
            .a11y_hidden(),
    );
    role = role.child(words.unwrap_or_else(|| {
        text(timer_words(chat.timer))
            .key("chat-line")
            .font(t.numeric(12.0, 400.0))
            .color(t.text_3)
    }));
    Some(role)
}

/// A view-once message: its glyph and what it is, never the picture. One that came here
/// opens once on a press; afterwards it reads "Opened". One this account sent never opens,
/// as on the phone. `meta` is the time and delivery mark.
pub fn chip(s: &State, m: &Message, t: &Theme, meta: El) -> El {
    let (size, _) = s.settings.text_size.body();
    let opened = m.ephemeral.once == Some(Once::Opened);
    let openable = m.can_open_once();
    let label = match m.ephemeral.once {
        Some(Once::Opened) => "Opened".to_owned(),
        _ => m.once_preview(),
    };
    let here = m.media.as_ref().is_some_and(|x| x.file.is_some());
    let detail = match m.ephemeral.once {
        Some(Once::Phone) if !m.from_me => Some("Open it on your phone"),
        _ if openable && s.fetching.contains(&m.id) => Some("Opening"),
        _ if openable && !here && s.gone.contains(&m.id) => Some("Not available"),
        _ => None,
    };
    let ink = if opened { t.text_3 } else { t.text_2 };
    let tile = row()
        .size(34.0, 34.0)
        .radius(17.0)
        .center()
        .fill(t.text.alpha(0.08))
        .child(icon(&parts::ONCE, 16.0).color(ink));
    let mut words = col().gap(2.0).min_w(0.0).shrink().child(
        text(label.clone())
            .key("once-label")
            .font(t.font(size, 400.0))
            .color(if openable { t.text } else { ink }),
    );
    if let Some(detail) = detail {
        words = words.child(
            text(detail)
                .key("once-detail")
                .font(t.font(12.0, 400.0))
                .color(t.text_3),
        );
    }
    let body = row()
        .key("once")
        .gap(10.0)
        .center_y()
        .pr(2.0)
        .child(tile)
        .child(words.a11y_hidden());
    let said = match (opened, detail) {
        (true, _) => "View once message, opened".to_owned(),
        (false, Some(detail)) => format!("View once {}. {detail}", label.to_lowercase()),
        (false, None) => format!("View once {}", label.to_lowercase()),
    };
    let body = if openable {
        let id = m.id.clone();
        t.k.interactive(
            body.role("button")
                .label(format!("Open {}", said.to_lowercase()))
                .focusable(true)
                .radius(10.0),
        )
        .on_press(move |s: &mut State| s.open_once(&id))
    } else {
        body.role("note").label(said)
    };
    row().gap(12.0).items_end().child(body).child(meta)
}

/// The switch on a staged photo or video that sends it as view-once.
pub fn once_toggle(t: &Theme, file: &Staged) -> Option<El> {
    if !file.can_go_once() {
        return None;
    }
    let on = file.view_once;
    let ink = if on { t.text } else { t.text_3 };
    let path = file.path.clone();
    let mut toggle = row()
        .key("once-toggle")
        .role("switch")
        .label(format!("Send {} as view once", file.name))
        .checked(on)
        .h(22.0)
        .px(6.0)
        .gap(4.0)
        .radius(6.0)
        .center_y()
        .focusable(true)
        .child(icon(&parts::ONCE, 13.0).color(ink).a11y_hidden())
        .child(
            text("View once")
                .font(t.font(12.0, if on { 500.0 } else { 400.0 }))
                .color(ink)
                .a11y_hidden(),
        );
    if on {
        toggle = toggle.fill(t.selected);
    }
    Some(
        t.k.interactive(toggle)
            .on_press(move |s: &mut State| s.toggle_once(&path)),
    )
}

/// The profile panel's row for a chat's disappearing messages: the timer, which opens a
/// picker. In a group it waits to hear whether this account may change it, and says so when
/// only admins may.
pub fn timer_row(s: &State, t: &Theme, chat: &Chat) -> El {
    let value = timer_words(chat.timer);
    let may = s.may_set_timer(&chat.id);
    let told = !chat.is_group() || s.ephemeral.rights.contains_key(&chat.id);
    let mut line = row()
        .key("profile-timer")
        .w_full()
        .h(36.0)
        .pl(10.0)
        .pr(10.0)
        .gap(8.0)
        .radius(10.0)
        .center_y()
        .fill(t.card)
        .border(1.0, t.edge)
        .child(icon(&parts::TIMER, 14.0).color(t.text_2).a11y_hidden())
        .child(
            text("Disappearing messages")
                .font(t.font(13.0, 400.0))
                .color(t.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden(),
        )
        .child(
            text(value.clone())
                .key("profile-timer-value")
                .font(t.font(13.0, 400.0))
                .color(t.text_2)
                .a11y_hidden(),
        );
    let asking = chat.id.clone();
    line = line.on_mount(move |s: &mut State, _: &mut Tx| s.ask_timer(&asking));
    let mut block = col().key("profile-timer-block").w_full().gap(6.0);
    if may {
        line = line.child(icon(&parts::CHEVRONS, 12.0).color(t.text_3).a11y_hidden());
        let (current, id) = (chat.timer.to_string(), chat.id.clone());
        line =
            t.k.interactive(
                line.role("button")
                    .label(format!("Disappearing messages: {value}"))
                    .focusable(true),
            )
            .on_press_tx(move |_: &mut State, tx: &mut Tx| {
                let options: Vec<(String, String)> = TIMERS
                    .iter()
                    .map(|secs| (secs.to_string(), timer_words(*secs)))
                    .collect();
                let menu = rune::PopupMenu::picker(options, current.as_str());
                let id = id.clone();
                tx.popup_menu(menu, "profile-timer", move |s: &mut State, picked, _| {
                    if let Some(secs) = picked.and_then(|p| p.parse::<u32>().ok()) {
                        s.set_timer(&id, secs);
                    }
                });
            });
        block = block.child(line);
    } else {
        block = block.child(
            line.role("group")
                .label(format!("Disappearing messages: {value}")),
        );
        if told {
            block = block.child(
                text("Only admins can change this")
                    .key("profile-timer-note")
                    .font(t.font(12.0, 400.0))
                    .color(t.text_3)
                    .px(2.0),
            );
        }
    }
    block
}

/// The quiet viewer a view-once message opens in, over the whole window: the photo or video
/// as large as it fits, a voice message's play button, and its caption. Escape or the close
/// button shut it, and what it showed is gone. `leading` and `trailing` keep the top bar clear
/// of the window's own buttons.
pub fn viewer(s: &State, t: &Theme, leading: f32, trailing: f32, layer: &mut Vec<El>) {
    let Some(v) = &s.ephemeral.viewer else {
        return;
    };
    let k = &t.k;
    let who = s
        .chats
        .get(&v.chat)
        .and_then(|chat| {
            let m = chat.message(&v.id)?;
            Some(s.author(m.from_me, m.sender.as_deref(), chat))
        })
        .unwrap_or_default();
    let what = format!("View once {}", v.kind.label().to_lowercase());
    let close = IconButton::new(&parts::X)
        .label("Close")
        .variant(IconButtonVariant::Ghost)
        .on_press(|s: &mut State| s.close_view_once())
        .build(k)
        .key("viewer-close");
    let top = row()
        .key("viewer-top")
        .w_full()
        .h(rune_kit::shell::TOOLBAR_HEIGHT)
        .pl(leading.max(16.0))
        .pr(trailing.max(12.0))
        .gap(10.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(who).font(t.font(13.0, 500.0)).color(t.text).truncate())
                .child(
                    text(what.clone())
                        .font(t.font(12.0, 400.0))
                        .color(t.text_3)
                        .truncate(),
                ),
        )
        .child(close);
    let stage = || {
        row()
            .key("viewer-media")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .radius(12.0)
    };
    let media = match (v.kind, &v.picture, &v.player) {
        (Kind::Photo, Some(picture), _) if picture.error().is_none() => {
            stage().pixels_fit(picture.pixels(), SurfaceFit::Fit)
        }
        (Kind::Video, _, Some(player)) => stage().video(player, SurfaceFit::Fit),
        (Kind::Voice | Kind::Audio, _, Some(_)) => {
            let glyph = if v.playing {
                &parts::PAUSE
            } else {
                &parts::PLAY
            };
            stage().center().child(
                t.k.interactive(
                    row()
                        .key("viewer-play")
                        .role("button")
                        .label(if v.playing { "Pause" } else { "Play" })
                        .size(56.0, 56.0)
                        .radius(28.0)
                        .center()
                        .focusable(true)
                        .fill(t.card)
                        .border(1.0, t.edge)
                        .child(icon(glyph, 20.0).color(t.text)),
                )
                .on_press(|s: &mut State| s.toggle_viewer_sound()),
            )
        }
        _ => stage(),
    };
    let mut panel = col()
        .w_full()
        .h_full()
        .fill(t.frame)
        .pt(8.0)
        .pb(28.0)
        .gap(16.0)
        .child(top)
        .child(row().w_full().grow(1.0).min_h(0.0).px(32.0).child(media));
    if !v.caption.trim().is_empty() {
        panel = panel.child(
            row().w_full().px(32.0).justify_center().child(
                text(v.caption.clone())
                    .key("viewer-caption")
                    .font(t.font(14.0, 400.0).lh(20.0))
                    .color(t.text_2)
                    .wrap()
                    .max_w(640.0),
            ),
        );
    }
    rune_kit::headless::Dialog::new("viewer")
        .open(true)
        .label(what)
        .content(panel)
        .layer_box(col())
        .on_close(|s: &mut State| s.close_view_once())
        .build(layer);
}
