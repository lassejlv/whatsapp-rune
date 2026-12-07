//! The conversation: a quiet identity header, the messages, and a composer that holds only
//! the field, attach and send.

use std::path::PathBuf;
use std::rc::Rc;

use rune::{
    Color, El, FileDialogOptions, GrowthSpec, MessageButton, MessageDialog, PointerPress,
    PopupItem, PopupMenu, ScrollSpec, SurfaceFit, Tx, col, icon, row, text,
};
use rune_kit::TextArea;
use rune_kit::shell::Toolbar;

use super::parts::{self, avatar, kind_icon, status_mark, status_words};
use super::theme::Theme;
use crate::model::{self, Chat, Kind, Media, Message, Picker, Quote, State, Status};
use crate::settings::Density;

/// Messages from one sender this close together read as one run.
const RUN_GAP: i64 = 5 * 60;
/// The reactions offered from a message's menu.
const REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];
/// What a row is taken to be tall until it has been measured.
const ROW: f32 = 52.0;

type Pin = (Option<f32>, Option<f32>, Option<f32>, Option<f32>);
const COVER: Pin = (Some(0.0), Some(0.0), Some(0.0), Some(0.0));

fn pinned(e: El, (left, top, right, bottom): Pin) -> El {
    e.pin(left, top, right, bottom)
}

/// The toolbar's leading end: who this is, and one muted line. Nothing else lives up here.
pub fn header(s: &State, t: &Theme, buttons: f32) -> Toolbar {
    let Some(chat) = s.current() else {
        return Toolbar::new();
    };
    let name = s.chat_name(chat);
    let line = match &chat.typing {
        Some((who, _)) if chat.is_group() && chat.voice => {
            format!("{} is recording audio…", s.person(who))
        }
        Some(_) if chat.voice => "Recording audio…".to_owned(),
        Some((who, _)) if chat.is_group() => format!("{} is typing", s.person(who)),
        Some(_) => "Typing".to_owned(),
        // How many are in it, once its members are known.
        None if chat.is_group() => s.group_line(&chat.id),
        None if model::is_hidden(&chat.id) => String::new(),
        None => format!("+{}", model::user_part(&chat.id)),
    };
    let mut lines = col().gap(1.0).min_w(0.0).shrink().child(
        text(name.clone())
            .key("chat-name")
            .font(t.font(14.0, 500.0))
            .color(t.text)
            .truncate(),
    );
    // The line, with the timer before it while the chat's messages disappear.
    let line = if line == name { String::new() } else { line };
    if let Some(role) = super::ephemeral::role_line(t, chat, line) {
        lines = lines.child(role);
    }
    // Pressing who this is opens their profile at the side, and closes it again.
    let open = s.profile.is_open() && s.profile_of.is_none();
    Toolbar::new().trailing(clear_of(buttons)).leading(
        t.k.interactive(
            row()
                .key("chat-identity")
                .role("button")
                .label(format!("{name}, profile"))
                .expanded(open)
                .gap(10.0)
                .center_y()
                .min_w(0.0)
                .h(40.0)
                .pl(4.0)
                .pr(10.0)
                .radius(10.0)
                .focusable(true)
                .child(avatar(s, t, &chat.id, &name, chat.is_group(), 30.0))
                .child(lines.a11y_hidden()),
        )
        .on_press(|s: &mut State| s.toggle_profile()),
    )
}

/// Room at a toolbar's trailing end for the window buttons the title bar carries there (`buttons`
/// points from the window's edge), less the frame and the toolbar's own padding.
pub fn clear_of(buttons: f32) -> El {
    rune::el()
        .key("window-buttons")
        .w((buttons - 8.0 - 12.0).max(0.0))
        .h(1.0)
        .a11y_hidden()
}

pub fn conversation(s: &State, t: &Rc<Theme>) -> El {
    let Some(chat) = s.current() else {
        let empty = col().key("no-chat").w_full().grow(1.0).center().child(
            text("Select a chat to read it")
                .font(t.font(13.0, 400.0))
                .color(t.text_3),
        );
        let mut page = col().key("no-chat-page").w_full().h_full();
        if let Some(bar) = super::call::bar(s, t) {
            page = page.child(bar);
        }
        return page.child(empty);
    };
    let mut page = col().key("conversation").w_full().h_full().min_h(0.0);
    // A call shows above whichever chat is open.
    if let Some(bar) = super::call::bar(s, t) {
        page = page.child(bar);
    }
    let page = page.child(messages(s, chat, t));
    // A group this account left, or was removed from, takes no messages.
    if s.left_group(&chat.id) {
        return page.child(not_a_member(t));
    }
    page.child(composer(s, chat, t))
        .on_drop_files(|s: &mut State, files: &[PathBuf], _: &mut Tx| {
            s.dropping = false;
            s.stage(files);
        })
        .on_drop_hover(|s: &mut State, over: bool, _: &mut Tx| s.dropping = over)
}

/// In place of the composer, in a group this account is no longer in.
fn not_a_member(t: &Theme) -> El {
    col()
        .key("composer-area")
        .w_full()
        .px(16.0)
        .pt(4.0)
        .pb(16.0)
        .child(
            row().key("not-a-member").w_full().h(44.0).center().child(
                text("You can't send messages to this group because you're no longer a member")
                    .font(t.font(13.0, 400.0))
                    .color(t.text_3)
                    .truncate(),
            ),
        )
}

