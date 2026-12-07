//! The Settings page: one reading column of grouped rows over the whole window. Everything here
//! is kept on this computer; none of it is sent to WhatsApp.

use rune::{El, Tx, col, row, text};
use rune_kit::shell::Page;
use rune_kit::{SegmentedControl, Switch};

use super::parts::{self, avatar};
use super::theme::Theme;
use crate::backend::Command;
use crate::model::{self, State};
use crate::settings::{Appearance, AudioDevice, Density, Settings, TextSize};

/// The reading column's width.
const COLUMN: f32 = 560.0;
/// What the key that sends is called where the app runs.
const RETURN: &str = if cfg!(target_os = "macos") {
    "Return"
} else {
    "Enter"
};

pub fn page(s: &State, t: &Theme, cx: &mut rune::Cx<State>) -> El {
    let k = &t.k;
    let (inset, buttons) = (cx.titlebar_inset(), cx.chrome_insets().trailing);
    let back = k
        .interactive(
            row()
                .key("settings-back")
                .role("button")
                .label("Back to chats")
                .h(30.0)
                .pl(6.0)
                .pr(10.0)
                .gap(6.0)
                .radius(8.0)
                .center_y()
                .focusable(true)
                .child(rune::icon(&parts::ARROW_LEFT, 16.0).color(t.text_2))
                .child(text("Chats").font(t.font(13.0, 500.0)).color(t.text_2)),
        )
        .on_press(|s: &mut State| s.settings_open = false);

    let p = &s.settings;
    let notifying = p.notifications;
    let column = col()
        .key("settings-column")
        .w_full()
        .max_w(COLUMN)
        .gap(28.0)
        .pt(12.0)
        .pb(40.0)
        .child(account(s, t))
        .child(section(
            t,
            "notifications",
            "Notifications",
            vec![
                toggle(
                    t,
                    "notify",
                    "Show notifications",
                    Some("For messages that arrive while the window is in the background"),
                    p.notifications,
                    true,
                    |p| p.notifications = !p.notifications,
                ),
                toggle(
                    t,
                    "previews",
                    "Show message text",
                    Some("When off, a notification only says who it is from"),
                    p.previews,
                    notifying,
                    |p| p.previews = !p.previews,
                ),
                toggle(t, "sound", "Play a sound", None, p.sound, notifying, |p| {
                    p.sound = !p.sound
                }),
                toggle(
                    t,
                    "badge",
                    if cfg!(target_os = "macos") {
                        "Unread count on the Dock icon"
                    } else {
                        "Unread count on the taskbar icon"
                    },
                    None,
                    p.badge,
                    true,
                    |p| p.badge = !p.badge,
                ),
            ],
        ))
        .child(section(
            t,
            "privacy",
            "Privacy",
            vec![
                toggle(
                    t,
                    "typing",
                    "Show when I'm typing",
                    None,
                    p.typing,
                    true,
                    |p| p.typing = !p.typing,
                ),
                toggle(
                    t,
                    "online",
                    "Show when I'm online",
                    Some("Others see you online while this window is in front"),
                    p.online,
                    true,
                    |p| p.online = !p.online,
                ),
            ],
        ))
        .child(section(
            t,
            "chats",
            "Chats",
            vec![
                toggle(
                    t,
                    "enter-sends",
                    &format!("{RETURN} sends the message"),
                    Some(&format!(
                        "When off, {RETURN} starts a new line and {} sends",
                        crate::SEND_KEYS.label()
                    )),
                    p.enter_sends,
                    true,
                    |p| p.enter_sends = !p.enter_sends,
                ),
                toggle(
                    t,
                    "auto-download",
                    "Download photos and voice messages",
                    Some("When off, they download when you open them"),
                    p.auto_download,
                    true,
                    |p| p.auto_download = !p.auto_download,
                ),
            ],
        ))
        .child(section(
            t,
            "calls",
            "Calls",
            vec![
                device(s, t, Kind::Microphone),
                device(s, t, Kind::Speaker),
                device(s, t, Kind::Camera),
                toggle(
                    t,
                    "reduce-echo",
                    "Reduce echo",
                    Some("Turns your microphone down while the other person speaks. Not needed with headphones"),
                    p.reduce_echo,
                    true,
                    |p| p.reduce_echo = !p.reduce_echo,
                ),
            ],
        ))
        .child(section(
            t,
            "appearance",
            "Appearance",
            vec![
                choice(
                    t,
                    "theme",
                    "Theme",
                    &Appearance::ALL.map(Appearance::label),
                    Appearance::ALL.iter().position(|a| *a == p.appearance),
                    |s, i, tx| {
                        let appearance = Appearance::ALL[i];
                        s.change_settings(|p| p.appearance = appearance);
                        tx.set_color_scheme(appearance.scheme());
                    },
                ),
                choice(
                    t,
                    "text-size",
                    "Message text",
                    &TextSize::ALL.map(TextSize::label),
                    TextSize::ALL.iter().position(|a| *a == p.text_size),
                    |s, i, _| s.change_settings(|p| p.text_size = TextSize::ALL[i]),
                ),
                choice(
                    t,
                    "density",
                    "Message spacing",
                    &Density::ALL.map(Density::label),
                    Density::ALL.iter().position(|a| *a == p.density),
                    |s, i, _| s.change_settings(|p| p.density = Density::ALL[i]),
                ),
                toggle(t, "clock", "24-hour time", None, p.clock_24h, true, |p| {
                    p.clock_24h = !p.clock_24h
                }),
            ],
        ))
        .child(
            text("Settings are kept on this computer and never sent to WhatsApp")
                .key("settings-note")
                .font(t.font(12.0, 400.0))
                .color(t.text_3)
                .px(4.0),
        );

    let body = col()
        .key("settings")
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .child(row().w_full().px(24.0).justify_center().child(column));

    Page::new(body)
        .title("Settings")
        .leading(back)
        .trailing(super::chat::clear_of(buttons))
        .titlebar_inset(inset)
        .past_lights(16.0, 14.0)
        .frame_inset(8.0)
        .toolbar_in_panel()
        .build(k)
}

