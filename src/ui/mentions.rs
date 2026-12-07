//! Mentions as the view draws them: the list of people above the composer while "@" is typed
//! in a group, a message's words with each mention as a name, and the quiet mark on a chat
//! row that has an unread mention.

use rune::{Align, El, Side, Tx, text};
use rune_kit::{PopupItem, PopupList, PopupRowMetrics, TextArea};

use super::format::Mark;
use super::parts::avatar;
use super::theme::Theme;
use crate::mentions::OFFERED;
use crate::model::{Message, State};

/// How tall a row of the list is.
const ROW: f32 = 36.0;

/// The people to mention, above the composer card: an avatar and a name each, the one Return
/// picks on a quiet step. It takes no focus, so typing goes on in the field; a press picks.
pub fn suggestions(s: &State, t: &Theme, layer: &mut Vec<El>) {
    let offered = s.suggestions();
    if offered.is_empty() {
        return;
    }
    let active = s.mentioning.active.min(offered.len() - 1);
    let mut k = t.k.clone();
    k.metrics.popup_row = Some(PopupRowMetrics {
        height: ROW,
        radius: 8.0,
    });
    let items = offered.iter().map(|id| {
        let name = s.person(id);
        PopupItem::new(id.clone(), name.clone()).leading(avatar(s, t, id, &name, false, 24.0))
    });
    PopupList::new("mentions", "composer")
        .anchored("composer", Side::Top, Align::Start, 8.0)
        .label("Mention someone")
        .width(280.0)
        .max_height(ROW * OFFERED as f32)
        .padding(4.0)
        .surface_fill(t.popover)
        .items(items.collect::<Vec<_>>())
        .active(Some(active))
        .on_active(|s: &mut State, i| s.mentioning.active = i)
        .on_choose(|s: &mut State, id: &str, _: &mut Tx| s.pick_mention(id))
        .non_blocking_dismiss(true)
        .on_close(|s: &mut State| s.close_suggestions())
        .build(&k, layer);
}

/// The composer's field as mentions need it: a picked mention is a faint neutral chip, and
/// while the list is open it takes Up, Down, Return, Tab and Escape before the field does.
pub fn field(field: TextArea, t: &Theme) -> TextArea {
    field
        .pill_colors(t.text.alpha(0.08), Some(t.text))
        .on_key_preview(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| s.mention_key(ev))
}

/// A message's words, each mention as "@" and the name, and how each mention is drawn: at
/// weight 500, and pressing one opens that person's profile. A mention of this account reads
/// the same and opens nothing. [`super::format::words`] draws them, and formatting around a
/// mention never splits it.
pub fn words(s: &State, m: &Message) -> (String, Vec<Mark>) {
    let (shown, found) = s.named(m);
    let me = s.me.as_ref().map(|(id, _)| id.as_str());
    let marks = found
        .into_iter()
        .map(|(range, id)| {
            let press = (Some(id.as_str()) != me).then(|| {
                let label = format!("{}, profile", s.person(&id));
                (id, label)
            });
            Mark {
                range,
                weight: Some(500.0),
                press,
            }
        })
        .collect();
    (shown, marks)
}

/// The "@" before a chat's unread count while one of its unread messages mentions this
/// account: a muted glyph, no fill.
pub fn mark(t: &Theme) -> El {
    text("@")
        .key("mention-mark")
        .font(t.font(13.0, 500.0))
        .color(t.text_2)
        .a11y_hidden()
}
