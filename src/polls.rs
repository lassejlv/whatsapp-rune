//! Polls: what a poll keeps beyond its question (each person's latest answer, and the secret
//! its votes are sealed with), voting in one, and the small form above the composer that
//! makes a new one.
//!
//! A vote travels sealed to its poll: only someone holding the poll's secret can open it. The
//! window keeps the polls, so a vote that arrives is handed here first, and goes back to the
//! connection with its poll's secret to be opened. The answer it holds comes back as an
//! [`Update::Vote`], which is logged like any other change.

use std::collections::VecDeque;

use rune::TextEdit;
use serde::{Deserialize, Serialize};

use crate::backend::Command;
use crate::model::{ChatId, Detail, Kind, ME, Message, State, Status, Update};

/// The most options a poll can have, as WhatsApp allows.
pub const MOST: usize = 12;
/// How many votes for polls that aren't here yet are kept, waiting for their poll.
const WAITING: usize = 100;

/// What a poll's votes are sealed with: the secret it was sent with, and who made it, as
/// WhatsApp addressed them. Every vote is sealed to both.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PollKey {
    /// 32 bytes, base64.
    pub secret: String,
    /// The maker's address as WhatsApp gave it: a phone number's or a hidden one.
    pub creator: String,
}

/// One person's latest answer to a poll.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Vote {
    /// Who answered: an address, or [`ME`] for this account.
    pub who: String,
    /// The options they picked, by place, in order. None when they took their answer back,
    /// which is kept, so an older answer that arrives late doesn't count again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub picked: Vec<u32>,
    /// When they answered, Unix milliseconds.
    pub at: i64,
}

/// A vote as it arrives, still sealed. The connection names the chat and the voter the way
/// the app does, and keeps the voter's address as WhatsApp gave it, which the seal is keyed to.
#[derive(Clone, Debug)]
pub struct Sealed {
    pub chat: ChatId,
    /// The poll it answers.
    pub poll: String,
    /// Who voted, as the app names them, or [`ME`].
    pub who: String,
    pub voter: String,
    pub payload: Vec<u8>,
    pub iv: Vec<u8>,
    /// When it was cast, Unix milliseconds.
    pub at: i64,
}

/// A sealed vote with what opens it: its poll's key and options.
#[derive(Clone, Debug)]
pub struct Opening {
    pub vote: Sealed,
    pub key: PollKey,
    pub options: Vec<String>,
}

/// The window's part of polls: the form being filled in, and votes waiting for their poll.
#[derive(Default)]
pub struct Polls {
    pub form: Option<Form>,
    waiting: VecDeque<Sealed>,
    /// What a field's edits land in when the form closed under them.
    spare: TextEdit,
}

/// Which field of the form.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    Question,
    /// An option, by the number that keys it.
    Option(u32),
}

/// A new poll being written, for one chat.
pub struct Form {
    pub chat: ChatId,
    pub question: TextEdit,
    /// The option fields, each with a number that keys it while others come and go.
    pub options: Vec<(u32, TextEdit)>,
    /// More than one option may be picked.
    pub multiple: bool,
    next: u32,
}

impl Form {
    pub fn new(chat: ChatId) -> Form {
        let mut form = Form {
            chat,
            question: TextEdit::new(""),
            options: Vec::new(),
            multiple: false,
            next: 0,
        };
        form.question.focused = true;
        form.tidy();
        form
    }

    fn add(&mut self) {
        self.next += 1;
        self.options.push((self.next, TextEdit::new("")));
    }

    /// After a change: an emptied option gives way unless it is being typed in, one empty
    /// field waits at the end for the next option (up to [`MOST`]), and there are always two.
    pub fn tidy(&mut self) {
        let mut i = 0;
        while i + 1 < self.options.len() {
            let edit = &self.options[i].1;
            if self.options.len() > 2 && edit.text.trim().is_empty() && !edit.focused {
                self.options.remove(i);
            } else {
                i += 1;
            }
        }
        let full = self
            .options
            .last()
            .is_none_or(|(_, e)| !e.text.trim().is_empty());
        if full && self.options.len() < MOST {
            self.add();
        }
        while self.options.len() < 2 {
            self.add();
        }
    }