/// Every message of the chat, of which only the rows near the window are built.
fn messages(s: &State, chat: &Chat, t: &Rc<Theme>) -> El {
    let (keyed, built, theme) = (chat.id.clone(), chat.id.clone(), t.clone());
    let rows = col()
        .key("message-list")
        .w_full()
        .px(20.0)
        .pb(8.0)
        .growth(GrowthSpec::default())
        .virtual_rows(
            chat.messages.len(),
            ROW,
            move |s: &State, i| match s.chats.get(&keyed).and_then(|c| c.messages.get(i)) {
                Some(m) => format!("msg-{}", m.id).into(),
                None => format!("row-{i}").into(),
            },
            move |s: &State, i| message_row(s, &built, i, &theme),
        )
        .virtual_rows_version((chat.id.as_str(), chat.revision));
    col()
        .key("messages")
        .role("log")
        .label("Messages")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .scroll_edge_fade(12.0)
        .child(earlier(s, chat, t))
        .child(rows)
        .child(typing(s, chat, t))
}

/// While someone is typing: a bubble where their message will land, with three dots that
/// brighten in turn, and in a group the name of who it is. While they record a voice message,
/// a microphone leads the dots.
fn typing(s: &State, chat: &Chat, t: &Theme) -> El {
    let slot = col().key("typing-row").w_full().px(20.0);
    let Some((who, _)) = &chat.typing else {
        return slot;
    };
    let group = chat.is_group();
    let doing = if chat.voice {
        "is recording audio"
    } else {
        "is typing"
    };
    let words = if group {
        format!("{} {doing}", s.person(who))
    } else {
        format!("{} {doing}", s.chat_name(chat))
    };
    // One loop for the three dots, each a third of the way behind the one before, so the wave
    // runs left to right and comes round without a jump. Reduce Motion holds them still.
    const WAVE: &[(f32, f32)] = &[(0.0, 0.3), (0.2, 1.0), (0.45, 0.3), (1.0, 0.3)];
    let dot = |i: usize| {
        rune::el()
            .key(format!("dot-{i}"))
            .size(7.0, 7.0)
            .radius(3.5)
            .fill(t.text_2)
            .cycle(rune::Cycle {
                period: 1.2,
                phase: i as f32 * 0.15,
                stops: WAVE,
                still: 0.6,
                fps: rune::Cycle::DISPLAY_RATE,
            })
    };
    let mut dots = row().key("dots").h(20.0).gap(4.0).center_y();
    if chat.voice {
        dots = dots.child(
            icon(&parts::MIC, 14.0)
                .key("typing-mic")
                .color(t.text_2)
                .mr(2.0),
        );
    }
    let dots = dots.child(dot(0)).child(dot(1)).child(dot(2));
    let mut bubble = col()
        .key("typing")
        .px(12.0)
        .py(8.0)
        .gap(4.0)
        .fill(t.card)
        .corners([16.0, 16.0, 16.0, 5.0])
        .a11y_hidden();
    if group {
        bubble = bubble.child(
            text(s.person(who))
                .key("typing-name")
                .font(t.font(12.0, 500.0))
                .color(super::theme::identity_ink(parts::hue_of(s, who), t.dark))
                .truncate(),
        );
    }
    slot.role("status")
        .label(words)
        .pt(10.0)
        .pb(8.0)
        .child(row().w_full().child(bubble.child(dots)))
}

/// The way further back: the phone is asked for what came before the first message here.
fn earlier(s: &State, chat: &Chat, t: &Theme) -> El {
    let asking = s.earlier.as_deref() == Some(chat.id.as_str());
    let shown = s.online && !chat.complete && !chat.messages.is_empty();
    let mut line = row().key("earlier-row").w_full().center().h(16.0);
    if !shown {
        return line;
    }
    line = line.h(44.0);
    if asking {
        return line.child(
            text("Asking your phone")
                .key("earlier")
                .font(t.font(12.0, 400.0))
                .color(t.text_3),
        );
    }
    line.child(
        t.k.interactive(
            row()
                .key("earlier")
                .role("button")
                .label("Earlier messages")
                .h(26.0)
                .px(10.0)
                .radius(13.0)
                .center()
                .focusable(true)
                .child(
                    text("Earlier messages")
                        .font(t.font(12.0, 400.0))
                        .color(t.text_2),
                ),
        )
        .on_press(|s: &mut State| s.load_earlier()),
    )
}

/// One row of the list: a day separator when the day changes, then the message.
fn message_row(s: &State, chat: &str, i: usize, t: &Theme) -> El {
    let Some(chat) = s.chats.get(chat) else {
        return col();
    };
    let Some(m) = chat.messages.get(i) else {
        return col();
    };
    let previous = i.checked_sub(1).and_then(|p| chat.messages.get(p));
    let next = chat.messages.get(i + 1);
    let same = |a: &Message, b: &Message| {
        a.from_me == b.from_me
            && !a.is_info()
            && !b.is_info()
            && a.sender == b.sender
            && (a.ts - b.ts).abs() <= RUN_GAP
            && s.clock.same_day(a.ts, b.ts)
    };
    let new_day = previous.is_none_or(|p| !s.clock.same_day(p.ts, m.ts));
    let starts = new_day || previous.is_none_or(|p| !same(p, m));
    let ends = next.is_none_or(|n| !same(m, n));
    let mut r = col().w_full();
    if new_day {
        r = r.child(
            row()
                .key("day")
                .w_full()
                .center()
                .pt(if i == 0 { 0.0 } else { 16.0 })
                .pb(12.0)
                .child(
                    text(s.clock.day(m.ts))
                        .font(t.font(12.0, 400.0))
                        .color(t.text_3),
                ),
        );
    }
    if m.is_info() {
        return r.child(info(s, chat, m, new_day, t));
    }
    r.child(line(s, chat, m, starts, ends, new_day, t))
}

