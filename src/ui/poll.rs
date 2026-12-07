//! A poll in a chat: the question, how many may be picked, and each option with its count and
//! a thin bar of its share; and the small form above the composer that makes a new one. Only
//! the neutral ramp: what this account picked shows as a filled check.

use rune::{El, Tx, col, icon, row, text};
use rune_kit::{Switch, TextInput};

use super::parts;
use super::theme::Theme;
use crate::model::{Detail, Message, State, Status};
use crate::polls::{self, Field, MOST, Tally};

/// How wide a poll is drawn, unless the pane is narrower.
const WIDTH: f32 = 300.0;
/// The round check before each option.
const CHECK: f32 = 18.0;
/// Between the check and the option's words; the bar starts under the words.
const GAP: f32 = 10.0;

/// A poll's bubble content, when the message holds its options. `meta` is its time and
/// delivery mark.
pub fn bubble(s: &State, m: &Message, t: &Theme, meta: El) -> Option<El> {
    let Some(Detail::Poll {
        options,
        choose,
        votes,
        key,
    }) = m.detail.as_deref()
    else {
        return None;
    };
    if options.is_empty() {
        return None;
    }
    let tally = polls::tally(options.len(), votes);
    let sending = matches!(m.status, Status::Pending | Status::Failed);
    let open = key.is_some() && !sending;
    let several = *choose > 1;
    let (size, line_height) = s.settings.text_size.body();
    // A check is drawn in the bubble's own fill, cut out of the ink.
    let paper = if m.from_me { t.raised } else { t.card };

    let hint = match (several, key.is_some() || sending) {
        (_, false) => "Vote on your phone",
        (true, _) => "Select one or more",
        (false, _) => "Select one",
    };
    let mut list = col()
        .key("options")
        .role(if several { "group" } else { "radiogroup" })
        .label(m.text.clone())
        .w_full()
        .gap(2.0)
        .pt(8.0);
    for (i, name) in options.iter().enumerate() {
        let look = Look {
            several,
            open,
            size,
            paper,
        };
        list = list.child(option(t, &m.id, i, name, &tally, look));
    }
    Some(
        col()
            .key("poll")
            .w(WIDTH)
            .min_w(0.0)
            .shrink()
            .gap(2.0)
            .child(
                text(m.text.clone())
                    .key("question")
                    .font(t.font(size, 500.0).lh(line_height))
                    .color(t.text)
                    .wrap()
                    .selectable(true)
                    .selection_color(t.k.selection()),
            )
            .child(
                text(hint)
                    .key("hint")
                    .font(t.font(12.0, 400.0))
                    .color(t.text_3),
            )
            .child(list)
            .child(row().w_full().justify_end().pt(2.0).child(meta)),
    )
}

/// How the options of one poll are drawn.
#[derive(Clone, Copy)]
struct Look {
    several: bool,
    /// It can be voted in from here.
    open: bool,
    size: f32,
    paper: rune::Color,
}

/// One option: a round check, its words and count, and under them a thin bar of the share of
/// the people who answered that picked it. Pressing it votes.
fn option(t: &Theme, id: &str, i: usize, name: &str, tally: &Tally, look: Look) -> El {
    let count = tally.counts.get(i).copied().unwrap_or(0);
    let mine = tally.mine.get(i).copied().unwrap_or(false);
    let share = tally.share(i);
    let check = if mine {
        row()
            .size(CHECK, CHECK)
            .radius(CHECK / 2.0)
            .center()
            .fill(t.text)
            .child(icon(&parts::CHECK, 12.0).color(look.paper))
    } else {
        row()
            .size(CHECK, CHECK)
            .radius(CHECK / 2.0)
            .border(1.5, t.text_3)
    };
    let top = row()
        .w_full()
        .gap(GAP)
        .items_start()
        .child(col().pt(1.0).child(check.a11y_hidden()))
        .child(
            text(name.to_owned())
                .font(t.font(look.size.min(15.0), 400.0))
                .color(t.text)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            text(count.to_string())
                .key("count")
                .font(t.numeric(12.0, 400.0))
                .color(t.text_2)
                .pt(2.0),
        );
    let bar = row()
        .key("share")
        .w_full()
        .h(3.0)
        .radius(1.5)
        .fill(t.text.alpha(0.10))
        .child(row().w_frac(share).h(3.0).radius(1.5).fill(t.text_2));
    let votes = if count == 1 { "vote" } else { "votes" };
    let row_el = col()
        .key(format!("option-{i}"))
        .role(if look.several { "checkbox" } else { "radio" })
        .label(format!("{name}, {count} {votes}"))
        .checked(mine)
        .w_full()
        .gap(7.0)
        .px(6.0)
        .pt(6.0)
        .pb(8.0)
        .ml(-6.0)
        .mr(-6.0)
        .radius(8.0)
        .child(top.a11y_hidden())
        .child(row().w_full().pl(CHECK + GAP).child(bar).a11y_hidden());
    if !look.open {
        return row_el.disabled(true);
    }
    let (id, option) = (id.to_owned(), i as u32);
    t.k.interactive(row_el.focusable(true))
        .on_press(move |s: &mut State| s.vote(&id, option))
}

