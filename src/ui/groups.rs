//! Groups in the window: the picker that makes a group or adds people to one, and the group's
//! part of the profile panel: its picture, name and description, who is in it and who runs
//! it, the invite link, and leaving.

use rune::{
    El, FileDialogOptions, Key, MessageButton, MessageDialog, PointerPress, PopupAnchor, PopupItem,
    PopupMenu, Tx, col, icon, row, text,
};
use rune_kit::{Dialog, TextArea, TextInput};

use super::parts::{self, avatar};
use super::theme::Theme;
use crate::groups::{ABOUT_MAX, NAME_MAX, NEW_PICTURE, Role, Step};
use crate::model::{self, State};

/// How many members the profile lists; the rest are counted.
const LISTED: usize = 64;

/// The "+" beside the search: a new chat, or a new group.
pub fn new_menu(tx: &mut Tx) {
    let items = PopupMenu::new()
        .item(PopupItem::new("chat", "New chat"))
        .item(PopupItem::new("group", "New group"));
    tx.popup_menu(
        items,
        "new-chat",
        |s: &mut State, picked: Option<&str>, _: &mut Tx| match picked {
            Some("chat") => {
                s.sidebar.set_open(true);
                s.open_search();
            }
            Some("group") => s.open_new_group(),
            _ => {}
        },
    );
}

/// The picker over the window, while it is open.
pub fn dialogs(s: &State, t: &Theme, layer: &mut Vec<El>) {
    let Some(flow) = &s.group_desk.flow else {
        return;
    };
    let mut dialog = match (&flow.to, flow.step) {
        (Some(chat), _) => {
            let name = s
                .chats
                .get(chat)
                .map(|c| s.chat_name(c))
                .unwrap_or_default();
            Dialog::new("group-flow", "Add people").description(name)
        }
        (None, _) => Dialog::new("group-flow", "New group"),
    };
    // Choosing people takes room to scroll; naming the group only what it shows.
    dialog = match flow.step {
        Step::People => dialog
            .height(520.0)
            .child(choose(s, t))
            .footer(people_footer(s, t)),
        Step::Details | Step::Creating => dialog
            .fit()
            .child(details(s, t))
            .footer(details_footer(s, t)),
    };
    dialog = dialog
        .open(true)
        .width(400.0)
        .on_close(|s: &mut State| s.close_flow());
    dialog.build(&t.k, layer);
}

/// Choosing people: a search, and everyone it finds with a round check.
fn choose(s: &State, t: &Theme) -> El {
    let picked = s
        .group_desk
        .flow
        .as_ref()
        .map(|f| f.picked.clone())
        .unwrap_or_default();
    let search = TextInput::new(&s.group_desk.search)
        .placeholder("Search name or number")
        .label("Search people")
        .leading_icon(&parts::SEARCH)
        .height(34.0)
        .width(None)
        .autofocus()
        .on_edit(|s: &mut State| &mut s.group_desk.search)
        .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
            if ev.key == Key::Escape && !s.group_desk.search.text.is_empty() {
                s.group_desk.search.clear();
                return true;
            }
            false
        })
        .build(&t.k)
        .key("group-search");
    let mut list = col()
        .key("candidates")
        .role("list")
        .label("People")
        .w_full()
        .gap(2.0);
    let candidates = s.candidates();
    if candidates.is_empty() {
        list = list.child(
            text("No one matches")
                .key("no-candidates")
                .font(t.font(13.0, 400.0))
                .color(t.text_3)
                .px(8.0)
                .py(8.0),
        );
    }
    for (id, name) in candidates {
        let on = picked.contains(&id);
        list = list.child(candidate(s, t, &id, &name, on));
    }
    col()
        .key("group-people")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .px(16.0)
        .gap(8.0)
        .child(search)
        .child(
            col()
                .key("candidates-scroll")
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .scroll_edge_fade(12.0)
                .child(list),
        )
}

