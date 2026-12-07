//! Groups as the window keeps them: who is in one and who runs it, what this account may
//! change there, the pickers that make a group or add people to one, and the quiet lines that
//! say what happened. The connection carries every change out (see `backend::groups`) and
//! tells the window what WhatsApp says back.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rune::{TextEdit, Tx};
use serde::{Deserialize, Serialize};

use crate::backend::Command;
use crate::model::{self, ChatId, Detail, Kind, ME, Message, State, Status, Update};

/// How long "Copied" shows after the invite link was copied.
const COPIED_FOR: Duration = Duration::from_millis(1500);
/// Opening a group asks for its members again once this many seconds have passed.
const FRESH: i64 = 60;
/// The same line about a group this many seconds apart is one change told twice: by this
/// device, and by WhatsApp.
const TWICE: i64 = 300;
/// How many people the picker lists at once.
const LISTED: usize = 200;
/// The longest group name and description WhatsApp takes, in characters.
pub const NAME_MAX: usize = 100;
pub const ABOUT_MAX: usize = 2048;
/// Where the picture picked for a new group is decoded, among the avatars.
pub const NEW_PICTURE: &str = "new-group";

/// What a member may do in a group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    #[default]
    Member,
    Admin,
    /// The admin who made the group, whom other admins can't remove.
    Creator,
}

impl Role {
    pub fn is_admin(self) -> bool {
        self != Role::Member
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub id: String,
    #[serde(default)]
    pub role: Role,
}

/// A group's members and settings, as WhatsApp last said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    #[serde(default)]
    pub members: Vec<Member>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Only admins may change the name, the description and the picture.
    #[serde(default)]
    pub locked: bool,
    /// Everyone may add people, not only admins.
    #[serde(default)]
    pub open: bool,
    /// How many people WhatsApp counts: a very big group's list may not carry them all.
    #[serde(default)]
    pub size: u32,
}

impl Group {
    pub fn member(&self, id: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.id == id)
    }

    pub fn count(&self) -> usize {
        self.members.len().max(self.size as usize)
    }
}

/// Something that changed in a group, as a line in its chat tells it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "lowercase")]
pub enum Change {
    Created,
    Added {
        who: Vec<String>,
    },
    /// Joined with the group's invite link.
    Joined {
        who: Vec<String>,
    },
    Removed {
        who: Vec<String>,
    },
    Left {
        who: Vec<String>,
    },
    Promoted {
        who: Vec<String>,
    },
    Demoted {
        who: Vec<String>,
    },
    Renamed {
        name: String,
    },
    Described,
    Picture {
        removed: bool,
    },
}

impl Change {
    /// The people the change is about.
    fn who_mut(&mut self) -> Option<&mut Vec<String>> {
        match self {
            Change::Added { who }
            | Change::Joined { who }
            | Change::Removed { who }
            | Change::Left { who }
            | Change::Promoted { who }
            | Change::Demoted { who } => Some(who),
            _ => None,
        }
    }
}

/// An info line about a group: who did what.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    pub change: Change,
}

/// What the window asks the connection to do with groups.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Ask for a group's members, roles, name and description.
    Fetch {
        chat: ChatId,
    },
    /// Make a group with these people, named, and with a picture if one was picked. `local`
    /// is the window's id for it until WhatsApp gives it one.
    Create {
        local: String,
        name: String,
        people: Vec<String>,
        picture: Option<PathBuf>,
    },
    Rename {
        chat: ChatId,
        name: String,
    },
    /// Set the description, or (empty) take it away.
    Describe {
        chat: ChatId,
        text: String,
    },
    Picture {
        chat: ChatId,
        path: PathBuf,
    },
    Members {
        chat: ChatId,
        change: Membership,
        people: Vec<String>,
    },
    Leave {
        chat: ChatId,
    },
    /// Ask for the invite link, or for a new one that replaces it.
    Invite {
        chat: ChatId,
        reset: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Membership {
    Add,
    Remove,
    Promote,
    Demote,
}

/// A group as fetched: its members by the addresses the app uses, its name, and the hidden
/// addresses that turned out to be phone numbers on the way.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fetched {
    pub group: Group,
    pub name: Option<String>,
    pub aliases: Vec<(String, String)>,
}

/// Where the picker over the window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Choosing people.
    People,
    /// Naming a new group and giving it a picture.
    Details,
    /// Waiting for WhatsApp to make it.
    Creating,
}

/// The picker that makes a group, or adds people to one.
pub struct Flow {
    /// The group people are added to; `None` while making a new one.
    pub to: Option<ChatId>,
    pub step: Step,
    /// The people chosen, in the order they were.
    pub picked: Vec<String>,
    pub picture: Option<PathBuf>,
    /// The last try to make the group failed.
    pub failed: bool,
    local: Option<String>,
}

impl Flow {
    fn new(to: Option<ChatId>) -> Flow {
        Flow {
            to,
            step: Step::People,
            picked: Vec::new(),
            picture: None,
            failed: false,
            local: None,
        }
    }
}

/// What the window is doing to groups right now. Nothing here is logged.
#[derive(Default)]
pub struct Desk {
    pub flow: Option<Flow>,
    /// The picker's search field, and the new group's name.
    pub search: TextEdit,
    pub name: TextEdit,
    /// The group whose name is being changed in the profile panel, and the field it is typed in.
    pub renaming: Option<ChatId>,
    pub title: TextEdit,
    /// The group whose description is being changed, and its field.
    pub describing: Option<ChatId>,
    pub about: TextEdit,
    /// Invite links asked for this session, by group.
    pub links: HashMap<ChatId, String>,
    /// The group whose link is copied as soon as it arrives.
    pub copying: Option<ChatId>,
    /// The group whose link was just copied, and when.
    pub copied: Option<(ChatId, Instant)>,
    /// When each group's members were last asked for, Unix seconds.
    fetched: HashMap<ChatId, i64>,
}

/// "Astrid", "Astrid and Mads", "Astrid, Mads and Freja", "Astrid, Mads and 3 others".
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] if names.len() <= 3 => format!("{} and {last}", first.join(", ")),
        [a, b, rest @ ..] => format!("{a}, {b} and {} others", rest.len()),
    }
}

/// The words with their first letter as a sentence starts.
fn capital(words: String) -> String {
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => words,
    }
}

/// Whether two addresses are one account, whatever device they name.
fn same_account(a: &str, b: &str) -> bool {
    let server = |id: &str| id.split_once('@').map(|(_, s)| s.to_owned());
    model::user_part(a) == model::user_part(b) && server(a) == server(b)
}

impl State {
    pub fn group(&self, chat: &str) -> Option<&Group> {
        self.groups.get(chat)
    }

    /// Whether an address is this account's.
    pub fn is_me(&self, id: &str) -> bool {
        id == ME || self.me.as_ref().is_some_and(|(me, _)| same_account(me, id))
    }

    /// This account's place in a group: `None` when it isn't in it, or nothing is known yet.
    pub fn my_role(&self, chat: &str) -> Option<Role> {
        let group = self.group(chat)?;
        group
            .members
            .iter()
            .find(|m| self.is_me(&m.id))
            .map(|m| m.role)
    }

