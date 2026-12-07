//! Mentions in groups: "@" in the composer offers the group's people, a pick becomes a
//! mention, and a message shows whom it mentions by name.
//!
//! WhatsApp writes a mention as "@" and the user part of the person's address in the text,
//! and lists the addresses in the message's ContextInfo.mentioned_jid. A [`Message`] keeps its
//! text that way, with [`Message::mentions`] holding the addresses as this app names people
//! (a phone number's address where it is known), so each "@" and number in the text is the
//! user part of one of them. The view writes each as "@" and the name. In the composer a
//! mention is a pill whose id is the address: the name shows, the number goes out.

use std::collections::HashSet;
use std::ops::Range;

use rune::{Key, KeyEvent, Mark, MarkRange, TextEdit};

use crate::model::{Chat, Message, Quote, State, user_part};

/// How many people the suggestion list offers at most.
pub const OFFERED: usize = 8;
/// How long the words after an "@" may get while they still look for someone.
const QUERY_CHARS: usize = 32;

/// The suggestion list in the composer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Suggesting {
    /// The suggestion Return or Tab picks, by its place in the list.
    pub active: usize,
    /// Where the "@" is whose list Escape closed: it stays closed until another "@" starts.
    pub closed: Option<usize>,
}

/// Each mention in a text as WhatsApp writes it: where its "@" and digits are, and the digits.
pub fn tokens(text: &str) -> Vec<(Range<usize>, &str)> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        let end = bytes[i + 1..]
            .iter()
            .position(|b| !b.is_ascii_digit())
            .map_or(bytes.len(), |n| i + 1 + n);
        if end > i + 1 {
            found.push((i..end, &text[i + 1..end]));
        }
        i = end.max(i + 1);
    }
    found
}

/// `text` with each mention of the user part `from` written as one of `to` instead.
pub fn respell(text: &str, from: &str, to: &str) -> String {
    if from == to {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (range, digits) in tokens(text) {
        if digits == from {
            out.push_str(&text[last..range.start]);
            out.push('@');
            out.push_str(to);
            last = range.end;
        }
    }
    out.push_str(&text[last..]);
    out
}

/// A draft as WhatsApp sends it, from its text and its pills (each the range of a name and the
/// address it stands for): every pill becomes "@" and the user part of its address, with a
/// space after it should a digit follow, so the number stays the address's. Gives the text and
/// the addresses, each once, in the order they first appear.
pub fn to_wire<'a>(
    text: &str,
    pills: impl IntoIterator<Item = (Range<usize>, &'a str)>,
) -> (String, Vec<String>) {
    let mut pills: Vec<(Range<usize>, &str)> = pills
        .into_iter()
        .filter(|(r, _)| r.start < r.end && text.get(r.clone()).is_some())
        .collect();
    pills.sort_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(text.len());
    let mut mentions: Vec<String> = Vec::new();
    let mut last = 0;
    for (range, id) in pills {
        if range.start < last {
            continue;
        }
        out.push_str(&text[last..range.start]);
        out.push('@');
        out.push_str(user_part(id));
        if text[range.end..].starts_with(|c: char| c.is_ascii_digit()) {
            out.push(' ');
        }
        last = range.end;
        if !mentions.iter().any(|m| m == id) {
            mentions.push(id.to_owned());
        }
    }
    out.push_str(&text[last..]);
    (out, mentions)
}

/// A text as WhatsApp sends it, as it is shown: each mention of an address in `mentions` as "@"
/// and the name `name` gives it. Gives the text and, for each mention, where its "@" and name
/// are and whose address it is. An "@" and digits no address has stay as they are.
pub fn from_wire(
    text: &str,
    mentions: &[String],
    name: impl Fn(&str) -> String,
) -> (String, Vec<(Range<usize>, String)>) {
    let mut out = String::with_capacity(text.len());
    let mut found = Vec::new();
    let mut last = 0;
    for (range, digits) in tokens(text) {
        let Some(id) = mentions.iter().find(|m| user_part(m) == digits) else {
            continue;
        };
        out.push_str(&text[last..range.start]);
        let start = out.len();
        out.push('@');
        out.push_str(&name(id));
        found.push((start..out.len(), id.clone()));
        last = range.end;
    }
    out.push_str(&text[last..]);
    (out, found)
}

/// Moves a message's mentions of `from` to `to`, and its text with them: a hidden address
/// turned out to be a phone number's. True when anything changed.
pub fn rename(m: &mut Message, from: &str, to: &str) -> bool {
    if from == to || !m.mentions.iter().any(|x| x == from) {
        return false;
    }
    for x in &mut m.mentions {
        if x == from {
            *x = to.to_owned();
        }
    }
    let mut seen = HashSet::new();
    m.mentions.retain(|x| seen.insert(x.clone()));
    m.text = respell(&m.text, user_part(from), user_part(to));
    true
}

/// Whether a message that came just now, to a window in the background, is told about: in a
/// muted chat only one that mentions this account is.
pub fn notifies(muted: bool, mentions_me: bool) -> bool {
    !muted || mentions_me
}

/// The "@" before `caret` that starts a mention being typed, and the words between them. The
/// "@" begins the text or follows a space and isn't part of a pill; the words stay on one line,
/// don't begin with a space and run [`QUERY_CHARS`] at most.
pub fn query_at<'a>(
    text: &'a str,
    caret: usize,
    pills: &[Range<usize>],
) -> Option<(usize, &'a str)> {
    let before = text.get(..caret)?;
    let at = before.rfind('@')?;
    let words = &before[at + 1..];
    let opens = before[..at]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    let typed = !words.starts_with(char::is_whitespace)
        && !words.contains('\n')
        && words.chars().count() <= QUERY_CHARS;
    let picked = pills.iter().any(|p| p.contains(&at));
    (opens && typed && !picked).then_some((at, words))
}

