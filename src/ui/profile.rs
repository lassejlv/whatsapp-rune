//! The profile panel at the conversation's side: who a chat or a person is, and the name and
//! colour given them here. It opens from the chat's identity in the toolbar, or from a name in
//! a group.

use rune::{El, Tx, col, icon, row, text};
use rune_kit::{IconButton, IconButtonVariant, TextInput};

use super::parts::{self, avatar};
use super::theme::{self, Theme, identity, own_hue};
use crate::model::{self, State};
use crate::profile::HUES;

/// What each identity colour is called, for assistive technology.
const HUE_NAMES: [&str; HUES as usize] = [
    "Rose", "Coral", "Amber", "Gold", "Lime", "Green", "Teal", "Sky", "Blue", "Violet", "Plum",
    "Pink",
];

/// `buttons`: the window's own buttons sit over the panel's top, so it starts below them.
pub fn panel(s: &State, t: &Theme, buttons: bool) -> El {
    let Some(id) = s.profile_id().map(str::to_owned) else {
        return col().key("profile");
    };
    let group = model::is_group(&id);
    let (name, own_name) = match s.chats.get(&id) {
        Some(chat) => (s.chat_name(chat), s.whatsapp_chat_name(chat)),
        None => (s.person(&id), s.whatsapp_name(&id)),
    };
    let k = &t.k;
    let close = IconButton::new(&parts::X)
        .label("Close profile")
        .variant(IconButtonVariant::Ghost)
        .on_press(|s: &mut State| s.close_profile())
        .build(k)
        .key("profile-close");

    // From a person in a group, the way back to the group.
    let mut top = row().key("profile-top").w_full().h(32.0).center_y();
    if s.profile_of.is_some()
        && let Some(chat) = s.current()
    {
        let back_to = s.chat_name(chat);
        top = top.child(
            k.interactive(
                row()
                    .key("profile-back")
                    .role("button")
                    .label(format!("Back to {back_to}"))
                    .h(28.0)
                    .pl(4.0)
                    .pr(8.0)
                    .gap(6.0)
                    .radius(8.0)
                    .center_y()
                    .min_w(0.0)
                    .shrink()
                    .focusable(true)
                    .child(icon(&parts::ARROW_LEFT, 14.0).color(t.text_2))
                    .child(
                        text(back_to)
                            .font(t.font(13.0, 400.0))
                            .color(t.text_2)
                            .truncate(),
                    ),
            )
            .on_press(|s: &mut State| {
                s.profile_of = None;
                s.load_nickname();
            }),
        );
    }
    top = top.child(row().grow(1.0)).child(close);

    // Who this is: the picture, the name, and the number or what kind of chat it is.
    let mut identity_block = col()
        .key("profile-identity")
        .w_full()
        .items_center()
        .gap(4.0)
        .pt(4.0)
        .child(avatar(s, t, &id, &name, group, 72.0).mb(8.0))
        .child(
            text(name.clone())
                .key("profile-name")
                .font(t.font(17.0, 500.0))
                .color(t.text)
                .truncate()
                .selectable(true),
        );
    let line = if group {
        "Group".to_owned()
    } else if model::is_hidden(&id) {
        String::new()
    } else {
        format!("+{}", model::user_part(&id))
    };
    if !line.is_empty() {
        identity_block = identity_block.child(
            text(line)
                .key("profile-line")
                .font(t.numeric(13.0, 400.0))
                .color(t.text_2)
                .selectable(true),
        );
    }
    if name != own_name {
        identity_block = identity_block.child(
            text(format!("{own_name} on WhatsApp"))
                .key("profile-own-name")
                .font(t.font(12.0, 400.0))
                .color(t.text_3)
                .truncate(),
        );
    }

    let mut body = col()
        .key("profile-body")
        .w_full()
        .px(20.0)
        .pt(if buttons {
            8.0 + rune_kit::shell::TOOLBAR_HEIGHT
        } else {
            8.0
        })
        .pb(24.0)
        .gap(24.0)
        .child(top)
        .child(identity_block);

    // A person can be called from here, and one reached from a group written to.
    // A person or a group can be called from here, by voice or with video, and a person
    // reached from a group written to.
    let mut actions = row().key("profile-actions").w_full().gap(8.0);
    if s.profile_of.is_some() && !group {
        let to = id.clone();
        actions = actions.child(
            action(
                t,
                "profile-message",
                None,
                "Message",
                &format!("Message {name}"),
            )
            .on_press_tx(move |s: &mut State, tx: &mut Tx| {
                s.start_chat(&to);
                tx.scroll_to_bottom_instant("messages");
            }),
        );
    }
    if s.can_call(&id) {
        let (voice, video) = (id.clone(), id.clone());
        actions = actions
            .child(
                action(
                    t,
                    "profile-call",
                    Some(&parts::PHONE),
                    "Call",
                    &format!("Call {name}"),
                )
                .on_press(move |s: &mut State| s.start_call(&voice, false)),
            )
            .child(
                action(
                    t,
                    "profile-video",
                    Some(&parts::VIDEO),
                    "Video",
                    &format!("Video call {name}"),
                )
                .on_press(move |s: &mut State| s.start_call(&video, true)),
            );
    }
    body = body.child(actions);
    if s.profile_of.is_none()
        && let Some(chat) = s.chats.get(&id)
    {
        body = body.child(super::ephemeral::timer_row(s, t, chat));
    }

    body = body.child(field(
        t,
        "Nickname",
        TextInput::new(&s.nickname)
            .placeholder(own_name.clone())
            .label("Nickname")
            .height(34.0)
            .width(None)
            .on_edit(|s: &mut State| &mut s.nickname)
            .on_change(|s: &mut State, _: &mut Tx| s.nickname_typed())
            .build(k)
            .key("nickname"),
    ));
    body = body.child(field(t, "Colour", swatches(s, t, &id)));

    let custom = s.custom.contains_key(&id);
    let mut note = col().key("profile-note").w_full().gap(10.0);
    if custom {
        let reset_id = id.clone();
        note = note.child(
            k.interactive(
                row()
                    .key("profile-reset")
                    .role("button")
                    .label("Use the name and colour from WhatsApp")
                    .h(28.0)
                    .px(8.0)
                    .ml(-8.0)
                    .radius(8.0)
                    .center_y()
                    .focusable(true)
                    .child(
                        text("Use the name and colour from WhatsApp")
                            .font(t.font(13.0, 400.0))
                            .color(t.text_2),
                    ),
            )
            .on_press(move |s: &mut State| s.reset_custom(&reset_id)),
        );
    }
    note = note.child(
        text("Only you see these, on this computer")
            .font(t.font(12.0, 400.0))
            .color(t.text_3),
    );
    body = body.child(note);

    if group {
        body = body.child(people(s, t, &id));
    }

    col()
        .key("profile")
        .role("complementary")
        .label(format!("Profile of {name}"))
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .scroll_edge_fade(12.0)
        .child(body)
}

