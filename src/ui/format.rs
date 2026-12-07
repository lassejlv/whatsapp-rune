//! Message words as the view draws them, with WhatsApp's formatting (see [`crate::format`]):
//! bold, italic, struck and code in the UI sans (never a monospace face), code on a quiet
//! surface step, links in the words' own ink with a faint underline that firms up under the
//! pointer, quotes behind a thin neutral rule, and lists with their bullets and numbers hung
//! to the left.

use std::ops::Range;

use rune::{Align, Color, El, Link, LinkPaint, Span, SpanBox, Tx, col, row, text};

use super::theme::Theme;
use crate::format::{self, Block, Shape, Style};
use crate::links::WEB;
use crate::model::State;

/// A stretch of the words drawn its own way, which formatting never splits: a mention. Its
/// bytes are of the words given to [`words`].
pub struct Mark {
    pub range: Range<usize>,
    /// Its weight, when not the words' own.
    pub weight: Option<f32>,
    /// What pressing it reports to [`State::follow_link`], and its name for assistive
    /// technology. An id that isn't a web address is a person's: their profile opens.
    pub press: Option<(String, String)>,
}

/// How the words are set.
#[derive(Clone, Copy)]
pub struct Look {
    pub size: f32,
    pub line_height: f32,
    pub ink: Color,
}

/// The gap between a message's blocks.
const GAP: f32 = 4.0;

/// A message's words, formatted. `meta` (its time) rides the end of the last line, or sits
/// under a code block that ends the message.
pub fn words(t: &Theme, words: &str, marks: &[Mark], look: Look, meta: El) -> El {
    let ranges: Vec<Range<usize>> = marks.iter().map(|m| m.range.clone()).collect();
    let blocks = format::parse_marked(words, &ranges);
    let Some(last) = blocks.len().checked_sub(1) else {
        return text(words.to_owned()).trailing_on_last_line(10.0, meta);
    };
    // Most messages are only lines: one text, as before formatting.
    if last == 0 && blocks[0].shape == Shape::Lines {
        return paragraph(t, &blocks[0], marks, look, look.ink).trailing_on_last_line(10.0, meta);
    }
    // Numbers hang in one column, as wide as the widest.
    let widest = blocks
        .iter()
        .filter_map(|b| match &b.shape {
            Shape::Numbered(n) => Some(n.chars().count()),
            _ => None,
        })
        .max()
        .unwrap_or(1);
    let mut meta = Some(meta);
    let mut out = col().gap(GAP).min_w(0.0).shrink().selection_group(true);
    for (i, block) in blocks.iter().enumerate() {
        let ink = if block.shape == Shape::Quote {
            t.text_2
        } else {
            look.ink
        };
        let mut words = paragraph(t, block, marks, look, ink);
        if i == last
            && block.shape != Shape::Code
            && let Some(meta) = meta.take()
        {
            words = words.trailing_on_last_line(10.0, meta);
        }
        out = out.child(match &block.shape {
            Shape::Lines => words,
            Shape::Quote => row()
                .gap(8.0)
                .min_w(0.0)
                .child(row().w(3.0).self_stretch().radius(1.5).fill(t.text_3))
                .child(col().min_w(0.0).shrink().child(words)),
            Shape::Bullet => item(t, look, "•", 1, words),
            Shape::Numbered(n) => item(t, look, n, widest, words),
            Shape::Code => col()
                .px(10.0)
                .py(7.0)
                .radius(8.0)
                .min_w(0.0)
                .shrink()
                .fill(t.text.alpha(0.06))
                .child(words),
        });
    }
    if let Some(meta) = meta {
        out = out.child(row().w_full().justify_end().child(meta));
    }
    out
}

/// A list item: its bullet or number hung in a column `chars` wide, then its words.
fn item(t: &Theme, look: Look, marker: &str, chars: usize, words: El) -> El {
    row()
        .gap(6.0)
        .items_start()
        .min_w(0.0)
        .child(
            text(marker.to_owned())
                .font(t.numeric(look.size, 400.0).lh(look.line_height))
                .color(t.text_2)
                .w((look.size * 0.6 * chars as f32).round().max(10.0))
                .align(Align::End),
        )
        .child(col().min_w(0.0).shrink().child(words))
}

/// One block's words, with its styles, links and marks drawn over them.
fn paragraph(t: &Theme, block: &Block, marks: &[Mark], look: Look, ink: Color) -> El {
    let mut words = text(block.text.clone())
        .font(t.font(look.size, 400.0).lh(look.line_height))
        .color(ink)
        .wrap()
        .selectable(true)
        .selection_color(t.k.selection());
    let mut spans = Vec::new();
    let mut pressable = false;
    // Marks first: bold around a mention still makes it bold.
    for (i, range) in &block.marks {
        let Some(mark) = marks.get(*i) else { continue };
        if let Some(weight) = mark.weight {
            spans.push(Span::new(range.start, range.end).weight(weight));
        }
        if let Some((id, label)) = &mark.press {
            pressable = true;
            words = words.link(
                Link::new(range.clone(), id.clone())
                    .role("button")
                    .label(label.clone())
                    .hover(LinkPaint::new().underline(t.text_3)),
            );
        }
    }
    let mut boxes = Vec::new();
    for (range, style) in &block.styles {
        let span = Span::new(range.start, range.end);
        match style {
            Style::Bold => spans.push(span.bold()),
            Style::Italic => spans.push(span.italic()),
            Style::Strike => words = words.strike(range.start, range.end, None),
            Style::Code => boxes.push((
                range.clone(),
                SpanBox::new().bg(t.text.alpha(0.08)).pad(3.0).radius(4.0),
            )),
        }
    }
    for (range, url) in &block.links {
        pressable = true;
        spans.push(Span::new(range.start, range.end).underline(ink.alpha(0.24)));
        words = words.link(
            Link::new(range.clone(), format!("{WEB}{url}"))
                .href(url.clone())
                .hover(LinkPaint::new().underline(ink)),
        );
    }
    words = words.spans(spans).span_boxes(boxes);
    if pressable {
        words = words.on_link(|s: &mut State, id: &str, tx: &mut Tx| s.follow_link(id, tx));
    }
    words
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime, el};

    use super::*;
    use crate::sample::{GROUP, MADS, linked};

    /// A mention inside bold, as the mentions view marks one: the words lose their markers,
    /// the mention stays whole, and pressing it opens the person's profile.
    fn view(_: &State, _: &mut rune::Cx<State>) -> El {
        let t = Theme::new(true);
        let marks = [Mark {
            range: 5..12,
            weight: Some(500.0),
            press: Some((MADS.to_owned(), "Mads Kjær, profile".to_owned())),
        }];
        let look = Look {
            size: 15.0,
            line_height: 20.0,
            ink: t.text,
        };
        col()
            .size(420.0, 200.0)
            .child(words(&t, "*hej @Mads_K* se tivoli.dk", &marks, look, el()).key("words"))
    }

    #[test]
    fn a_mention_inside_bold_stays_whole_and_opens_its_profile() {
        let mut state = linked();
        state.select(GROUP);
        let mut rt = Runtime::new(state, view, (420.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let shown = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("words"))
            .and_then(|e| e.text);
        assert_eq!(shown.as_deref(), Some("hej @Mads_K se tivoli.dk"));
        let (x, y) = rt.find(MADS).expect("the mention is pressable");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.profile_of.as_deref(), Some(MADS));
        assert!(
            rt.find("web:https://tivoli.dk").is_some(),
            "and the link beside it"
        );
    }
}