/// How well a name answers the words typed after "@": the start of the name first, then the
/// start of a later word in it, then anywhere in it, then the digits of the number. `None`
/// when it doesn't.
fn rank(name: &str, id: &str, words: &str) -> Option<u8> {
    let (name, words) = (name.to_lowercase(), words.to_lowercase());
    if name.starts_with(&words) {
        return Some(0);
    }
    let at_word = name
        .match_indices(&words)
        .any(|(i, _)| name[..i].ends_with(char::is_whitespace));
    if at_word {
        Some(1)
    } else if name.contains(&words) {
        Some(2)
    } else if words.chars().all(|c| c.is_ascii_digit()) && user_part(id).contains(&words) {
        Some(3)
    } else {
        None
    }
}

impl State {
    /// Whether a message mentions this account.
    pub fn mentions_me(&self, m: &Message) -> bool {
        self.me
            .as_ref()
            .is_some_and(|(me, _)| m.mentions.iter().any(|id| id == me))
    }

    /// Whether one of a chat's unread messages mentions this account: its row says so.
    pub fn unread_mention(&self, chat: &Chat) -> bool {
        chat.messages
            .iter()
            .rev()
            .filter(|m| !m.from_me)
            .take(chat.unread as usize)
            .any(|m| self.mentions_me(m))
    }

    /// The name a mention shows: the person's (a nickname given here first), or for this
    /// account its own.
    pub fn mention_name(&self, id: &str) -> String {
        match &self.me {
            Some((me, name)) if me == id && !name.trim().is_empty() => name.clone(),
            Some((me, _)) if me == id => "You".to_owned(),
            _ => self.person(id),
        }
    }

    /// A message's text as shown, each mention as "@" and a name, and where each one is.
    pub fn named(&self, m: &Message) -> (String, Vec<(Range<usize>, String)>) {
        if m.mentions.is_empty() {
            return (m.text.clone(), Vec::new());
        }
        from_wire(&m.text, &m.mentions, |id| self.mention_name(id))
    }

    /// One line for a message, as [`Message::preview`] gives it, with its mentions as names.
    pub fn preview_of(&self, m: &Message) -> String {
        if m.mentions.is_empty() {
            return m.preview();
        }
        Message {
            text: self.named(m).0,
            ..m.clone()
        }
        .preview()
    }

