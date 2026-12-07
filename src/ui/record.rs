//! A voice message in the composer: the microphone that starts one where the send button sits
//! while there is nothing to send, and the row that stands in for the field while it records:
//! delete, the time so far, the sound as it comes, and send.

use rune::{El, Tx, col, icon, row, text};

use super::chat::quiet_button;
use super::parts;
use super::theme::Theme;
use crate::model::{self, State};
use crate::voice::{Recording, SHORTEST};

/// How many moments of sound the row can show, one bar each, newest at the right. More than a
/// wide window needs; what doesn't fit is cut off at the left.
const BARS: usize = 320;
/// A bar's width and the room between bars.
const BAR: f32 = 2.0;
const BAR_GAP: f32 = 2.0;
/// The tallest bar: the loudest sound.
const BAR_TALLEST: f32 = 16.0;

/// Where the send button sits while the field is empty: starts recording a voice message.
pub fn mic(s: &State, t: &Theme) -> El {
    if s.can_record() {
        quiet_button(t, "record", "Record voice message", &parts::MIC, 30.0)
            .on_press(|s: &mut State| s.start_recording())
    } else {
        row()
            .key("record")
            .role("button")
            .label("Record voice message")
            .size(30.0, 30.0)
            .center()
            .disabled(true)
            .child(icon(&parts::MIC, 17.0).color(t.text_3))
    }
}

/// The composer's row while a voice message records.
pub fn recording(r: &Recording, t: &Theme) -> El {
    let height = row_height(t);
    let problem = r.problem();
    let secs = r.secs();
    let ready = problem.is_none() && secs >= SHORTEST;

    let delete = quiet_button(t, "record-delete", "Delete recording", &parts::TRASH, 30.0)
        .on_press(|s: &mut State| {
            s.cancel_recording();
            s.draft.focused = true;
        });

    let middle = match problem {
        Some(why) => row().key("record-problem").child(
            text(capital(&why))
                .font(t.font(13.0, 400.0))
                .color(t.text_2)
                .truncate(),
        ),
        None => row()
            .gap(12.0)
            .center_y()
            .child(
                text(model::length_words(secs.floor()))
                    .key("record-time")
                    .font(t.numeric(14.0, 400.0))
                    .color(t.text),
            )
            .child(sound(r, t, height)),
    };

    // The same stone button as the composer's send: the screen's one primary action.
    let mut send = row()
        .key("record-send")
        .role("button")
        .label("Send voice message")
        .size(30.0, 30.0)
        .radius(15.0)
        .center()
        .focusable(ready)
        .child(icon(&parts::ARROW_UP, 16.0).color(if ready { t.primary_ink } else { t.text_3 }));
    if ready {
        let [near, far] = t.stone_shadow();
        send = send
            .fill(t.primary)
            .border(1.0, t.primary_edge)
            .box_shadow(near)
            .box_shadow(far)
            .focus_ring(2.0, 2.0, t.text)
            .on_press_tx(|s: &mut State, tx: &mut Tx| {
                s.send_recording();
                s.draft.focused = true;
                tx.scroll_to_bottom("messages");
            });
    } else {
        send = send.fill(t.hover).disabled(true);
    }

    // Laid out as the field's row is, so nothing moves when recording starts or ends.
    row()
        .key("recording")
        .role("group")
        .label("Recording voice message")
        .w_full()
        .h(height)
        .gap(4.0)
        .items_end()
        .child(col().pb(1.0).child(delete))
        .child(middle.h(height).center_y().grow(1.0).min_w(0.0).pl(4.0))
        .child(col().pb(1.0).pl(2.0).child(send))
}

/// One line of the composer's field, as the kit draws it.
fn row_height(t: &Theme) -> f32 {
    let field =
        t.k.metrics
            .text_area
            .unwrap_or_else(|| rune_kit::TextAreaMetrics::kit(&t.k));
    field.style.line_px() + 2.0 * field.padding
}

/// The sound so far as a row of thin bars, newest at the right, moving left as it grows. The
/// moments not yet recorded are quiet dots, so the row reads as a track from the start.
fn sound(r: &Recording, t: &Theme, height: f32) -> El {
    let levels = r.levels(BARS);
    let waiting = BARS - levels.len();
    let dot = |_| bar(BAR, t.text.alpha(0.14));
    let heard = levels
        .iter()
        .map(|level| bar(BAR + level * (BAR_TALLEST - BAR), t.text_2));
    row()
        .key("record-sound")
        .grow(1.0)
        .min_w(0.0)
        .h(height)
        .pr(8.0)
        .gap(BAR_GAP)
        .center_y()
        .justify_end()
        .clip_soft(8.0)
        .a11y_hidden()
        .children((0..waiting).map(dot).chain(heard))
}

fn bar(height: f32, color: rune::Color) -> El {
    row()
        .size(BAR, height.round().max(BAR))
        .radius(BAR / 2.0)
        .fill(color)
}

/// "no microphone was found" → "No microphone was found".
fn capital(words: &str) -> String {
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