    /// The options written so far, trimmed, the empty ones left out.
    fn written(&self) -> Vec<String> {
        self.options
            .iter()
            .map(|(_, e)| e.text.trim().to_owned())
            .filter(|o| !o.is_empty())
            .collect()
    }

    /// Whether two options say the same: WhatsApp tells options apart by their words.
    pub fn repeats(&self) -> bool {
        let written = self.written();
        written
            .iter()
            .enumerate()
            .any(|(i, o)| written[..i].contains(o))
    }

    /// The question and the options, when they make a poll: a question, and at least two
    /// options that differ.
    pub fn ready(&self) -> Option<(String, Vec<String>)> {
        let question = self.question.text.trim();
        let options = self.written();
        let enough = (2..=MOST).contains(&options.len());
        (!question.is_empty() && enough && !self.repeats()).then(|| (question.to_owned(), options))
    }
}

impl Polls {
    /// A field of the open form, to edit; a spare one when the form has closed.
    pub fn field(&mut self, field: Field) -> &mut TextEdit {
        let Polls { form, spare, .. } = self;
        let found = form.as_mut().and_then(|f| match field {
            Field::Question => Some(&mut f.question),
            Field::Option(n) => f
                .options
                .iter_mut()
                .find(|(id, _)| *id == n)
                .map(|(_, e)| e),
        });
        found.unwrap_or(spare)
    }
}

/// How a poll stands.
#[derive(Clone, Debug, PartialEq)]
pub struct Tally {
    /// How many people picked each option.
    pub counts: Vec<u32>,
    /// How many people have answered.
    pub voters: u32,
    /// The options this account picked.
    pub mine: Vec<bool>,
}

impl Tally {
    /// The share of the people who answered that picked an option, from 0 to 1.
    pub fn share(&self, option: usize) -> f32 {
        match (self.voters, self.counts.get(option)) {
            (0, _) | (_, None) => 0.0,
            (voters, Some(count)) => *count as f32 / voters as f32,
        }
    }
}

/// Counts each person's latest answer to a poll with `options` options.
pub fn tally(options: usize, votes: &[Vote]) -> Tally {
    let mut tally = Tally {
        counts: vec![0; options],
        voters: 0,
        mine: vec![false; options],
    };
    for vote in votes {
        let mut counted = false;
        for &option in &vote.picked {
            let Some(count) = tally.counts.get_mut(option as usize) else {
                continue;
            };
            *count += 1;
            counted = true;
            if vote.who == ME {
                tally.mine[option as usize] = true;
            }
        }
        if counted {
            tally.voters += 1;
        }
    }
    tally
}

/// What this account picks after pressing `option`, having picked `mine`: where one may be
/// picked it replaces the answer, and pressing the picked one again takes it back; where
/// more may, it goes on or off, never past `choose`.
pub fn next_answer(mine: &[u32], option: u32, choose: u32) -> Vec<u32> {
    if mine.contains(&option) {
        return mine.iter().copied().filter(|o| *o != option).collect();
    }
    if choose <= 1 {
        return vec![option];
    }
    if mine.len() as u32 >= choose {
        return mine.to_vec();
    }
    let mut picked = mine.to_vec();
    picked.push(option);
    picked.sort_unstable();
    picked
}

/// The options picked, as given by place: each once, in order, only those the poll has.
fn clean(mut picked: Vec<u32>, options: usize) -> Vec<u32> {
    picked.retain(|o| (*o as usize) < options);
    picked.sort_unstable();
    picked.dedup();
    picked
}

impl Detail {
    /// What a copy of this message carries: a poll goes out as a new one, without the old
    /// one's answers or secret.
    pub fn copied(&self) -> Box<Detail> {
        Box::new(match self {
            Detail::Poll {
                options, choose, ..
            } => Detail::Poll {
                options: options.clone(),
                choose: *choose,
                votes: Vec::new(),
                key: None,
            },
            other => other.clone(),
        })
    }
}

/// Moves a person's answer to a poll from one address to another, which turned out to be
/// theirs. True when the message changed.
pub(crate) fn rename_voter(m: &mut Message, from: &str, to: &str) -> bool {
    let Some(Detail::Poll { votes, .. }) = m.detail.as_deref_mut() else {
        return false;
    };
    let Some(i) = votes.iter().position(|v| v.who == from) else {
        return false;
    };
    let moved = votes.remove(i);
    match votes.iter_mut().find(|v| v.who == to) {
        Some(kept) if kept.at >= moved.at => {}
        Some(kept) => {
            *kept = Vote {
                who: to.to_owned(),
                ..moved
            }
        }
        None => votes.push(Vote {
            who: to.to_owned(),
            ..moved
        }),
    }
    true
}