/// Someone the picker offers: pressing the row chooses them, or lets them go.
fn candidate(s: &State, t: &Theme, id: &str, name: &str, on: bool) -> El {
    let line = if model::is_hidden(id) {
        String::new()
    } else {
        format!("+{}", model::user_part(id))
    };
    let mut lines = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .a11y_hidden()
        .child(
            text(name.to_owned())
                .font(t.font(14.0, 400.0))
                .color(t.text)
                .truncate(),
        );
    if !line.is_empty() && line != name {
        lines = lines.child(
            text(line)
                .font(t.numeric(12.0, 400.0))
                .color(t.text_3)
                .truncate(),
        );
    }
    let to = id.to_owned();
    t.k.interactive(
        row()
            .key(format!("pick-{id}"))
            .role("checkbox")
            .label(name.to_owned())
            .checked(on)
            .w_full()
            .h(48.0)
            .px(8.0)
            .gap(10.0)
            .radius(8.0)
            .center_y()
            .focusable(true)
            .child(avatar(s, t, id, name, false, 32.0))
            .child(lines)
            .child(check(t, on)),
    )
    .on_press(move |s: &mut State| s.toggle_pick(&to))
}

/// A round check: stone with a tick when chosen, an empty ring when not.
fn check(t: &Theme, on: bool) -> El {
    let mark = row().size(20.0, 20.0).radius(10.0).center().a11y_hidden();
    if on {
        mark.fill(t.primary)
            .border(1.0, t.primary_edge)
            .child(icon(&parts::CHECK, 12.0).color(t.primary_ink))
    } else {
        mark.border(1.5, t.text_3)
    }
}

fn people_footer(s: &State, t: &Theme) -> El {
    let Some(flow) = &s.group_desk.flow else {
        return row();
    };
    let count = flow.picked.len();
    let words = match count {
        0 => "Choose people".to_owned(),
        1 => "1 chosen".to_owned(),
        n => format!("{n} chosen"),
    };
    let ready = count > 0;
    let action = match flow.to {
        Some(_) => primary(t, "group-add", "Add", ready).on_press(|s: &mut State| s.add_picked()),
        None => primary(t, "group-next", "Next", ready).on_press(|s: &mut State| s.flow_next()),
    };
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(words)
                .key("picked-count")
                .font(t.numeric(13.0, 400.0))
                .color(t.text_3)
                .grow(1.0),
        )
        .child(action)
}

/// Naming a new group: its picture, its name, and who will be in it.
fn details(s: &State, t: &Theme) -> El {
    let Some(flow) = &s.group_desk.flow else {
        return col();
    };
    let creating = flow.step == Step::Creating;
    let chosen = flow.picture.is_some();
    let mut face = row()
        .key("new-group-picture")
        .role("button")
        .label(if chosen {
            "Change the group picture"
        } else {
            "Add a group picture"
        })
        .size(88.0, 88.0)
        .radius(44.0)
        .center()
        .focusable(!creating)
        .focus_ring(2.0, 2.0, t.text_3);
    face = match s.pictures.avatar_of(NEW_PICTURE).filter(|_| chosen) {
        Some(picture) => face.child(
            row()
                .size(88.0, 88.0)
                .radius(44.0)
                .pixels_fit(picture, rune::SurfaceFit::Fill)
                .a11y_hidden(),
        ),
        None => face
            .fill(t.raised)
            .border(1.0, t.edge)
            .child(icon(&parts::CAMERA, 24.0).color(t.text_2).a11y_hidden()),
    };
    if !creating {
        face =
            t.k.interactive(face)
                .on_press_tx(|_: &mut State, tx: &mut Tx| {
                    tx.open_file(picture_dialog(), |s: &mut State, picked, _: &mut Tx| {
                        if let Ok(Some(path)) = picked {
                            s.pick_group_picture(path);
                        }
                    });
                });
    }
    let name = TextInput::new(&s.group_desk.name)
        .placeholder("Group name")
        .label("Group name")
        .height(36.0)
        .width(None)
        .max_len(NAME_MAX)
        .autofocus()
        .read_only(creating)
        .on_edit(|s: &mut State| &mut s.group_desk.name)
        .on_submit(|s: &mut State, _: &mut Tx| s.create_group())
        .build(&t.k)
        .key("group-name-field");
    let names: Vec<String> = flow.picked.iter().map(|id| s.person(id)).collect();
    let with = format!("With {}", listed(&names));
    let mut body = col()
        .key("group-details")
        .w_full()
        .grow(1.0)
        .items_center()
        .gap(16.0)
        .px(16.0)
        .pt(12.0)
        .pb(24.0)
        .child(face)
        .child(name)
        .child(
            text(with)
                .key("group-with")
                .font(t.font(13.0, 400.0))
                .color(t.text_3)
                .wrap()
                .w_full()
                .align(rune::Align::Center),
        );
    if flow.failed {
        body = body.child(
            text("The group wasn't created. Try again")
                .key("group-failed")
                .font(t.font(13.0, 400.0))
                .color(t.k.c.danger.fg),
        );
    }
    body
}

