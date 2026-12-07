//! The Status page over the whole window: one reading column with this account's own updates
//! first and then the people who posted in the last day, the viewer that shows one person's
//! updates large, one at a time, and the composer that writes a new one.

use std::collections::HashSet;

use rune::{
    Align, Color, Cx, El, FileDialogOptions, MessageButton, MessageDialog, SurfaceFit, Tx, col, el,
    icon, row, text, text_input,
};
use rune_kit::shell::{Page, TOOLBAR_HEIGHT};
use rune_kit::{Menu, MenuItem, Placement, Spinner, TextInput};

use super::parts::{self, avatar};
use super::theme::Theme;
use crate::model::{Kind, ME, State};
use crate::status::{Blocked, Compose, Font, Poster, Posting, Story, ago};

/// The reading column's width.
const COLUMN: f32 = 560.0;
const ROW: f32 = 64.0;
const AVATAR: f32 = 44.0;
/// The ring around someone with an update not viewed yet: its width, and the room between it
/// and the avatar.
const RING: f32 = 1.5;
const RING_GAP: f32 = 2.5;
/// The widest an update is drawn.
const STAGE: f32 = 720.0;
/// What the viewer keeps clear around an update: the frame and toolbar above, the page's
/// padding, the progress line and the room a caption takes.
const ABOVE: f32 = 8.0 + TOOLBAR_HEIGHT + 12.0;
const BELOW: f32 = 24.0 + 8.0;
const PROGRESS: f32 = 2.0 + 16.0;
const CAPTION: f32 = 16.0 + 40.0;
/// The line under one of this account's own updates: who saw it, and deleting it.
const FOOTER: f32 = 16.0 + 30.0;
/// The composer's controls under the update, and the caption field above them.
const CONTROLS: f32 = 16.0 + 32.0;
const CAPTION_FIELD: f32 = 12.0 + 34.0;

/// The quiet button beside search that opens the page. A small dot on it says someone posted
/// something not viewed yet.
pub fn sidebar_button(s: &State, t: &Theme) -> El {
    let unseen = s.has_unseen_stories();
    let mut button = row()
        .key("status-open")
        .role("button")
        .label(if unseen {
            "Status, new updates"
        } else {
            "Status"
        })
        .size(34.0, 34.0)
        .radius(8.0)
        .center()
        .focusable(true)
        .child(icon(&parts::STORY, 16.0).color(t.text_2));
    if unseen {
        button = button.child(
            el().key("status-new")
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(t.text)
                .pin(None, Some(5.0), Some(5.0), None)
                .a11y_hidden(),
        );
    }
    t.k.interactive(button)
        .on_press(|s: &mut State| s.open_status())
}

pub fn page(s: &State, t: &Theme, cx: &mut Cx<State>, layer: &mut Vec<El>) -> El {
    let inset = cx.titlebar_inset();
    let buttons = cx.chrome_insets().trailing;
    let page = match (&s.stories.compose, s.current_story()) {
        (Some(compose), _) => composer(s, t, cx.window_size(), compose),
        (None, Some((who, story))) => viewer(s, t, cx.window_size(), who, story),
        (None, None) => Page::new(list(s, t, layer)).title("Status").leading(back(
            t,
            ("status-back", "Back to chats", "Chats"),
            |s| s.close_status(),
        )),
    };
    page.trailing(super::chat::clear_of(buttons))
        .titlebar_inset(inset)
        .past_lights(16.0, 14.0)
        .frame_inset(8.0)
        .toolbar_in_panel()
        .build(&t.k)
}

/// A quiet way back at the toolbar's leading end: an arrow and where it goes. The words are its
/// key, what it says to assistive technology and what it shows.
fn back(t: &Theme, (key, label, to): (&str, &str, &str), go: fn(&mut State)) -> El {
    t.k.interactive(
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .h(30.0)
            .pl(6.0)
            .pr(10.0)
            .gap(6.0)
            .radius(8.0)
            .center_y()
            .focusable(true)
            .child(icon(&parts::ARROW_LEFT, 16.0).color(t.text_2))
            .child(
                text(to.to_owned())
                    .font(t.font(13.0, 500.0))
                    .color(t.text_2),
            ),
    )
    .on_press(move |s: &mut State| go(s))
}

