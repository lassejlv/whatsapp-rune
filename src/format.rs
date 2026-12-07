//! WhatsApp's text formatting, read the way WhatsApp reads it: `*bold*`, `_italic_`,
//! `~strikethrough~`, `` `code` `` and ```` ```blocks``` ````, "> " quotes, and "- ", "* " and
//! "1. " lists.
//!
//! A marker only counts where it touches the edge of a word: the one that opens has no letter
//! or digit before it and no space after it, the one that closes has no space before it and no
//! letter or digit after it. So there are no markers inside words ("snake_case", "2*3*4"), and
//! none with a space on the inside ("* not bold*"). Formatting never runs across a line, except
//! a ``` block. Whatever doesn't pair up stays as it was written.
//!
//! Links found in the words, and any stretches the caller marks (a mention), are never split:
//! a marker inside one is only a character.

use std::ops::Range;

/// How a stretch of words is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Bold,
    Italic,
    Strike,
    /// Inline code: drawn in the words' own face, on a quiet surface.
    Code,
}

/// What a block of a message is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    /// Lines of ordinary words.
    #[default]
    Lines,
    /// "> " lines, one after another.
    Quote,
    /// One "- " or "* " item.
    Bullet,
    /// One "1. " item, with its number as it was written ("1.").
    Numbered(String),
    /// A ``` block: its words exactly as they were written.
    Code,
}

/// One block of a message: its words as shown, with the markers taken out, and what is drawn
/// over them. Every range is bytes of [`Block::text`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Block {
    pub shape: Shape,
    pub text: String,
    pub styles: Vec<(Range<usize>, Style)>,
    /// The links in it, and the address each opens.
    pub links: Vec<(Range<usize>, String)>,
    /// Where the caller's marks landed: each one's place in the list given, and its bytes.
    pub marks: Vec<(usize, Range<usize>)>,
}

impl Block {
    /// Adds another line's words under this block's.
    fn append(&mut self, line: Block) {
        let at = self.text.len() + 1;
        self.text.push('\n');
        self.text.push_str(&line.text);
        let moved = |r: Range<usize>| r.start + at..r.end + at;
        self.styles
            .extend(line.styles.into_iter().map(|(r, s)| (moved(r), s)));
        self.links
            .extend(line.links.into_iter().map(|(r, u)| (moved(r), u)));
        self.marks
            .extend(line.marks.into_iter().map(|(i, r)| (i, moved(r))));
    }

    /// Takes `n` bytes off the front, which hold nothing drawn over them.
    fn drop_front(&mut self, n: usize) {
        self.text.drain(..n);
        let moved = |r: &mut Range<usize>| *r = r.start - n..r.end - n;
        self.styles.iter_mut().for_each(|(r, _)| moved(r));
        self.links.iter_mut().for_each(|(r, _)| moved(r));
        self.marks.iter_mut().for_each(|(_, r)| moved(r));
    }
}

/// How deep formatting nests before further markers are read as characters.
const DEPTH: u8 = 6;

/// A message's words as blocks of formatted words.
pub fn parse(text: &str) -> Vec<Block> {
    parse_marked(text, &[])
}

/// [`parse`], keeping each of `marks` (bytes of `text`) whole: formatting never splits one,
/// and [`Block::marks`] says where each landed. A mark that runs across a line is left out.
pub fn parse_marked(text: &str, marks: &[Range<usize>]) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut at = 0;
    for (open, close) in fences(text) {
        // The words before the block, less the line break that ends them.
        let before = text[..open]
            .strip_suffix('\n')
            .map_or(open, str::len)
            .max(at);
        lines(text, at..before, marks, &mut blocks);
        // A line break just inside either fence belongs to the fence.
        let mut inner = open + 3..close - 3;
        if text[inner.clone()].starts_with('\n') {
            inner.start += 1;
        }
        if text[inner.clone()].ends_with('\n') {
            inner.end -= 1;
        }
        let mut code = Inline::new(text, inner.clone(), Vec::new());
        code.copy(inner.start, inner.end);
        blocks.push(Block {
            shape: Shape::Code,
            text: code.out.clone(),
            marks: code.landed(marks),
            ..Block::default()
        });
        at = close + usize::from(text[close..].starts_with('\n'));
    }
    lines(text, at..text.len(), marks, &mut blocks);
    tidy(&mut blocks);
    blocks
}

