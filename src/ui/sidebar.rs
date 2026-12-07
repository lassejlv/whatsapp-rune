//! The sidebar: nothing but the conversations, a quiet search row above them and the account
//! row below, whose menu holds what belongs to the account.

use rune::{El, Key, KeyEvent, PointerPress, PopupItem, PopupMenu, Tx, col, icon, row, text};
use rune_kit::shell::{Sidebar, SidebarRow};
use rune_kit::{Menu, MenuItem, Placement, TextInput};

use super::parts::{self, avatar, status_mark};
use super::theme::Theme;
use crate::backend::Command;
use crate::model::{self, Chat, Finding, State};

const ROW: f32 = 60.0;
/// How long the mute choices in a chat's menu last, in seconds.
const EIGHT_HOURS: i64 = 8 * 60 * 60;
const ONE_WEEK: i64 = 7 * 24 * 60 * 60;

pub fn sidebar(s: &State, t: &Theme, layer: &mut Vec<El>) -> El {
    let k = &t.k;
    let chats = s.visible();
    let (contacts, number) = (s.contacts(), s.number());
    let mut sb = Sidebar::new()
        .label("Chats")
        .inset(0.0)
        .header_gap(4.0)
        .header_padding(0.0, 10.0)
        .row_gap(2.0)
        .header(search(s, t));
    let searching = !s.search.text.trim().is_empty();
    if let Some(row) = archive_row(s, t).filter(|_| !searching) {
        sb = sb.child(row);
    }
    if chats.is_empty() && contacts.is_empty() && number.is_none() {
        let note = if searching {
            "Nothing matches"
        } else if s.archive_open {
            "No archived chats"
        } else if s.online {
            "No chats yet"
        } else {
            "Loading chats"
        };
        sb = sb.child(
            text(note)
                .key("no-chats")
                .font(t.font(13.0, 400.0))
                .color(t.text_3)
                .px(10.0)
                .py(8.0),
        );
    }
    for chat in chats {
        sb = sb.child(chat_row(s, chat, t));
    }
    // People a search finds who have no chat yet, and a number to start one with.
    if !contacts.is_empty() {
        sb = sb.child(
            text("Contacts")
                .key("contacts")
                .font(t.font(12.0, 400.0))
                .color(t.text_3)
                .px(10.0)
                .pt(12.0)
                .pb(4.0),
        );
    }
    for (id, name) in contacts {
        let line = format!("+{}", model::user_part(id));
        sb = sb.child(person_row(s, t, format!("contact-{id}"), id, name, line));
    }
    if let Some(number) = number {
        sb = sb.child(number_row(s, t, number));
    }
    sb.footer(account(s, t, layer)).build(k)
}

/// Above the chats: the way into the archive when anything is in it; inside the archive,
/// the way back.
fn archive_row(s: &State, t: &Theme) -> Option<El> {
    let k = &t.k;
    if s.archive_open {
        return Some(
            SidebarRow::new("Archived")
                .icon(&parts::ARROW_LEFT)
                .detail("Back")
                .height(34.0)
                .on_select(|s: &mut State, _: &mut Tx| s.archive_open = false)
                .build(k)
                .key("archive-back"),
        );
    }
    let count = s.archived_count();
    (count > 0).then(|| {
        SidebarRow::new(format!("Archived ({count})"))
            .icon(&parts::ARCHIVE)
            .height(34.0)
            .on_select(|s: &mut State, _: &mut Tx| s.archive_open = true)
            .build(k)
            .key("archived")
    })
}

/// A row for someone there is no chat with yet. Pressing it starts one.
fn person_row(s: &State, t: &Theme, key: String, id: &str, name: &str, line: String) -> El {
    let start = id.to_owned();
    t.k.interactive(
        row()
            .key(key)
            .role("listitem")
            .label(format!("{name}, {line}"))
            .w_full()
            .h(ROW)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(10.0)
            .focusable(true)
            .child(avatar(s, t, id, name, false, 40.0))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(3.0)
                    .a11y_hidden()
                    .child(
                        text(name.to_owned())
                            .font(t.font(14.0, 500.0))
                            .color(t.text)
                            .truncate(),
                    )
                    .child(
                        text(line)
                            .font(t.numeric(13.0, 400.0))
                            .color(t.text_2)
                            .truncate(),
                    ),
            ),
    )
    .on_press_tx(move |s: &mut State, tx: &mut Tx| {
        s.start_chat(&start);
        tx.scroll_to_bottom_instant("messages");
    })
}