/// A quiet text button, with an icon before the words when it has one.
fn quiet(t: &Theme, key: &str, words: &str, glyph: Option<&'static rune::Icon>) -> El {
    let mut button = row()
        .key(key.to_owned())
        .role("button")
        .label(words.to_owned())
        .h(30.0)
        .px(10.0)
        .gap(6.0)
        .radius(8.0)
        .center_y()
        .focusable(true);
    if let Some(glyph) = glyph {
        button = button.child(icon(glyph, 14.0).color(t.text_2).a11y_hidden());
    }
    t.k.interactive(
        button.child(
            text(words.to_owned())
                .font(t.font(13.0, 500.0))
                .color(t.text_2),
        ),
    )
}

/// This account's own row and then everyone with an update from the last day: those with
/// something not viewed yet first, then the rest under a quiet label, each part latest first.
fn list(s: &State, t: &Theme, layer: &mut Vec<El>) -> El {
    let now = s.clock.now;
    let posters = s.posters();
    let (unseen, seen): (Vec<&Poster>, Vec<&Poster>) = posters.iter().partition(|p| p.unseen);
    let mut column = col()
        .key("status-column")
        .role("list")
        .label("Status updates")
        .w_full()
        .max_w(COLUMN)
        .gap(2.0)
        .pt(12.0)
        .pb(40.0)
        .child(mine(s, t, layer, now));
    let label = |words: &str, key: &str, first: bool| {
        text(words.to_owned())
            .key(key.to_owned())
            .font(t.font(13.0, 500.0))
            .color(t.text_2)
            .px(12.0)
            .pt(if first { 16.0 } else { 20.0 })
            .pb(6.0)
            .a11y_hidden()
    };
    if posters.is_empty() {
        column = column.child(
            text("No status updates from the last day")
                .key("status-empty")
                .font(t.font(13.0, 400.0))
                .color(t.text_3)
                .px(12.0)
                .pt(16.0)
                .pb(8.0),
        );
    }
    if !unseen.is_empty() {
        column = column.child(label("Recent", "status-recent", true));
    }
    for poster in &unseen {
        column = column.child(poster_row(s, t, poster, now));
    }
    if !seen.is_empty() {
        column = column.child(label("Viewed", "status-viewed", unseen.is_empty()));
    }
    for poster in &seen {
        column = column.child(poster_row(s, t, poster, now));
    }
    col()
        .key("status")
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .child(row().w_full().px(24.0).justify_center().child(column))
}

/// "1 view", "12 views".
fn views(n: usize) -> String {
    match n {
        0 => "No views yet".to_owned(),
        1 => "1 view".to_owned(),
        n => format!("{n} views"),
    }
}