    /// The words a quote shows, with the mentions of the message it quotes as names when that
    /// message is here. A quote keeps the numbers as the reply had them: a hidden one known to
    /// be a phone number's is read as that.
    pub fn quote_words(&self, chat: &Chat, quote: &Quote) -> String {
        let Some(m) = chat.message(&quote.id).filter(|m| !m.mentions.is_empty()) else {
            return quote.preview();
        };
        let mut text = quote.text.clone();
        for (_, digits) in tokens(&quote.text) {
            if let Some(phone) = self.aliases.get(&format!("{digits}@lid")) {
                text = respell(&text, digits, user_part(phone));
            }
        }
        Quote {
            text: from_wire(&text, &m.mentions, |id| self.mention_name(id)).0,
            ..quote.clone()
        }
        .preview()
    }

    /// The "@" being typed in a group's draft and the words after it, whatever Escape did.
    fn typed_query(&self) -> Option<(usize, &str)> {
        self.current().filter(|c| c.is_group())?;
        let (start, end) = self.draft.range();
        if self.editing.is_some() || start != end || self.draft.is_composing() {
            return None;
        }
        let pills: Vec<Range<usize>> = self.draft.pills().map(|(r, _)| r).collect();
        query_at(&self.draft.text, end, &pills)
    }

    /// The "@" being typed in a group's draft and the words after it, while the suggestion
    /// list is open for them: `(where the "@" is, the words)`.
    pub fn mention_query(&self) -> Option<(usize, &str)> {
        self.typed_query()
            .filter(|(at, _)| self.mentioning.closed != Some(*at))
    }

    /// The people the suggestion list offers for the words typed after "@": those who wrote in
    /// the group, the best match first and otherwise the latest to write.
    pub fn suggestions(&self) -> Vec<String> {
        let (Some((_, words)), Some(chat)) = (self.mention_query(), self.selected.as_deref())
        else {
            return Vec::new();
        };
        let mut found: Vec<(u8, String)> = self
            .people_in(chat)
            .into_iter()
            .filter_map(|id| Some((rank(&self.person(&id), &id, words)?, id)))
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        found.into_iter().take(OFFERED).map(|(_, id)| id).collect()
    }

    /// Puts a mention of `id` where the "@" and the words after it are: a pill with their name,
    /// then a space.
    pub fn pick_mention(&mut self, id: &str) {
        let Some((at, _)) = self.mention_query() else {
            return;
        };
        let caret = self.draft.range().1;
        let label = format!("@{}", self.person(id));
        self.draft.replace_with_pill(at..caret, id, &label);
        self.draft.insert(" ");
        self.draft.focused = true;
        self.mentioning = Suggesting::default();
    }

    /// A key pressed in the composer while the suggestion list is open: Up and Down move,
    /// Return or Tab picks, Escape closes. True when the list took the key.
    pub fn mention_key(&mut self, ev: &KeyEvent) -> bool {
        let offered = self.suggestions();
        if offered.is_empty() {
            return false;
        }
        let plain = !(ev.mods.shift || ev.mods.cmd || ev.mods.ctrl || ev.mods.alt);
        let (count, active) = (offered.len(), self.mentioning.active.min(offered.len() - 1));
        match ev.key {
            Key::Up if plain => self.mentioning.active = (active + count - 1) % count,
            Key::Down if plain => self.mentioning.active = (active + 1) % count,
            Key::Enter | Key::Tab if plain => self.pick_mention(&offered[active]),
            Key::Escape => self.close_suggestions(),
            _ => return false,
        }
        true
    }

    /// The draft changed: the list starts at its top again, and opens for a new "@".
    pub fn mention_typed(&mut self) {
        self.mentioning.active = 0;
        if self.typed_query().map(|(at, _)| at) != self.mentioning.closed {
            self.mentioning.closed = None;
        }
    }

    /// Closes the suggestion list until another "@" is typed.
    pub fn close_suggestions(&mut self) {
        self.mentioning.closed = self.typed_query().map(|(at, _)| at);
    }

    /// The draft as WhatsApp sends it, trimmed: each mention as "@" and the number, and the
    /// addresses it mentions.
    pub fn draft_to_send(&self) -> (String, Vec<String>) {
        let (text, mentions) = to_wire(&self.draft.text, self.draft.pills());
        (text.trim().to_owned(), mentions)
    }