/// A typed phone number: pressing it asks WhatsApp whether the number is there.
fn number_row(s: &State, t: &Theme, number: String) -> El {
    let shown = format!("+{number}");
    let (line, pressable) = match &s.finding {
        Some(Finding::Looking(n)) if *n == number => ("Looking", false),
        Some(Finding::Missing(n)) if *n == number => ("Not on WhatsApp", false),
        _ => ("Start a chat", true),
    };
    let mut r = row()
        .key("number")
        .role("listitem")
        .label(format!("{shown}, {line}"))
        .w_full()
        .h(ROW)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(10.0)
        .focusable(pressable)
        .child(
            row()
                .size(40.0, 40.0)
                .radius(20.0)
                .center()
                .fill(t.hover)
                .child(icon(&parts::PLUS, 18.0).color(t.text_2))
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .a11y_hidden()
                .child(
                    text(shown)
                        .font(t.numeric(14.0, 500.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(line)
                        .key("number-line")
                        .font(t.font(13.0, 400.0))
                        .color(t.text_2)
                        .truncate(),
                ),
        );
    if pressable {
        r =
            t.k.interactive(r)
                .on_press(move |s: &mut State| s.find(number.clone()));
    }
    r
}

/// Search is a quiet row shaped like a list item until it's in use; then it's a field.
fn search(s: &State, t: &Theme) -> El {
    let k = &t.k;
    if !s.searching {
        // The row finds a chat; the plus at its end starts one, or a group.
        let new = k
            .interactive(
                row()
                    .key("new-chat")
                    .role("button")
                    .label("New chat or group")
                    .size(34.0, 34.0)
                    .radius(8.0)
                    .center()
                    .focusable(true)
                    .child(icon(&parts::PLUS, 16.0).color(t.text_2)),
            )
            .on_press_tx(|_: &mut State, tx: &mut Tx| super::groups::new_menu(tx));
        return row()
            .key("search-row")
            .w_full()
            .gap(2.0)
            .center_y()
            .child(
                SidebarRow::new("Search")
                    .icon(&parts::SEARCH)
                    .detail(crate::SEARCH.label())
                    .height(34.0)
                    .on_select(|s: &mut State, _: &mut Tx| s.open_search())
                    .build(k)
                    .key("search")
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(super::status::sidebar_button(s, t))
            .child(new);
    }
    TextInput::new(&s.search)
        .placeholder("Name or number")
        .label("Search chats or start one")
        .leading_icon(&parts::SEARCH)
        .height(34.0)
        .width(None)
        .on_edit(|s: &mut State| &mut s.search)
        .on_key(|s: &mut State, ev: &KeyEvent, _: &mut Tx| {
            if ev.key == Key::Escape {
                s.close_search();
                return true;
            }
            false
        })
        .on_submit(|s: &mut State, tx: &mut Tx| {
            // The first thing the search shows: a chat, a contact, or the number typed.
            let chat = s.visible().first().map(|c| c.id.clone());
            let contact = s.contacts().first().map(|(id, _)| (*id).to_owned());
            if let Some(first) = chat {
                s.select(&first);
                s.close_search();
            } else if let Some(first) = contact {
                s.start_chat(&first);
            } else if let Some(number) = s.number() {
                s.find(number);
                return;
            }
            tx.scroll_to_bottom_instant("messages");
        })
        .on_blur(|s: &mut State, _: &mut Tx| {
            if s.search.text.trim().is_empty() {
                s.close_search();
            }
        })
        .build(k)
        .key("search")
}

fn chat_row(s: &State, chat: &Chat, t: &Theme) -> El {
    let k = &t.k;
    let name = s.chat_name(chat);
    let selected = s.selected.as_deref() == Some(chat.id.as_str());
    let unread = chat.unread > 0;
    let last = chat.last_said();

    let (preview, mark) = match (&chat.typing, last) {
        (Some((who, _)), _) if chat.is_group() && chat.voice => {
            (format!("{} is recording audio…", s.person(who)), None)
        }
        (Some(_), _) if chat.voice => ("Recording audio…".to_owned(), None),
        (Some((who, _)), _) if chat.is_group() => (format!("{} is typing", s.person(who)), None),
        (Some(_), _) => ("Typing".to_owned(), None),
        (None, Some(m)) if m.from_me => (s.preview_of(m), Some(m.status)),
        (None, Some(m)) => match &m.sender {
            Some(sender) if chat.is_group() => (
                format!("{}: {}", first_name(&s.person(sender)), s.preview_of(m)),
                None,
            ),
            _ => (s.preview_of(m), None),
        },
        // Nothing said yet, as in a group just made: what happened in it.
        (None, None) => (
            chat.last()
                .map(|m| s.info_words(chat, m))
                .unwrap_or_default(),
            None,
        ),
    };
    let time = last
        .or(chat.last())
        .map(|m| s.brief(m.ts))
        .unwrap_or_default();

    let mut said = format!("{name}, {preview}, {time}");
    if unread {
        said.push_str(&format!(", {} unread", chat.unread));
    }
    let mentioned = unread && s.unread_mention(chat);
    if mentioned {
        said.push_str(", mentions you");
    }
    if chat.is_pinned() {
        said.push_str(", pinned");
    }
    // Search finds archived chats among the rest; they say where they are.
    let archived_here = chat.archived && !s.archive_open;
    if archived_here {
        said.push_str(", archived");
    }

    let line1 = row()
        .key("line1")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(name.clone())
                .key("name")
                .font(t.font(14.0, 500.0))
                .color(t.text)
                .truncate()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        )
        .child(
            text(time)
                .key("time")
                .font(t.numeric(12.0, 400.0))
                .color(if unread { t.text } else { t.text_3 }),
        );

    let mut line2 = row().key("line2").w_full().gap(5.0).center_y();
    if let Some(status) = mark {
        line2 = line2.child(status_mark(t, status, 14.0));
    }
    line2 = line2.child(
        text(preview)
            .key("preview")
            .font(t.font(13.0, 400.0))
            .color(if unread { t.text } else { t.text_2 })
            .truncate()
            .grow(1.0)
            .shrink()
            .min_w(0.0),
    );
    if mentioned {
        line2 = line2.child(super::mentions::mark(t));
    }
    if unread {
        let count = if chat.unread > 99 {
            "99+".to_owned()
        } else {
            chat.unread.to_string()
        };
        line2 = line2.child(
            row()
                .key("unread")
                .h(18.0)
                .min_w(18.0)
                .px(5.0)
                .center()
                .radius(9.0)
                .fill(t.primary)
                .child(
                    text(count)
                        .font(t.numeric(11.0, 500.0))
                        .color(t.primary_ink),
                ),
        );
    }
    if archived_here {
        line2 = line2.child(
            icon(&parts::ARCHIVE, 14.0)
                .key("archived-mark")
                .color(t.text_3)
                .a11y_hidden(),
        );
    }
    if chat.is_pinned() {
        line2 = line2.child(
            icon(&parts::PINNED, 14.0)
                .key("pinned")
                .color(t.text_3)
                .a11y_hidden(),
        );
    }

    let id = chat.id.clone();
    let menu_id = chat.id.clone();
    let mut r = row()
        .key(format!("chat-{}", chat.id))
        .label(said)
        .w_full()
        .h(ROW)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(10.0)
        .focusable(true)
        .focus_selected(selected)
        .child(avatar(s, t, &chat.id, &name, chat.is_group(), 40.0))
        .child(
            col()
                .key("lines")
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(3.0)
                .child(line1)
                .child(line2)
                .a11y_hidden(),
        );
    r = k.interactive(r);
    if selected {
        r = r.fill(t.selected);
    }
    r.on_press_tx(move |s: &mut State, tx: &mut Tx| {
        s.select(&id);
        tx.scroll_to_bottom_instant("messages");
    })
    .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| {
        chat_menu(s, &menu_id, at, tx)
    })
    .role("listitem")
}

/// The menu a secondary press on a chat opens: pin, mute, read.
fn chat_menu(s: &mut State, id: &str, at: PointerPress, tx: &mut Tx) {
    let Some(chat) = s.chats.get(id) else {
        return;
    };
    let now = s.clock.now;
    let mut items = PopupMenu::new();
    // An archived chat isn't pinned; it comes out of the archive first.
    if chat.is_pinned() {
        items = items.item(PopupItem::new("unpin", "Unpin"));
    } else if !chat.archived {
        // WhatsApp keeps to a few pinned chats; a fourth is refused.
        items = items.item(PopupItem::new("pin", "Pin").enabled(s.can_pin()));
    }
    items = if chat.archived {
        items.item(PopupItem::new("unarchive", "Unarchive"))
    } else {
        items.item(PopupItem::new("archive", "Archive"))
    };
    items = if chat.is_muted(now) {
        items.item(PopupItem::new("unmute", "Unmute"))
    } else {
        items.submenu(
            "Mute",
            PopupMenu::new()
                .item(PopupItem::new("mute:8h", "8 hours"))
                .item(PopupItem::new("mute:week", "1 week"))
                .item(PopupItem::new("mute:always", "Always")),
        )
    };
    if chat.unread > 0 {
        items = items
            .separator()
            .item(PopupItem::new("read", "Mark as read"));
    }
    let callable = s.can_call(id);
    items = items
        .separator()
        .item(PopupItem::new("call", "Voice call").enabled(callable))
        .item(PopupItem::new("video-call", "Video call").enabled(callable));
    let id = id.to_owned();
    tx.popup_menu(
        items,
        at,
        move |s: &mut State, picked: Option<&str>, _: &mut Tx| {
            let now = s.clock.now;
            match picked {
                Some("pin") => s.pin(&id, true),
                Some("unpin") => s.pin(&id, false),
                Some("archive") => s.archive(&id, true),
                Some("unarchive") => s.archive(&id, false),
                Some("mute:8h") => s.mute(&id, now + EIGHT_HOURS),
                Some("mute:week") => s.mute(&id, now + ONE_WEEK),
                Some("mute:always") => s.mute(&id, i64::MAX),
                Some("unmute") => s.mute(&id, 0),
                Some("read") => s.mark_read(&id),
                Some("call") => s.start_call(&id, false),
                Some("video-call") => s.start_call(&id, true),
                _ => {}
            }
        },
    );
}

fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

/// The account row's name and second line. Until the own account is known there is no
/// number to show, so it reads as connecting rather than a bare "+".
fn account_words(
    me: Option<&(String, String)>,
    problem: Option<&str>,
    online: bool,
) -> (String, String) {
    let number = me
        .map(|(id, _)| model::user_part(id))
        .filter(|n| !n.is_empty())
        .map(|n| format!("+{n}"));
    let name = match me {
        Some((_, name)) if !name.trim().is_empty() => name.clone(),
        _ => number.clone().unwrap_or_else(|| "WhatsApp".to_owned()),
    };
    let line = match (problem, number) {
        (Some(problem), _) => problem.to_owned(),
        (None, Some(number)) if online => number,
        _ => "Connecting".to_owned(),
    };
    (name, line)
}

/// The account row and its menu: the only place account-level actions live.
fn account(s: &State, t: &Theme, layer: &mut Vec<El>) -> El {
    let k = &t.k;
    let (id, _) = s.me.clone().unwrap_or_default();
    let (name, line) = account_words(s.me.as_ref(), s.problem, s.online);
    let open = s.menu == Some(model::Menu::Profile);
    let mut trigger = row()
        .key("account")
        .label(format!("{name}, account"))
        .role("button")
        .w_full()
        .h(48.0)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(10.0)
        .focusable(true)
        .child(avatar(s, t, &id, &name, false, 28.0))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(1.0)
                .a11y_hidden()
                .child(
                    text(name)
                        .key("me")
                        .font(t.font(13.0, 500.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(line)
                        .key("me-line")
                        .font(t.numeric(12.0, 400.0))
                        .color(t.text_3)
                        .truncate(),
                ),
        )
        .child(icon(&parts::CHEVRONS, 14.0).color(t.text_3).a11y_hidden());
    trigger = k.interactive(trigger);
    if open {
        trigger = trigger.fill(t.selected);
    }
    let trigger = trigger.on_press(|s: &mut State| {
        s.menu = if s.menu.is_some() {
            None
        } else {
            Some(model::Menu::Profile)
        }
    });
    Menu::new("account-menu")
        .label("Account")
        .trigger(trigger)
        .placement(Placement::TopStart)
        .min_width(200.0)
        .surface_fill(t.popover)
        .item(
            MenuItem::new("Settings")
                .key("settings")
                .icon(&parts::SETTINGS)
                .shortcut(crate::SETTINGS.label())
                .on_select(|s: &mut State| {
                    s.menu = None;
                    s.settings_open = true;
                    s.list_audio_devices();
                }),
        )
        .item(
            MenuItem::new("Log out")
                .key("log-out")
                .icon(&parts::LOG_OUT)
                .danger(true)
                .on_select(|s: &mut State| {
                    s.menu = None;
                    s.send(Command::Logout);
                }),
        )
        .open(open)
        .on_close(|s: &mut State| s.menu = None)
        .build(k, layer)
}

impl State {
    pub fn open_search(&mut self) {
        self.searching = true;
        self.search.focused = true;
    }

    pub fn close_search(&mut self) {
        self.searching = false;
        self.search.clear();
        self.finding = None;
    }
}

#[cfg(test)]
mod tests {
    use super::account_words;

    #[test]
    fn the_account_row_reads_as_connecting_until_the_account_is_known() {
        let words = |me: Option<(&str, &str)>, online| {
            let me = me.map(|(a, b)| (a.to_owned(), b.to_owned()));
            account_words(me.as_ref(), None, online)
        };
        assert_eq!(words(None, false), ("WhatsApp".into(), "Connecting".into()));
        assert_eq!(words(None, true), ("WhatsApp".into(), "Connecting".into()));
        let me = Some(("4512345678:3@s.whatsapp.net", "Astrid"));
        assert_eq!(words(me, true), ("Astrid".into(), "+4512345678".into()));
        assert_eq!(words(me, false), ("Astrid".into(), "Connecting".into()));
        let unnamed = Some(("4512345678@s.whatsapp.net", " "));
        assert_eq!(
            words(unnamed, true),
            ("+4512345678".into(), "+4512345678".into())
        );
        let gone = account_words(None, Some("Logged out"), false);
        assert_eq!(gone.1, "Logged out");
    }
}