    /// Whether this account left a group, or was removed from it: its members are known and
    /// this account isn't one of them.
    pub fn left_group(&self, chat: &str) -> bool {
        self.group(chat).is_some_and(|g| !g.members.is_empty()) && self.my_role(chat).is_none()
    }

    pub fn is_group_admin(&self, chat: &str) -> bool {
        self.my_role(chat).is_some_and(Role::is_admin)
    }

    /// Whether this account may change the group's name, description and picture: admins
    /// may, and everyone else while the group isn't locked to admins.
    pub fn can_edit_group(&self, chat: &str) -> bool {
        match (self.group(chat), self.my_role(chat)) {
            (Some(group), Some(role)) => role.is_admin() || !group.locked,
            _ => false,
        }
    }

    /// Whether this account may add people: admins may, and everyone when the group lets them.
    pub fn can_add_people(&self, chat: &str) -> bool {
        match (self.group(chat), self.my_role(chat)) {
            (Some(group), Some(role)) => role.is_admin() || group.open,
            _ => false,
        }
    }

    /// Whether this account may make someone an admin, take that back, or remove them: only an
    /// admin may, never to themselves, and only the creator may to the creator.
    pub fn can_manage(&self, chat: &str, who: &str) -> bool {
        let (Some(group), Some(mine)) = (self.group(chat), self.my_role(chat)) else {
            return false;
        };
        if !mine.is_admin() || self.is_me(who) {
            return false;
        }
        group
            .member(who)
            .is_some_and(|m| m.role != Role::Creator || mine == Role::Creator)
    }

    /// The muted line under a group's name in its profile.
    pub fn group_line(&self, chat: &str) -> String {
        match self.group(chat) {
            None => "Group".to_owned(),
            Some(_) if self.my_role(chat).is_none() => "You're not in this group".to_owned(),
            Some(group) => match group.count() {
                1 => "1 member".to_owned(),
                n => format!("{n} members"),
            },
        }
    }

    /// Everyone in a group but this account, when its members are known: who wrote lately
    /// first, then the rest by name.
    pub fn group_people(&self, chat: &str) -> Option<Vec<String>> {
        let group = self.group(chat)?;
        let mut people: Vec<String> = Vec::new();
        if let Some(c) = self.chats.get(chat) {
            for m in c
                .messages
                .iter()
                .rev()
                .filter(|m| !m.from_me && !m.is_info())
            {
                if let Some(sender) = &m.sender
                    && group.member(sender).is_some()
                    && !self.is_me(sender)
                    && !people.contains(sender)
                {
                    people.push(sender.clone());
                }
            }
        }
        let wrote: HashSet<String> = people.iter().cloned().collect();
        let mut rest: Vec<(String, &str)> = group
            .members
            .iter()
            .filter(|m| !self.is_me(&m.id) && !wrote.contains(&m.id))
            .map(|m| (self.person(&m.id).to_lowercase(), m.id.as_str()))
            .collect();
        rest.sort();
        people.extend(rest.into_iter().map(|(_, id)| id.to_owned()));
        Some(people)
    }

    /// A group was opened: its members are asked for, unless they were just now.
    pub(crate) fn group_opened(&mut self, chat: &str) {
        if !model::is_group(chat) {
            return;
        }
        self.group_desk.renaming = None;
        self.group_desk.describing = None;
        let now = self.clock.now;
        if self
            .group_desk
            .fetched
            .get(chat)
            .is_some_and(|at| now - at < FRESH)
        {
            return;
        }
        self.fetch_group(chat);
    }

    /// WhatsApp says a group changed: a group the window keeps or shows is asked for again.
    pub fn group_changed(&mut self, chat: &str) {
        // A group this account was just added to has no name here yet.
        let nameless = self.chats.get(chat).is_none_or(|c| c.name.is_none());
        if self.groups.contains_key(chat) || self.selected.as_deref() == Some(chat) || nameless {
            self.fetch_group(chat);
        }
    }

    fn fetch_group(&mut self, chat: &str) {
        self.group_desk
            .fetched
            .insert(chat.to_owned(), self.clock.now);
        self.send(Command::Group(Action::Fetch {
            chat: chat.to_owned(),
        }));
    }

    /// Logs updates made here, so a relaunch finds them, and folds them in.
    fn record(&mut self, updates: Vec<Update>) {
        if updates.is_empty() {
            return;
        }
        if let Some(store) = &self.store {
            store.append(updates.clone());
        }
        self.apply_all(updates);
    }

    /// What WhatsApp says a group is now. Only what changed is logged.
    pub fn group_fetched(&mut self, chat: &str, fetched: Fetched) {
        self.group_desk
            .fetched
            .insert(chat.to_owned(), self.clock.now);
        let aliases = fetched
            .aliases
            .into_iter()
            .filter(|(from, to)| from != to && self.aliases.get(from) != Some(to))
            .map(|(from, to)| Update::Alias { from, to })
            .collect();
        self.record(aliases);
        let group = self.canon_group(fetched.group);
        let mut updates = Vec::new();
        if self.groups.get(chat) != Some(&group) {
            updates.push(Update::Group {
                id: chat.to_owned(),
                group,
            });
        }
        let known = self.chats.get(chat).and_then(|c| c.name.as_ref());
        if let Some(name) = fetched
            .name
            .filter(|n| !n.trim().is_empty() && Some(n) != known)
        {
            updates.push(Update::Chat {
                id: chat.to_owned(),
                name: Some(name),
                unread: None,
            });
        }
        self.record(updates);
    }

    /// Each member under the address everything about them is kept under, once.
    fn canon_group(&self, mut group: Group) -> Group {
        for m in &mut group.members {
            if let Some(to) = self.aliases.get(&m.id) {
                m.id = to.clone();
            }
        }
        let mut seen = HashSet::new();
        group.members.retain(|m| seen.insert(m.id.clone()));
        group
    }

    pub(crate) fn fold_group(&mut self, id: String, group: Group) {
        let group = self.canon_group(group);
        self.groups.insert(id, group);
    }

    /// A hidden address turned out to be a phone number's: members follow.
    pub(crate) fn alias_members(&mut self, from: &str, to: &str) {
        for group in self.groups.values_mut() {
            if group.members.iter().any(|m| m.id == from) {
                for m in &mut group.members {
                    if m.id == from {
                        m.id = to.to_owned();
                    }
                }
                let mut seen = HashSet::new();
                group.members.retain(|m| seen.insert(m.id.clone()));
            }
        }
    }

    /// The groups as updates, for the compacted log.
    pub(crate) fn group_snapshot(&self) -> Vec<Update> {
        self.groups
            .iter()
            .map(|(id, group)| Update::Group {
                id: id.clone(),
                group: group.clone(),
            })
            .collect()
    }