/// A line from the app itself, such as a changed security code: small, muted and centred,
/// with no bubble, time or menu.
fn info(s: &State, chat: &Chat, m: &Message, new_day: bool, t: &Theme) -> El {
    let words = s.info_words(chat, m);
    row()
        .key("info")
        .role("note")
        .label(words.clone())
        .w_full()
        .center()
        .pt(if new_day { 0.0 } else { 10.0 })
        .child(
            row()
                .key("info-pill")
                .px(10.0)
                .py(4.0)
                .radius(8.0)
                .fill(t.card)
                .max_w(540.0)
                .min_w(0.0)
                .shrink()
                // A long line wraps in a narrow pane, centred.
                .child(
                    text(words)
                        .font(t.font(12.0, 400.0).lh(17.0))
                        .color(t.text_3)
                        .wrap()
                        .align(rune::Align::Center)
                        .min_w(0.0)
                        .shrink(),
                ),
        )
}

/// The time and, on a message this account sent, its delivery mark. `light` on a picture.
fn meta(s: &State, m: &Message, t: &Theme, light: bool) -> El {
    let ink = if light {
        Color::WHITE.alpha(0.92)
    } else {
        t.text_3
    };
    let mut meta = row().gap(4.0).center_y();
    if m.edited {
        meta = meta.child(text("Edited").font(t.font(11.0, 400.0)).color(ink));
    }
    meta = meta.child(text(s.time(m.ts)).font(t.numeric(11.0, 400.0)).color(ink));
    if m.from_me && m.kind != Kind::Call {
        meta = meta.child(if light {
            status_mark(t, m.status, 13.0).color(ink)
        } else {
            status_mark(t, m.status, 13.0)
        });
    }
    meta
}

fn line(
    s: &State,
    chat: &Chat,
    m: &Message,
    starts: bool,
    ends: bool,
    new_day: bool,
    t: &Theme,
) -> El {
    let mine = m.from_me;
    let compact = s.settings.density == Density::Compact;
    let who = s.author(mine, m.sender.as_deref(), chat);
    let mut said = format!("{who}: {}, {}", s.preview_of(m), s.time(m.ts));
    if mine {
        said.push_str(&format!(", {}", status_words(m.status)));
    }
    for (emoji, count, _) in m.reaction_counts() {
        said.push_str(&format!(", {emoji} {count}"));
    }

    let mut stack = col().key("stack").gap(4.0).min_w(0.0).shrink();
    stack = if mine {
        stack.items_end()
    } else {
        stack.items_start()
    };
    stack = stack.child(bubble(s, chat, m, starts, ends, t));
    if !m.reactions.is_empty() {
        stack = stack.child(reactions(m, t));
    }
    if mine && m.status == Status::Failed {
        let id = m.id.clone();
        stack = stack.child(
            row()
                .key("failed")
                .gap(6.0)
                .center_y()
                .child(
                    text("Not sent")
                        .font(t.font(12.0, 400.0))
                        .color(t.k.c.danger.fg),
                )
                .child(
                    t.k.interactive(
                        row()
                            .key("retry")
                            .role("button")
                            .label("Try again")
                            .h(22.0)
                            .px(8.0)
                            .radius(11.0)
                            .center()
                            .focusable(true)
                            .border(1.0, t.edge)
                            .child(text("Try again").font(t.font(12.0, 400.0)).color(t.text)),
                    )
                    .on_press(move |s: &mut State| s.retry(&id)),
                ),
        );
    }

    let mut line = row()
        .key("line")
        .role("article")
        .label(said)
        .w_full()
        .pt(if new_day {
            0.0
        } else if starts {
            if compact { 6.0 } else { 10.0 }
        } else if compact {
            1.0
        } else {
            2.0
        });
    line = if mine { line.justify_end() } else { line };
    line.child(stack)
}