/// Unix milliseconds now, by the system's clock.
fn wall_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

impl State {
    /// A poll to change: its chat's rows are drawn again.
    fn poll_mut(&mut self, chat: &str, id: &str) -> Option<&mut Message> {
        let c = self.chats.get_mut(chat)?;
        c.message(id)?;
        c.revision += 1;
        c.messages
            .iter_mut()
            .rev()
            .find(|m| m.id == id && m.kind == Kind::Poll)
    }

    /// Someone's answer: it replaces the one they gave before, unless that one is newer.
    pub(crate) fn fold_vote(
        &mut self,
        chat: ChatId,
        id: String,
        who: String,
        picked: Vec<u32>,
        at: i64,
    ) {
        let (chat, who) = (self.canon(chat), self.canon(who));
        let Some(m) = self.poll_mut(&chat, &id) else {
            return;
        };
        let Some(Detail::Poll { options, votes, .. }) = m.detail.as_deref_mut() else {
            return;
        };
        let picked = clean(picked, options.len());
        match votes.iter_mut().find(|v| v.who == who) {
            Some(vote) if vote.at > at => {}
            Some(vote) => {
                vote.picked = picked;
                vote.at = at;
            }
            None => votes.push(Vote { who, picked, at }),
        }
    }

    /// The key a poll this device sent seals its votes with.
    pub(crate) fn fold_poll_key(&mut self, chat: ChatId, id: String, key: PollKey) {
        let chat = self.canon(chat);
        if let Some(Detail::Poll { key: kept, .. }) = self
            .poll_mut(&chat, &id)
            .and_then(|m| m.detail.as_deref_mut())
        {
            kept.get_or_insert(key);
        }
    }

    /// Votes that arrived sealed: those whose poll is here go back to be opened with its key;
    /// the rest wait for their poll, a while.
    pub fn votes_came(&mut self, sealed: Vec<Sealed>) {
        let mut opening = Vec::new();
        for mut vote in sealed {
            vote.chat = self.canon(vote.chat);
            let poll = self
                .chats
                .get(&vote.chat)
                .and_then(|c| c.message(&vote.poll))
                .and_then(|m| m.detail.as_deref());
            match poll {
                Some(Detail::Poll {
                    options,
                    key: Some(key),
                    ..
                }) => opening.push(Opening {
                    key: key.clone(),
                    options: options.clone(),
                    vote,
                }),
                _ => {
                    if self.polls.waiting.len() >= WAITING {
                        self.polls.waiting.pop_front();
                    }
                    self.polls.waiting.push_back(vote);
                }
            }
        }
        if !opening.is_empty() {
            self.send(Command::OpenVotes { votes: opening });
        }
    }

    /// After a change to the chats: votes whose poll has come since go to be opened.
    pub(crate) fn open_waiting_votes(&mut self) {
        if self.polls.waiting.is_empty() {
            return;
        }
        let waiting: Vec<Sealed> = std::mem::take(&mut self.polls.waiting).into();
        let ready = waiting.iter().any(|vote| {
            let chat = self.canon(vote.chat.clone());
            self.chats
                .get(&chat)
                .and_then(|c| c.message(&vote.poll))
                .is_some_and(|m| {
                    matches!(m.detail.as_deref(), Some(Detail::Poll { key: Some(_), .. }))
                })
        });
        if ready {
            self.votes_came(waiting);
        } else {
            self.polls.waiting = waiting.into();
        }
    }