/// Who is linked, and the way out.
fn account(s: &State, t: &Theme) -> El {
    let (id, name) = s.me.clone().unwrap_or_default();
    let number = model::user_part(&id);
    let shown = if name.trim().is_empty() {
        format!("+{number}")
    } else {
        name.clone()
    };
    let log_out =
        t.k.interactive(
            row()
                .key("settings-log-out")
                .role("button")
                .label("Log out")
                .h(30.0)
                .px(10.0)
                .radius(8.0)
                .center()
                .focusable(true)
                .child(
                    text("Log out")
                        .font(t.font(13.0, 500.0))
                        .color(t.k.c.danger.fg),
                ),
        )
        .on_press(|s: &mut State| {
            s.settings_open = false;
            s.send(Command::Logout);
        });
    let mut lines = col().grow(1.0).min_w(0.0).gap(2.0).a11y_hidden().child(
        text(shown.clone())
            .key("settings-name")
            .font(t.font(15.0, 500.0))
            .color(t.text)
            .truncate(),
    );
    if !number.is_empty() {
        lines = lines.child(
            text(format!("+{number}"))
                .font(t.numeric(13.0, 400.0))
                .color(t.text_2)
                .truncate(),
        );
    }
    row()
        .key("settings-account")
        .role("group")
        .label(format!("Linked to {shown}"))
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .border(1.0, t.edge)
        .child(avatar(s, t, &id, &shown, false, 40.0))
        .child(lines)
        .child(log_out)
}

/// A titled group of rows, divided by hairlines and held by one quiet edge.
fn section(t: &Theme, key: &str, title: &str, rows: Vec<El>) -> El {
    let mut group = col()
        .key("rows")
        .w_full()
        .radius(12.0)
        .border(1.0, t.edge)
        .clip_rounded(12.0);
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            group = group.child(row().w_full().h(1.0).fill(t.edge).a11y_hidden());
        }
        group = group.child(r);
    }
    col()
        .key(format!("section-{key}"))
        .role("group")
        .label(title.to_owned())
        .w_full()
        .gap(8.0)
        .child(
            text(title.to_owned())
                .font(t.font(13.0, 500.0))
                .color(t.text_2)
                .px(4.0)
                .a11y_hidden(),
        )
        .child(group)
}

/// A row's words: the label and, under it, one muted line.
fn words(t: &Theme, label: &str, detail: Option<&str>, enabled: bool) -> El {
    let mut c = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(
        text(label.to_owned())
            .key("label")
            .font(t.font(14.0, 400.0))
            .color(if enabled { t.text } else { t.text_3 }),
    );
    if let Some(detail) = detail {
        c = c.child(
            text(detail.to_owned())
                .key("detail")
                .font(t.font(12.0, 400.0))
                .color(t.text_3)
                .wrap(),
        );
    }
    c
}

fn line(key: &str) -> El {
    row()
        .key(key.to_owned())
        .w_full()
        .min_h(52.0)
        .px(16.0)
        .py(10.0)
        .gap(16.0)
        .center_y()
}

/// A setting that is on or off. The whole row flips it.
fn toggle(
    t: &Theme,
    key: &str,
    label: &str,
    detail: Option<&str>,
    on: bool,
    enabled: bool,
    flip: fn(&mut Settings),
) -> El {
    let switch = Switch::new(on).label(label).hide_label().flat();
    let switch = if enabled {
        switch.on_toggle(move |s: &mut State| s.change_settings(flip))
    } else {
        switch.state(rune_kit::State::Disabled)
    };
    // The switch carries the row's name, its line and its state for assistive technology; the
    // words are drawn beside it.
    let mut switch = switch.build(&t.k).key("switch");
    if let Some(detail) = detail {
        switch = switch.description(detail.to_owned());
    }
    line(key)
        .child(words(t, label, detail, enabled).a11y_hidden())
        .child(switch)
}