fn bubble(s: &State, chat: &Chat, m: &Message, starts: bool, ends: bool, t: &Theme) -> El {
    let mine = m.from_me;
    // A view-once message shows a chip, never its picture or caption.
    let media = m
        .media
        .as_ref()
        .filter(|x| !x.path.is_empty() || x.file.is_some())
        .filter(|_| !m.is_view_once());
    let pictured = media.filter(|_| m.kind.pictured());
    let sticker = pictured.is_some() && m.kind == Kind::Sticker;
    let (size, line_height) = s.settings.text_size.body();
    let pad = if pictured.is_some() {
        (4.0, 4.0)
    } else if s.settings.density == Density::Compact {
        (10.0, 6.0)
    } else {
        (12.0, 8.0)
    };

    // A bubble narrows with a narrow pane rather than spilling out of it.
    let mut b = col().key("bubble").w_fit().max_w(540.0).gap(4.0);
    if !sticker {
        b = b
            .px(pad.0)
            .py(pad.1)
            .fill(if mine { t.raised } else { t.card });
    }
    // A run of messages shares one rounded shape; the last one keeps a tighter corner by its side.
    let (big, small) = (16.0, 5.0);
    b = b.corners(match (mine, ends) {
        (true, true) => [big, big, small, big],
        (false, true) => [big, big, big, small],
        _ => [big, big, big, big],
    });
    // Inside a picture bubble, words sit a little in from the picture's edge.
    let inset = |e: El| if pictured.is_some() { e.px(8.0) } else { e };

    if !mine
        && chat.is_group()
        && starts
        && let Some(sender) = &m.sender
    {
        // Pressing who wrote it opens their profile.
        let who = sender.clone();
        b = b.child(inset(
            text(s.person(sender))
                .key("sender")
                .role("button")
                .label(format!("{}, profile", s.person(sender)))
                .font(t.font(12.0, 500.0))
                .color(super::theme::identity_ink(parts::hue_of(s, sender), t.dark))
                .truncate()
                .cursor(rune::Cursor::Pointer)
                .on_press(move |s: &mut State| s.open_profile(&who)),
        ));
    }
    if m.forwarded && m.kind != Kind::Deleted {
        b = b.child(inset(
            text("Forwarded")
                .key("forwarded")
                .font(t.font(12.0, 400.0))
                .color(t.text_3),
        ));
    }
    if let Some(quote) = &m.quote {
        b = b.child(quoted(s, chat, quote, t));
    }
    if let Some(card) = super::links::card(s, &chat.id, m, t) {
        b = b.child(card);
    }

    let ink = if m.kind == Kind::Deleted {
        t.text_3
    } else {
        t.text
    };
    // A poll draws its question itself.
    let mut poll = super::poll::bubble(s, m, t, meta(s, m, t, false));
    let caption = !m.text.is_empty() && poll.is_none() && !m.is_view_once();
    match (m.kind, media) {
        _ if m.is_view_once() => {
            b = b.child(super::ephemeral::chip(s, m, t, meta(s, m, t, false)));
        }
        (Kind::Poll, _) if poll.is_some() => b = b.children(poll.take()),
        (Kind::Photo | Kind::Video | Kind::Sticker, Some(media)) => {
            let over = (!caption && !sticker).then(|| meta(s, m, t, true));
            b = b.child(picture(s, chat, m, media, t, over));
            if sticker {
                b = b.child(row().w_full().justify_end().child(meta(s, m, t, false)));
            }
        }
        (Kind::Voice | Kind::Audio, Some(media)) => {
            b = b.child(sound(s, chat, m, media, t));
        }
        (Kind::Document, Some(media)) => {
            b = b.child(document(s, m, media, t));
            if !caption {
                b = b.child(row().w_full().justify_end().child(meta(s, m, t, false)));
            }
        }
        _ => {
            if let Some(glyph) = kind_icon(m.kind) {
                let label = row()
                    .key("kind")
                    .gap(6.0)
                    .center_y()
                    .child(icon(glyph, 15.0).color(t.text_2))
                    .child(text(m.kind.label()).font(t.font(size, 400.0)).color(
                        if m.kind == Kind::Deleted {
                            t.text_3
                        } else {
                            t.text_2
                        },
                    ));
                b = if caption {
                    b.child(label)
                } else {
                    b.child(
                        row()
                            .gap(12.0)
                            .items_end()
                            .child(label)
                            .child(meta(s, m, t, false)),
                    )
                };
            }
        }
    }
    if caption {
        let look = super::format::Look {
            size,
            line_height,
            ink,
        };
        // Mentions as names, and the formatting around them.
        let (shown, marks) = super::mentions::words(s, m);
        b = b.child(inset(
            super::format::words(t, &shown, &marks, look, meta(s, m, t, false)).key("text"),
        ));
        if pictured.is_some() {
            b = b.pb(6.0);
        }
    }

    if m.kind == Kind::Deleted {
        return b;
    }
    let id = m.id.clone();
    b.on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| menu(s, &id, at, tx))
}

/// The message a reply answers: who wrote it and one line of it. Pressing it goes there.
fn quoted(s: &State, chat: &Chat, quote: &Quote, t: &Theme) -> El {
    let author = s.author(quote.from_me, quote.sender.as_deref(), chat);
    let to = format!("msg-{}", quote.id);
    row()
        .key("quote")
        .role("button")
        .label(format!(
            "In reply to {author}: {}",
            s.quote_words(chat, quote)
        ))
        .min_w(120.0)
        .max_w(420.0)
        .gap(8.0)
        .pl(6.0)
        .pr(10.0)
        .py(5.0)
        .radius(8.0)
        .fill(t.text.alpha(0.06))
        .child(row().w(2.0).self_stretch().radius(1.0).fill(t.text_3))
        .child(
            col()
                .gap(1.0)
                .min_w(0.0)
                .shrink()
                .a11y_hidden()
                // One clamped line each rather than truncated: a clamped line can narrow to a
                // word, so a narrow pane narrows the quote instead of the quote widening the
                // bubble past the pane.
                .child(
                    text(author)
                        .font(t.font(12.0, 500.0))
                        .color(t.text_2)
                        .max_lines(1),
                )
                .child(
                    text(s.quote_words(chat, quote))
                        .font(t.font(13.0, 400.0))
                        .color(t.text_2)
                        .max_lines(1),
                ),
        )
        .on_press_tx(move |_: &mut State, tx: &mut Tx| tx.scroll_into_view(to.clone()))
}

/// How large a picture is drawn, from its pixels.
fn picture_size(media: &Media, sticker: bool) -> (f32, f32) {
    let (max_w, max_h) = if sticker {
        (140.0, 140.0)
    } else {
        (320.0, 360.0)
    };
    if media.w == 0 || media.h == 0 {
        return if sticker {
            (140.0, 140.0)
        } else {
            (260.0, 195.0)
        };
    }
    let (w, h) = (media.w as f32, media.h as f32);
    let scale = (max_w / w).min(max_h / h).min(1.0);
    if sticker {
        let fill = (max_w / w).min(max_h / h);
        return ((w * fill).round(), (h * fill).round());
    }
    (
        (w * scale).round().max(140.0),
        (h * scale).round().max(90.0),
    )
}