fn details_footer(s: &State, t: &Theme) -> El {
    let Some(flow) = &s.group_desk.flow else {
        return row();
    };
    let creating = flow.step == Step::Creating;
    let named = !s.group_desk.name.text.trim().is_empty();
    let mut back = quiet(t, "group-back", "Back");
    if !creating {
        back = back.on_press(|s: &mut State| s.flow_back());
    }
    let create = if creating {
        primary(t, "group-create", "Creating", false)
    } else {
        primary(t, "group-create", "Create", named).on_press(|s: &mut State| s.create_group())
    };
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(back)
        .child(row().grow(1.0))
        .child(create)
}

/// The one primary action of a view: a stone button, or a quiet grey one until it is ready.
fn primary(t: &Theme, key: &str, words: &str, ready: bool) -> El {
    let button = row()
        .key(key.to_owned())
        .role("button")
        .label(words.to_owned())
        .h(32.0)
        .px(16.0)
        .radius(8.0)
        .center()
        .focusable(ready)
        .child(
            text(words.to_owned())
                .font(t.font(13.0, 500.0))
                .color(if ready { t.primary_ink } else { t.text_3 })
                .a11y_hidden(),
        );
    if !ready {
        return button.fill(t.hover).disabled(true);
    }
    let [near, far] = t.stone_shadow();
    t.k.interactive(
        button
            .fill(t.primary)
            .border(1.0, t.primary_edge)
            .box_shadow(near)
            .box_shadow(far)
            .focus_ring(2.0, 2.0, t.text),
    )
}

/// A secondary action: words only, a quiet step behind them on hover.
fn quiet(t: &Theme, key: &str, words: &str) -> El {
    t.k.interactive(
        row()
            .key(key.to_owned())
            .role("button")
            .label(words.to_owned())
            .h(32.0)
            .px(12.0)
            .radius(8.0)
            .center()
            .focusable(true)
            .child(
                text(words.to_owned())
                    .font(t.font(13.0, 500.0))
                    .color(t.text_2)
                    .a11y_hidden(),
            ),
    )
}

fn picture_dialog() -> FileDialogOptions {
    FileDialogOptions {
        title: "Group picture".into(),
        ..Default::default()
    }
    .filter("Pictures", &["jpg", "jpeg", "png", "webp"])
}

/// "Astrid", "Astrid and Mads", "Astrid, Mads and 2 others".
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [a, b] => format!("{a} and {b}"),
        [a, b, c] => format!("{a}, {b} and {c}"),
        [a, b, rest @ ..] => format!("{a}, {b} and {} others", rest.len()),
    }
}

// The group's part of the profile panel.