    /// Folds in something that changed in a group: its members follow, and the line that says
    /// so comes back, unless the chat already has it.
    pub(crate) fn group_event(
        &mut self,
        chat: &str,
        id: String,
        ts: i64,
        by: Option<String>,
        mut change: Change,
    ) -> Option<Message> {
        let canon = |id: &mut String| {
            if let Some(to) = self.aliases.get(id.as_str()) {
                *id = to.clone();
            }
        };
        let mut by = by;
        if let Some(by) = &mut by {
            canon(by);
        }
        if let Some(who) = change.who_mut() {
            who.iter_mut().for_each(canon);
        }
        if let Some(group) = self.groups.get_mut(chat) {
            follow(group, &change);
        }
        let note = Note { by, change };
        let told = self.chats.get(chat).is_some_and(|c| {
            c.messages.iter().rev().take(40).any(|m| {
                m.id == id
                    || (m.ts - ts).abs() <= TWICE
                        && matches!(m.detail.as_deref(), Some(Detail::Group(n)) if self.same_note(n, &note))
            })
        });
        if told {
            return None;
        }
        let from_me = note.by.as_deref().is_some_and(|b| self.is_me(b));
        Some(Message {
            id,
            from_me,
            kind: Kind::Info,
            ts,
            status: Status::Sent,
            detail: Some(Box::new(Detail::Group(note))),
            ..Message::default()
        })
    }

    /// Whether two lines say the same: this account's own address and [`ME`] are one.
    fn same_note(&self, a: &Note, b: &Note) -> bool {
        let by = match (a.by.as_deref(), b.by.as_deref()) {
            (Some(x), Some(y)) => x == y || self.is_me(x) && self.is_me(y),
            (x, y) => x == y,
        };
        by && a.change == b.change
    }

    /// The words of a line about a group.
    pub fn note_words(&self, note: &Note) -> String {
        // A line keeps the addresses it was told with; a hidden one may have a number by now.
        let named = |id: &String| {
            let id = self.aliases.get(id).unwrap_or(id);
            if self.is_me(id) {
                "you".to_owned()
            } else {
                self.person(id)
            }
        };
        let names = |who: &[String]| listed(&who.iter().map(named).collect::<Vec<_>>());
        // "is" for one person, "are" for several or for this account.
        let many = |who: &[String]| who.len() > 1 || who.first().is_some_and(|w| self.is_me(w));
        let by = note.by.as_ref().map(|b| capital(named(b)));
        let alone = |who: &[String]| match (&note.by, who) {
            (Some(by), [one]) => by == one,
            _ => false,
        };
        match (&note.change, by) {
            (Change::Created, Some(by)) => format!("{by} created this group"),
            (Change::Created, None) => "This group was created".to_owned(),
            (Change::Added { who }, _) if alone(who) => capital(format!("{} joined", names(who))),
            (Change::Added { who }, Some(by)) => format!("{by} added {}", names(who)),
            (Change::Added { who }, None) => capital(format!("{} joined", names(who))),
            (Change::Joined { who }, _) => {
                capital(format!("{} joined using the invite link", names(who)))
            }
            (Change::Removed { who } | Change::Left { who }, _) if alone(who) => {
                capital(format!("{} left", names(who)))
            }
            (Change::Removed { who }, Some(by)) => format!("{by} removed {}", names(who)),
            (Change::Removed { who }, None) => capital(format!(
                "{} {} removed",
                names(who),
                if many(who) { "were" } else { "was" }
            )),
            (Change::Left { who }, _) => capital(format!("{} left", names(who))),
            (Change::Promoted { who }, Some(by)) => format!(
                "{by} made {} {}",
                names(who),
                if who.len() > 1 { "admins" } else { "an admin" }
            ),
            (Change::Promoted { who }, None) => capital(format!(
                "{} {} now {}",
                names(who),
                if many(who) { "are" } else { "is" },
                if who.len() > 1 { "admins" } else { "an admin" }
            )),
            (Change::Demoted { who }, Some(by)) => {
                format!("{by} removed {} as admin", names(who))
            }
            (Change::Demoted { who }, None) => capital(format!(
                "{} {} no longer {}",
                names(who),
                if many(who) { "are" } else { "is" },
                if who.len() > 1 { "admins" } else { "an admin" }
            )),
            (Change::Renamed { name }, Some(by)) => {
                format!("{by} changed the group name to “{name}”")
            }
            (Change::Renamed { name }, None) => format!("The group name changed to “{name}”"),
            (Change::Described, Some(by)) => format!("{by} changed the group description"),
            (Change::Described, None) => "The group description changed".to_owned(),
            (Change::Picture { removed: false }, Some(by)) => {
                format!("{by} changed the group picture")
            }
            (Change::Picture { removed: true }, Some(by)) => {
                format!("{by} removed the group picture")
            }
            (Change::Picture { .. }, None) => "The group picture changed".to_owned(),
        }
    }

    // The picker: making a group, or adding people to one.

    /// Opens the picker that makes a new group.
    pub fn open_new_group(&mut self) {
        self.close_flow();
        self.group_desk.flow = Some(Flow::new(None));
        self.fresh_fields();
    }

    /// Opens the picker that adds people to a group, when this account may.
    pub fn open_add_people(&mut self, chat: &str) {
        if !self.can_add_people(chat) {
            return;
        }
        self.close_flow();
        self.group_desk.flow = Some(Flow::new(Some(chat.to_owned())));
        self.fresh_fields();
    }

    /// The picker starts with an empty search, focused, and no name.
    fn fresh_fields(&mut self) {
        self.group_desk.search = TextEdit::new("");
        self.group_desk.search.focused = true;
        self.group_desk.name = TextEdit::new("");
    }

    pub fn close_flow(&mut self) {
        if self
            .group_desk
            .flow
            .take()
            .is_some_and(|f| f.picture.is_some())
        {
            self.pictures.avatar(NEW_PICTURE, None);
        }
    }

    /// Chooses someone in the picker, or lets them go again.
    pub fn toggle_pick(&mut self, id: &str) {
        let Some(flow) = self.group_desk.flow.as_mut() else {
            return;
        };
        match flow.picked.iter().position(|p| p == id) {
            Some(at) => {
                flow.picked.remove(at);
            }
            None => flow.picked.push(id.to_owned()),
        }
    }

    /// Who the picker offers, by address and name: the people of recent chats first, then the
    /// saved contacts, those the search matches. Nobody already in the group, and not this
    /// account.
    pub fn candidates(&self) -> Vec<(String, String)> {
        let Some(flow) = self.group_desk.flow.as_ref() else {
            return Vec::new();
        };
        let query = self.group_desk.search.text.trim().to_lowercase();
        let digits: String = query.chars().filter(char::is_ascii_digit).collect();
        let members: HashSet<&str> = flow
            .to
            .as_deref()
            .and_then(|chat| self.group(chat))
            .map(|g| g.members.iter().map(|m| m.id.as_str()).collect())
            .unwrap_or_default();
        let offered = |id: &str, name: &str| {
            !model::is_group(id)
                && !self.is_me(id)
                && !members.contains(id)
                && !(model::is_hidden(id) && !self.names.contains_key(id))
                && (query.is_empty()
                    || name.to_lowercase().contains(&query)
                    || !digits.is_empty() && model::user_part(id).contains(&digits))
        };
        let mut out: Vec<(String, String)> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for id in &self.order {
            let name = self.person(id);
            if offered(id, &name) && seen.insert(id.as_str()) {
                out.push((id.clone(), name));
            }
        }
        let mut contacts: Vec<(String, String)> = self
            .names
            .keys()
            .filter(|id| id.ends_with("@s.whatsapp.net") && !seen.contains(id.as_str()))
            .map(|id| (id.clone(), self.person(id)))
            .filter(|(id, name)| offered(id, name))
            .collect();
        contacts.sort_by(|a, b| {
            a.1.to_lowercase()
                .cmp(&b.1.to_lowercase())
                .then(a.0.cmp(&b.0))
        });
        out.extend(contacts);
        out.truncate(LISTED);
        out
    }