/// This account's own row, first: its avatar, ringed while it has updates, how long ago it
/// last posted and how many saw it, and the one way to add an update. When nothing can be
/// posted from here, the line says why and adding is off.
fn mine(s: &State, t: &Theme, layer: &mut Vec<El>, now: i64) -> El {
    let (id, name) = s.me.clone().unwrap_or_default();
    let mine = s.my_stories();
    let blocked = s.status_audience().err();
    // A connection on its way, or contacts on theirs, don't hide what is already here.
    let lasting = blocked.filter(|b| !matches!(b, Blocked::Offline | Blocked::Loading));
    let viewers: HashSet<&String> = mine.iter().flat_map(|m| &m.viewers).collect();
    let (line, ink) = if mine.iter().any(|m| m.posting == Posting::Sending) {
        ("Posting".to_owned(), t.text_2)
    } else if mine.iter().any(|m| m.posting == Posting::Failed) {
        ("Not posted".to_owned(), t.k.c.danger.fg)
    } else if let Some(why) = lasting {
        (why.words().to_owned(), t.text_2)
    } else if let Some(last) = mine.last() {
        let when = ago(now, last.ts);
        match viewers.len() {
            0 => (when, t.text_2),
            n => (format!("{when} · {}", views(n)), t.text_2),
        }
    } else if let Some(why) = blocked {
        (why.words().to_owned(), t.text_2)
    } else {
        ("Add a status update".to_owned(), t.text_2)
    };

    let outer = AVATAR + 2.0 * (RING + RING_GAP);
    let mut ring = row()
        .key("ring")
        .size(outer, outer)
        .radius(outer / 2.0)
        .center()
        .child(avatar(s, t, &id, &name, false, AVATAR));
    if !mine.is_empty() {
        ring = ring.border(RING, t.text_3);
    }
    let has = !mine.is_empty();
    let can_add = blocked.is_none();
    let mut who = row()
        .key("status-mine")
        .role("button")
        .label(format!("My status, {line}"))
        .grow(1.0)
        .min_w(0.0)
        .h(ROW)
        .px(10.0)
        .gap(12.0)
        .center_y()
        .radius(10.0)
        .focusable(has || can_add)
        .child(ring.a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .a11y_hidden()
                .child(
                    text("My status")
                        .font(t.font(14.0, 500.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(line)
                        .key("status-mine-line")
                        .font(t.numeric(13.0, 400.0))
                        .color(ink)
                        .truncate(),
                ),
        );
    if has || can_add {
        who = t.k.interactive(who).on_press(move |s: &mut State| {
            if s.my_stories().is_empty() {
                s.toggle_adding();
            } else {
                s.view_story(ME);
            }
        });
    }

    let mut add = row()
        .key("status-add")
        .role("button")
        .label(match blocked {
            None => "Add a status update".to_owned(),
            Some(why) => format!("Add a status update. {}", why.words()),
        })
        .size(34.0, 34.0)
        .radius(8.0)
        .center()
        .focusable(can_add)
        .child(icon(&parts::PLUS, 16.0).color(if can_add { t.text_2 } else { t.text_3 }));
    if can_add {
        add =
            t.k.interactive(add)
                .on_press(|s: &mut State| s.toggle_adding());
        if s.stories.adding {
            add = add.fill(t.selected);
        }
    } else {
        add = add.disabled(true);
    }
    let add = Menu::new("status-add-menu")
        .label("Add a status update")
        .trigger(add)
        .placement(Placement::BottomEnd)
        .min_width(190.0)
        .surface_fill(t.popover)
        .item(
            MenuItem::new("Text")
                .key("status-add-text")
                .icon(&parts::PENCIL)
                .on_select(|s: &mut State| s.compose_text()),
        )
        .item(
            MenuItem::new("Photo or video")
                .key("status-add-media")
                .icon(&parts::IMAGE)
                .on_select_tx(|s: &mut State, tx: &mut Tx| {
                    s.stories.adding = false;
                    pick_media(tx);
                }),
        )
        .open(s.stories.adding)
        .on_close(|s: &mut State| s.stories.adding = false)
        .build(&t.k, layer);
    row()
        .key("status-mine-row")
        .role("listitem")
        .w_full()
        .gap(4.0)
        .pr(6.0)
        .center_y()
        .child(who)
        .child(add)
}

/// Asks for a photo or a video to post.
fn pick_media(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Post a photo or video".into(),
        ..Default::default()
    }
    .filter("Photos and videos", &["jpg", "jpeg", "png", "webp", "mp4"]);
    tx.open_file(options, |s: &mut State, picked, _: &mut Tx| {
        if let Ok(Some(path)) = picked {
            s.compose_media(path);
        }
    });
}

/// One person: their avatar, ringed while something of theirs is unseen, their name and how
/// long ago they last posted.
fn poster_row(s: &State, t: &Theme, poster: &Poster, now: i64) -> El {
    let name = s.person(poster.who);
    let when = ago(now, poster.latest);
    let count = s.stories.by.get(poster.who).map_or(0, Vec::len);
    let updates = if count == 1 {
        "1 update".to_owned()
    } else {
        format!("{count} updates")
    };
    let said = if poster.unseen {
        format!("{name}, {updates}, {when}, new")
    } else {
        format!("{name}, {updates}, {when}")
    };
    let outer = AVATAR + 2.0 * (RING + RING_GAP);
    let mut ring = row()
        .key("ring")
        .size(outer, outer)
        .radius(outer / 2.0)
        .center()
        .child(avatar(s, t, poster.who, &name, false, AVATAR));
    if poster.unseen {
        ring = ring.border(RING, t.text_2);
    }
    let who = poster.who.to_owned();
    t.k.interactive(
        row()
            .key(format!("status-{}", poster.who))
            .role("listitem")
            .label(said)
            .w_full()
            .h(ROW)
            .px(10.0)
            .gap(12.0)
            .center_y()
            .radius(10.0)
            .focusable(true)
            .child(ring.a11y_hidden())
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(3.0)
                    .a11y_hidden()
                    .child(
                        text(name)
                            .font(t.font(14.0, 500.0))
                            .color(t.text)
                            .truncate(),
                    )
                    .child(
                        text(when)
                            .key("ago")
                            .font(t.font(13.0, 400.0))
                            .color(t.text_2)
                            .truncate(),
                    ),
            ),
    )
    .on_press(move |s: &mut State| s.view_story(&who))
}