/// The group's picture: pressing it picks a new one, where this account may change it.
pub fn picture(s: &State, t: &Theme, chat: &str, name: &str) -> El {
    let face = avatar(s, t, chat, name, true, 72.0);
    if !s.can_edit_group(chat) {
        return face;
    }
    let badge = row()
        .size(24.0, 24.0)
        .radius(12.0)
        .center()
        .fill(t.raised)
        .border(1.0, t.edge)
        .pin(None, None, Some(-2.0), Some(-2.0))
        .child(icon(&parts::CAMERA, 13.0).color(t.text_2))
        .a11y_hidden();
    let id = chat.to_owned();
    row()
        .key("group-picture")
        .role("button")
        .label("Change the group picture")
        .size(72.0, 72.0)
        .radius(36.0)
        .focusable(true)
        .focus_ring(2.0, 2.0, t.text_3)
        .child(face)
        .child(badge)
        .on_press_tx(move |_: &mut State, tx: &mut Tx| {
            let id = id.clone();
            tx.open_file(
                picture_dialog(),
                move |s: &mut State, picked, _: &mut Tx| {
                    if let Ok(Some(path)) = picked {
                        s.set_group_picture(&id, path);
                    }
                },
            );
        })
}

/// The group's name: pressing it changes it in place, where this account may.
pub fn title(s: &State, t: &Theme, chat: &str, name: &str) -> El {
    if s.group_desk.renaming.as_deref() == Some(chat) {
        let (saved, left) = (chat.to_owned(), chat.to_owned());
        return TextInput::new(&s.group_desk.title)
            .placeholder("Group name")
            .label("Group name")
            .height(34.0)
            .width(None)
            .max_len(NAME_MAX)
            .on_edit(|s: &mut State| &mut s.group_desk.title)
            .on_submit(move |s: &mut State, _: &mut Tx| s.save_rename(&saved))
            .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
                if ev.key == Key::Escape {
                    s.cancel_rename();
                    return true;
                }
                false
            })
            .on_focus_change(move |s: &mut State, focused: bool, _: &mut Tx| {
                if !focused {
                    s.save_rename(&left);
                }
            })
            .build(&t.k)
            .key("group-rename");
    }
    let shown = text(name.to_owned())
        .key("profile-name")
        .font(t.font(17.0, 500.0))
        .color(t.text)
        .truncate();
    if !s.can_edit_group(chat) {
        return shown.selectable(true);
    }
    let id = chat.to_owned();
    t.k.interactive(
        row()
            .key("group-name")
            .role("button")
            .label(format!("{name}, change the group name"))
            .max_w(260.0)
            .min_w(0.0)
            .px(8.0)
            .py(2.0)
            .radius(8.0)
            .center()
            .focusable(true)
            .child(shown.a11y_hidden()),
    )
    .on_press(move |s: &mut State| s.start_rename(&id))
}

/// The group's description, changed in place where this account may. Nothing when there is
/// none and it can't be given one.
pub fn about(s: &State, t: &Theme, chat: &str) -> Option<El> {
    let group = s.group(chat)?;
    let editable = s.can_edit_group(chat);
    let content = if s.group_desk.describing.as_deref() == Some(chat) {
        let (saved, left) = (chat.to_owned(), chat.to_owned());
        TextArea::new(&s.group_desk.about)
            .placeholder("Add a description")
            .label("Description")
            .width(None)
            .auto_grow(2, 8)
            .max_len(ABOUT_MAX)
            .return_inserts_newline(false)
            .on_edit(|s: &mut State| &mut s.group_desk.about)
            .on_submit(move |s: &mut State, _: &mut Tx| s.save_describe(&saved))
            .on_key(|s: &mut State, ev: &rune::KeyEvent, _: &mut Tx| {
                if ev.key == Key::Escape {
                    s.cancel_describe();
                    return true;
                }
                false
            })
            .on_focus_change(move |s: &mut State, focused: bool, _: &mut Tx| {
                if !focused {
                    s.save_describe(&left);
                }
            })
            .build(&t.k)
            .key("group-about-field")
    } else {
        let words = match (&group.description, editable) {
            (Some(words), _) => text(words.clone())
                .font(t.font(13.0, 400.0))
                .color(t.text)
                .wrap()
                .w_full(),
            (None, true) => text("Add a description")
                .font(t.font(13.0, 400.0))
                .color(t.text_3),
            (None, false) => return None,
        };
        if editable {
            let id = chat.to_owned();
            t.k.interactive(
                row()
                    .key("group-about")
                    .role("button")
                    .label("Change the description")
                    .w_full()
                    .px(8.0)
                    .py(6.0)
                    .ml(-8.0)
                    .radius(8.0)
                    .focusable(true)
                    .child(words.a11y_hidden()),
            )
            .on_press(move |s: &mut State| s.start_describe(&id))
        } else {
            words.key("group-about").selectable(true)
        }
    };
    Some(labelled(t, "Description", content))
}