/// A quiet button the panel's width shares: dark stone, an icon and its words in the middle.
fn action(
    t: &Theme,
    key: &str,
    glyph: Option<&'static rune::Icon>,
    words: &str,
    label: &str,
) -> El {
    let mut inside = row().gap(6.0).center_y().a11y_hidden();
    if let Some(glyph) = glyph {
        inside = inside.child(icon(glyph, 14.0).color(t.text_2));
    }
    inside = inside.child(
        text(words.to_owned())
            .font(t.font(13.0, 500.0))
            .color(t.text),
    );
    t.k.interactive(
        row()
            .key(key.to_owned())
            .role("button")
            .label(label.to_owned())
            .grow(1.0)
            .w(0.0)
            .h(34.0)
            .radius(10.0)
            .center()
            .focusable(true)
            .fill(t.card)
            .border(1.0, t.edge)
            .child(inside),
    )
}

/// A small label over what it names.
fn field(t: &Theme, label: &str, content: El) -> El {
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

/// The identity colours, two rows of six. The one in use has a ring.
fn swatches(s: &State, t: &Theme, id: &str) -> El {
    let chosen = s.custom.get(id).and_then(|c| c.hue);
    let current = chosen.unwrap_or_else(|| own_hue(id));
    let mut rows = col()
        .key("swatches")
        .role("radiogroup")
        .label("Colour")
        .gap(10.0);
    for line in 0..2u8 {
        let mut r = row().gap(10.0);
        for i in line * 6..line * 6 + 6 {
            let on = i == current;
            let to = id.to_owned();
            let mut swatch = row()
                .key(format!("hue-{i}"))
                .role("radio")
                .label(HUE_NAMES[i as usize])
                .checked(on)
                .size(28.0, 28.0)
                .radius(14.0)
                .center()
                .focusable(true)
                .focus_ring(2.0, 2.0, t.text_3)
                .child(
                    row()
                        .size(20.0, 20.0)
                        .radius(10.0)
                        .fill(identity(theme::hue(id, Some(i)), t.dark)),
                );
            if on {
                swatch = swatch.border(1.5, t.text_2);
            }
            r = r.child(swatch.on_press(move |s: &mut State| s.set_hue(&to, Some(i))));
        }
        rows = rows.child(r);
    }
    rows
}

/// Who wrote in a group, each opening their own profile.
fn people(s: &State, t: &Theme, chat: &str) -> El {
    let people = s.people_in(chat);
    let mut list = col()
        .key("people")
        .role("list")
        .label("People")
        .w_full()
        .gap(2.0);
    if people.is_empty() {
        list = list.child(
            text("No one has written here yet")
                .font(t.font(13.0, 400.0))
                .color(t.text_3),
        );
    }
    for person in people.into_iter().take(64) {
        let name = s.person(&person);
        let to = person.clone();
        list = list.child(
            t.k.interactive(
                row()
                    .key(format!("person-{person}"))
                    .role("listitem")
                    .label(format!("{name}, profile"))
                    .w_full()
                    .h(40.0)
                    .px(8.0)
                    .ml(-8.0)
                    .gap(10.0)
                    .radius(8.0)
                    .center_y()
                    .focusable(true)
                    .child(avatar(s, t, &person, &name, false, 28.0))
                    .child(
                        text(name)
                            .font(t.font(13.0, 400.0))
                            .color(t.text)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0)
                            .a11y_hidden(),
                    ),
            )
            .on_press(move |s: &mut State| s.open_profile(&to)),
        );
    }
    field(t, "People", list)
}