    /// A sent message's text in a draft, to change it: each mention a pill with the name.
    pub fn draft_of(&self, m: &Message) -> TextEdit {
        let (text, found) = self.named(m);
        let mut draft = TextEdit::new(text);
        draft.set_marks(
            found
                .into_iter()
                .map(|(range, id)| MarkRange::new(range, Mark::Pill(id)))
                .collect(),
        );
        draft
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Kind, Status, Update};
    use crate::sample::{ASTRID, GROUP, MADS, linked};

    const FREJA: &str = "4528901234@s.whatsapp.net";
    const HIDDEN: &str = "88112233445566@lid";
    const ME: &str = "4529384756@s.whatsapp.net";

    fn names(id: &str) -> String {
        match id {
            MADS => "Mads Kjær".into(),
            FREJA => "Freja Lund".into(),
            _ => "Nogen".into(),
        }
    }

    #[test]
    fn a_draft_goes_out_with_numbers_and_comes_back_with_names() {
        let text = "@Mads Kjær og @Freja Lund, tager I brød med? @Mads Kjær ved hvor";
        let pill = |name: &str, nth: usize, id: &'static str| {
            let start = text.match_indices(name).nth(nth).expect("in the text").0;
            (start..start + name.len(), id)
        };
        // Out of order, as a field may keep them.
        let pills = [
            pill("@Freja Lund", 0, FREJA),
            pill("@Mads Kjær", 1, MADS),
            pill("@Mads Kjær", 0, MADS),
        ];

        let (wire, mentions) = to_wire(text, pills.iter().cloned());
        assert_eq!(
            wire,
            "@4526778899 og @4528901234, tager I brød med? @4526778899 ved hvor"
        );
        assert_eq!(mentions, [MADS, FREJA], "each address once, in order");
        // A digit right after a name would run into the number.
        let (apart, _) = to_wire("@Mads Kjær2 km", [(0.."@Mads Kjær".len(), MADS)]);
        assert_eq!(apart, "@4526778899 2 km");