    /// Votes in a poll in the open chat (see [`next_answer`]). The bubble shows the answer at
    /// once; a poll that can't be voted in from here does nothing.
    pub fn vote(&mut self, id: &str, option: u32) {
        let Some(chat) = self.selected.clone() else {
            return;
        };
        let Some(m) = self.chats.get(&chat).and_then(|c| c.message(id)) else {
            return;
        };
        if matches!(m.status, Status::Pending | Status::Failed) {
            return;
        }
        let Some(Detail::Poll {
            options,
            choose,
            votes,
            key: Some(key),
        }) = m.detail.as_deref()
        else {
            return;
        };
        if option as usize >= options.len() {
            return;
        }
        let mine = votes.iter().find(|v| v.who == ME);
        let before = mine.map(|v| v.picked.as_slice()).unwrap_or_default();
        let picked = next_answer(before, option, *choose);
        if picked == before {
            return;
        }
        // Later than this account's last answer, whatever the clocks say.
        let at = wall_ms()
            .max(self.clock.now.saturating_mul(1000))
            .max(mine.map_or(0, |v| v.at + 1));
        let names = picked
            .iter()
            .map(|o| options[*o as usize].clone())
            .collect();
        let key = key.clone();
        self.apply(Update::Vote {
            chat: chat.clone(),
            id: id.to_owned(),
            who: ME.to_owned(),
            picked: picked.clone(),
            at,
        });
        self.send(Command::Vote {
            chat,
            id: id.to_owned(),
            key,
            picked,
            names,
            at,
        });
    }

    /// Opens the form for a new poll above the composer of the open chat.
    pub fn open_poll_form(&mut self) {
        let Some(chat) = self.selected.clone() else {
            return;
        };
        self.picker = None;
        self.draft.focused = false;
        self.polls.form = Some(Form::new(chat));
    }

    pub fn close_poll_form(&mut self) {
        if self.polls.form.take().is_some() {
            self.draft.focused = true;
        }
    }

    /// A field of the form changed.
    pub fn poll_typed(&mut self) {
        if let Some(form) = &mut self.polls.form {
            form.tidy();
        }
    }

    pub fn toggle_multiple(&mut self) {
        if let Some(form) = &mut self.polls.form {
            form.multiple = !form.multiple;
        }
    }