/// The words without their markers, for a line that can't show formatting: a chat's last
/// message, a notification. List items keep a bullet or their number.
pub fn plain(text: &str) -> String {
    if !text.contains(['*', '_', '~', '`', '>', '-', '.']) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for (i, block) in parse(text).iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        match &block.shape {
            Shape::Bullet => out.push_str("• "),
            Shape::Numbered(n) => {
                out.push_str(n);
                out.push(' ');
            }
            _ => {}
        }
        out.push_str(&block.text);
    }
    out
}

/// The ``` blocks: where each opening fence starts and where each closing one ends. A pair
/// counts as a block when it runs across lines or stands alone on its lines; a pair inside a
/// line is inline code, which that line reads itself.
fn fences(text: &str) -> Vec<(usize, usize)> {
    let ticks: Vec<usize> = text.match_indices("```").map(|(i, _)| i).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < ticks.len() {
        let (open, shut) = (ticks[i], ticks[i + 1]);
        let inner = &text[open + 3..shut];
        if inner.trim().is_empty() {
            i += 1;
            continue;
        }
        let close = shut + 3;
        let line_start = text[..open].rfind('\n').map_or(0, |n| n + 1);
        let line_end = text[close..].find('\n').map_or(text.len(), |n| close + n);
        let alone =
            text[line_start..open].trim().is_empty() && text[close..line_end].trim().is_empty();
        if inner.contains('\n') || alone {
            out.push((open, close));
        }
        i += 2;
    }
    out
}

/// Reads the lines of `range` into blocks.
fn lines(text: &str, range: Range<usize>, marks: &[Range<usize>], blocks: &mut Vec<Block>) {
    if range.start >= range.end {
        return;
    }
    let mut start = range.start;
    for line in text[range.clone()].split('\n') {
        let end = start + line.len();
        line_block(text, start..end, marks, blocks);
        start = end + 1;
    }
}

/// The bytes a "1. " item's number and its ". " take, when `words` starts with one.
fn numbered(words: &str) -> Option<usize> {
    let digits = words.bytes().take_while(u8::is_ascii_digit).count();
    let rest = &words[digits..];
    ((1..=3).contains(&digits) && rest.starts_with(". ") && !rest[2..].trim().is_empty())
        .then_some(digits + 2)
}

/// Reads one line, and puts it with the block before when it is the same kind.
fn line_block(text: &str, line: Range<usize>, marks: &[Range<usize>], blocks: &mut Vec<Block>) {
    let words = &text[line.clone()];
    let listed = |marker: &str| words.starts_with(marker) && !words[2..].trim().is_empty();
    let (shape, skip) = if words.starts_with("> ") {
        (Shape::Quote, 2)
    } else if listed("- ") || listed("* ") {
        (Shape::Bullet, 2)
    } else if let Some(n) = numbered(words) {
        (Shape::Numbered(words[..n - 1].to_owned()), n)
    } else {
        (Shape::Lines, 0)
    };
    let piece = inline(text, line.start + skip..line.end, marks);
    match blocks.last_mut() {
        Some(last) if last.shape == shape && matches!(shape, Shape::Lines | Shape::Quote) => {
            last.append(piece);
        }
        _ => blocks.push(Block { shape, ..piece }),
    }
}