        let (shown, found) = from_wire(&wire, &mentions, names);
        assert_eq!(shown, text, "it reads as it was written");
        let named: Vec<(&str, &str)> = found
            .iter()
            .map(|(r, id)| (&shown[r.clone()], id.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("@Mads Kjær", MADS),
                ("@Freja Lund", FREJA),
                ("@Mads Kjær", MADS)
            ]
        );
    }

    #[test]
    fn digits_no_one_is_mentioned_by_stay_as_they_are() {
        let wire = "Ring på @4512345678 eller skriv til hej@firma.dk, @4526778899";
        let (shown, found) = from_wire(wire, &[MADS.to_owned()], names);
        assert_eq!(
            shown,
            "Ring på @4512345678 eller skriv til hej@firma.dk, @Mads Kjær"
        );
        assert_eq!(found.len(), 1);
        // A longer number that only starts like a mention isn't one.
        let (shown, _) = from_wire("@45267788990", &[MADS.to_owned()], names);
        assert_eq!(shown, "@45267788990");
        assert_eq!(
            tokens("a@1 @ @@22 æ@333"),
            [(1..3, "1"), (7..10, "22"), (13..17, "333")]
        );
    }

    #[test]
    fn a_hidden_address_that_turns_out_to_be_a_number_is_respelled() {
        let mut m = Message {
            text: "Kommer @88112233445566 også?".into(),
            mentions: vec![HIDDEN.into(), MADS.into()],
            ..Message::default()
        };
        assert!(rename(&mut m, HIDDEN, MADS));
        assert_eq!(m.text, "Kommer @4526778899 også?");
        assert_eq!(m.mentions, [MADS], "the same person once");
        assert!(!rename(&mut m, HIDDEN, MADS), "nothing more to move");
    }

    #[test]
    fn an_at_starts_a_query_only_where_a_mention_can_start() {
        assert_eq!(query_at("@", 1, &[]), Some((0, "")));
        assert_eq!(query_at("Hej @ma", 7, &[]), Some((4, "ma")));
        assert_eq!(query_at("Hej @Mads K", 11, &[]), Some((4, "Mads K")));
        assert_eq!(query_at("hej@ma", 6, &[]), None, "inside a word");
        assert_eq!(query_at("Hej @ ma", 8, &[]), None, "a space after the @");
        assert_eq!(query_at("Hej @ma\nx", 9, &[]), None, "another line");
        let pill = 0.."@Mads Kjær".len();
        assert_eq!(
            query_at("@Mads Kjær hej", 15, std::slice::from_ref(&pill)),
            None,
            "already a pill"
        );
        assert_eq!(query_at("Hej @ma", 4, &[]), None, "the caret before the @");
    }

    fn group_draft(text: &str) -> State {
        let mut state = linked();
        state.select(GROUP);
        state.draft = TextEdit::new(text);
        state.draft.focused = true;
        state.mention_typed();
        state
    }

    #[test]
    fn suggestions_are_who_wrote_in_the_group_filtered_by_what_follows_the_at() {
        let state = group_draft("Hej @");
        let all = state.suggestions();
        assert_eq!(all.len(), 3, "Freja, Søren and Mads wrote: {all:?}");
        assert!(!all.iter().any(|id| id == ME), "never this account");

        let state = group_draft("Hej @sø");
        let names: Vec<String> = state
            .suggestions()
            .iter()
            .map(|id| state.person(id))
            .collect();
        assert_eq!(names, ["Søren Østergaard"]);
        let state = group_draft("@lu");
        let names: Vec<String> = state
            .suggestions()
            .iter()
            .map(|id| state.person(id))
            .collect();
        assert_eq!(names, ["Freja Lund"], "the start of a later word");
        assert!(group_draft("@zz").suggestions().is_empty());

        // Only in a group, and not while a message is being changed.
        let mut state = linked();
        state.select(ASTRID);
        state.draft = TextEdit::new("@");
        assert!(state.suggestions().is_empty());
    }

    #[test]
    fn a_pick_leaves_a_pill_that_goes_out_as_the_number() {
        let mut state = group_draft("Kan du @ma");
        state.pick_mention(MADS);
        assert_eq!(state.draft.text, "Kan du @Mads Kjær ");
        assert!(state.suggestions().is_empty(), "the list closes");
        state.draft.insert("tage brød med?");
        let (text, mentions) = state.draft_to_send();
        assert_eq!(text, "Kan du @4526778899 tage brød med?");
        assert_eq!(mentions, [MADS]);

        state.send_draft();
        let sent = state.chats[GROUP].last().expect("sent").clone();
        assert_eq!(
            (sent.text.as_str(), sent.mentions.as_slice(), sent.kind),
            (
                "Kan du @4526778899 tage brød med?",
                [MADS.to_owned()].as_slice(),
                Kind::Text
            )
        );
        assert_eq!(state.named(&sent).0, "Kan du @Mads Kjær tage brød med?");
        assert_eq!(state.preview_of(&sent), "Kan du @Mads Kjær tage brød med?");
        assert_eq!(sent.status, Status::Pending);

        // Changing it brings the pill back, and the number goes out again.
        let ts = state.clock.now;
        state.apply(Update::Sent {
            chat: GROUP.into(),
            local: sent.id.clone(),
            id: "3EB0MENTION".into(),
            ts,
        });
        state.start_edit("3EB0MENTION");
        assert_eq!(state.draft.text, "Kan du @Mads Kjær tage brød med?");
        assert_eq!(
            state.draft.pills().map(|(_, id)| id).collect::<Vec<_>>(),
            [MADS]
        );
        assert_eq!(state.draft_to_send().0, sent.text);
    }

    #[test]
    fn a_mention_of_this_account_reads_as_its_name_and_marks_the_chat() {
        let mut state = linked();
        state.select(ASTRID);
        let m = Message {
            id: "mm1".into(),
            sender: Some(MADS.into()),
            text: "@4529384756 kan du tage nøglen med?".into(),
            mentions: vec![ME.into()],
            ts: state.clock.now,
            status: Status::Delivered,
            ..Message::default()
        };
        assert!(state.mentions_me(&m));
        assert_eq!(state.named(&m).0, "@Lasse kan du tage nøglen med?");
        assert!(!state.unread_mention(&state.chats[GROUP]));
        state.apply(Update::Message {
            chat: GROUP.into(),
            message: m,
        });
        assert!(state.unread_mention(&state.chats[GROUP]));
        state.mark_read(GROUP);
        assert!(!state.unread_mention(&state.chats[GROUP]), "read, it goes");
    }

    #[test]
    fn a_muted_group_still_notifies_about_a_mention() {
        assert!(notifies(false, false));
        assert!(notifies(true, true));
        assert!(!notifies(true, false));

        let mut state = linked();
        state.select(ASTRID);
        state.mute(GROUP, i64::MAX);
        state.set_focused(false);
        let now = state.clock.now;
        let arrives = |id: &str, text: &str, mentions: Vec<String>| Update::Message {
            chat: GROUP.into(),
            message: Message {
                id: id.into(),
                sender: Some(MADS.into()),
                text: text.into(),
                mentions,
                ts: now,
                status: Status::Delivered,
                ..Message::default()
            },
        };
        state.apply(arrives("q1", "Nogen der har set mine sko?", vec![]));
        state.apply(arrives("q2", "@4528901234 har du?", vec![FREJA.into()]));
        assert!(
            state.announced.is_empty(),
            "muted, and no one mentions this account"
        );
        state.apply(arrives("q3", "@4529384756 har du?", vec![ME.into()]));
        let said: Vec<&str> = state.announced.iter().map(|n| n.body.as_str()).collect();
        assert_eq!(said, ["Mads Kjær: @Lasse har du?"]);

        // Not while notifications are off in Settings.
        state.change_settings(|s| s.notifications = false);
        state.apply(arrives("q4", "@4529384756 hallo?", vec![ME.into()]));
        assert_eq!(state.announced.len(), 1);
    }

    #[test]
    fn mentions_follow_an_alias_and_survive_a_relaunch() {
        let mut state = linked();
        state.apply(Update::Message {
            chat: GROUP.into(),
            message: Message {
                id: "h1".into(),
                sender: Some(FREJA.into()),
                text: "@88112233445566 løber du med?".into(),
                mentions: vec![HIDDEN.into()],
                ts: state.clock.now,
                ..Message::default()
            },
        });
        assert!(
            state.hidden_ids().contains(HIDDEN),
            "the hidden address is still asked about"
        );
        state.apply(Update::Alias {
            from: HIDDEN.into(),
            to: MADS.into(),
        });
        let m = state.chats[GROUP].message("h1").expect("here").clone();
        assert_eq!(m.mentions, [MADS]);
        assert_eq!(state.named(&m).0, "@Mads Kjær løber du med?");

        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        let back = relaunched.chats[GROUP].message("h1").expect("kept").clone();
        assert_eq!((back.text, back.mentions), (m.text, m.mentions));

        // One that arrives under the hidden address once the alias is known is named too.
        state.apply(Update::Message {
            chat: GROUP.into(),
            message: Message {
                id: "h2".into(),
                sender: Some(FREJA.into()),
                text: "Og @88112233445566?".into(),
                mentions: vec![HIDDEN.into()],
                ts: state.clock.now,
                ..Message::default()
            },
        });
        let m = state.chats[GROUP].message("h2").expect("here");
        assert_eq!(
            (m.text.as_str(), m.mentions.as_slice()),
            ("Og @4526778899?", [MADS.to_owned()].as_slice())
        );

        // A reply quotes it with the hidden number it went out with, and reads the same.
        let quote = Quote {
            id: "h2".into(),
            from_me: false,
            sender: Some(FREJA.into()),
            kind: Kind::Text,
            text: "Og @88112233445566?".into(),
        };
        assert_eq!(
            state.quote_words(&state.chats[GROUP], &quote),
            "Og @Mads Kjær?"
        );
    }

    /// The group open with its draft focused, drawn.
    fn composing() -> rune::Runtime<State> {
        let mut state = linked();
        state.select(GROUP);
        state.draft.focused = true;
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt
    }

    fn frames(rt: &mut rune::Runtime<State>) {
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn press(rt: &mut rune::Runtime<State>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Default::default(),
        });
        frames(rt);
    }

    fn type_in(rt: &mut rune::Runtime<State>, words: &str) {
        press(rt, Key::Text(words.into()));
    }

    /// The people the list shows, top to bottom.
    fn offered(rt: &rune::Runtime<State>) -> Vec<&'static str> {
        let mut shown: Vec<(f32, &str)> = [FREJA, crate::sample::SOREN, MADS]
            .into_iter()
            .filter_map(|id| Some((rt.find(&format!("mentions-option-{id}"))?.1, id)))
            .collect();
        shown.sort_by(|a, b| a.0.total_cmp(&b.0));
        shown.into_iter().map(|(_, id)| id).collect()
    }

    #[test]
    fn an_at_offers_the_group_and_the_arrow_keys_and_return_pick() {
        let mut rt = composing();
        type_in(&mut rt, "Hej @");
        assert_eq!(
            offered(&rt),
            [FREJA, crate::sample::SOREN, MADS],
            "the latest to write first"
        );
        type_in(&mut rt, "s");
        assert_eq!(
            offered(&rt),
            [crate::sample::SOREN, MADS],
            "Søren, then the s in Mads"
        );
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.mentioning.active, 1);
        press(&mut rt, Key::Down);
        assert_eq!(rt.state.mentioning.active, 0, "round to the top");
        press(&mut rt, Key::Up);
        let messages = rt.state.chats[GROUP].messages.len();
        press(&mut rt, Key::Enter);
        assert_eq!(
            rt.state.draft.text, "Hej @Mads Kjær ",
            "Return picks, it doesn't send"
        );
        assert_eq!(rt.state.chats[GROUP].messages.len(), messages);
        assert!(offered(&rt).is_empty(), "the list closes");

        // With the list closed, Return sends: the number goes out, the name shows.
        type_in(&mut rt, "kommer du?");
        press(&mut rt, Key::Enter);
        let sent = rt.state.chats[GROUP].last().expect("sent");
        assert_eq!(sent.text, "Hej @4526778899 kommer du?");
        assert_eq!(sent.mentions, [MADS]);
        let id = format!("msg-{}", sent.id);
        assert!(rt.find(&id).is_some(), "the message is drawn");
    }

    #[test]
    fn tab_and_a_press_pick_and_escape_closes_until_another_at() {
        let mut rt = composing();
        type_in(&mut rt, "@fr");
        press(&mut rt, Key::Tab);
        assert_eq!(rt.state.draft.text, "@Freja Lund ");

        type_in(&mut rt, "og @");
        rt.try_click(&format!("mentions-option-{MADS}"))
            .expect("Mads in the list");
        frames(&mut rt);
        assert_eq!(rt.state.draft.text, "@Freja Lund og @Mads Kjær ");
        assert_eq!(rt.state.draft_to_send().1, [FREJA, MADS]);

        type_in(&mut rt, "@");
        assert_eq!(offered(&rt).len(), 3);
        press(&mut rt, Key::Escape);
        assert!(offered(&rt).is_empty(), "Escape closes the list");
        assert_eq!(
            rt.state.draft.text, "@Freja Lund og @Mads Kjær @",
            "and keeps the draft"
        );
        type_in(&mut rt, "m");
        assert!(offered(&rt).is_empty(), "it stays closed for that @");
        type_in(&mut rt, " @");
        assert_eq!(offered(&rt).len(), 3, "a new @ opens it again");
        type_in(&mut rt, "ma");
        assert_eq!(offered(&rt), [MADS]);
    }

    #[test]
    fn pressing_a_mention_opens_that_persons_profile() {
        let mut rt = composing();
        rt.update(|s, _| {
            let ts = s.clock.now;
            s.apply(Update::Message {
                chat: GROUP.into(),
                message: Message {
                    id: "p1".into(),
                    sender: Some(FREJA.into()),
                    text: "Og @4531445566, kom forbi bagefter".into(),
                    mentions: vec![crate::sample::SOREN.into()],
                    ts,
                    status: Status::Delivered,
                    ..Message::default()
                },
            });
        });
        frames(&mut rt);
        assert!(!rt.state.profile.is_open());
        rt.try_click(crate::sample::SOREN)
            .expect("the mention is pressable");
        assert!(rt.state.profile.is_open());
        assert_eq!(rt.state.profile_id(), Some(crate::sample::SOREN));
    }
}