    /// From choosing people to naming the group.
    pub fn flow_next(&mut self) {
        if let Some(flow) = self.group_desk.flow.as_mut()
            && flow.to.is_none()
            && flow.step == Step::People
            && !flow.picked.is_empty()
        {
            flow.step = Step::Details;
            self.group_desk.search.focused = false;
            self.group_desk.name.focused = true;
        }
    }

    /// Back to choosing people.
    pub fn flow_back(&mut self) {
        if let Some(flow) = self.group_desk.flow.as_mut()
            && flow.step == Step::Details
        {
            flow.step = Step::People;
            self.group_desk.name.focused = false;
            self.group_desk.search.focused = true;
        }
    }

    /// The picture a new group gets.
    pub fn pick_group_picture(&mut self, path: PathBuf) {
        let Some(flow) = self.group_desk.flow.as_mut() else {
            return;
        };
        flow.picture = Some(path.clone());
        self.pictures.avatar(NEW_PICTURE, Some(path));
    }

    /// Asks WhatsApp to make the group: named, with the people chosen.
    pub fn create_group(&mut self) {
        let local = self.local_id();
        let Some(flow) = self
            .group_desk
            .flow
            .as_mut()
            .filter(|f| f.to.is_none() && f.step == Step::Details)
        else {
            return;
        };
        let name = one_line(&self.group_desk.name.text);
        if name.is_empty() || flow.picked.is_empty() {
            return;
        }
        flow.step = Step::Creating;
        flow.failed = false;
        flow.local = Some(local.clone());
        let action = Action::Create {
            local,
            name,
            people: flow.picked.clone(),
            picture: flow.picture.clone(),
        };
        self.send(Command::Group(action));
    }

    /// WhatsApp's answer to [`State::create_group`]: the new group opens, or the name comes
    /// back to try again.
    pub fn group_created(&mut self, local: &str, id: Option<String>) {
        let ours = self
            .group_desk
            .flow
            .as_ref()
            .is_some_and(|f| f.local.as_deref() == Some(local));
        if !ours {
            return;
        }
        match id {
            Some(id) => {
                self.close_flow();
                if !self.chats.contains_key(&id) {
                    self.apply(Update::Chat {
                        id: id.clone(),
                        name: None,
                        unread: None,
                    });
                }
                self.select(&id);
            }
            None => {
                if let Some(flow) = self.group_desk.flow.as_mut() {
                    flow.step = Step::Details;
                    flow.failed = true;
                    flow.local = None;
                }
            }
        }
    }

    /// Adds the people chosen to the group the picker is for.
    pub fn add_picked(&mut self) {
        let Some(flow) = self.group_desk.flow.as_ref() else {
            return;
        };
        let (Some(chat), false) = (flow.to.clone(), flow.picked.is_empty()) else {
            return;
        };
        let people = flow.picked.clone();
        self.close_flow();
        if self.can_add_people(&chat) {
            self.send(Command::Group(Action::Members {
                chat,
                change: Membership::Add,
                people,
            }));
        }
    }

    // The group's profile: its name, description, picture, members and link.

    /// Starts changing the group's name, in place.
    pub fn start_rename(&mut self, chat: &str) {
        if !self.can_edit_group(chat) {
            return;
        }
        let name = self
            .chats
            .get(chat)
            .and_then(|c| c.name.clone())
            .unwrap_or_default();
        self.group_desk.title = TextEdit::new(name);
        self.group_desk.title.focused = true;
        self.group_desk.describing = None;
        self.group_desk.renaming = Some(chat.to_owned());
    }

    /// Saves the name typed. An empty or unchanged one changes nothing.
    pub fn save_rename(&mut self, chat: &str) {
        if self.group_desk.renaming.take().as_deref() != Some(chat) {
            return;
        }
        let name = one_line(&self.group_desk.title.text);
        let current = self.chats.get(chat).and_then(|c| c.name.as_deref());
        if name.is_empty()
            || Some(name.as_str()) == current
            || name.chars().count() > NAME_MAX
            || !self.can_edit_group(chat)
        {
            return;
        }
        // Shown at once; the connection says so in the chat once WhatsApp has it.
        self.record(vec![Update::Chat {
            id: chat.to_owned(),
            name: Some(name.clone()),
            unread: None,
        }]);
        self.send(Command::Group(Action::Rename {
            chat: chat.to_owned(),
            name,
        }));
    }

    pub fn cancel_rename(&mut self) {
        self.group_desk.renaming = None;
    }

    /// Starts changing the group's description.
    pub fn start_describe(&mut self, chat: &str) {
        if !self.can_edit_group(chat) {
            return;
        }
        let text = self
            .group(chat)
            .and_then(|g| g.description.clone())
            .unwrap_or_default();
        self.group_desk.about = TextEdit::new(text);
        self.group_desk.about.focused = true;
        self.group_desk.renaming = None;
        self.group_desk.describing = Some(chat.to_owned());
    }

    /// Saves the description typed; an empty one takes it away.
    pub fn save_describe(&mut self, chat: &str) {
        if self.group_desk.describing.take().as_deref() != Some(chat) {
            return;
        }
        let text = self.group_desk.about.text.trim().to_owned();
        let Some(mut group) = self.group(chat).cloned() else {
            return;
        };
        let now = (!text.is_empty()).then(|| text.clone());
        if group.description == now
            || text.chars().count() > ABOUT_MAX
            || !self.can_edit_group(chat)
        {
            return;
        }
        group.description = now;
        self.record(vec![Update::Group {
            id: chat.to_owned(),
            group,
        }]);
        self.send(Command::Group(Action::Describe {
            chat: chat.to_owned(),
            text,
        }));
    }

    pub fn cancel_describe(&mut self) {
        self.group_desk.describing = None;
    }

    /// Gives the group a new picture: the file is made square and sent.
    pub fn set_group_picture(&mut self, chat: &str, path: PathBuf) {
        if self.can_edit_group(chat) {
            self.send(Command::Group(Action::Picture {
                chat: chat.to_owned(),
                path,
            }));
        }
    }

    /// Makes someone an admin, or takes that back.
    pub fn set_admin(&mut self, chat: &str, who: &str, admin: bool) {
        let role = self.group(chat).and_then(|g| g.member(who)).map(|m| m.role);
        if !self.can_manage(chat, who) || role.is_some_and(Role::is_admin) == admin {
            return;
        }
        let change = if admin {
            Membership::Promote
        } else {
            Membership::Demote
        };
        self.send(Command::Group(Action::Members {
            chat: chat.to_owned(),
            change,
            people: vec![who.to_owned()],
        }));
    }