/// The form for a new poll, above the composer of the chat it is for: the question, the
/// options (one more appears while the last is typed in), whether more than one may be
/// picked, and Create.
pub fn form(s: &State, t: &Theme) -> Option<El> {
    let form = s
        .polls
        .form
        .as_ref()
        .filter(|f| s.selected.as_deref() == Some(f.chat.as_str()))?;
    let k = &t.k;
    let field = |edit, which: Field, placeholder: String, label: String| {
        TextInput::new(edit)
            .placeholder(placeholder)
            .label(label)
            .height(34.0)
            .width(None)
            .on_edit(move |s: &mut State| s.polls.field(which))
            .on_change(|s: &mut State, _: &mut Tx| s.poll_typed())
            .build(k)
    };

    let question = field(
        &form.question,
        Field::Question,
        "Ask a question".to_owned(),
        "Question".to_owned(),
    )
    .key("poll-question");
    // Room under the last field, so the scroll's edge doesn't cut its shadow.
    let mut options = col().key("poll-options").w_full().gap(6.0).pb(3.0);
    for (i, (n, edit)) in form.options.iter().enumerate() {
        let empty_last = i + 1 == form.options.len() && i >= 2 && edit.text.is_empty();
        let placeholder = if empty_last {
            "Add an option".to_owned()
        } else {
            format!("Option {}", i + 1)
        };
        options = options.child(
            field(
                edit,
                Field::Option(*n),
                placeholder,
                format!("Option {}", i + 1),
            )
            .key(format!("poll-option-{n}")),
        );
    }

    let ready = form.ready().is_some();
    let multiple = Switch::new(form.multiple)
        .label("Allow multiple answers")
        .hide_label()
        .flat()
        .on_toggle(|s: &mut State| s.toggle_multiple())
        .build(k)
        .key("poll-multiple");
    let cancel = k
        .interactive(
            row()
                .key("poll-cancel")
                .role("button")
                .label("Cancel")
                .h(30.0)
                .px(12.0)
                .radius(8.0)
                .center()
                .focusable(true)
                .child(text("Cancel").font(t.font(13.0, 500.0)).color(t.text_2)),
        )
        .on_press(|s: &mut State| s.close_poll_form());
    // Create is the form's one primary action: stone once there is a poll to send.
    let mut create = row()
        .key("poll-create")
        .role("button")
        .label("Create poll")
        .h(30.0)
        .px(14.0)
        .radius(8.0)
        .center()
        .focusable(ready)
        .child(text("Create").font(t.font(13.0, 500.0)).color(if ready {
            t.primary_ink
        } else {
            t.text_3
        }));
    if ready {
        let [near, far] = t.stone_shadow();
        create = create
            .fill(t.primary)
            .border(1.0, t.primary_edge)
            .box_shadow(near)
            .box_shadow(far)
            .focus_ring(2.0, 2.0, t.text)
            .on_press_tx(|s: &mut State, tx: &mut Tx| {
                s.create_poll();
                tx.scroll_to_bottom("messages");
            });
    } else {
        create = create.fill(t.hover).disabled(true);
    }

    let mut body = col()
        .key("poll-form")
        .role("group")
        .label("New poll")
        .w_full()
        .mb(8.0)
        .px(14.0)
        .pt(12.0)
        .pb(12.0)
        .gap(10.0)
        .radius(16.0)
        .fill(t.card)
        .border(1.0, t.edge)
        .box_shadow(t.card_shadow())
        .child(
            text("New poll")
                .font(t.font(13.0, 500.0))
                .color(t.text_2)
                .a11y_hidden(),
        )
        .child(question)
        .child(
            col()
                .key("poll-options-scroll")
                .w_full()
                .max_h(232.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .scroll_edge_fade(8.0)
                .child(options),
        );
    let note = if form.repeats() {
        Some("Each option needs to be different")
    } else if form.options.len() >= MOST && form.options.iter().all(|(_, e)| !e.text.is_empty()) {
        Some("A poll has twelve options at most")
    } else {
        None
    };
    if let Some(note) = note {
        body = body.child(
            text(note)
                .key("poll-note")
                .role("status")
                .font(t.font(12.0, 400.0))
                .color(t.text_3),
        );
    }
    Some(
        body.child(
            row()
                .key("poll-actions")
                .w_full()
                .gap(10.0)
                .pt(2.0)
                .center_y()
                .child(multiple)
                .child(
                    text("Allow multiple answers")
                        .font(t.font(13.0, 400.0))
                        .color(t.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .a11y_hidden(),
                )
                .child(cancel)
                .child(create),
        ),
    )
}