/// A photo, video or sticker: the stand-in that came with the message, and over it the
/// picture itself once it is here. `over` is the time, drawn on the picture.
fn picture(s: &State, chat: &Chat, m: &Message, media: &Media, t: &Theme, over: Option<El>) -> El {
    let sticker = m.kind == Kind::Sticker;
    let (w, h) = picture_size(media, sticker);
    let (thumb, full) = s.pictures.media_of(&m.id);
    let fit = if sticker {
        SurfaceFit::Fit
    } else {
        SurfaceFit::Fill
    };
    let layer = |pixels| pinned(row(), COVER).radius(12.0).pixels_fit(pixels, fit);
    let mut p = row().key("picture").size(w, h).radius(12.0);
    if !sticker {
        p = p.fill(t.text.alpha(0.06));
    }
    if let Some(pixels) = thumb {
        p = p.child(layer(pixels));
    }
    if let Some(pixels) = full {
        p = p.child(layer(pixels));
    }
    // A GIF plays where it is, silent and looping, once its file is here.
    let gif = m.is_gif();
    let player = s.gif_player(&m.id).filter(|_| gif);
    if let Some(player) = player {
        p = p.child(
            pinned(rune::el(), COVER)
                .radius(12.0)
                .video(player, SurfaceFit::Fill),
        );
    }

    let here = media.file.is_some();
    let gone = !here && s.gone.contains(&m.id);
    let shade = Color::BLACK.alpha(0.5);
    let paused = player.is_some_and(|p| !p.is_playing());
    let glyph = match m.kind {
        _ if gone => Some(&parts::DOWNLOAD),
        Kind::Video if gif && (player.is_none() || !paused) => None,
        Kind::Video => Some(&parts::PLAY),
        _ => None,
    };
    if let Some(glyph) = glyph {
        p = p.child(
            pinned(row(), COVER).center().child(
                row()
                    .size(44.0, 44.0)
                    .radius(22.0)
                    .center()
                    .fill(shade)
                    .child(icon(glyph, 20.0).color(Color::WHITE)),
            ),
        );
    }
    let tag = |e: El| {
        row()
            .h(20.0)
            .px(7.0)
            .radius(10.0)
            .center()
            .fill(shade)
            .child(e)
    };
    if gif {
        p = p.child(pinned(
            tag(text("GIF")
                .font(t.font(11.0, 500.0))
                .color(Color::WHITE.alpha(0.92))),
            (Some(6.0), None, None, Some(6.0)),
        ));
    } else if m.kind == Kind::Video && media.secs > 0 {
        p = p.child(pinned(
            tag(text(model::length_words(media.secs as f64))
                .font(t.numeric(11.0, 400.0))
                .color(Color::WHITE.alpha(0.92))),
            (Some(6.0), None, None, Some(6.0)),
        ));
    }
    if let Some(over) = over {
        p = p.child(pinned(tag(over), (None, None, Some(6.0), Some(6.0))));
    }

    let label = match (m.kind, gone, s.fetching.contains(&m.id)) {
        (_, true, _) => format!("{}, not available. Try again", m.kind.label()),
        (_, _, true) => format!("{}, fetching", m.kind.label()),
        (Kind::Video, ..) if gif && player.is_some() && !paused => "Pause GIF".to_owned(),
        (Kind::Video, ..) if gif => "Play GIF".to_owned(),
        (Kind::Video, ..) => "Play video".to_owned(),
        _ => format!("Open {}", m.kind.label().to_lowercase()),
    };
    let (open, shown, at) = (m.id.clone(), m.id.clone(), chat.id.clone());
    p.role("button")
        .label(label)
        .focusable(true)
        .on_press_tx(move |s: &mut State, tx: &mut Tx| s.open_media(&open, tx))
        .on_mount(move |s: &mut State, _: &mut Tx| s.shown(&at, &shown))
}

/// A voice message or a sound: play, a line that fills as it plays, and its length.
fn sound(s: &State, chat: &Chat, m: &Message, media: &Media, t: &Theme) -> El {
    let playing = s.playing.as_ref().filter(|(id, _)| *id == m.id);
    let length = media.secs as f64;
    let (at, total, live) = match playing {
        Some((_, player)) => (
            player.time(),
            player.duration().filter(|d| *d > 0.0).unwrap_or(length),
            player.is_playing(),
        ),
        None => (0.0, length, false),
    };
    let here = media.file.is_some();
    let words = if !here && s.gone.contains(&m.id) {
        "Not available".to_owned()
    } else if s.fetching.contains(&m.id) && s.opening.as_deref() == Some(m.id.as_str()) {
        "Fetching".to_owned()
    } else if playing.is_some() {
        model::length_words(at)
    } else {
        model::length_words(total)
    };
    let done = if total > 0.0 {
        (at / total).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    const BAR: f32 = 168.0;
    let (press, shown, chat_id) = (m.id.clone(), m.id.clone(), chat.id.clone());
    let button =
        t.k.interactive(
            row()
                .key("play")
                .role("button")
                .label(if live {
                    "Pause"
                } else if m.kind == Kind::Voice {
                    "Play voice message"
                } else {
                    "Play"
                })
                .size(34.0, 34.0)
                .radius(17.0)
                .center()
                .focusable(true)
                .fill(t.text.alpha(0.08))
                .child(icon(if live { &parts::PAUSE } else { &parts::PLAY }, 15.0).color(t.text)),
        )
        .on_press_tx(move |s: &mut State, tx: &mut Tx| s.open_media(&press, tx));
    row()
        .key("sound")
        .gap(10.0)
        .center_y()
        .child(button)
        .child(
            col()
                .gap(7.0)
                .pt(6.0)
                .child(
                    row()
                        .key("progress")
                        .w(BAR)
                        .h(3.0)
                        .radius(1.5)
                        .fill(t.text.alpha(0.14))
                        .child(row().w(BAR * done).h(3.0).radius(1.5).fill(t.text)),
                )
                .child(
                    row()
                        .w(BAR)
                        .center_y()
                        .child(
                            text(words)
                                .key("length")
                                .font(t.numeric(11.0, 400.0))
                                .color(t.text_3)
                                .grow(1.0),
                        )
                        .child(meta(s, m, t, false)),
                ),
        )
        .on_mount(move |s: &mut State, _: &mut Tx| s.shown(&chat_id, &shown))
}

/// A document: its name, what it is and how large. Pressing it fetches and opens it.
fn document(s: &State, m: &Message, media: &Media, t: &Theme) -> El {
    let name = media
        .name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "Document".to_owned());
    let kind = std::path::Path::new(&name)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| e.len() <= 5)
        .map(str::to_uppercase);
    let here = media.file.is_some();
    let detail = if !here && s.gone.contains(&m.id) {
        "Not available".to_owned()
    } else if s.fetching.contains(&m.id) {
        "Fetching".to_owned()
    } else {
        match (kind, media.size) {
            (Some(kind), 0) => kind,
            (Some(kind), size) => format!("{kind} · {}", model::size_words(size)),
            (None, 0) => String::new(),
            (None, size) => model::size_words(size),
        }
    };
    let id = m.id.clone();
    t.k.interactive(
        row()
            .key("document")
            .role("button")
            .label(format!("Open {name}"))
            .min_w(200.0)
            .max_w(320.0)
            .gap(10.0)
            .pl(4.0)
            .py(4.0)
            .pr(10.0)
            .radius(10.0)
            .center_y()
            .focusable(true)
            .child(
                row()
                    .size(38.0, 38.0)
                    .radius(9.0)
                    .center()
                    .fill(t.text.alpha(0.08))
                    .child(icon(&parts::FILE, 18.0).color(t.text_2)),
            )
            .child(
                col()
                    .gap(2.0)
                    .min_w(0.0)
                    .shrink()
                    .a11y_hidden()
                    .child(
                        text(name)
                            .key("name")
                            .font(t.font(14.0, 500.0))
                            .color(t.text)
                            .truncate(),
                    )
                    .child(
                        text(detail)
                            .key("detail")
                            .font(t.numeric(12.0, 400.0))
                            .color(t.text_3)
                            .truncate(),
                    ),
            ),
    )
    .on_press_tx(move |s: &mut State, tx: &mut Tx| s.open_media(&id, tx))
}

