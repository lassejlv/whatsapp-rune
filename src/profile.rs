//! Profiles: the panel beside a conversation that shows who a chat or a person is, and what
//! this person changed about them here. A nickname and an avatar colour stay on this computer;
//! WhatsApp never hears of them.

use rune::TextEdit;

use crate::model::{Custom, ME, State, Update};

/// How many identity colours there are to choose from.
pub const HUES: u8 = 12;

impl State {
    /// Who the profile panel shows: the person chosen in a group, else the open chat.
    pub fn profile_id(&self) -> Option<&str> {
        self.profile_of.as_deref().or(self.selected.as_deref())
    }

    /// Opens the panel on the open chat, or closes it when that is what it shows.
    pub fn toggle_profile(&mut self) {
        if self.profile.is_open() && self.profile_of.is_none() {
            self.close_profile();
        } else if self.selected.is_some() {
            self.profile_of = None;
            self.load_nickname();
            self.profile.set_open(true);
        }
    }

    /// Opens the panel on a person: someone who wrote in a group, say.
    pub fn open_profile(&mut self, id: &str) {
        if id == ME || self.me.as_ref().is_some_and(|(me, _)| me == id) {
            return;
        }
        self.profile_of = (self.selected.as_deref() != Some(id)).then(|| id.to_owned());
        self.load_nickname();
        self.profile.set_open(true);
    }

    pub fn close_profile(&mut self) {
        self.profile.set_open(false);
        self.profile_of = None;
        self.nickname.focused = false;
    }

    /// Puts the shown profile's nickname in the field.
    pub fn load_nickname(&mut self) {
        let nickname = self
            .profile_id()
            .and_then(|id| self.nickname_of(id))
            .unwrap_or_default()
            .to_owned();
        self.nickname = TextEdit::new(nickname);
    }

    /// The nickname field changed: the name changes everywhere at once.
    pub fn nickname_typed(&mut self) {
        let Some(id) = self.profile_id().map(str::to_owned) else {
            return;
        };
        let typed = self.nickname.text.trim().to_owned();
        self.customize(&id, |c| c.nickname = (!typed.is_empty()).then_some(typed));
    }

    /// Gives a chat or a person one of the identity colours.
    pub fn set_hue(&mut self, id: &str, hue: Option<u8>) {
        let hue = hue.filter(|h| *h < HUES);
        self.customize(id, |c| c.hue = hue);
    }

    /// Takes back every change made here, so the name and colour are WhatsApp's again.
    pub fn reset_custom(&mut self, id: &str) {
        self.customize(id, |c| *c = Custom::default());
        if self.profile_id() == Some(id) {
            self.nickname = TextEdit::new("");
        }
    }

    fn customize(&mut self, id: &str, change: impl FnOnce(&mut Custom)) {
        let mut custom = self.custom.get(id).cloned().unwrap_or_default();
        change(&mut custom);
        if self.custom.get(id).cloned().unwrap_or_default() == custom {
            return;
        }
        let update = Update::Custom {
            id: id.to_owned(),
            nickname: custom.nickname,
            hue: custom.hue,
        };
        if let Some(store) = &self.store {
            store.append(vec![update.clone()]);
        }
        self.apply(update);
    }

    /// The people in a group: all of them once its members are known, else those who wrote
    /// in it, latest first.
    pub fn people_in(&self, chat: &str) -> Vec<String> {
        if let Some(people) = self.group_people(chat) {
            return people;
        }
        let Some(chat) = self.chats.get(chat) else {
            return Vec::new();
        };
        let me = self.me.as_ref().map(|(id, _)| id.as_str());
        let mut people: Vec<String> = Vec::new();
        for m in chat.messages.iter().rev().filter(|m| !m.from_me) {
            if let Some(sender) = &m.sender
                && sender != ME
                && Some(sender.as_str()) != me
                && !people.contains(sender)
            {
                people.push(sender.clone());
            }
        }
        people
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{State, Update};
    use crate::sample::{ASTRID, GROUP, MADS, linked};

    #[test]
    fn a_nickname_is_shown_everywhere_and_searched_by_both_names() {
        let mut state = linked();
        state.select(ASTRID);
        state.toggle_profile();
        assert!(state.profile.is_open());
        state.nickname = rune::TextEdit::new("  Søs  ");
        state.nickname_typed();
        assert_eq!(state.chat_name(&state.chats[ASTRID]), "Søs");
        assert_eq!(state.person(ASTRID), "Søs");
        assert_eq!(state.whatsapp_name(ASTRID), "Astrid Holm");

        for query in ["søs", "astrid"] {
            state.search = rune::TextEdit::new(query);
            let found: Vec<&str> = state.visible().iter().map(|c| c.id.as_str()).collect();
            assert!(found.contains(&ASTRID), "{query} finds the chat");
        }
        state.search = rune::TextEdit::new("");

        // An empty field gives the WhatsApp name back.
        state.nickname = rune::TextEdit::new(" ");
        state.nickname_typed();
        assert_eq!(state.chat_name(&state.chats[ASTRID]), "Astrid Holm");
        assert!(state.custom.is_empty());
    }

    #[test]
    fn customizations_survive_a_relaunch_follow_an_alias_and_go_with_a_logout() {
        let mut state = linked();
        state.set_hue(MADS, Some(4));
        state.open_profile(MADS);
        state.nickname = rune::TextEdit::new("Løbe-Mads");
        state.nickname_typed();
        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        assert_eq!(relaunched.person(MADS), "Løbe-Mads");
        assert_eq!(relaunched.custom[MADS].hue, Some(4));

        let hidden = "55566677788@lid";
        let mut state = linked();
        state.apply(Update::Custom {
            id: hidden.into(),
            nickname: Some("Ukendt løber".into()),
            hue: None,
        });
        state.apply(Update::Alias {
            from: hidden.into(),
            to: MADS.into(),
        });
        assert_eq!(
            state.person(MADS),
            "Ukendt løber",
            "the nickname follows the person"
        );
        state.reset();
        assert!(state.custom.is_empty());
    }

    #[test]
    fn a_group_lists_who_wrote_and_their_profiles_open_in_the_panel() {
        let mut state = linked();
        state.select(GROUP);
        let people = state.people_in(GROUP);
        assert!(people.contains(&MADS.to_owned()));
        state.open_profile(MADS);
        assert_eq!(state.profile_id(), Some(MADS));
        assert!(state.profile.is_open());
        // Opening another chat shows that chat instead.
        state.select(ASTRID);
        assert_eq!(state.profile_id(), Some(ASTRID));
        state.toggle_profile();
        assert!(!state.profile.is_open());
    }

    #[test]
    fn resetting_gives_back_the_whatsapp_name_and_colour() {
        let mut state = linked();
        state.select(ASTRID);
        state.toggle_profile();
        state.set_hue(ASTRID, Some(2));
        state.nickname = rune::TextEdit::new("Søs");
        state.nickname_typed();
        state.reset_custom(ASTRID);
        assert!(state.custom.is_empty());
        assert!(state.nickname.text.is_empty());
        assert_eq!(state.chat_name(&state.chats[ASTRID]), "Astrid Holm");
    }
}