/// Blank lines next to another block go: the gap between blocks stands for them. Blank lines
/// in a message of ordinary lines only stay as they were.
fn tidy(blocks: &mut Vec<Block>) {
    let last = blocks.len().saturating_sub(1);
    for (i, block) in blocks.iter_mut().enumerate() {
        if block.shape != Shape::Lines {
            continue;
        }
        if i > 0 {
            let lead = block.text.len() - block.text.trim_start_matches('\n').len();
            block.drop_front(lead);
        }
        if i < last {
            let keep = block.text.trim_end_matches('\n').len();
            block.text.truncate(keep);
        }
    }
    if blocks.len() > 1 {
        blocks.retain(|b| b.shape != Shape::Lines || !b.text.is_empty());
    }
}

/// One line's words, formatted.
fn inline(text: &str, range: Range<usize>, marks: &[Range<usize>]) -> Block {
    let links: Vec<(Range<usize>, String)> = crate::links::find(&text[range.clone()])
        .into_iter()
        .map(|f| {
            (
                f.range.start + range.start..f.range.end + range.start,
                f.url,
            )
        })
        .collect();
    let atoms = links
        .iter()
        .map(|(r, _)| r.clone())
        .chain(
            marks
                .iter()
                .filter(|m| m.start < m.end && m.start >= range.start && m.end <= range.end)
                .cloned(),
        )
        .collect();
    let mut p = Inline::new(text, range.clone(), atoms);
    p.find_code();
    p.find_ends();
    p.run(range.start, range.end, 0);
    let mut block = Block {
        marks: p.landed(marks),
        ..Block::default()
    };
    for (r, url) in links {
        let Some(at) = p.map(&r) else { continue };
        // A link inside code is code.
        let in_code = p
            .styles
            .iter()
            .any(|(c, s)| *s == Style::Code && c.start < at.end && at.start < c.end);
        if !in_code {
            block.links.push((at, url));
        }
    }
    block.text = std::mem::take(&mut p.out);
    block.styles = std::mem::take(&mut p.styles);
    block
}

/// Reads one line: where its code and its closing markers are, then the words themselves.
struct Inline<'a> {
    src: &'a str,
    line: Range<usize>,
    /// Links and marks, sorted and apart: never split, and nothing inside one is a marker.
    atoms: Vec<Range<usize>>,
    /// Inline code: where it starts, where its words are, and where it ends.
    code: Vec<(usize, Range<usize>, usize)>,
    /// Where a `*`, `_` and `~` can close, in order.
    ends: [Vec<usize>; 3],
    out: String,
    styles: Vec<(Range<usize>, Style)>,
    /// What was copied out unchanged: from where, to where, and how many bytes.
    copied: Vec<(usize, usize, usize)>,
}

const MARKERS: [u8; 3] = *b"*_~";