/// Who is in the group: the ways to add people and share the link, this account, everyone
/// else with who runs it, and leaving.
pub fn people(s: &State, t: &Theme, chat: &str) -> El {
    let people = s.people_in(chat);
    let known = s.group(chat).is_some();
    let mine = s.my_role(chat);
    let mut list = col()
        .key("people")
        .role("list")
        .label("People")
        .w_full()
        .gap(2.0);
    if s.can_add_people(chat) {
        let to = chat.to_owned();
        list = list.child(
            action_row(t, "add-people", &parts::USER_PLUS, "Add people")
                .on_press(move |s: &mut State| s.open_add_people(&to)),
        );
    }
    if s.is_group_admin(chat) {
        list = list.child(invite(s, t, chat));
    }
    if let Some(role) = mine {
        list = list.child(me_row(s, t, role, s.is_group_admin(chat)));
    }
    if people.is_empty() && !known {
        list = list.child(
            text("No one has written here yet")
                .font(t.font(13.0, 400.0))
                .color(t.text_3),
        );
    }
    let more = people.len().saturating_sub(LISTED);
    for person in people.iter().take(LISTED) {
        list = list.child(member_row(s, t, chat, person));
    }
    if more > 0 {
        list = list.child(
            text(format!("{more} more"))
                .key("people-more")
                .font(t.numeric(13.0, 400.0))
                .color(t.text_3)
                .py(8.0),
        );
    }
    let section = labelled(t, "People", list);
    if mine.is_none() {
        return section;
    }
    col()
        .key("group-people-section")
        .w_full()
        .gap(16.0)
        .child(section)
        .child(leave(s, t, chat))
}

/// A row in the people list that does something: a quiet round glyph and its words.
fn action_row(t: &Theme, key: &str, glyph: &'static rune::Icon, words: &str) -> El {
    t.k.interactive(
        row()
            .key(key.to_owned())
            .role("button")
            .label(words.to_owned())
            .w_full()
            .h(40.0)
            .px(8.0)
            .ml(-8.0)
            .gap(10.0)
            .radius(8.0)
            .center_y()
            .focusable(true)
            .child(
                row()
                    .size(28.0, 28.0)
                    .radius(14.0)
                    .center()
                    .fill(t.card)
                    .border(1.0, t.edge)
                    .child(icon(glyph, 14.0).color(t.text_2))
                    .a11y_hidden(),
            )
            .child(
                text(words.to_owned())
                    .font(t.font(13.0, 400.0))
                    .color(t.text)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0)
                    .a11y_hidden(),
            ),
    )
}