    pub fn remove_member(&mut self, chat: &str, who: &str) {
        if self.can_manage(chat, who) {
            self.send(Command::Group(Action::Members {
                chat: chat.to_owned(),
                change: Membership::Remove,
                people: vec![who.to_owned()],
            }));
        }
    }

    pub fn leave_group(&mut self, chat: &str) {
        if self.my_role(chat).is_some() {
            self.send(Command::Group(Action::Leave {
                chat: chat.to_owned(),
            }));
        }
    }

    /// Copies the group's invite link: at once when it is here, else as soon as it arrives.
    pub fn copy_invite(&mut self, chat: &str, tx: &mut Tx) {
        if !self.is_group_admin(chat) {
            return;
        }
        match self.group_desk.links.get(chat).cloned() {
            Some(link) => self.copy_link(chat, link, tx),
            None => {
                self.group_desk.copying = Some(chat.to_owned());
                self.send(Command::Group(Action::Invite {
                    chat: chat.to_owned(),
                    reset: false,
                }));
            }
        }
    }

    /// Makes a new invite link; the old one stops working.
    pub fn reset_invite(&mut self, chat: &str) {
        if !self.is_group_admin(chat) {
            return;
        }
        self.group_desk.links.remove(chat);
        self.send(Command::Group(Action::Invite {
            chat: chat.to_owned(),
            reset: true,
        }));
    }

    /// The answer to asking for an invite link: `None` when there was none.
    pub fn invite_arrived(&mut self, chat: &str, link: Option<String>, tx: &mut Tx) {
        let waiting = self.group_desk.copying.as_deref() == Some(chat);
        if waiting {
            self.group_desk.copying = None;
        }
        if let Some(link) = link {
            self.group_desk.links.insert(chat.to_owned(), link.clone());
            if waiting {
                self.copy_link(chat, link, tx);
            }
        }
    }

    fn copy_link(&mut self, chat: &str, link: String, tx: &mut Tx) {
        tx.copy(link);
        self.group_desk.copied = Some((chat.to_owned(), Instant::now()));
        tx.wake_after(COPIED_FOR);
    }

    /// Whether the group's link was copied a moment ago.
    pub fn just_copied(&self, chat: &str) -> bool {
        self.group_desk
            .copied
            .as_ref()
            .is_some_and(|(c, at)| c == chat && at.elapsed() < COPIED_FOR)
    }

    /// Lets "Copied" go once its moment is over. True when that changed the screen.
    pub fn tick_groups(&mut self, tx: &mut Tx) -> bool {
        let Some((_, at)) = &self.group_desk.copied else {
            return false;
        };
        let gone = at.elapsed();
        if gone >= COPIED_FOR {
            self.group_desk.copied = None;
            true
        } else {
            tx.wake_after(COPIED_FOR - gone);
            false
        }
    }
}