/// The reactions under a message: each emoji once, with how many gave it.
fn reactions(m: &Message, t: &Theme) -> El {
    let mut chips = row().key("reactions").gap(4.0).px(4.0);
    for (emoji, count, mine) in m.reaction_counts() {
        let (id, pick) = (m.id.clone(), emoji.to_owned());
        let mut chip = row()
            .key(format!("reaction-{emoji}"))
            .role("button")
            .label(format!(
                "{emoji}, {count}{}",
                if mine { ", yours" } else { "" }
            ))
            .h(24.0)
            .px(7.0)
            .gap(4.0)
            .radius(12.0)
            .center()
            .focusable(true)
            .fill(if mine { t.selected } else { t.card })
            .border(1.0, if mine { t.text_3 } else { t.edge })
            .child(text(emoji.to_owned()).font(t.font(13.0, 400.0)));
        if count > 1 {
            chip = chip.child(
                text(count.to_string())
                    .font(t.numeric(11.0, 500.0))
                    .color(t.text_2),
            );
        }
        chips = chips.child(chip.on_press(move |s: &mut State| s.react(&id, &pick)));
    }
    chips
}

/// The menu a secondary press on a message opens: what can be done with that message.
/// How many recent chats the "Forward to" menu offers.
const FORWARD_TARGETS: usize = 12;

fn menu(s: &mut State, id: &str, at: PointerPress, tx: &mut Tx) {
    let Some(m) = s
        .current()
        .and_then(|c| c.message(id))
        .filter(|m| !m.is_info())
    else {
        return;
    };
    let known = !matches!(m.status, Status::Pending | Status::Failed);
    let (editable, unsendable) = (s.can_edit(m), s.can_unsend(m));
    // A view-once message opens only in its viewer, and its caption stays there.
    let once = m.is_view_once();
    let file = m
        .media
        .as_ref()
        .and_then(|x| s.file_of(x))
        .filter(|_| !once);
    let fetchable = !once
        && m.media
            .as_ref()
            .is_some_and(|x| x.file.is_none() && !x.path.is_empty());
    let mut items = PopupMenu::new();
    if known {
        let mine = m.my_reaction();
        let mut react = PopupMenu::new();
        for emoji in REACTIONS {
            react = react
                .item(PopupItem::new(format!("react:{emoji}"), emoji).checked(mine == Some(emoji)));
        }
        items = items
            .item(PopupItem::new("reply", "Reply"))
            .submenu("React", react);
    }
    if editable {
        items = items.item(PopupItem::new("edit", "Edit"));
    }
    if s.can_forward(m) {
        let targets = s.forward_targets(FORWARD_TARGETS);
        if !targets.is_empty() {
            let mut to = PopupMenu::new();
            for (chat, name) in targets {
                to = to.item(PopupItem::new(format!("forward:{chat}"), name));
            }
            items = items.submenu("Forward to", to);
        }
    }
    if !m.text.is_empty() && !once {
        items = items.item(PopupItem::new("copy", "Copy"));
    }
    // A sticker or GIF WhatsApp has a file for can be kept with the favourites.
    let keepable = (m.kind == Kind::Sticker || m.is_gif())
        .then_some(m.media.as_ref())
        .flatten()
        .filter(|x| !x.path.is_empty() && !x.key.is_empty())
        .map(|x| (m.kind, x.clone()));
    if let Some((_, media)) = &keepable {
        items = items.item(if s.is_favorite(media) {
            PopupItem::new("unfavorite", "Remove from favourites")
        } else {
            PopupItem::new("favorite", "Add to favourites")
        });
    }
    if file.is_some() {
        let reveal = if cfg!(target_os = "macos") {
            "Show in Finder"
        } else {
            "Show in folder"
        };
        items = items
            .separator()
            .item(PopupItem::new("open", "Open"))
            .item(PopupItem::new("reveal", reveal));
    } else if fetchable {
        items = items.separator().item(PopupItem::new("open", "Fetch"));
    }
    if m.from_me && m.status == Status::Failed {
        items = items.separator().item(PopupItem::new("retry", "Try again"));
    }
    if unsendable {
        items = items
            .separator()
            .item(PopupItem::new("unsend", "Delete for everyone"));
    }
    if items.entries().is_empty() {
        return;
    }
    let (id, words) = (id.to_owned(), s.named(m).0);
    tx.popup_menu(
        items,
        at,
        move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
            Some("reply") => s.reply_to(&id),
            Some("edit") => s.start_edit(&id),
            Some("unsend") => {
                let asked = MessageDialog::warning("Delete this message for everyone?")
                    .detail("It is removed from this chat on every phone and computer.")
                    .button(MessageButton::destructive("Delete"))
                    .button(MessageButton::cancel("Cancel"))
                    .show();
                if asked == Some(0) {
                    s.unsend(&id);
                }
            }
            Some("copy") => tx.copy(words),
            Some("open") => s.open_media(&id, tx),
            Some("reveal") => {
                if let Some(path) = file {
                    let _ = tx.reveal_path(path);
                }
            }
            Some("retry") => s.retry(&id),
            Some(choice @ ("favorite" | "unfavorite")) => {
                if let Some((kind, media)) = &keepable {
                    s.set_favorite(*kind, media, choice == "favorite");
                }
            }
            Some(pick) => {
                if let Some(emoji) = pick.strip_prefix("react:") {
                    s.react(&id, emoji);
                } else if let Some(to) = pick.strip_prefix("forward:") {
                    s.forward(&id, to);
                }
            }
            None => {}
        },
    );
}