impl<'a> Inline<'a> {
    fn new(src: &'a str, line: Range<usize>, mut atoms: Vec<Range<usize>>) -> Inline<'a> {
        atoms.sort_by_key(|a| (a.start, a.end));
        // Overlapping ones are one.
        let mut apart: Vec<Range<usize>> = Vec::with_capacity(atoms.len());
        for a in atoms {
            match apart.last_mut() {
                Some(last) if a.start < last.end => last.end = last.end.max(a.end),
                _ => apart.push(a),
            }
        }
        Inline {
            src,
            line,
            atoms: apart,
            code: Vec::new(),
            ends: Default::default(),
            out: String::new(),
            styles: Vec::new(),
            copied: Vec::new(),
        }
    }

    fn before(&self, i: usize) -> Option<char> {
        (i > self.line.start)
            .then(|| self.src[..i].chars().next_back())
            .flatten()
    }

    fn after(&self, i: usize) -> Option<char> {
        (i < self.line.end)
            .then(|| self.src[i..].chars().next())
            .flatten()
    }

    /// Whether the marker `m` at `i` can open: nothing of a word before it, words after it.
    fn opens(&self, i: usize, m: u8) -> bool {
        self.before(i)
            .is_none_or(|c| !c.is_alphanumeric() && c != m as char)
            && self.after(i + 1).is_some_and(|c| !c.is_whitespace())
    }

    /// Whether the marker `m` at `j` can close: words before it, nothing of a word after it.
    fn closes(&self, j: usize, m: u8) -> bool {
        self.before(j).is_some_and(|c| !c.is_whitespace())
            && self
                .after(j + 1)
                .is_none_or(|c| !c.is_alphanumeric() && c != m as char)
    }

    /// Where the link or mark starting at `i` ends.
    fn atom_end(&self, i: usize) -> Option<usize> {
        self.atoms
            .binary_search_by_key(&i, |a| a.start)
            .ok()
            .map(|k| self.atoms[k].end)
    }

    fn in_atom(&self, i: usize) -> bool {
        let k = self.atoms.partition_point(|a| a.start <= i);
        k > 0 && i < self.atoms[k - 1].end
    }

    fn in_code(&self, i: usize) -> bool {
        let k = self.code.partition_point(|c| c.0 <= i);
        k > 0 && i < self.code[k - 1].2
    }

    fn step(&self, i: usize) -> usize {
        i + self.src[i..].chars().next().map_or(1, char::len_utf8)
    }

    /// Finds the inline code, first to last: ``` pairs on the line, then `single` ones.
    fn find_code(&mut self) {
        let (a, b) = (self.line.start, self.line.end);
        let bytes = self.src.as_bytes();
        let triples: Vec<usize> = self.src[a..b]
            .match_indices("```")
            .map(|(i, _)| a + i)
            .collect();
        let singles: Vec<usize> = (a..b)
            .filter(|&j| bytes[j] == b'`' && !self.in_atom(j) && self.closes(j, b'`'))
            .collect();
        let mut i = a;
        while i < b {
            if let Some(end) = self.atom_end(i) {
                i = end;
                continue;
            }
            if bytes[i] != b'`' {
                i = self.step(i);
                continue;
            }
            if self.src[i..b].starts_with("```") {
                let k = triples.partition_point(|&t| t < i + 3);
                match triples.get(k) {
                    Some(&shut) if !self.src[i + 3..shut].trim().is_empty() => {
                        self.code.push((i, i + 3..shut, shut + 3));
                        i = shut + 3;
                    }
                    _ => i += 3,
                }
                continue;
            }
            if self.opens(i, b'`') {
                let k = singles.partition_point(|&j| j < i + 2);
                if let Some(&j) = singles.get(k) {
                    self.code.push((i, i + 1..j, j + 1));
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
    }

    /// Finds where each marker can close: never inside a link, a mark or code.
    fn find_ends(&mut self) {
        let bytes = self.src.as_bytes();
        for (slot, m) in MARKERS.iter().enumerate() {
            self.ends[slot] = (self.line.clone())
                .filter(|&j| {
                    bytes[j] == *m && !self.in_atom(j) && !self.in_code(j) && self.closes(j, *m)
                })
                .collect();
        }
    }

    /// The first place from `min` and before `to` where `m` closes.
    fn end_for(&self, m: u8, min: usize, to: usize) -> Option<usize> {
        let ends = &self.ends[MARKERS.iter().position(|x| *x == m)?];
        let k = ends.partition_point(|&j| j < min);
        ends.get(k).copied().filter(|&j| j < to)
    }

    fn copy(&mut self, a: usize, b: usize) {
        if a < b {
            self.copied.push((a, self.out.len(), b - a));
            self.out.push_str(&self.src[a..b]);
        }
    }

    /// Reads `from..to` into the words shown.
    fn run(&mut self, from: usize, to: usize, depth: u8) {
        let bytes = self.src.as_bytes();
        let (mut i, mut plain) = (from, from);
        while i < to {
            if let Some(end) = self.atom_end(i) {
                i = end;
                continue;
            }
            let k = self.code.partition_point(|c| c.0 < i);
            if let Some((_, inner, end)) =
                self.code.get(k).filter(|c| c.0 == i && c.2 <= to).cloned()
            {
                self.copy(plain, i);
                let start = self.out.len();
                self.copy(inner.start, inner.end);
                self.styles.push((start..self.out.len(), Style::Code));
                (i, plain) = (end, end);
                continue;
            }
            let m = bytes[i];
            if depth < DEPTH
                && MARKERS.contains(&m)
                && self.opens(i, m)
                && let Some(j) = self.end_for(m, i + 2, to)
            {
                self.copy(plain, i);
                let start = self.out.len();
                self.run(i + 1, j, depth + 1);
                let style = match m {
                    b'*' => Style::Bold,
                    b'_' => Style::Italic,
                    _ => Style::Strike,
                };
                self.styles.push((start..self.out.len(), style));
                (i, plain) = (j + 1, j + 1);
                continue;
            }
            i = self.step(i);
        }
        self.copy(plain, to);
    }

    /// Where bytes `r` of the source were copied to, when they went out whole.
    fn map(&self, r: &Range<usize>) -> Option<Range<usize>> {
        let k = self.copied.partition_point(|c| c.0 <= r.start);
        let (from, to, len) = *self.copied.get(k.checked_sub(1)?)?;
        (r.end <= from + len).then(|| to + r.start - from..to + r.end - from)
    }

    /// Where each of `marks` landed, of those on this line.
    fn landed(&self, marks: &[Range<usize>]) -> Vec<(usize, Range<usize>)> {
        marks
            .iter()
            .enumerate()
            .filter(|(_, m)| m.start < m.end)
            .filter_map(|(i, m)| Some((i, self.map(m)?)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one block of `text`, its words and each styled stretch as words.
    fn styled(text: &str) -> (String, Vec<(String, Style)>) {
        let blocks = parse(text);
        assert_eq!(blocks.len(), 1, "one block for {text:?}: {blocks:?}");
        let b = &blocks[0];
        let mut styles: Vec<(String, Style)> = b
            .styles
            .iter()
            .map(|(r, s)| (b.text[r.clone()].to_owned(), *s))
            .collect();
        styles.sort_by(|a, b| a.0.cmp(&b.0));
        (b.text.clone(), styles)
    }

    fn words(text: &str) -> String {
        styled(text).0
    }

    #[test]
    fn the_four_styles_lose_their_markers() {
        assert_eq!(
            styled("*fed* _skrå_ ~væk~ `kode`"),
            (
                "fed skrå væk kode".into(),
                vec![
                    ("fed".into(), Style::Bold),
                    ("kode".into(), Style::Code),
                    ("skrå".into(), Style::Italic),
                    ("væk".into(), Style::Strike),
                ]
            )
        );
    }

    #[test]
    fn styles_nest_inside_one_another() {
        let (text, styles) = styled("*fed _og skrå_ her*");
        assert_eq!(text, "fed og skrå her");
        assert_eq!(
            styles,
            vec![
                ("fed og skrå her".into(), Style::Bold),
                ("og skrå".into(), Style::Italic)
            ]
        );
        let (text, styles) = styled("_*begge*_");
        assert_eq!(text, "begge");
        assert_eq!(
            styles,
            vec![
                ("begge".into(), Style::Bold),
                ("begge".into(), Style::Italic)
            ]
        );
        // Crossing pairs don't cross: the first closes, the other stays as written.
        assert_eq!(words("*a _b* c_"), "a _b c_");
    }

    #[test]
    fn markers_only_count_at_the_edges_of_words() {
        for plain in [
            "snake_case_name",
            "2*3*4",
            "a*b*",
            "*b*a",
            "så * ikke fed*",
            "*ikke fed *",
            "**",
            "~ ~",
            "blå*hus*",
            "*hus*kat",
        ] {
            assert_eq!(styled(plain), (plain.into(), vec![]), "{plain:?}");
        }
        // Punctuation is an edge, letters of any alphabet are not.
        assert_eq!(styled("(*fed*).").1, vec![("fed".into(), Style::Bold)]);
        assert_eq!(
            styled("Æble *ærlig* ø").1,
            vec![("ærlig".into(), Style::Bold)]
        );
        assert_eq!(styled("å*ø*").1, vec![]);
    }

    #[test]
    fn unmatched_markers_stay_as_written() {
        assert_eq!(styled("*kun åben"), ("*kun åben".into(), vec![]));
        assert_eq!(styled("luk kun*"), ("luk kun*".into(), vec![]));
        assert_eq!(styled("`ingen kode"), ("`ingen kode".into(), vec![]));
        assert_eq!(styled("a ``` b"), ("a ``` b".into(), vec![]));
        assert_eq!(
            styled("*én* og *to"),
            ("én og *to".into(), vec![("én".into(), Style::Bold)])
        );
    }

    #[test]
    fn formatting_never_runs_across_lines() {
        let blocks = parse("*første\nanden*");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "*første\nanden*");
        assert!(blocks[0].styles.is_empty());
    }

    #[test]
    fn code_keeps_its_words_as_written() {
        assert_eq!(
            styled("brug `*ikke* _fed_` her"),
            (
                "brug *ikke* _fed_ her".into(),
                vec![("*ikke* _fed_".into(), Style::Code)]
            )
        );
        // A marker inside code doesn't close one outside it.
        assert_eq!(
            styled("*se `x*y` nu*"),
            (
                "se x*y nu".into(),
                vec![
                    ("se x*y nu".into(), Style::Bold),
                    ("x*y".into(), Style::Code)
                ]
            )
        );
        // ``` inside a line is code too.
        assert_eq!(
            styled("kør ```ls -la``` nu"),
            ("kør ls -la nu".into(), vec![("ls -la".into(), Style::Code)])
        );
    }

    #[test]
    fn a_fenced_block_keeps_its_lines() {
        let blocks = parse("Koden:\n```\nWi-Fi: *Hjem*\nKode: blåbær_24\n```\nTak");
        let shapes: Vec<&Shape> = blocks.iter().map(|b| &b.shape).collect();
        assert_eq!(shapes, [&Shape::Lines, &Shape::Code, &Shape::Lines]);
        assert_eq!(blocks[0].text, "Koden:");
        assert_eq!(blocks[1].text, "Wi-Fi: *Hjem*\nKode: blåbær_24");
        assert!(blocks[1].styles.is_empty());
        assert_eq!(blocks[2].text, "Tak");
        // A pair alone on its line is a block even on one line.
        assert_eq!(parse("```ls```")[0].shape, Shape::Code);
    }

    #[test]
    fn quotes_and_lists_are_blocks() {
        let blocks = parse(
            "> Skal vi sige *onsdag*?\n> Eller torsdag\nJa\n- Rugbrød\n* Æbler\n1. Først\n12. Sidst",
        );
        let shapes: Vec<Shape> = blocks.iter().map(|b| b.shape.clone()).collect();
        assert_eq!(
            shapes,
            [
                Shape::Quote,
                Shape::Lines,
                Shape::Bullet,
                Shape::Bullet,
                Shape::Numbered("1.".into()),
                Shape::Numbered("12.".into()),
            ]
        );
        assert_eq!(blocks[0].text, "Skal vi sige onsdag?\nEller torsdag");
        assert_eq!(blocks[0].styles, vec![(13..19, Style::Bold)]);
        assert_eq!(blocks[2].text, "Rugbrød");
        assert_eq!(blocks[3].text, "Æbler");
        assert_eq!(blocks[5].text, "Sidst");
        // Not lists: no space, nothing after the marker, a bold first word, a year.
        for lines in ["-ikke", "- ", "*fed* start", "2024. Et år", "1.5 liter"] {
            assert_eq!(parse(lines)[0].shape, Shape::Lines, "{lines:?}");
        }
    }

    #[test]
    fn blank_lines_beside_a_list_give_way_to_the_gap() {
        let blocks = parse("Indkøb:\n\n- mælk\n- æg\n\nTak!");
        let texts: Vec<&str> = blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, ["Indkøb:", "mælk", "æg", "Tak!"]);
        // Ordinary lines keep theirs.
        assert_eq!(parse("Hej\n\nmed dig")[0].text, "Hej\n\nmed dig");
    }

    #[test]
    fn links_are_found_and_never_split_by_markers() {
        let blocks = parse("Se _https://dr.dk/a_b_c_ og *tivoli.dk*");
        let b = &blocks[0];
        assert_eq!(b.text, "Se https://dr.dk/a_b_c og tivoli.dk");
        let links: Vec<(&str, &str)> = b
            .links
            .iter()
            .map(|(r, url)| (&b.text[r.clone()], url.as_str()))
            .collect();
        assert_eq!(
            links,
            [
                ("https://dr.dk/a_b_c", "https://dr.dk/a_b_c"),
                ("tivoli.dk", "https://tivoli.dk")
            ]
        );
        assert_eq!(
            b.styles,
            vec![(3..22, Style::Italic), (26..35, Style::Bold)]
        );
        // A link inside code is code.
        assert!(parse("`dr.dk`")[0].links.is_empty());
    }

    #[test]
    fn marks_stay_whole_and_land_where_the_words_went() {
        // "@Mads_K" is a mention: its underscore is no marker, and bold around it still works.
        let text = "*hej @Mads_K* og _@Freja_";
        let marks = [5..12, 18..24];
        let blocks = parse_marked(text, &marks);
        let b = &blocks[0];
        assert_eq!(b.text, "hej @Mads_K og @Freja");
        let landed: Vec<(usize, &str)> = b
            .marks
            .iter()
            .map(|(i, r)| (*i, &b.text[r.clone()]))
            .collect();
        assert_eq!(landed, [(0, "@Mads_K"), (1, "@Freja")]);
        assert_eq!(
            b.styles,
            vec![(0..11, Style::Bold), (15..21, Style::Italic)]
        );
    }

    #[test]
    fn plain_words_drop_the_markers() {
        assert_eq!(
            plain("*Fed* og _skrå_ ~væk~ `kode`"),
            "Fed og skrå væk kode"
        );
        assert_eq!(plain("> citat\n- en\n2. to"), "citat\n• en\n2. to");
        assert_eq!(plain("```\nlinje\n```"), "linje");
        assert_eq!(plain("snake_case og 2*3*4"), "snake_case og 2*3*4");
        assert_eq!(plain("Hej med dig"), "Hej med dig");
    }

    #[test]
    fn any_mix_of_markers_letters_and_lines_reads_without_a_panic() {
        // A fixed stream of pieces, so a failure reads the same every run.
        let pieces = [
            "*",
            "_",
            "~",
            "`",
            "```",
            "> ",
            "- ",
            "1. ",
            "\n",
            " ",
            "æ",
            "ø",
            "å",
            "a",
            "Z",
            "😀",
            "dr.dk",
            "https://a.dk/_x_",
            "@4512",
            "(",
            ")",
            ".",
        ];
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..3000 {
            let mut text = String::new();
            for _ in 0..(seed % 24) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                text.push_str(pieces[(seed % pieces.len() as u64) as usize]);
            }
            let marks: Vec<Range<usize>> = text
                .match_indices("@4512")
                .map(|(i, m)| i..i + m.len())
                .collect();
            for block in parse_marked(&text, &marks) {
                for r in block
                    .styles
                    .iter()
                    .map(|(r, _)| r)
                    .chain(block.links.iter().map(|(r, _)| r))
                    .chain(block.marks.iter().map(|(_, r)| r))
                {
                    assert!(block.text.get(r.clone()).is_some(), "{text:?}: {r:?}");
                }
            }
            let _ = plain(&text);
        }
    }

    #[test]
    fn long_runs_of_markers_stay_quick() {
        let text = "*a ".repeat(20_000);
        let started = std::time::Instant::now();
        let blocks = parse(&text);
        assert_eq!(blocks[0].text, text);
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }
}