/// The microphone, speaker or camera calls use.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Microphone,
    Speaker,
    Camera,
}

/// A device calls use: a quiet button naming it, which opens the list of those there are. The
/// system's own choice comes first.
fn device(s: &State, t: &Theme, kind: Kind) -> El {
    let (key, label, first) = match kind {
        Kind::Microphone => ("microphone", "Microphone", "System default"),
        Kind::Speaker => ("speaker", "Speaker", "System default"),
        Kind::Camera => ("camera", "Camera", "First camera"),
    };
    // (id, name) of what is chosen, and of what there is.
    let chosen: Option<(String, String)> = match kind {
        Kind::Microphone => s
            .settings
            .microphone
            .as_ref()
            .map(|d| (d.id.clone(), d.name.clone())),
        Kind::Speaker => s
            .settings
            .speaker
            .as_ref()
            .map(|d| (d.id.clone(), d.name.clone())),
        Kind::Camera => s.settings.camera.as_ref().map(|n| (n.clone(), n.clone())),
    };
    let there: Option<Vec<(String, String)>> = s.devices.as_ref().map(|d| match kind {
        Kind::Microphone => d
            .microphones
            .iter()
            .map(|x| (x.id.clone(), x.name.clone()))
            .collect(),
        Kind::Speaker => d
            .speakers
            .iter()
            .map(|x| (x.id.clone(), x.name.clone()))
            .collect(),
        Kind::Camera => d.cameras.iter().map(|n| (n.clone(), n.clone())).collect(),
    });
    let shown = match &chosen {
        None => first.to_owned(),
        // Listed, and not there: unplugged. Calls use the system's choice meanwhile. A camera
        // list can be empty only because it hasn't been allowed yet, so it says nothing then.
        Some((id, name))
            if there
                .as_ref()
                .is_some_and(|list| !list.is_empty() && !list.iter().any(|(x, _)| x == id)) =>
        {
            format!("{name} (not connected)")
        }
        Some((_, name)) => name.clone(),
    };
    let mut options: Vec<(String, String)> = vec![("default".into(), first.into())];
    match (&there, &chosen) {
        (Some(list), _) if !list.is_empty() => options.extend(list.iter().cloned()),
        (_, Some(chosen)) => options.push(chosen.clone()),
        _ => {}
    }
    let current = chosen
        .as_ref()
        .map_or("default".to_owned(), |(id, _)| id.clone());
    let anchor = format!("{key}-choice");
    let button =
        t.k.interactive(
            row()
                .key(anchor.clone())
                .role("button")
                .label(format!("{label}: {shown}"))
                .h(30.0)
                .max_w(260.0)
                .min_w(0.0)
                .shrink()
                .pl(10.0)
                .pr(8.0)
                .gap(6.0)
                .radius(8.0)
                .center_y()
                .focusable(true)
                .fill(t.raised)
                .border(1.0, t.edge)
                .child(
                    text(shown)
                        .font(t.font(13.0, 400.0))
                        .color(t.text)
                        .truncate()
                        .shrink()
                        .min_w(0.0)
                        .a11y_hidden(),
                )
                .child(
                    rune::icon(&parts::CHEVRONS, 14.0)
                        .color(t.text_3)
                        .a11y_hidden(),
                ),
        )
        .on_press_tx(move |_: &mut State, tx: &mut Tx| {
            let items: Vec<(&str, &str)> = options
                .iter()
                .map(|(id, name)| (id.as_str(), name.as_str()))
                .collect();
            let menu = rune::PopupMenu::picker(items, current.as_str());
            let named = options.clone();
            tx.popup_menu(menu, anchor.as_str(), move |s: &mut State, picked, _| {
                let Some(picked) = picked else { return };
                let device = named
                    .iter()
                    .find(|(id, _)| id == picked && picked != "default")
                    .cloned();
                s.change_settings(|p| match kind {
                    Kind::Microphone => {
                        p.microphone = device.map(|(id, name)| AudioDevice { id, name })
                    }
                    Kind::Speaker => p.speaker = device.map(|(id, name)| AudioDevice { id, name }),
                    Kind::Camera => p.camera = device.map(|(_, name)| name),
                });
            });
        });
    line(key)
        .child(words(t, label, None, true).a11y_hidden())
        .child(button)
}

/// A setting with a few named choices.
fn choice(
    t: &Theme,
    key: &str,
    label: &str,
    options: &[&str],
    selected: Option<usize>,
    pick: fn(&mut State, usize, &mut Tx),
) -> El {
    line(key)
        .child(words(t, label, None, true).a11y_hidden())
        .child(
            SegmentedControl::new(options, selected)
                .label(label)
                .fit()
                .on_pick(move |s: &mut State, i, tx: &mut Tx| pick(s, i, tx))
                .build(&t.k)
                .key("choice"),
        )
}