/// A small round control inside the composer: attach, or the close on a strip.
pub(super) fn quiet_button(
    t: &Theme,
    key: &str,
    label: &str,
    glyph: &'static rune::Icon,
    size: f32,
) -> El {
    t.k.interactive(
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .size(size, size)
            .radius(size / 2.0)
            .center()
            .focusable(true)
            .child(icon(glyph, (size * 0.55).round()).color(t.text_2)),
    )
}

/// What the draft answers, above the field.
fn replying(s: &State, chat: &Chat, m: &Message, t: &Theme) -> El {
    let author = s.author(m.from_me, m.sender.as_deref(), chat);
    strip(
        t,
        "replying",
        format!("Replying to {author}"),
        s.preview_of(m),
    )
    .child(
        quiet_button(t, "reply-cancel", "Cancel reply", &parts::X, 26.0)
            .on_press(|s: &mut State| s.replying = None),
    )
}

/// The message the draft changes, above the field.
fn editing(m: &Message, t: &Theme) -> El {
    strip(t, "editing", "Editing message".to_owned(), m.preview()).child(
        quiet_button(t, "edit-cancel", "Cancel editing", &parts::X, 26.0)
            .on_press(|s: &mut State| s.cancel_edit()),
    )
}

/// A quiet strip above the field: a rule, a title and one line of the message it is about.
fn strip(t: &Theme, key: &str, title: String, body: String) -> El {
    row()
        .key(key)
        .w_full()
        .gap(8.0)
        .pl(8.0)
        .pr(2.0)
        .py(4.0)
        .center_y()
        .child(row().w(2.0).h(30.0).radius(1.0).fill(t.text_3))
        .child(
            col()
                .gap(1.0)
                .grow(1.0)
                .min_w(0.0)
                .shrink()
                .child(
                    text(title)
                        .font(t.font(12.0, 500.0))
                        .color(t.text_2)
                        .truncate(),
                )
                .child(
                    text(body)
                        .font(t.font(13.0, 400.0))
                        .color(t.text_3)
                        .truncate(),
                ),
        )
}

/// A chip's key: a hash of the whole path, so paths that differ only in punctuation or
/// non-ASCII letters don't share one.
fn path_key(path: &std::path::Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    h.finish()
}

/// The files that go with the next message, above the field.
fn staged(s: &State, t: &Theme) -> El {
    let mut strip = row()
        .key("staged")
        .w_full()
        .gap(6.0)
        .px(4.0)
        .pt(4.0)
        .flex_wrap();
    for file in &s.staged {
        let path = file.path.clone();
        let glyph = kind_icon(file.kind).unwrap_or(&parts::FILE);
        strip = strip.child(
            row()
                .key(format!("file-{:016x}", path_key(&file.path)))
                .h(30.0)
                .pl(9.0)
                .pr(2.0)
                .gap(6.0)
                .radius(8.0)
                .center_y()
                // Room for the view-once switch on a photo or video.
                .max_w(if file.can_go_once() { 340.0 } else { 260.0 })
                .fill(t.text.alpha(0.06))
                .child(icon(glyph, 14.0).color(t.text_2))
                .child(
                    text(file.name.clone())
                        .font(t.font(13.0, 400.0))
                        .color(t.text)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    text(model::size_words(file.size))
                        .font(t.numeric(12.0, 400.0))
                        .color(t.text_3),
                )
                .children(super::ephemeral::once_toggle(t, file))
                .child(
                    quiet_button(
                        t,
                        "remove",
                        &format!("Remove {}", file.name),
                        &parts::X,
                        24.0,
                    )
                    .on_press(move |s: &mut State| s.unstage(&path)),
                ),
        );
    }
    strip
}