    /// Sends the poll the form holds to its chat, when it makes one, and closes the form. It
    /// shows in the chat at once, and can be voted in once WhatsApp has it.
    pub fn create_poll(&mut self) {
        let Some(form) = &self.polls.form else {
            return;
        };
        let Some((question, options)) = form.ready() else {
            return;
        };
        let (chat, multiple) = (form.chat.clone(), form.multiple);
        if !self.chats.contains_key(&chat) {
            return;
        }
        let choose = if multiple { options.len() as u32 } else { 1 };
        let ts = self
            .clock
            .now
            .max(self.chats.get(&chat).map_or(0, |c| c.last_ts()));
        let message = Message {
            id: self.local_id(),
            from_me: true,
            kind: Kind::Poll,
            text: question,
            ts,
            status: Status::Pending,
            detail: Some(Box::new(Detail::Poll {
                options,
                choose,
                votes: Vec::new(),
                key: None,
            })),
            ..Message::default()
        };
        // In a chat whose messages disappear, so does this one, here at least: the poll goes
        // out through the library without a timer of its own.
        let message = self.timed(&chat, message);
        self.close_poll_form();
        self.apply(Update::Message {
            chat: chat.clone(),
            message: message.clone(),
        });
        self.send(Command::Send {
            chat,
            message,
            again: false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::{ASTRID, GROUP, MADS, linked};

    fn vote(who: &str, picked: &[u32], at: i64) -> Vote {
        Vote {
            who: who.into(),
            picked: picked.to_vec(),
            at,
        }
    }

    /// A poll of Mads's in the group: three options, `choose` of them to pick.
    fn with_poll(choose: u32) -> State {
        let mut state = linked();
        let now = state.clock.now;
        state.apply(Update::Message {
            chat: GROUP.into(),
            message: Message {
                id: "poll".into(),
                sender: Some(MADS.into()),
                kind: Kind::Poll,
                text: "Hvor skal vi spise?".into(),
                ts: now,
                status: Status::Delivered,
                detail: Some(Box::new(Detail::Poll {
                    options: vec!["Pixie".into(), "Kaffe".into(), "Hjemme".into()],
                    choose,
                    votes: Vec::new(),
                    key: Some(PollKey {
                        secret: crate::pictures::to_base64(&[7; 32]),
                        creator: MADS.into(),
                    }),
                })),
                ..Message::default()
            },
        });
        state
    }

    fn votes_of(state: &State) -> Vec<Vote> {
        match state.chats[GROUP]
            .message("poll")
            .unwrap()
            .detail
            .as_deref()
        {
            Some(Detail::Poll { votes, .. }) => votes.clone(),
            _ => panic!("a poll"),
        }
    }

    fn mine(state: &State) -> Vec<u32> {
        votes_of(state)
            .into_iter()
            .find(|v| v.who == ME)
            .map(|v| v.picked)
            .unwrap_or_default()
    }

    #[test]
    fn a_single_choice_poll_counts_each_persons_answer_once() {
        let votes = [
            vote(MADS, &[1], 1),
            vote(ASTRID, &[1], 2),
            vote(ME, &[0], 3),
            vote("4528901234@s.whatsapp.net", &[], 4),
        ];
        let tally = tally(3, &votes);
        assert_eq!(tally.counts, vec![1, 2, 0]);
        assert_eq!(tally.voters, 3, "a taken-back answer isn't counted");
        assert_eq!(tally.mine, vec![true, false, false]);
        assert!((tally.share(1) - 2.0 / 3.0).abs() < 1e-6);
        assert_eq!(tally.share(2), 0.0);
        assert_eq!(tally.share(9), 0.0, "an option the poll hasn't");
    }

    #[test]
    fn a_multiple_choice_poll_counts_every_option_picked() {
        let votes = [
            vote(MADS, &[0, 1, 2], 1),
            vote(ASTRID, &[1], 2),
            vote(ME, &[1, 2, 7], 3),
        ];
        let counted = tally(3, &votes);
        assert_eq!(counted.counts, vec![1, 3, 2]);
        assert_eq!(counted.voters, 3);
        assert_eq!(counted.mine, vec![false, true, true]);
        assert_eq!(counted.share(1), 1.0, "everyone picked it");
        assert_eq!(tally(3, &[]).share(0), 0.0, "no answers yet");
    }

    #[test]
    fn an_answer_goes_on_off_or_replaces_as_the_poll_allows() {
        assert_eq!(next_answer(&[], 1, 1), vec![1]);
        assert_eq!(next_answer(&[1], 2, 1), vec![2], "one replaces the other");
        assert_eq!(next_answer(&[1], 1, 1), Vec::<u32>::new(), "taken back");
        assert_eq!(next_answer(&[2], 0, 3), vec![0, 2], "more go on");
        assert_eq!(next_answer(&[0, 2], 2, 3), vec![0], "and off");
        assert_eq!(
            next_answer(&[0, 2], 1, 2),
            vec![0, 2],
            "never past the limit"
        );
    }

    #[test]
    fn the_latest_answer_replaces_the_earlier_one() {
        let mut state = with_poll(1);
        let cast = |s: &mut State, who: &str, picked: &[u32], at: i64| {
            s.apply(Update::Vote {
                chat: GROUP.into(),
                id: "poll".into(),
                who: who.into(),
                picked: picked.to_vec(),
                at,
            })
        };
        cast(&mut state, MADS, &[0], 1_000);
        cast(&mut state, MADS, &[2], 2_000);
        assert_eq!(votes_of(&state), vec![vote(MADS, &[2], 2_000)]);
        cast(&mut state, MADS, &[1], 1_500);
        assert_eq!(
            votes_of(&state),
            vec![vote(MADS, &[2], 2_000)],
            "an older answer arriving late changes nothing"
        );
        cast(&mut state, MADS, &[], 3_000);
        cast(&mut state, MADS, &[0], 2_500);
        assert_eq!(
            tally(3, &votes_of(&state)).voters,
            0,
            "taken back, and the older one doesn't return"
        );
        cast(&mut state, ME, &[1, 1, 9], 4_000);
        assert_eq!(
            mine(&state),
            vec![1],
            "each option once, only those there are"
        );

        // The answers are kept: a relaunch replays the same poll.
        let mut again = State::new();
        again.restore(state.snapshot());
        assert_eq!(votes_of(&again), votes_of(&state));
    }

    #[test]
    fn an_answer_follows_its_voter_to_their_phone_number() {
        let mut state = with_poll(1);
        let hidden = "81234567890123@lid";
        state.apply(Update::Vote {
            chat: GROUP.into(),
            id: "poll".into(),
            who: hidden.into(),
            picked: vec![2],
            at: 5,
        });
        state.apply(Update::Alias {
            from: hidden.into(),
            to: ASTRID.into(),
        });
        assert_eq!(votes_of(&state), vec![vote(ASTRID, &[2], 5)]);
    }

    #[test]
    fn a_vote_waits_for_its_poll() {
        let mut state = linked();
        let sealed = Sealed {
            chat: GROUP.into(),
            poll: "poll".into(),
            who: MADS.into(),
            voter: MADS.into(),
            payload: vec![1; 20],
            iv: vec![2; 12],
            at: 1,
        };
        state.votes_came(vec![sealed]);
        assert_eq!(state.polls.waiting.len(), 1, "the poll isn't here yet");
        let mut later = with_poll(1);
        later.polls.waiting = std::mem::take(&mut state.polls.waiting);
        later.open_waiting_votes();
        assert!(later.polls.waiting.is_empty(), "sent to be opened");
    }

    #[test]
    fn a_forwarded_poll_is_a_new_one() {
        let mut state = with_poll(1);
        state.apply(Update::Vote {
            chat: GROUP.into(),
            id: "poll".into(),
            who: MADS.into(),
            picked: vec![0],
            at: 1,
        });
        let copied = state.chats[GROUP]
            .message("poll")
            .unwrap()
            .detail
            .as_deref()
            .unwrap()
            .copied();
        assert_eq!(
            *copied,
            Detail::Poll {
                options: vec!["Pixie".into(), "Kaffe".into(), "Hjemme".into()],
                choose: 1,
                votes: Vec::new(),
                key: None,
            }
        );
    }

    #[test]
    fn the_form_needs_a_question_and_two_different_options() {
        let mut form = Form::new(ASTRID.into());
        assert_eq!(form.options.len(), 2, "it starts with two");
        assert!(form.ready().is_none());
        let write = |form: &mut Form, i: usize, words: &str| {
            form.options[i].1 = TextEdit::new(words);
            form.tidy();
        };
        form.question = TextEdit::new("  Hvornår?  ");
        write(&mut form, 0, "Lørdag");
        assert!(form.ready().is_none(), "one option isn't a poll");
        assert_eq!(form.options.len(), 2);
        write(&mut form, 1, "Søndag");
        assert_eq!(form.options.len(), 3, "typing in the last adds one");
        assert_eq!(
            form.ready(),
            Some(("Hvornår?".into(), vec!["Lørdag".into(), "Søndag".into()]))
        );
        write(&mut form, 2, " lørdag ");
        write(&mut form, 3, "Lørdag");
        assert!(form.repeats());
        assert!(form.ready().is_none(), "two options say the same");
        write(&mut form, 3, "");
        assert_eq!(form.options.len(), 4, "an empty one waits at the end");
        // An emptied option gives way once it isn't being typed in.
        write(&mut form, 0, "");
        assert_eq!(form.options[0].1.text, "Søndag");
        assert_eq!(form.options.len(), 3);
        form.question = TextEdit::new(" ");
        assert!(form.ready().is_none(), "a question is needed");

        let mut full = Form::new(ASTRID.into());
        for i in 0..MOST {
            write(&mut full, i, &format!("Mulighed {i}"));
        }
        assert_eq!(full.options.len(), MOST, "no more than twelve");
        full.question = TextEdit::new("Hvilken?");
        assert_eq!(full.ready().map(|(_, o)| o.len()), Some(MOST));
    }

    fn runtime(state: State) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt
    }

    #[test]
    fn clicking_an_option_votes() {
        let mut state = with_poll(1);
        state.select(GROUP);
        let mut rt = runtime(state);
        let option = |i: usize| format!("msg-poll/line/stack/bubble/poll/options/option-{i}");
        rt.try_click(&option(1)).expect("the second option");
        assert_eq!(mine(&rt.state), vec![1]);
        rt.try_click(&option(2)).expect("the third option");
        assert_eq!(mine(&rt.state), vec![2], "one replaces the other");
        rt.try_click(&option(2)).expect("the third option again");
        assert_eq!(mine(&rt.state), Vec::<u32>::new(), "taken back");

        let mut state = with_poll(3);
        state.select(GROUP);
        let mut rt = runtime(state);
        rt.try_click(&option(0)).expect("the first option");
        rt.try_click(&option(2)).expect("the third option");
        assert_eq!(mine(&rt.state), vec![0, 2], "both are picked");
        rt.try_click(&option(0)).expect("the first option again");
        assert_eq!(mine(&rt.state), vec![2]);
    }

    #[test]
    fn a_poll_without_its_secret_cant_be_voted_in() {
        let mut state = with_poll(1);
        if let Some(Detail::Poll { key, .. }) = state
            .poll_mut(GROUP, "poll")
            .and_then(|m| m.detail.as_deref_mut())
        {
            *key = None;
        }
        state.select(GROUP);
        state.vote("poll", 0);
        assert!(votes_of(&state).is_empty());
    }

    #[test]
    fn the_attach_menu_opens_the_poll_form_and_create_sends_the_poll() {
        let mut state = linked();
        state.select(ASTRID);
        let mut rt = runtime(state);
        rt.try_click("attach").expect("the attach button");
        let menu = rt.popup_menu().expect("the attach menu");
        assert!(menu.find("files").is_some());
        assert!(menu.find("poll").is_some());
        rt.resolve_popup(Some("poll")).expect("the menu answers");
        rt.frame(1.0 / 60.0);
        assert!(rt.find("poll-form").is_some(), "the form opens");
        assert!(rt.state.polls.form.as_ref().unwrap().question.focused);

        rt.try_click("poll-create").expect("the create button");
        assert!(rt.state.polls.form.is_some(), "nothing to create yet");

        rt.update(|s, _| {
            let form = s.polls.form.as_mut().unwrap();
            form.question = TextEdit::new("Hvornår ses vi?");
            form.options[0].1 = TextEdit::new("Tirsdag");
            form.options[1].1 = TextEdit::new("Onsdag");
            s.poll_typed();
        });
        rt.try_click("poll-multiple").expect("the switch");
        rt.try_click("poll-create").expect("the create button");
        assert!(rt.state.polls.form.is_none(), "the form closes");
        let last = rt.state.chats[ASTRID].last().expect("the poll").clone();
        assert_eq!(
            (last.kind, last.text.as_str(), last.status, last.from_me),
            (Kind::Poll, "Hvornår ses vi?", Status::Pending, true)
        );
        assert_eq!(
            last.detail.as_deref(),
            Some(&Detail::Poll {
                options: vec!["Tirsdag".into(), "Onsdag".into()],
                choose: 2,
                votes: Vec::new(),
                key: None,
            })
        );
        rt.frame(1.0 / 60.0);
        assert!(
            rt.find(&format!("msg-{}/line/stack/bubble/poll", last.id))
                .is_some(),
            "drawn as a poll at once"
        );

        // The key comes once WhatsApp has it, and the poll can be voted in.
        rt.update(|s, _| {
            s.apply(Update::Sent {
                chat: ASTRID.into(),
                local: last.id.clone(),
                id: "3EB0POLL".into(),
                ts: 0,
            });
            s.apply(Update::PollKey {
                chat: ASTRID.into(),
                id: "3EB0POLL".into(),
                key: PollKey {
                    secret: crate::pictures::to_base64(&[1; 32]),
                    creator: "4529384756@s.whatsapp.net".into(),
                },
            });
        });
        rt.try_click("msg-3EB0POLL/line/stack/bubble/poll/options/option-1")
            .expect("an option of the sent poll");
        let sent = rt.state.chats[ASTRID].message("3EB0POLL").unwrap();
        let Some(Detail::Poll { votes, .. }) = sent.detail.as_deref() else {
            panic!("a poll");
        };
        assert_eq!(
            votes.iter().map(|v| v.picked.clone()).collect::<Vec<_>>(),
            vec![vec![1]]
        );
    }

    #[test]
    fn cancel_or_escape_closes_the_poll_form() {
        let mut state = linked();
        state.select(ASTRID);
        state.open_poll_form();
        let mut rt = runtime(state);
        assert!(rt.find("poll-form").is_some());
        rt.try_click("poll-cancel").expect("the cancel button");
        assert!(rt.state.polls.form.is_none());
        assert!(rt.find("poll-form").is_none());

        rt.update(|s, _| s.open_poll_form());
        let escape = rune::KeyEvent {
            key: rune::Key::Escape,
            mods: Default::default(),
        };
        rt.update(|s, tx| assert!(crate::on_key(s, &escape, tx)));
        assert!(rt.state.polls.form.is_none(), "Escape closes it too");
        assert_eq!(rt.state.selected.as_deref(), Some(ASTRID), "the chat stays");
    }
}
