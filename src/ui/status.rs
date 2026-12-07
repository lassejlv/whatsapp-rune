//! The Status page over the whole window: one reading column of the people who posted in the
//! last day, and the viewer that shows one person's updates large, one at a time.

use rune::{Align, Color, Cx, El, SurfaceFit, col, el, icon, row, text};
use rune_kit::Spinner;
use rune_kit::shell::{Page, TOOLBAR_HEIGHT};

use super::parts::{self, avatar};
use super::theme::Theme;
use crate::model::{Kind, State};
use crate::status::{Font, Poster, Story, ago};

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

pub fn page(s: &State, t: &Theme, cx: &mut Cx<State>) -> El {
    let inset = cx.titlebar_inset();
    let buttons = cx.chrome_insets().trailing;
    let page = match s.current_story() {
        Some((who, story)) => viewer(s, t, cx.window_size(), who, story),
        None => Page::new(list(s, t)).title("Status").leading(back(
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

/// Everyone with an update from the last day: those with something not viewed yet first, then
/// the rest under a quiet label, each part latest first.
fn list(s: &State, t: &Theme) -> El {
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
        .pb(40.0);
    if posters.is_empty() {
        column = column.child(
            text("No status updates from the last day")
                .key("status-empty")
                .font(t.font(13.0, 400.0))
                .color(t.text_3)
                .px(12.0)
                .py(8.0),
        );
    }
    for poster in &unseen {
        column = column.child(poster_row(s, t, poster, now));
    }
    if !seen.is_empty() {
        column = column.child(
            text("Viewed")
                .key("status-viewed")
                .font(t.font(13.0, 500.0))
                .color(t.text_2)
                .px(12.0)
                .pt(if unseen.is_empty() { 0.0 } else { 20.0 })
                .pb(6.0)
                .a11y_hidden(),
        );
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

/// One person's update, large and centred under a thin line per update; pressing it, or the
/// right arrow, goes on.
fn viewer(s: &State, t: &Theme, window: (f32, f32), who: &str, story: &Story) -> Page {
    let name = s.person(who);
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
    let room_w = (window.0 - 16.0 - 48.0).clamp(160.0, STAGE);
    let room_h =
        (window.1 - ABOVE - BELOW - PROGRESS - if caption { CAPTION } else { 0.0 }).max(160.0);
    let (w, h) = if room_w / room_h > ratio {
        (room_h * ratio, room_h)
    } else {
        (room_w, room_w / ratio)
    };
    let (w, h) = (w.floor(), h.floor());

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

    let identity = row()
        .key("status-who")
        .gap(10.0)
        .center_y()
        .min_w(0.0)
        .pl(4.0)
        .child(avatar(s, t, who, &name, false, 30.0))
        .child(
            col()
                .gap(1.0)
                .min_w(0.0)
                .child(
                    text(name.clone())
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
        .label(format!("{name}, {when}"));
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

/// A text update on its own colour, the words centred.
fn written(t: &Theme, story: &Story, w: f32, h: f32) -> El {
    let (fill, ink) = match (story.background(), story.ink()) {
        (Some(fill), Some(ink)) => (fill, ink),
        _ => (t.card, t.text),
    };
    let length = story.text.chars().count();
    let size = match length {
        0..=40 => 28.0,
        41..=120 => 22.0,
        _ => 17.0,
    };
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