/// The composer holds the message field, attach and send. Return sends and Shift-Return breaks
/// the line, or (as Settings chooses) Return breaks the line and ⌘Return sends.
fn composer(s: &State, chat: &Chat, t: &Theme) -> El {
    let k = &t.k;
    let editing_now = s.editing.is_some();
    let ready = !s.draft.text.trim().is_empty() || (!editing_now && !s.staged.is_empty());
    let field = super::mentions::field(TextArea::new(&s.draft), t)
        .plain()
        .placeholder("Message")
        .label(format!("Message {}", s.chat_name(chat)))
        .auto_grow(1, 8)
        .width(None)
        .return_inserts_newline(!s.settings.enter_sends)
        .on_edit(|s: &mut State| &mut s.draft)
        .on_change(|s: &mut State, _: &mut Tx| {
            s.typed();
            s.mention_typed();
        })
        .on_input_paste(|s: &mut State, content, _: &mut Tx| s.paste(content))
        .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
            // Escape lets go of the edit or the reply before it leaves the field.
            if ev.key != rune::Key::Escape {
                return false;
            }
            if s.editing.is_some() {
                s.cancel_edit();
                true
            } else {
                s.replying.take().is_some()
            }
        })
        .on_submit(|s: &mut State, tx: &mut Tx| {
            s.send_draft();
            tx.scroll_to_bottom("messages");
        })
        .build(k)
        .key("draft");

    // Stickers and GIFs: a quiet button beside attach, and the picker above the card.
    let picking = s.picker.is_some();
    let mut stickers =
        quiet_button(t, "stickers", "Stickers and GIFs", &parts::STICKER, 30.0).expanded(picking);
    if picking {
        stickers = stickers.fill(t.selected);
    }
    let stickers = stickers.on_press(|s: &mut State| {
        s.picker = match s.picker {
            Some(_) => None,
            None => Some(Picker::Stickers),
        };
    });

    // Attach offers files, or a poll.
    let attach = quiet_button(
        t,
        "attach",
        "Attach files or a poll",
        &parts::PAPERCLIP,
        30.0,
    )
    .on_press_tx(|_: &mut State, tx: &mut Tx| {
        let menu = PopupMenu::new()
            .item(PopupItem::new("files", "Photos and files"))
            .item(PopupItem::new("poll", "Poll"));
        tx.popup_menu(
            menu,
            "attach",
            |s: &mut State, picked, tx: &mut Tx| match picked {
                Some("files") => pick_files(tx),
                Some("poll") => s.open_poll_form(),
                _ => {}
            },
        );
    });

    // The send button is the screen's one primary action: stone when there is something to send.
    let mut send = row()
        .key("send")
        .role("button")
        .label(if editing_now { "Save" } else { "Send" })
        .size(30.0, 30.0)
        .radius(15.0)
        .center()
        .focusable(ready)
        .child(
            icon(
                if editing_now {
                    &parts::CHECK
                } else {
                    &parts::ARROW_UP
                },
                16.0,
            )
            .color(if ready { t.primary_ink } else { t.text_3 }),
        );
    if ready {
        let [near, far] = t.stone_shadow();
        send = send
            .fill(t.primary)
            .border(1.0, t.primary_edge)
            .box_shadow(near)
            .box_shadow(far)
            .focus_ring(2.0, 2.0, t.text)
            .on_press_tx(|s: &mut State, tx: &mut Tx| {
                s.send_draft();
                s.draft.focused = true;
                tx.scroll_to_bottom("messages");
            });
    } else {
        send = send.fill(t.hover).disabled(true);
    }
    // While the field is empty, its place records a voice message instead.
    if s.draft.text.is_empty() && s.staged.is_empty() && !editing_now {
        send = super::record::mic(s, t);
    }

    let mut card = col()
        .key("composer")
        .w_full()
        .pl(6.0)
        .pr(7.0)
        .py(6.0)
        .radius(18.0)
        .fill(t.card)
        .border(1.0, if s.dropping { t.text_3 } else { t.edge })
        .box_shadow(t.card_shadow());
    if let Some(m) = s.editing.as_ref().and_then(|e| chat.message(&e.id)) {
        card = card.child(editing(m, t));
    } else if let Some(m) = s.replying.as_ref().and_then(|id| chat.message(id)) {
        card = card.child(replying(s, chat, m, t));
    }
    if let Some(preview) = super::links::composing(s, t) {
        card = card.child(
            preview.child(
                quiet_button(
                    t,
                    "link-preview-remove",
                    "Remove link preview",
                    &parts::X,
                    26.0,
                )
                .on_press(|s: &mut State| s.dismiss_link_preview()),
            ),
        );
    }
    if !s.staged.is_empty() && !editing_now {
        card = card.child(staged(s, t).pb(4.0));
    }
    // An edit changes only the text, so there is nothing to attach.
    let mut field_row = row().key("composer-row").w_full().items_end().gap(4.0);
    if !editing_now {
        field_row = field_row.child(
            row()
                .key("composer-tools")
                .pb(1.0)
                .child(attach)
                .child(stickers),
        );
    }
    // While a voice message records, its row stands in for the field.
    card = card.child(match s.recording_here() {
        Some(recording) => super::record::recording(recording, t),
        None => field_row
            .child(col().grow(1.0).min_w(0.0).child(field))
            .child(col().pb(1.0).pl(2.0).child(send)),
    });
    let mut area = col()
        .key("composer-area")
        .w_full()
        .px(16.0)
        .pt(4.0)
        .pb(16.0);
    if let Some(tab) = s.picker.filter(|_| !editing_now) {
        area = area.child(super::picker::picker(s, t, tab));
    }
    if !editing_now {
        area = area.children(super::poll::form(s, t));
    }
    area.child(card)
}

/// Asks for files to send with the next message.
fn pick_files(tx: &mut Tx) {
    let options = FileDialogOptions {
        title: "Send files".into(),
        ..Default::default()
    };
    tx.open_files(options, |s: &mut State, picked, _: &mut Tx| {
        if let Ok(Some(files)) = picked {
            s.stage(&files);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::path_key;
    use std::path::Path;

    #[test]
    fn staged_chips_are_keyed_by_the_whole_path() {
        // These all mapped to "a_b.txt" when non-alphanumerics became "_".
        let keys =
            ["a b.txt", "a-b.txt", "a_b.txt", "a/b.txt", "aæb.txt"].map(|p| path_key(Path::new(p)));
        for (i, a) in keys.iter().enumerate() {
            assert!(keys[i + 1..].iter().all(|b| a != b));
        }
        assert_eq!(path_key(Path::new("a b.txt")), keys[0]);
    }
}