/// Copying the invite link; once it is here, a new one can replace it.
fn invite(s: &State, t: &Theme, chat: &str) -> El {
    let copied = s.just_copied(chat);
    let waiting = s.group_desk.copying.as_deref() == Some(chat);
    let to = chat.to_owned();
    let mut r = action_row(t, "invite-link", &parts::LINK, "Copy invite link")
        .on_press_tx(move |s: &mut State, tx: &mut Tx| s.copy_invite(&to, tx));
    if copied || waiting {
        r = r.child(
            text(if copied { "Copied" } else { "Getting link" })
                .key("invite-state")
                .font(t.font(12.0, 400.0))
                .color(t.text_3),
        );
    } else if s.group_desk.links.contains_key(chat) {
        let chat = chat.to_owned();
        r = r.child(
            t.k.interactive(
                row()
                    .key("invite-reset")
                    .role("button")
                    .label("Reset link")
                    .h(24.0)
                    .px(6.0)
                    .radius(6.0)
                    .center()
                    .focusable(true)
                    .child(
                        text("Reset link")
                            .font(t.font(12.0, 400.0))
                            .color(t.text_3)
                            .a11y_hidden(),
                    ),
            )
            .on_press(move |s: &mut State| {
                let asked = MessageDialog::warning("Reset the invite link?")
                    .detail("The link you shared stops working. People who joined with it stay.")
                    .button(MessageButton::destructive("Reset link"))
                    .button(MessageButton::cancel("Cancel"))
                    .show();
                if asked == Some(0) {
                    s.reset_invite(&chat);
                }
            }),
        );
    }
    r
}

/// This account in the list: "You", and whether it runs the group. `slot`: the rows carry a
/// menu button, so this one keeps its place empty and "Admin" lines up.
fn me_row(s: &State, t: &Theme, role: Role, slot: bool) -> El {
    let (id, name) = s.me.clone().unwrap_or_default();
    let mut r = row()
        .key("person-me")
        .role("listitem")
        .label(if role.is_admin() { "You, admin" } else { "You" })
        .w_full()
        .h(40.0)
        .px(8.0)
        .ml(-8.0)
        .gap(10.0)
        .center_y()
        .child(avatar(s, t, &id, &name, false, 28.0))
        .child(
            text("You")
                .font(t.font(13.0, 400.0))
                .color(t.text)
                .grow(1.0)
                .a11y_hidden(),
        );
    if role.is_admin() {
        r = r.child(admin_mark(t));
    }
    if slot {
        r = r.child(menu_slot());
    }
    r
}

/// The room a row's menu button takes, kept on rows without one.
fn menu_slot() -> El {
    row().size(28.0, 28.0).a11y_hidden()
}

fn admin_mark(t: &Theme) -> El {
    text("Admin")
        .key("admin")
        .font(t.font(12.0, 400.0))
        .color(t.text_3)
        .a11y_hidden()
}

/// Someone in the group: pressing the row opens their profile; its menu messages them and, for
/// an admin, makes them an admin or removes them.
fn member_row(s: &State, t: &Theme, chat: &str, person: &str) -> El {
    let name = s.person(person);
    let admin = s
        .group(chat)
        .and_then(|g| g.member(person))
        .is_some_and(|m| m.role.is_admin());
    let mut r = row()
        .key(format!("person-{person}"))
        .role("listitem")
        .label(if admin {
            format!("{name}, admin, profile")
        } else {
            format!("{name}, profile")
        })
        .w_full()
        .h(40.0)
        .px(8.0)
        .ml(-8.0)
        .gap(10.0)
        .radius(8.0)
        .center_y()
        .focusable(true)
        .child(avatar(s, t, person, &name, false, 28.0))
        .child(
            text(name.clone())
                .font(t.font(13.0, 400.0))
                .color(t.text)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden(),
        );
    if admin {
        r = r.child(admin_mark(t));
    }
    if s.can_manage(chat, person) {
        let key = format!("person-more-{person}");
        let (chat, who, at) = (chat.to_owned(), person.to_owned(), key.clone());
        r = r.child(
            t.k.interactive(
                row()
                    .key(key)
                    .role("button")
                    .label(format!("More for {name}"))
                    .size(28.0, 28.0)
                    .radius(8.0)
                    .center()
                    .focusable(true)
                    .child(icon(&parts::MORE, 16.0).color(t.text_3).a11y_hidden()),
            )
            .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                member_menu(s, &chat, &who, at.as_str(), tx)
            }),
        );
    } else if s.is_group_admin(chat) {
        r = r.child(menu_slot());
    }
    let (to, chat, who) = (person.to_owned(), chat.to_owned(), person.to_owned());
    t.k.interactive(r)
        .on_press(move |s: &mut State| s.open_profile(&to))
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| {
            member_menu(s, &chat, &who, at, tx)
        })
}