/// The largest an update fits in the window at its own proportions (width over height),
/// with `below` points kept clear under it.
fn fit(window: (f32, f32), ratio: f32, below: f32) -> (f32, f32) {
    let room_w = (window.0 - 16.0 - 48.0).clamp(160.0, STAGE);
    let room_h = (window.1 - ABOVE - BELOW - below).max(160.0);
    let (w, h) = if room_w / room_h > ratio {
        (room_h * ratio, room_h)
    } else {
        (room_w, room_w / ratio)
    };
    (w.floor(), h.floor())
}

/// One person's update, large and centred under a thin line per update; pressing it, or the
/// right arrow, goes on. Under one of this account's own: who saw it, and deleting it.
fn viewer(s: &State, t: &Theme, window: (f32, f32), who: &str, story: &Story) -> Page {
    let own = who == ME;
    let (seed, name) = if own {
        let (id, name) = s.me.clone().unwrap_or_default();
        (id, name)
    } else {
        (who.to_owned(), s.person(who))
    };
    let title = if own {
        "My status".to_owned()
    } else {
        name.clone()
    };
    let when = ago(s.clock.now, story.ts);
    let (at, progress) = s
        .stories
        .viewer
        .as_ref()
        .map_or((0, 0.0), |v| (v.at, v.progress));
    let count = s.stories.by.get(who).map_or(1, Vec::len);
    let caption = !story.text.trim().is_empty() && story.kind != Kind::Text;

    // The largest the update fits in the window at its own proportions.
    let ratio = match &story.media {
        Some(m) if m.w > 0 && m.h > 0 => m.w as f32 / m.h as f32,
        _ => 9.0 / 16.0,
    };
    let below = PROGRESS + if caption { CAPTION } else { 0.0 } + if own { FOOTER } else { 0.0 };
    let (w, h) = fit(window, ratio, below);

    let mut lines = row()
        .key("status-progress")
        .role("progressbar")
        .label(format!("Update {} of {count}", at + 1))
        .w(w)
        .h(2.0)
        .gap(4.0);
    for i in 0..count {
        let filled = match i.cmp(&at) {
            std::cmp::Ordering::Less => 1.0,
            std::cmp::Ordering::Equal => progress.clamp(0.0, 1.0),
            std::cmp::Ordering::Greater => 0.0,
        };
        let mut line = row()
            .key(format!("line-{i}"))
            .h(2.0)
            .grow(1.0)
            .min_w(0.0)
            .radius(1.0)
            .fill(t.text.alpha(0.16))
            .a11y_hidden();
        if filled > 0.0 {
            line = line.child(el().h(2.0).w_frac(filled).radius(1.0).fill(t.text));
        }
        lines = lines.child(line);
    }

    let content = match story.kind {
        Kind::Text => written(t, story, w, h),
        _ => picture(s, t, story, w, h),
    }
    .key("status-content")
    .role("button")
    .label(format!("{}. Next update", story.words()))
    .focusable(true)
    .on_press(|s: &mut State| s.story_forward());

    let mut stage = col()
        .key("status-stage")
        .w_full()
        .h_full()
        .min_h(0.0)
        .pt(12.0)
        .pb(24.0)
        .gap(16.0)
        .items_center()
        .child(lines)
        .child(content);
    if caption {
        stage = stage.child(
            text(story.text.clone())
                .key("status-caption")
                .font(t.font(14.0, 400.0))
                .color(t.text)
                .align(Align::Center)
                .wrap()
                .max_lines(2)
                .w(w.max(320.0)),
        );
    }
    if own {
        stage = stage.child(own_footer(s, t, story, w));
    }

    let identity = row()
        .key("status-who")
        .gap(10.0)
        .center_y()
        .min_w(0.0)
        .pl(4.0)
        .child(avatar(s, t, &seed, &name, false, 30.0))
        .child(
            col()
                .gap(1.0)
                .min_w(0.0)
                .child(
                    text(title.clone())
                        .font(t.font(14.0, 500.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(when.clone())
                        .font(t.font(12.0, 400.0))
                        .color(t.text_2)
                        .truncate(),
                ),
        )
        .role("group")
        .label(format!("{title}, {when}"));
    Page::new(stage).leading(
        row()
            .gap(8.0)
            .center_y()
            .min_w(0.0)
            .child(back(
                t,
                ("status-viewer-back", "Back to status", "Status"),
                |s| s.close_viewer(),
            ))
            .child(identity),
    )
}

/// Under one of this account's own updates: how many saw it, or that it is on its way or
/// didn't go out; trying it again, and deleting it.
fn own_footer(s: &State, t: &Theme, story: &Story, w: f32) -> El {
    let danger = t.k.c.danger.fg;
    let (glyph, words, ink) = match story.posting {
        Posting::Sending => (&parts::CLOCK, "Posting".to_owned(), t.text_3),
        Posting::Failed => (&parts::ALERT, "Not posted".to_owned(), danger),
        Posting::Posted => (&parts::EYE, views(story.viewers.len()), t.text_2),
    };
    let mut bar = row()
        .key("status-own")
        .w(w.max(280.0))
        .h(30.0)
        .gap(4.0)
        .center_y()
        .child(
            row()
                .key("status-views")
                .role("status")
                .label(words.clone())
                .grow(1.0)
                .min_w(0.0)
                .gap(6.0)
                .center_y()
                .child(icon(glyph, 14.0).color(ink).a11y_hidden())
                .child(
                    text(words)
                        .font(t.numeric(13.0, 400.0))
                        .color(ink)
                        .truncate()
                        .a11y_hidden(),
                ),
        );
    let id = story.id.clone();
    if story.posting == Posting::Failed && s.status_audience().is_ok() {
        let id = id.clone();
        bar = bar.child(
            quiet(t, "status-retry", "Try again", None)
                .on_press(move |s: &mut State| s.retry_status(&id)),
        );
    }
    if s.can_delete_status(story) {
        let posted = story.posting == Posting::Posted;
        // Its words line up with the update's edge; its press area reaches past it.
        bar = bar.child(
            quiet(t, "status-delete", "Delete", Some(&parts::TRASH))
                .mr(-10.0)
                .on_press(move |s: &mut State| {
                    // One that went out is deleted for everyone who saw it: that is asked first.
                    if posted {
                        let asked = MessageDialog::warning("Delete this status update?")
                            .detail("It is removed for everyone who can see it.")
                            .button(MessageButton::destructive("Delete"))
                            .button(MessageButton::cancel("Cancel"))
                            .show();
                        if asked != Some(0) {
                            return;
                        }
                    }
                    s.delete_status(&id);
                }),
        );
    }
    bar
}

/// The composer: a text update written on its colour, or a photo or video with a caption;
/// who it will be shown to, and Post.
fn composer(s: &State, t: &Theme, window: (f32, f32), compose: &Compose) -> Page {
    let written_here = compose.kind == Kind::Text;
    let ratio = match compose.preview().map(|p| p.size()) {
        Some((w, h)) if w > 0 && h > 0 => w as f32 / h as f32,
        _ => 9.0 / 16.0,
    };
    let below = CONTROLS + if written_here { 0.0 } else { CAPTION_FIELD };
    let (w, h) = fit(window, ratio, below);
    let card = if written_here {
        text_card(t, compose, w, h)
    } else {
        media_card(t, compose, w, h)
    };
    let width = w.max(280.0);
    let ready = compose.ready() && s.status_audience().is_ok();
    let (audience, ink) = match s.audience_words() {
        Ok(words) => (words, t.text_2),
        Err(why) => (why.words().to_owned(), t.text_3),
    };
    let mut controls = row()
        .key("status-controls")
        .w(width)
        .h(32.0)
        .gap(12.0)
        .center_y();
    if written_here {
        // Its icon lines up with the update's edge.
        controls = controls.child(swatch(t).ml(-8.0));
    }
    controls = controls
        .child(
            text(audience)
                .key("status-audience")
                .role("status")
                .font(t.font(13.0, 400.0))
                .color(ink)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(post_button(t, ready));

    let mut stage = col()
        .key("status-compose")
        .w_full()
        .h_full()
        .min_h(0.0)
        .pt(12.0)
        .pb(24.0)
        .gap(16.0)
        .items_center()
        .child(card);
    if !written_here {
        stage = stage.child(
            TextInput::new(&compose.text)
                .placeholder("Add a caption")
                .label("Caption")
                .height(34.0)
                .width(Some(width))
                .on_edit(|s: &mut State| s.stories.compose_field())
                .on_submit(|s: &mut State, _: &mut Tx| s.post_status())
                .build(&t.k)
                .key("status-caption-field"),
        );
    }
    Page::new(stage.child(controls)).leading(back(
        t,
        ("status-compose-back", "Back to status", "Status"),
        |s| s.close_compose(),
    ))
}

/// The words of a new text update, centred on its colour in the size they will show at.
fn text_card(t: &Theme, compose: &Compose, w: f32, h: f32) -> El {
    let (fill, ink) = compose.colours();
    let size = text_size(compose.text.text.chars().count());
    let mut style = t.font(size, 400.0);
    style.line_height = (size * 1.3).round();
    let field = text_input(&compose.text, style)
        .key("status-text")
        .label("Status text")
        .color(ink)
        .placeholder("Type a status", ink.alpha(0.6))
        .caret(ink, ink.alpha(0.24))
        .align(Align::Center)
        .return_inserts_newline(true)
        .w_full()
        .on_edit(|s: &mut State| s.stories.compose_field())
        .on_submit(|s: &mut State, _: &mut Tx| s.post_status());
    row()
        .key("status-card")
        .size(w, h)
        .radius(16.0)
        .fill(fill)
        .center()
        .padding(32.0)
        .child(field)
}

/// A new photo or video: the photo once it is decoded; a video, or a photo on its way, as its
/// name.
fn media_card(t: &Theme, compose: &Compose, w: f32, h: f32) -> El {
    let mut card = row()
        .key("status-card")
        .size(w, h)
        .radius(12.0)
        .fill(t.card)
        .center();
    match compose.preview() {
        Some(pixels) => {
            card = card.child(
                row()
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .radius(12.0)
                    .pixels_fit(pixels, SurfaceFit::Fill)
                    .a11y_hidden(),
            )
        }
        None => {
            let name = compose
                .file
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let glyph = if compose.kind == Kind::Video {
                &parts::VIDEO
            } else {
                &parts::IMAGE
            };
            card = card.child(
                col()
                    .gap(8.0)
                    .items_center()
                    .max_w(w - 32.0)
                    .child(icon(glyph, 24.0).color(t.text_2))
                    .child(
                        text(name)
                            .font(t.font(13.0, 400.0))
                            .color(t.text_2)
                            .truncate(),
                    ),
            )
        }
    }
    card
}

/// The quiet button that moves a text update on to the next colour.
fn swatch(t: &Theme) -> El {
    t.k.interactive(
        row()
            .key("status-colour")
            .role("button")
            .label("Change colour")
            .size(32.0, 32.0)
            .radius(8.0)
            .center()
            .focusable(true)
            .child(icon(&parts::PALETTE, 16.0).color(t.text_2).a11y_hidden()),
    )
    .on_press(|s: &mut State| s.next_background())
}

/// The composer's one primary action: stone once there is something to post and someone to
/// show it to.
fn post_button(t: &Theme, ready: bool) -> El {
    let mut post = row()
        .key("status-post")
        .role("button")
        .label("Post status update")
        .h(30.0)
        .px(14.0)
        .radius(8.0)
        .center()
        .focusable(ready)
        .child(text("Post").font(t.font(13.0, 500.0)).color(if ready {
            t.primary_ink
        } else {
            t.text_3
        }));
    if ready {
        let [near, far] = t.stone_shadow();
        post = post
            .fill(t.primary)
            .border(1.0, t.primary_edge)
            .box_shadow(near)
            .box_shadow(far)
            .focus_ring(2.0, 2.0, t.text)
            .on_press(|s: &mut State| s.post_status());
    } else {
        post = post.fill(t.hover).disabled(true);
    }
    post
}

/// How large a text update's words are drawn: the fewer, the larger.
fn text_size(length: usize) -> f32 {
    match length {
        0..=40 => 28.0,
        41..=120 => 22.0,
        _ => 17.0,
    }
}

/// A text update on its own colour, the words centred.
fn written(t: &Theme, story: &Story, w: f32, h: f32) -> El {
    let (fill, ink) = match (story.background(), story.ink()) {
        (Some(fill), Some(ink)) => (fill, ink),
        _ => (t.card, t.text),
    };
    let size = text_size(story.text.chars().count());
    // Every face is the app's own sans: a bold or typewriter one a little heavier, never mono;
    // a script one leaning.
    let weight = match story.font {
        Font::Bold | Font::Typewriter => 500.0,
        _ => 400.0,
    };
    let mut style = t.font(size, weight);
    style.italic = story.font == Font::Script;
    style.line_height = (size * 1.3).round();
    row()
        .size(w, h)
        .radius(16.0)
        .fill(fill)
        .center()
        .padding(32.0)
        .child(
            text(story.text.clone())
                .font(style)
                .color(ink)
                .align(Align::Center)
                .wrap()
                .w_full()
                .a11y_hidden(),
        )
}

/// A photo or video: the stand-in that came with it, the picture or the playing video over it
/// once its file is here, and a quiet spinner while it is on its way.
fn picture(s: &State, t: &Theme, story: &Story, w: f32, h: f32) -> El {
    let (thumb, full) = s.story_pictures(&story.id);
    let cover = |e: El| {
        e.pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .radius(12.0)
    };
    let mut p = row().size(w, h).radius(12.0).fill(t.card);
    if let Some(pixels) = thumb {
        p = p.child(cover(row()).pixels_fit(pixels, SurfaceFit::Fill));
    }
    if let Some(pixels) = full {
        p = p.child(cover(row()).pixels_fit(pixels, SurfaceFit::Fill));
    }
    if let Some(player) = s.story_player() {
        p = p.child(cover(el()).video(player, SurfaceFit::Fill));
    }
    if s.story_loading() {
        p = p.child(
            cover(row()).center().child(
                row()
                    .key("status-loading")
                    .size(36.0, 36.0)
                    .radius(18.0)
                    .center()
                    .fill(Color::BLACK.alpha(0.5))
                    .child(
                        Spinner::new()
                            .size(16.0)
                            .color(Color::WHITE.alpha(0.92))
                            .build(&t.k),
                    )
                    .a11y_hidden(),
            ),
        );
    }
    p
}