/// A name as typed, with its spaces made single.
fn one_line(typed: &str) -> String {
    typed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A group's members, after a change WhatsApp told of.
fn follow(group: &mut Group, change: &Change) {
    let before = group.members.len();
    match change {
        Change::Added { who } | Change::Joined { who } => {
            for id in who {
                if group.member(id).is_none() {
                    group.members.push(Member {
                        id: id.clone(),
                        role: Role::Member,
                    });
                }
            }
        }
        Change::Removed { who } | Change::Left { who } => {
            group.members.retain(|m| !who.contains(&m.id));
        }
        Change::Promoted { who } => {
            for m in group.members.iter_mut().filter(|m| who.contains(&m.id)) {
                if m.role == Role::Member {
                    m.role = Role::Admin;
                }
            }
        }
        Change::Demoted { who } => {
            for m in group.members.iter_mut().filter(|m| who.contains(&m.id)) {
                m.role = Role::Member;
            }
        }
        _ => {}
    }
    let after = group.members.len();
    group.size = (group.size as usize + after)
        .saturating_sub(before)
        .max(after) as u32;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::{ASTRID, GROUP, JORGEN, MADS, linked};

    const ME_ID: &str = "4529384756@s.whatsapp.net";
    const FREJA: &str = "4528901234@s.whatsapp.net";

    fn member(id: &str, role: Role) -> Member {
        Member {
            id: id.into(),
            role,
        }
    }

    /// The running group, with this account in it as `mine` and Mads as its creator.
    fn with_members(state: &mut State, mine: Role, locked: bool) {
        state.apply(Update::Group {
            id: GROUP.into(),
            group: Group {
                members: vec![
                    member(MADS, Role::Creator),
                    member(ME_ID, mine),
                    member(FREJA, Role::Member),
                    member(ASTRID, Role::Admin),
                ],
                description: Some("Søndage kl. 9.30".into()),
                locked,
                open: false,
                size: 4,
            },
        });
    }

    fn event(state: &mut State, id: &str, by: Option<&str>, change: Change) -> Option<String> {
        let ts = state.clock.now;
        let before = state.chats[GROUP].messages.len();
        state.apply(Update::GroupEvent {
            chat: GROUP.into(),
            id: id.into(),
            ts,
            by: by.map(str::to_owned),
            change,
        });
        let chat = &state.chats[GROUP];
        (chat.messages.len() > before).then(|| {
            let line = chat.message(id).expect("the line");
            assert!(line.is_info());
            state.info_words(chat, line)
        })
    }

    #[test]
    fn the_member_list_comes_with_roles_and_is_everyone_in_the_group() {
        let mut state = linked();
        let hidden = "99887766@lid";
        state.group_fetched(
            GROUP,
            Fetched {
                group: Group {
                    members: vec![
                        member(MADS, Role::Creator),
                        member(ME_ID, Role::Admin),
                        member(hidden, Role::Member),
                        member(JORGEN, Role::Member),
                    ],
                    size: 4,
                    ..Group::default()
                },
                name: Some("Søndagsløb".into()),
                aliases: vec![(hidden.into(), FREJA.into())],
            },
        );
        let group = state.group(GROUP).expect("the members");
        assert_eq!(group.member(MADS).map(|m| m.role), Some(Role::Creator));
        assert_eq!(group.member(FREJA).map(|m| m.role), Some(Role::Member));
        assert!(
            group.member(hidden).is_none(),
            "a hidden member goes by their number"
        );
        assert_eq!(state.my_role(GROUP), Some(Role::Admin));
        assert_eq!(state.group_line(GROUP), "4 members");

        // Everyone but this account, who wrote lately first: Søren wrote, but left.
        let people = state.people_in(GROUP);
        assert_eq!(people, vec![FREJA, MADS, JORGEN]);

        // The members survive a relaunch.
        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        assert_eq!(relaunched.group(GROUP), state.group(GROUP));
        // And a logout forgets them.
        state.reset();
        assert!(state.groups.is_empty());
    }

    #[test]
    fn who_may_rename_and_remove() {
        let mut state = linked();
        assert!(!state.can_edit_group(GROUP), "nothing known yet");

        with_members(&mut state, Role::Member, false);
        assert!(state.can_edit_group(GROUP), "anyone, in an open group");
        assert!(!state.can_manage(GROUP, FREJA), "a member manages no one");
        assert!(!state.can_add_people(GROUP));

        with_members(&mut state, Role::Member, true);
        assert!(!state.can_edit_group(GROUP), "only admins, once locked");

        with_members(&mut state, Role::Admin, true);
        assert!(state.can_edit_group(GROUP));
        assert!(state.can_manage(GROUP, FREJA));
        assert!(state.can_manage(GROUP, ASTRID), "another admin");
        assert!(!state.can_manage(GROUP, MADS), "not the group's creator");
        assert!(!state.can_manage(GROUP, ME_ID), "not oneself");
        assert!(!state.can_manage(GROUP, JORGEN), "not someone outside");
        assert!(state.can_add_people(GROUP));

        with_members(&mut state, Role::Creator, true);
        assert!(state.can_manage(GROUP, ASTRID));

        // Someone who left may do nothing.
        state.apply(Update::GroupEvent {
            chat: GROUP.into(),
            id: "left".into(),
            ts: state.clock.now,
            by: Some(ME_ID.into()),
            change: Change::Left {
                who: vec![ME_ID.into()],
            },
        });
        assert_eq!(state.my_role(GROUP), None);
        assert!(!state.can_edit_group(GROUP) && !state.can_manage(GROUP, FREJA));
        assert_eq!(state.group_line(GROUP), "You're not in this group");
    }

    #[test]
    fn a_group_this_account_left_takes_no_messages() {
        let mut state = linked();
        state.select(GROUP);
        with_members(&mut state, Role::Member, false);
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        rt.frame(0.016);
        assert_eq!(rt.state.group_line(GROUP), "4 members");
        assert!(rt.find("composer").is_some());
        rt.update(|s, _| {
            let now = s.clock.now;
            s.apply(Update::GroupEvent {
                chat: GROUP.into(),
                id: "left".into(),
                ts: now,
                by: Some(ME_ID.into()),
                change: Change::Left {
                    who: vec![ME_ID.into()],
                },
            });
        });
        rt.frame(0.016);
        assert!(rt.state.left_group(GROUP));
        assert!(rt.find("composer").is_none() && rt.find("not-a-member").is_some());
    }

    #[test]
    fn what_happens_in_a_group_is_a_quiet_line_and_the_members_follow() {
        let mut state = linked();
        with_members(&mut state, Role::Admin, false);
        let unread = state.chats[GROUP].unread;
        let words = |state: &mut State, id: &str, by: Option<&str>, change: Change| {
            event(state, id, by, change).expect("a new line")
        };

        assert_eq!(
            words(
                &mut state,
                "e1",
                Some(MADS),
                Change::Added {
                    who: vec![JORGEN.into()]
                }
            ),
            "Mads Kjær added Jørgen Ærø"
        );
        assert!(state.group(GROUP).unwrap().member(JORGEN).is_some());
        assert_eq!(state.group_line(GROUP), "5 members");
        assert_eq!(
            words(
                &mut state,
                "e2",
                Some(ME_ID),
                Change::Promoted {
                    who: vec![JORGEN.into()]
                }
            ),
            "You made Jørgen Ærø an admin"
        );
        assert_eq!(
            state.group(GROUP).unwrap().member(JORGEN).unwrap().role,
            Role::Admin
        );
        assert_eq!(
            words(
                &mut state,
                "e3",
                Some(MADS),
                Change::Demoted {
                    who: vec![ME_ID.into()]
                }
            ),
            "Mads Kjær removed you as admin"
        );
        assert_eq!(state.my_role(GROUP), Some(Role::Member));
        assert_eq!(
            words(
                &mut state,
                "e4",
                Some(FREJA),
                Change::Removed {
                    who: vec![FREJA.into()]
                }
            ),
            "Freja Lund left"
        );
        assert!(state.group(GROUP).unwrap().member(FREJA).is_none());
        assert_eq!(
            words(
                &mut state,
                "e5",
                Some(MADS),
                Change::Removed {
                    who: vec![ASTRID.into(), JORGEN.into()]
                }
            ),
            "Mads Kjær removed Astrid Holm and Jørgen Ærø"
        );
        assert_eq!(
            words(
                &mut state,
                "e6",
                Some(MADS),
                Change::Renamed {
                    name: "Søndagsløb 🏃".into()
                }
            ),
            "Mads Kjær changed the group name to “Søndagsløb 🏃”"
        );
        assert_eq!(
            words(
                &mut state,
                "e7",
                None,
                Change::Joined {
                    who: vec![FREJA.into()]
                }
            ),
            "Freja Lund joined using the invite link"
        );
        assert_eq!(
            words(
                &mut state,
                "e8",
                Some(MADS),
                Change::Picture { removed: false }
            ),
            "Mads Kjær changed the group picture"
        );
        assert_eq!(
            words(&mut state, "e9", Some(ME_ID), Change::Described),
            "You changed the group description"
        );

        // The same change told by this device and by WhatsApp is one line, and the same
        // notice twice is too.
        assert!(event(&mut state, "e9-again", Some(ME), Change::Described).is_none());
        assert!(
            event(
                &mut state,
                "e1",
                Some(MADS),
                Change::Added {
                    who: vec![JORGEN.into()]
                }
            )
            .is_none()
        );

        // None of it is unread, and none of it is the chat's last message.
        let chat = &state.chats[GROUP];
        assert_eq!(chat.unread, unread);
        assert!(chat.last_said().is_some_and(|m| !m.is_info()));

        // A line reads back the same from the log.
        let line = chat.message("e2").expect("the line").clone();
        let logged = serde_json::to_string(&Update::Message {
            chat: GROUP.into(),
            message: line.clone(),
        })
        .expect("it serializes");
        let back: Update = serde_json::from_str(&logged).expect("it reads back");
        assert!(matches!(back, Update::Message { message, .. } if message == line));
    }

    #[test]
    fn lines_name_people_by_their_number_once_it_is_known() {
        let mut state = linked();
        let hidden = "1234500000@lid";
        event(
            &mut state,
            "h1",
            Some(MADS),
            Change::Added {
                who: vec![hidden.into()],
            },
        );
        state.apply(Update::Alias {
            from: hidden.into(),
            to: JORGEN.into(),
        });
        let chat = &state.chats[GROUP];
        let line = chat.message("h1").expect("the line");
        assert_eq!(state.info_words(chat, line), "Mads Kjær added Jørgen Ærø");
        // A line logged after the alias names them.
        assert_eq!(
            event(
                &mut state,
                "h2",
                Some(hidden),
                Change::Left {
                    who: vec![hidden.into()]
                }
            )
            .as_deref(),
            Some("Jørgen Ærø left")
        );
    }

    #[test]
    fn mentions_offer_everyone_in_the_group_not_only_who_wrote() {
        let mut state = linked();
        with_members(&mut state, Role::Member, false);
        state.select(GROUP);
        state.draft = TextEdit::new("Hej @hol");
        assert_eq!(
            state.suggestions(),
            vec![ASTRID.to_owned()],
            "Astrid never wrote here"
        );
        state.draft = TextEdit::new("@");
        let all = state.suggestions();
        assert!(all.contains(&MADS.to_owned()) && !all.iter().any(|id| state.is_me(id)));
    }

    #[test]
    fn listing_names() {
        let names = |n: usize| (1..=n).map(|i| format!("P{i}")).collect::<Vec<_>>();
        assert_eq!(listed(&names(1)), "P1");
        assert_eq!(listed(&names(2)), "P1 and P2");
        assert_eq!(listed(&names(3)), "P1, P2 and P3");
        assert_eq!(listed(&names(5)), "P1, P2 and 3 others");
    }

    use crate::backend::Backend;
    use rune::{Key, KeyEvent, Runtime};
    use tokio::sync::mpsc::UnboundedReceiver;

    /// A window over `state`, tall enough for a group's whole profile, and what it asks of the
    /// connection.
    fn window(mut state: State) -> (Runtime<State>, UnboundedReceiver<Command>) {
        let (backend, asked) = Backend::capture();
        state.backend = Some(backend);
        let mut rt = Runtime::new(
            state,
            crate::ui::view,
            (1040.0, 1400.0),
            rune::Env::new(true, 2.0),
        );
        settle(&mut rt);
        (rt, asked)
    }

    fn settle(rt: &mut Runtime<State>) {
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        rt.try_click(key)
            .unwrap_or_else(|e| panic!("{key} can't be pressed: {e}"));
        settle(rt);
    }

    /// What the window asked of groups since last time.
    fn asked(commands: &mut UnboundedReceiver<Command>) -> Vec<Action> {
        let mut out = Vec::new();
        while let Ok(command) = commands.try_recv() {
            if let Command::Group(action) = command {
                out.push(action);
            }
        }
        out
    }

    /// The running group open with its profile, this account in it as `mine`.
    fn profile_as(mine: Role) -> State {
        let mut state = linked();
        with_members(&mut state, mine, false);
        state.select(GROUP);
        state.toggle_profile();
        state
    }

    #[test]
    fn making_a_group_picks_people_names_it_and_opens_it() {
        let (mut rt, mut commands) = window(linked());
        click(&mut rt, "new-chat");
        let menu = rt.popup_menu().expect("the plus offers a menu");
        assert!(menu.find("chat").is_some() && menu.find("group").is_some());
        rt.resolve_popup(Some("group")).expect("the menu answers");
        settle(&mut rt);
        assert!(rt.find("group-search").is_some(), "the picker opens");

        for id in [ASTRID, MADS, MADS, MADS] {
            click(&mut rt, &format!("pick-{id}"));
        }
        let flow = rt.state.group_desk.flow.as_ref().expect("the picker");
        assert_eq!(flow.picked, vec![ASTRID, MADS], "pressed again, let go");
        click(&mut rt, "group-next");
        assert_eq!(
            rt.state.group_desk.flow.as_ref().unwrap().step,
            Step::Details
        );

        // Without a name there is nothing to make.
        click(&mut rt, "group-create");
        assert_eq!(
            rt.state.group_desk.flow.as_ref().unwrap().step,
            Step::Details
        );
        rt.paste("Lejligheden");
        settle(&mut rt);
        assert_eq!(rt.state.group_desk.name.text, "Lejligheden");
        click(&mut rt, "group-create");
        assert_eq!(
            rt.state.group_desk.flow.as_ref().unwrap().step,
            Step::Creating
        );
        let local = |actions: Vec<Action>| {
            actions.into_iter().find_map(|a| match a {
                Action::Create {
                    local,
                    name,
                    people,
                    picture,
                } => {
                    assert_eq!(name, "Lejligheden");
                    assert_eq!(people, vec![ASTRID.to_owned(), MADS.to_owned()]);
                    assert!(picture.is_none());
                    Some(local)
                }
                _ => None,
            })
        };
        let first = local(asked(&mut commands)).expect("asked to make it");

        // Refused: the name comes back, to try again.
        rt.update(|s, _| s.group_created(&first, None));
        settle(&mut rt);
        assert!(rt.find("group-failed").is_some());
        click(&mut rt, "group-create");
        let second = local(asked(&mut commands)).expect("asked again");
        assert_ne!(first, second);
        // An answer to the first try counts for nothing now.
        rt.update(|s, _| s.group_created(&first, Some("120363000000000001@g.us".into())));
        assert!(rt.state.group_desk.flow.is_some());

        const NEW: &str = "120363999999999999@g.us";
        rt.update(|s, _| {
            let now = s.clock.now;
            s.apply_all([
                Update::Chat {
                    id: NEW.into(),
                    name: Some("Lejligheden".into()),
                    unread: None,
                },
                Update::GroupEvent {
                    chat: NEW.into(),
                    id: "made".into(),
                    ts: now,
                    by: Some(ME_ID.into()),
                    change: Change::Created,
                },
            ]);
            s.group_created(&second, Some(NEW.into()));
        });
        settle(&mut rt);
        assert!(rt.state.group_desk.flow.is_none(), "the picker closes");
        assert_eq!(
            rt.state.selected.as_deref(),
            Some(NEW),
            "the new group opens"
        );
        assert_eq!(rt.state.order[0], NEW, "at the top of the list");
        let chat = &rt.state.chats[NEW];
        let line = chat.last().expect("a line");
        assert_eq!(rt.state.info_words(chat, line), "You created this group");
        assert!(
            asked(&mut commands).contains(&Action::Fetch { chat: NEW.into() }),
            "opening it asks for its members"
        );
    }

    #[test]
    fn an_admin_adds_people_from_the_profile() {
        let (mut rt, mut commands) = window(profile_as(Role::Admin));
        click(&mut rt, "add-people");
        let flow = rt.state.group_desk.flow.as_ref().expect("the picker");
        assert_eq!(flow.to.as_deref(), Some(GROUP));
        assert!(rt.find("group-search").is_some());

        // Nobody already in it is offered.
        let offered: Vec<String> = rt
            .state
            .candidates()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert!(offered.contains(&JORGEN.to_owned()));
        assert!(
            !offered
                .iter()
                .any(|id| [MADS, FREJA, ASTRID, ME_ID].contains(&id.as_str()))
        );
        // A search narrows the list, by name or by number.
        rt.paste("ærø");
        settle(&mut rt);
        assert_eq!(rt.state.candidates().len(), 1);
        rt.update(|s, _| s.group_desk.search = TextEdit::new("2345 6789"));
        assert_eq!(rt.state.candidates()[0].0, JORGEN);

        assert!(rt.find("group-add").is_some());
        click(&mut rt, &format!("pick-{JORGEN}"));
        click(&mut rt, "group-add");
        assert!(rt.state.group_desk.flow.is_none());
        assert!(asked(&mut commands).contains(&Action::Members {
            chat: GROUP.into(),
            change: Membership::Add,
            people: vec![JORGEN.into()],
        }));

        // WhatsApp's word on it is a line in the chat, and Jørgen is in the list.
        rt.update(|s, _| {
            let ts = s.clock.now;
            s.apply(Update::GroupEvent {
                chat: GROUP.into(),
                id: "added".into(),
                ts,
                by: Some(ME_ID.into()),
                change: Change::Added {
                    who: vec![JORGEN.into()],
                },
            });
        });
        settle(&mut rt);
        assert!(rt.find(&format!("person-{JORGEN}")).is_some());
        assert_eq!(rt.state.group_line(GROUP), "5 members");

        // A plain member of a group only admins add to has no way in.
        rt.update(|s, _| with_members(s, Role::Member, false));
        settle(&mut rt);
        assert!(rt.find("add-people").is_none() && rt.find("invite-link").is_none());
        rt.update(|s, _| s.open_add_people(GROUP));
        assert!(rt.state.group_desk.flow.is_none());
    }

    #[test]
    fn an_admin_manages_members_from_their_row() {
        let (mut rt, mut commands) = window(profile_as(Role::Admin));
        assert!(rt.find(&format!("person-{FREJA}/admin")).is_none());
        assert!(rt.find(&format!("person-{ASTRID}/admin")).is_some());
        // The creator's row has no menu for an admin who didn't make the group.
        assert!(rt.find(&format!("person-more-{MADS}")).is_none());

        click(&mut rt, &format!("person-more-{FREJA}"));
        let menu = rt.popup_menu().expect("a menu");
        assert!(menu.find("promote").is_some() && menu.find("remove").is_some());
        rt.resolve_popup(Some("promote")).expect("the menu answers");
        click(&mut rt, &format!("person-more-{ASTRID}"));
        assert!(rt.popup_menu().expect("a menu").find("demote").is_some());
        rt.resolve_popup(Some("demote")).expect("the menu answers");
        let actions = asked(&mut commands);
        for (change, who) in [(Membership::Promote, FREJA), (Membership::Demote, ASTRID)] {
            assert!(actions.contains(&Action::Members {
                chat: GROUP.into(),
                change,
                people: vec![who.into()],
            }));
        }
        // Removing and leaving ask first in the window; asked, they go out.
        rt.update(|s, _| {
            s.remove_member(GROUP, FREJA);
            s.remove_member(GROUP, MADS);
            s.leave_group(GROUP);
        });
        let actions = asked(&mut commands);
        assert_eq!(
            actions,
            vec![
                Action::Members {
                    chat: GROUP.into(),
                    change: Membership::Remove,
                    people: vec![FREJA.into()],
                },
                Action::Leave { chat: GROUP.into() },
            ],
            "not the creator"
        );

        // A plain member's rows have no menu button; their own menu only messages.
        rt.update(|s, _| with_members(s, Role::Member, false));
        settle(&mut rt);
        assert!(rt.find(&format!("person-more-{FREJA}")).is_none());
        let (x, y) = rt.find(&format!("person-{FREJA}")).expect("Freja's row");
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        settle(&mut rt);
        let menu = rt.popup_menu().expect("a menu");
        assert!(menu.find("message").is_some() && menu.find("remove").is_none());
        rt.resolve_popup(Some("message")).expect("the menu answers");
        settle(&mut rt);
        assert_eq!(rt.state.selected.as_deref(), Some(FREJA));
    }

    #[test]
    fn the_name_and_description_change_in_place() {
        let (mut rt, mut commands) = window(profile_as(Role::Admin));
        click(&mut rt, "group-name");
        assert_eq!(rt.state.group_desk.renaming.as_deref(), Some(GROUP));
        assert_eq!(rt.state.group_desk.title.text, "Søndagsløb");
        rt.update(|s, _| {
            s.group_desk.title = TextEdit::new("Søndagsløb  2027 ");
            s.group_desk.title.focused = true;
        });
        settle(&mut rt);
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Default::default(),
        });
        settle(&mut rt);
        assert!(rt.state.group_desk.renaming.is_none());
        let name = |rt: &Runtime<State>| rt.state.chats[GROUP].name.clone();
        assert_eq!(name(&rt).as_deref(), Some("Søndagsløb 2027"));
        assert!(asked(&mut commands).contains(&Action::Rename {
            chat: GROUP.into(),
            name: "Søndagsløb 2027".into(),
        }));

        // Escape lets go without changing anything.
        click(&mut rt, "group-name");
        rt.update(|s, _| {
            s.group_desk.title = TextEdit::new("Noget andet");
            s.group_desk.title.focused = true;
        });
        settle(&mut rt);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        });
        settle(&mut rt);
        assert!(rt.state.group_desk.renaming.is_none());
        assert_eq!(name(&rt).as_deref(), Some("Søndagsløb 2027"));
        assert!(asked(&mut commands).is_empty());

        // The description, and taking it away.
        click(&mut rt, "group-about");
        assert_eq!(rt.state.group_desk.describing.as_deref(), Some(GROUP));
        rt.update(|s, _| {
            s.group_desk.about = TextEdit::new("   ");
            s.save_describe(GROUP);
        });
        assert_eq!(rt.state.group(GROUP).unwrap().description, None);
        assert!(asked(&mut commands).contains(&Action::Describe {
            chat: GROUP.into(),
            text: String::new(),
        }));
        settle(&mut rt);
        assert!(rt.find("group-about").is_some(), "the way to add one stays");

        // A member of a locked group sees them, and changes neither.
        rt.update(|s, _| with_members(s, Role::Member, true));
        settle(&mut rt);
        assert!(rt.find("group-name").is_none() && rt.find("profile-name").is_some());
        assert!(rt.find("group-picture").is_none());
        rt.update(|s, _| s.start_rename(GROUP));
        assert!(rt.state.group_desk.renaming.is_none());
    }

    #[test]
    fn the_invite_link_is_copied_once_it_arrives() {
        let (mut rt, mut commands) = window(profile_as(Role::Admin));
        let board = rune::clipboard::memory();
        rt.use_clipboard(&board);
        click(&mut rt, "invite-link");
        assert!(asked(&mut commands).contains(&Action::Invite {
            chat: GROUP.into(),
            reset: false,
        }));
        assert!(
            rt.find("invite-state").is_some(),
            "it says it is on its way"
        );
        let link = "https://chat.whatsapp.com/AbCdEfGhIjKl";
        rt.update(|s, tx| s.invite_arrived(GROUP, Some(link.into()), tx));
        settle(&mut rt);
        assert_eq!(board.text().map(|t| t.to_string()).as_deref(), Some(link));
        assert!(rt.state.just_copied(GROUP));

        // Again: copied at once, without asking.
        board.set_content(rune::ClipboardContent::new("something else"));
        rt.update(|s, _| s.group_desk.copied = None);
        settle(&mut rt);
        assert!(
            rt.find("invite-reset").is_some(),
            "a known link can be replaced"
        );
        click(&mut rt, "invite-link");
        assert!(asked(&mut commands).is_empty());
        assert_eq!(board.text().map(|t| t.to_string()).as_deref(), Some(link));

        // A new link replaces it.
        rt.update(|s, _| s.reset_invite(GROUP));
        assert!(asked(&mut commands).contains(&Action::Invite {
            chat: GROUP.into(),
            reset: true,
        }));
        assert!(!rt.state.group_desk.links.contains_key(GROUP));
    }
}