/// What can be done about someone in the group.
fn member_menu(s: &mut State, chat: &str, who: &str, at: impl Into<PopupAnchor>, tx: &mut Tx) {
    let name = s.person(who);
    let first = name.split_whitespace().next().unwrap_or(&name).to_owned();
    let mut items = PopupMenu::new().item(PopupItem::new("message", format!("Message {first}")));
    if s.can_manage(chat, who) {
        let admin = s
            .group(chat)
            .and_then(|g| g.member(who))
            .is_some_and(|m| m.role.is_admin());
        items = items
            .separator()
            .item(if admin {
                PopupItem::new("demote", "Remove admin")
            } else {
                PopupItem::new("promote", "Make admin")
            })
            .item(PopupItem::new("remove", "Remove from group"));
    }
    let group = s
        .chats
        .get(chat)
        .map(|c| s.chat_name(c))
        .unwrap_or_default();
    let (chat, who) = (chat.to_owned(), who.to_owned());
    tx.popup_menu(
        items,
        at,
        move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
            Some("message") => {
                s.start_chat(&who);
                tx.scroll_to_bottom_instant("messages");
            }
            Some("promote") => s.set_admin(&chat, &who, true),
            Some("demote") => s.set_admin(&chat, &who, false),
            Some("remove") => {
                let asked = MessageDialog::warning(format!("Remove {name} from {group}?"))
                    .detail("They can be added again later.")
                    .button(MessageButton::destructive("Remove"))
                    .button(MessageButton::cancel("Cancel"))
                    .show();
                if asked == Some(0) {
                    s.remove_member(&chat, &who);
                }
            }
            _ => {}
        },
    )
}

/// Leaving the group, after asking: in red, since its messages stop.
fn leave(s: &State, t: &Theme, chat: &str) -> El {
    let red = t.k.c.danger.fg;
    let group = s
        .chats
        .get(chat)
        .map(|c| s.chat_name(c))
        .unwrap_or_default();
    let id = chat.to_owned();
    t.k.interactive(
        row()
            .key("leave-group")
            .role("button")
            .label("Leave group")
            .w_full()
            .h(40.0)
            .px(8.0)
            .ml(-8.0)
            .gap(10.0)
            .radius(8.0)
            .center_y()
            .focusable(true)
            .child(
                row()
                    .size(28.0, 28.0)
                    .center()
                    .child(icon(&parts::LOG_OUT, 16.0).color(red))
                    .a11y_hidden(),
            )
            .child(
                text("Leave group")
                    .font(t.font(13.0, 400.0))
                    .color(red)
                    .a11y_hidden(),
            ),
    )
    .on_press(move |s: &mut State| {
        let asked = MessageDialog::warning(format!("Leave {group}?"))
            .detail("Its new messages stop coming here. An admin can add you again.")
            .button(MessageButton::destructive("Leave"))
            .button(MessageButton::cancel("Cancel"))
            .show();
        if asked == Some(0) {
            s.leave_group(&id);
        }
    })
}

/// A small label over what it names, as the profile's other fields have.
fn labelled(t: &Theme, label: &str, content: El) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(
            text(label.to_owned())
                .font(t.font(12.0, 500.0))
                .color(t.text_2)
                .a11y_hidden(),
        )
        .child(content)
}
