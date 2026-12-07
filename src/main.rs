//! A native WhatsApp client drawn with Rune.
//!
//! ```sh
//! cargo run                                                     # the window
//! cargo run -- --list-scenes
//! cargo run -- --snap out/chats.png --scene chats --theme dark --scale 2
//! cargo test
//! ```

// A release build on Windows opens no console window beside the app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod backend;
mod calls;
mod ephemeral;
mod files;
mod format;
mod groups;
mod links;
mod mentions;
mod model;
mod pictures;
mod polls;
mod profile;
mod qr;
mod sample;
mod settings;
mod status;
mod stickers;
mod store;
mod time;
mod ui;
mod voice;

use std::sync::LazyLock;

use rune::{AppSpec, Chord, Chrome, Key, KeyEvent, MenuItem, Tx};
use rune_kit::shell;

use model::State;

pub const SIZE: (f32, f32) = (1040.0, 700.0);

pub static SEARCH: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("mod+k").expect("a valid chord"));
static NEW_CHAT: LazyLock<Chord> = LazyLock::new(|| Chord::parse("mod+n").expect("a valid chord"));
/// ⌘, on a Mac and Ctrl+, elsewhere: Settings, opened or closed.
pub static SETTINGS: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("mod+comma").expect("a valid chord"));
/// ⌘U on a Mac and Ctrl+U elsewhere: the Status page ("updates"), opened or closed.
pub static STATUS: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("mod+u").expect("a valid chord"));
/// The open chat's profile at the side.
static PROFILE: LazyLock<Chord> = LazyLock::new(|| Chord::parse("mod+i").expect("a valid chord"));
/// What sends a message when Return starts a new line (see Settings).
pub static SEND_KEYS: LazyLock<Chord> =
    LazyLock::new(|| Chord::parse("mod+enter").expect("a valid chord"));

/// The chats and settings as the last run left them. A scripted or rendered run starts empty.
fn init() -> State {
    let mut state = State::new();
    if !rune::is_headless()
        && let Some(dir) = store::data_dir()
    {
        state.settings = settings::Settings::load(&dir);
        state.media_dir = dir.join(store::MEDIA);
        state.avatar_dir = dir.join(store::AVATARS);
        state.restore(store::load(&dir));
    }
    state
}

/// Settings opens over the chats, or closes back to them.
fn toggle_settings(s: &mut State, _: &mut Tx) {
    s.settings_open = !s.settings_open;
    s.menu = None;
    if s.settings_open {
        s.list_audio_devices();
    }
}

/// Pictures decode on Rune's worker and wake the window when they are ready.
fn setup(s: &mut State, waker: rune::Waker) {
    s.wake_with(waker);
}

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let sound = s.tick_sound(tx);
    let devices = s.take_audio_devices();
    let recording = s.tick_recording(tx);
    let status = s.tick_status(now, tx);
    let viewer = s.tick_viewer(tx);
    let copied = s.tick_groups(tx);
    let previews = s.take_link_previews();
    s.tick_call(now, tx) || sound || devices || recording || status || viewer || copied || previews
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if SETTINGS.matches_tx(ev, tx) {
        if matches!(s.link, model::Link::Linked) {
            toggle_settings(s, tx);
        }
        return true;
    }
    if s.settings_open {
        if ev.key == Key::Escape {
            s.settings_open = false;
            return true;
        }
        return false;
    }
    if STATUS.matches_tx(ev, tx) {
        if matches!(s.link, model::Link::Linked) {
            s.toggle_status();
        }
        return true;
    }
    if s.stories.open {
        return s.status_key(ev);
    }
    if PROFILE.matches_tx(ev, tx) {
        s.toggle_profile();
        return true;
    }
    if shell::is_sidebar_toggle(ev) {
        s.sidebar.toggle();
        return true;
    }
    if SEARCH.matches_tx(ev, tx) || NEW_CHAT.matches_tx(ev, tx) {
        s.sidebar.set_open(true);
        s.open_search();
        return true;
    }
    if ev.key == Key::Escape && s.searching {
        s.close_search();
        return true;
    }
    if ev.key == Key::Escape && s.recording.is_some() {
        s.cancel_recording();
        return true;
    }
    if ev.key == Key::Escape && s.polls.form.is_some() {
        s.close_poll_form();
        return true;
    }
    if ev.key == Key::Escape && s.picker.is_some() {
        s.picker = None;
        return true;
    }
    if ev.key == Key::Escape && s.editing.is_some() {
        s.cancel_edit();
        return true;
    }
    if ev.key == Key::Escape && s.replying.is_some() {
        s.replying = None;
        return true;
    }
    if ev.key == Key::Escape && s.profile.is_open() {
        s.close_profile();
        return true;
    }
    false
}

pub fn spec() -> AppSpec<State> {
    AppSpec::<State> {
        min_size: Some((720.0, 480.0)),
        scenes: sample::SCENES,
        on_key: Some(on_key),
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new("WhatsApp", SIZE, init, ui::view)
    }
}

fn main() {
    if !rune::is_headless() {
        windows_identity();
    }
    // Starts the GPU device while the platform starts; the first window takes it.
    rune::prewarm_gpu();
    // A quitting app ends at once, without `atexit`: what the log still has queued is written
    // first.
    rune::fast_exit(store::flush_all);
    // The traffic lights sit centred on the toolbar band of the framed panel.
    let chrome = Chrome {
        full_size_content: true,
        traffic_lights: Some((16.0, 25.0)),
        drag_regions: true,
    };
    // The window takes the appearance Settings chose before it first draws.
    let appearance = store::data_dir()
        .filter(|_| !rune::is_headless())
        .map(|dir| settings::Settings::load(&dir).appearance)
        .unwrap_or_default();
    let mut app = rune::App::new(spec())
        .window_options(rune::WindowOptions {
            // Only the Mac's sidebar material shows through the window.
            transparent: cfg!(target_os = "macos"),
            ..Default::default()
        })
        .chrome(chrome)
        .color_scheme(appearance.scheme())
        .standard_menus()
        // The app menu's Settings item, where a Mac app keeps it. Other platforms take the
        // same keys in `on_key`.
        .menu_item(
            MenuItem::new("Settings…", toggle_settings)
                .id("settings")
                .key_equivalent("cmd+comma".parse().expect("a valid shortcut")),
        );
    // Elsewhere the app draws the title bar too: the toolbar band and the frame above the panel,
    // with the platform's own window buttons over its trailing end (Windows' minimize, maximize
    // and close; on GNOME, the round buttons its layout names). The views keep clear of them.
    #[cfg(not(target_os = "macos"))]
    {
        app = app.titlebar(rune::Titlebar::new(8.0 + shell::TOOLBAR_HEIGHT));
    }
    if !rune::is_headless() {
        // Once the window is up: its icon carries the unread count, and the person is asked
        // whether messages may be announced.
        let ready = app.handle();
        app = app.on_ready(move |window| {
            let window = window.clone();
            ready.update(move |s: &mut State, _| s.use_window(window));
            rune_notify::request_permission(|_| {});
        });
        // Pressing a notification opens its chat; words typed into it are sent there.
        let pressed = app.handle();
        rune_notify::on_click(move |click| {
            let Some(chat) = click.get("chat").map(str::to_owned) else {
                return;
            };
            let reply = click.input("reply").map(str::to_owned);
            pressed.update(move |s: &mut State, tx| s.notice_clicked(&chat, reply, tx));
        });
    }
    if !rune::is_headless()
        && let Some(dir) = store::data_dir()
    {
        let handle = app.handle();
        // Once the saved chats are loaded: write them back as one compact log, then connect.
        app.handle().update(move |s: &mut State, _| {
            let log = store::Store::open(dir.clone());
            log.rewrite(s.snapshot());
            s.store = Some(log.clone());
            let seed = backend::Seed {
                account: s.me.as_ref().map(|(id, _)| id.clone()),
                aliases: s.aliases.clone(),
                hidden: s.hidden_ids(),
                avatars: s.avatars.clone(),
                available: s.focused && s.settings.online,
            };
            s.backend = Some(backend::start(handle, dir, log, seed));
        });
    }
    app.run();
}

/// On Windows: one copy of the app runs at a time (two would share one WhatsApp session), its
/// windows carry its icon, and its notifications its name and icon. Nothing elsewhere.
fn windows_identity() {
    #[cfg(windows)]
    {
        /// Who the app is to Windows: its notifications, its taskbar group, its one copy. The
        /// same as the Mac bundle's identifier.
        const APP_USER_MODEL_ID: &str = "local.whatsapp-rune";
        if !rune::single_instance(APP_USER_MODEL_ID) {
            std::process::exit(0);
        }
        const ICON: &[u8] = include_bytes!("../assets/icon.png");
        let _ = rune::set_app_icon(ICON);
        let mut identity = rune_notify::Identity::new(APP_USER_MODEL_ID, "WhatsApp");
        // A toast takes its icon from a file, so the app writes one beside its data.
        if let Some(dir) = store::data_dir()
            && std::fs::create_dir_all(&dir).is_ok()
        {
            let icon = dir.join("icon.png");
            if std::fs::read(&icon).ok().as_deref() != Some(ICON) {
                let _ = std::fs::write(&icon, ICON);
            }
            identity = identity.icon(icon);
        }
        let _ = rune_notify::register(&identity);
    }
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;
    use crate::model::{Kind, Link, Message, Status, Update};
    use crate::sample::{ASTRID, GROUP, linked};

    fn runtime(state: State) -> Runtime<State> {
        let mut rt = Runtime::new(state, ui::view, SIZE, Env::new(true, 2.0));
        rt.frame(0.0);
        rt
    }

    fn settle(rt: &mut Runtime<State>) {
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
    }

    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("no element keyed {key:?}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(rt);
    }

    fn incoming(id: &str, text: &str, ts: i64) -> Message {
        Message {
            id: id.into(),
            text: text.into(),
            ts,
            status: Status::Delivered,
            ..Message::default()
        }
    }

    #[test]
    fn an_unlinked_device_shows_the_code_and_no_chats() {
        let mut state = State::new();
        state.link = crate::qr::qr("2@code,key,key,key").map_or(Link::Starting, Link::Code);
        let rt = runtime(state);
        assert!(rt.find("code").is_some(), "the code is drawn");
        assert!(rt.find("sidebar").is_none());
    }

    #[test]
    fn pressing_a_chat_opens_it_and_reads_it() {
        let mut rt = runtime(linked());
        assert!(rt.find("no-chat").is_some());
        assert_eq!(rt.state.chats[GROUP].unread, 2);
        tap(&mut rt, &format!("chat-{GROUP}"));
        assert_eq!(rt.state.selected.as_deref(), Some(GROUP));
        assert_eq!(rt.state.chats[GROUP].unread, 0);
        assert!(rt.find("msg-g7").is_some(), "the latest message is drawn");
    }

    #[test]
    fn send_adds_a_pending_message_and_empties_the_field() {
        let mut state = linked();
        state.select(ASTRID);
        state.draft = rune::TextEdit::new("  Ja tak  ");
        let mut rt = runtime(state);
        let before = rt.state.chats[ASTRID].messages.len();
        tap(&mut rt, "send");
        let chat = &rt.state.chats[ASTRID];
        assert_eq!(chat.messages.len(), before + 1);
        let last = chat.last().expect("a message");
        assert_eq!(
            (last.text.as_str(), last.status, last.from_me),
            ("Ja tak", Status::Pending, true)
        );
        assert!(rt.state.draft.text.is_empty());
        assert_eq!(rt.state.order[0], ASTRID, "the chat moves to the top");
    }

    #[test]
    fn a_blank_draft_sends_nothing() {
        let mut state = linked();
        state.select(ASTRID);
        state.draft = rune::TextEdit::new("   ");
        let mut rt = runtime(state);
        let before = rt.state.chats[ASTRID].messages.len();
        tap(&mut rt, "send");
        assert_eq!(rt.state.chats[ASTRID].messages.len(), before);
    }

    #[test]
    fn drafts_stay_with_their_chat() {
        let mut state = linked();
        state.select(ASTRID);
        state.draft = rune::TextEdit::new("Halvfærdig");
        let mut rt = runtime(state);
        tap(&mut rt, &format!("chat-{GROUP}"));
        assert!(rt.state.draft.text.is_empty());
        tap(&mut rt, &format!("chat-{ASTRID}"));
        assert_eq!(rt.state.draft.text, "Halvfærdig");
    }

    #[test]
    fn an_incoming_message_counts_as_unread_only_in_a_closed_chat() {
        let mut state = linked();
        state.select(ASTRID);
        let now = state.clock.now;
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: incoming("x1", "Kaffe?", now),
        });
        state.apply(Update::Message {
            chat: GROUP.into(),
            message: incoming("x2", "Hej", now),
        });
        assert_eq!(state.chats[ASTRID].unread, 0);
        assert_eq!(state.chats[GROUP].unread, 3);
        // The same message again (a resend, a history replay) changes nothing.
        state.apply(Update::Message {
            chat: GROUP.into(),
            message: incoming("x2", "Hej", now),
        });
        assert_eq!(state.chats[GROUP].unread, 3);
    }

    #[test]
    fn receipts_only_move_a_message_forward() {
        let mut state = linked();
        let set = |state: &mut State, status| {
            state.apply(Update::Status {
                chat: ASTRID.into(),
                ids: vec!["a9".into()],
                status,
            })
        };
        set(&mut state, Status::Read);
        set(&mut state, Status::Delivered);
        let status = state.chats[ASTRID]
            .messages
            .iter()
            .find(|m| m.id == "a9")
            .map(|m| m.status);
        assert_eq!(status, Some(Status::Read));
    }

    #[test]
    fn a_sent_message_keeps_its_place_when_its_server_id_comes() {
        let mut state = linked();
        state.select(ASTRID);
        state.draft = rune::TextEdit::new("Hej");
        state.send_draft();
        let local = state.chats[ASTRID].last().expect("a message").id.clone();
        let sent_at = state.chats[ASTRID].last_ts();
        // A reply lands before the send finishes, and the send finishes later still.
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: incoming("reply-1", "Hej selv", sent_at + 1),
        });
        state.apply(Update::Sent {
            chat: ASTRID.into(),
            local,
            id: "3EB0SORT".into(),
            ts: sent_at + 5,
        });
        let chat = &state.chats[ASTRID];
        assert!(
            chat.messages.windows(2).all(|p| p[0].ts <= p[1].ts),
            "still in order"
        );
        let sent = chat.message("3EB0SORT").expect("the sent message");
        assert_eq!(sent.ts, sent_at);
        assert_eq!(chat.last().map(|m| m.id.as_str()), Some("reply-1"));
    }

    #[test]
    fn a_sent_message_takes_its_server_id() {
        let mut state = linked();
        state.select(ASTRID);
        state.draft = rune::TextEdit::new("Hej");
        state.send_draft();
        let local = state.chats[ASTRID].last().expect("a message").id.clone();
        state.apply(Update::Sent {
            chat: ASTRID.into(),
            local,
            id: "3EB0FF".into(),
            ts: state.clock.now,
        });
        let last = state.chats[ASTRID].last().expect("a message");
        assert_eq!((last.id.as_str(), last.status), ("3EB0FF", Status::Sent));
        state.apply(Update::Status {
            chat: ASTRID.into(),
            ids: vec!["3EB0FF".into()],
            status: Status::Delivered,
        });
        assert_eq!(
            state.chats[ASTRID].last().map(|m| m.status),
            Some(Status::Delivered)
        );
    }

    #[test]
    fn search_filters_the_list_and_escape_restores_it() {
        let mut rt = runtime(linked());
        tap(&mut rt, "search");
        assert!(rt.state.searching);
        rt.paste("mads");
        settle(&mut rt);
        assert_eq!(rt.state.visible().len(), 1);
        assert!(rt.find(&format!("chat-{ASTRID}")).is_none());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        });
        settle(&mut rt);
        assert!(!rt.state.searching);
        assert!(rt.find(&format!("chat-{ASTRID}")).is_some());
    }

    #[test]
    fn the_log_replays_to_the_same_chats() {
        let state = linked();
        let mut replayed = State::new();
        replayed.apply_all(state.snapshot());
        assert_eq!(replayed.order, state.order);
        assert_eq!(replayed.chats[GROUP].unread, 2);
        assert_eq!(
            replayed.chats[ASTRID].messages,
            state.chats[ASTRID].messages
        );
        assert_eq!(replayed.chat_name(&replayed.chats[GROUP]), "Søndagsløb");
    }

    #[test]
    fn history_adds_messages_without_counting_them_unread() {
        let mut state = linked();
        let before = state.chats[ASTRID].unread;
        let last = state.chats[ASTRID].last_ts();
        state.apply(Update::History {
            chat: ASTRID.into(),
            messages: vec![incoming("old-1", "Fra sidste år", last - 400 * 86_400)],
            earlier: false,
        });
        let chat = &state.chats[ASTRID];
        assert_eq!(chat.unread, before);
        assert_eq!(chat.messages[0].id, "old-1");
        assert_eq!(chat.last_ts(), last);
    }

    #[test]
    fn a_phone_name_never_replaces_a_saved_one() {
        let mut state = State::new();
        let name = |name: &str, weak| Update::Name {
            id: ASTRID.into(),
            name: name.into(),
            weak,
        };
        state.apply(name("astrid 🌿", true));
        assert_eq!(state.person(ASTRID), "astrid 🌿");
        state.apply(name("Astrid Møller", false));
        state.apply(name("astrid 🌿", true));
        assert_eq!(state.person(ASTRID), "Astrid Møller");
    }

    #[test]
    fn a_typing_notice_expires_unless_a_newer_one_replaced_it() {
        let mut state = linked();
        state.set_typing(ASTRID, Some(ASTRID.into()), 1);
        state.set_typing(ASTRID, Some(ASTRID.into()), 2);
        assert!(!state.typing_expired(ASTRID, 1));
        assert!(state.chats[ASTRID].typing.is_some());
        assert!(state.typing_expired(ASTRID, 2));
        assert!(state.chats[ASTRID].typing.is_none());
    }

    #[test]
    fn nothing_is_read_while_the_window_is_in_the_background() {
        let mut state = linked();
        state.select(ASTRID);
        state.set_focused(false);
        let ts = state.clock.now;
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: incoming("bg-1", "Er du der?", ts),
        });
        assert_eq!(state.chats[ASTRID].unread, 1);
        state.set_focused(true);
        assert_eq!(state.chats[ASTRID].unread, 0);
    }

    #[test]
    fn a_relaunch_fails_what_was_still_sending() {
        let mut state = linked();
        state.select(ASTRID);
        state.draft = rune::TextEdit::new("Sendes aldrig");
        state.send_draft();
        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        let last = relaunched.chats[ASTRID]
            .last()
            .expect("the message is kept");
        assert_eq!(last.text, "Sendes aldrig");
        assert_eq!(last.status, Status::Failed);
    }

    #[test]
    fn a_message_sent_now_lands_below_one_from_a_later_clock() {
        let mut state = linked();
        state.select(ASTRID);
        let ahead = state.clock.now + 30;
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: incoming("ahead-1", "Lige nu", ahead),
        });
        state.draft = rune::TextEdit::new("Svar");
        state.send_draft();
        assert_eq!(
            state.chats[ASTRID].last().map(|m| m.text.as_str()),
            Some("Svar")
        );
    }

    /// A message this account sent `ago` seconds before the app clock.
    fn sent(state: &mut State, id: &str, text: &str, ago: i64) {
        let ts = state.clock.now - ago;
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: Message {
                id: id.into(),
                from_me: true,
                text: text.into(),
                ts,
                status: Status::Delivered,
                ..Message::default()
            },
        });
    }

    #[test]
    fn an_edit_changes_the_text_and_brings_the_draft_back() {
        let mut state = linked();
        state.select(ASTRID);
        sent(&mut state, "e1", "Vi ses kl 18", 60);
        state.draft = rune::TextEdit::new("Halvfærdig");
        state.start_edit("e1");
        assert_eq!(state.draft.text, "Vi ses kl 18");
        let mut rt = runtime(state);
        assert!(
            rt.find("editing").is_some(),
            "the strip says what is edited"
        );
        rt.state.draft = rune::TextEdit::new("Vi ses kl 19");
        tap(&mut rt, "send");
        let m = rt.state.chats[ASTRID].message("e1").expect("the message");
        assert_eq!((m.text.as_str(), m.edited), ("Vi ses kl 19", true));
        assert_eq!(rt.state.draft.text, "Halvfærdig");
        assert!(rt.state.editing.is_none());
        assert_eq!(
            rt.state.chats[ASTRID].last().map(|m| m.id.as_str()),
            Some("e1"),
            "an edit sends no new message"
        );
    }

    #[test]
    fn escape_lets_go_of_an_edit_without_changing_anything() {
        let mut state = linked();
        state.select(ASTRID);
        sent(&mut state, "e1", "Vi ses kl 18", 60);
        state.draft = rune::TextEdit::new("Halvfærdig");
        state.start_edit("e1");
        state.draft = rune::TextEdit::new("Noget andet");
        state.draft.focused = true;
        let mut rt = runtime(state);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        });
        settle(&mut rt);
        let m = rt.state.chats[ASTRID].message("e1").expect("the message");
        assert_eq!((m.text.as_str(), m.edited), ("Vi ses kl 18", false));
        assert_eq!(rt.state.draft.text, "Halvfærdig");
    }

    #[test]
    fn only_recent_own_messages_can_be_edited_or_deleted() {
        let mut state = linked();
        state.select(ASTRID);
        sent(&mut state, "new", "Nu", 60);
        sent(&mut state, "old", "I går", 20 * 60);
        sent(&mut state, "ancient", "Sidste uge", 7 * 86_400);
        let can = |s: &State, id: &str| {
            let m = s.chats[ASTRID].message(id).expect("a message");
            (s.can_edit(m), s.can_unsend(m))
        };
        assert_eq!(can(&state, "new"), (true, true));
        assert_eq!(can(&state, "old"), (false, true));
        assert_eq!(can(&state, "ancient"), (false, false));
        assert_eq!(can(&state, "a7"), (false, false), "someone else's");
        state.start_edit("old");
        assert!(state.editing.is_none());
    }

    #[test]
    fn deleting_for_everyone_leaves_a_deleted_message() {
        let mut state = linked();
        state.select(ASTRID);
        sent(&mut state, "d1", "Forkert chat", 60);
        state.reply_to("d1");
        state.unsend("d1");
        let m = state.chats[ASTRID]
            .message("d1")
            .expect("the message stays");
        assert_eq!((m.kind, m.text.as_str()), (Kind::Deleted, ""));
        assert!(state.replying.is_none());
        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        let m = relaunched.chats[ASTRID].message("d1").expect("kept");
        assert_eq!(m.kind, Kind::Deleted);
    }

    #[test]
    fn only_the_author_edits_or_deletes_a_message() {
        use crate::sample::MADS;
        let mut state = linked();
        let stranger = "4500000000@s.whatsapp.net";
        let text = |s: &State| s.chats[GROUP].message("g1").expect("g1").text.clone();
        let before = text(&state);
        let edit = |from_me, sender: Option<&str>| Update::Edited {
            chat: GROUP.into(),
            id: "g1".into(),
            text: "Forfalsket".into(),
            from_me,
            sender: sender.map(str::to_owned),
        };
        state.apply(edit(Some(false), Some(stranger)));
        state.apply(edit(Some(true), None));
        assert_eq!(text(&state), before, "not the author");
        state.apply(Update::Deleted {
            chat: GROUP.into(),
            id: "g1".into(),
            from_me: Some(false),
            sender: Some(stranger.into()),
        });
        assert_ne!(
            state.chats[GROUP].message("g1").unwrap().kind,
            Kind::Deleted
        );

        state.apply(edit(Some(false), Some(MADS)));
        assert_eq!(text(&state), "Forfalsket");
        state.apply(Update::Deleted {
            chat: GROUP.into(),
            id: "g1".into(),
            from_me: Some(false),
            sender: Some(MADS.into()),
        });
        state.apply(edit(Some(false), Some(MADS)));
        let m = state.chats[GROUP].message("g1").unwrap();
        assert_eq!(
            (m.kind, m.text.as_str()),
            (Kind::Deleted, ""),
            "stays deleted"
        );

        // A log line from before authors were carried still applies.
        let old: Update = serde_json::from_str(
            r#"{"Edited":{"chat":"120363041234567890@g.us","id":"g2","text":"Gammel"}}"#,
        )
        .expect("an old edit");
        state.apply(old);
        assert_eq!(state.chats[GROUP].message("g2").unwrap().text, "Gammel");
    }

    #[test]
    fn forwarding_sends_a_marked_copy_and_keeps_the_chat_open() {
        let mut state = linked();
        state.select(ASTRID);
        let before = state.chats[GROUP].messages.len();
        let targets = state.forward_targets(12);
        assert!(
            targets.iter().all(|(id, _)| id != ASTRID),
            "not the open chat"
        );
        assert!(targets.iter().any(|(id, _)| id == GROUP));
        state.forward("a7", GROUP);
        assert_eq!(state.selected.as_deref(), Some(ASTRID));
        let chat = &state.chats[GROUP];
        assert_eq!(chat.messages.len(), before + 1);
        let last = chat.last().expect("the copy");
        assert!(last.text.starts_with("Jo, og der er elevator"));
        assert_eq!(
            (
                last.from_me,
                last.forwarded,
                last.status,
                last.quote.is_none()
            ),
            (true, true, Status::Pending, true)
        );
        assert_eq!(state.order[0], GROUP, "the chat it went to moves up");
        let id = last.id.clone();
        let mut rt = runtime({
            let mut relaunched = State::new();
            relaunched.restore(state.snapshot());
            relaunched.select(GROUP);
            relaunched
        });
        settle(&mut rt);
        assert!(
            rt.find(&format!("msg-{id}/line/stack/bubble/forwarded"))
                .is_some(),
            "the copy says it was forwarded"
        );
    }

    #[test]
    fn a_file_is_forwarded_only_once_it_is_here() {
        use crate::model::Media;
        let file = std::env::temp_dir().join(format!("wa-forward-{}.pdf", std::process::id()));
        std::fs::write(&file, b"%PDF-1.4").expect("a file");
        let mut state = linked();
        state.select(ASTRID);
        let doc = |id: &str, file: Option<String>| Message {
            id: id.into(),
            kind: Kind::Document,
            ts: state.clock.now,
            status: Status::Delivered,
            media: Some(Media {
                path: "/v/t62/doc".into(),
                size: 8,
                name: Some("Budget.pdf".into()),
                file,
                ..Media::default()
            }),
            ..Message::default()
        };
        let (here, away) = (
            doc("f1", Some(file.to_string_lossy().into_owned())),
            doc("f2", None),
        );
        state.apply_all([
            Update::Message {
                chat: ASTRID.into(),
                message: here,
            },
            Update::Message {
                chat: ASTRID.into(),
                message: away,
            },
        ]);
        let can = |s: &State, id: &str| s.can_forward(s.chats[ASTRID].message(id).unwrap());
        assert!(can(&state, "f1"));
        assert!(!can(&state, "f2"), "not fetched yet");
        state.forward("f2", GROUP);
        state.forward("f1", GROUP);
        let last = state.chats[GROUP].last().expect("the copy");
        let media = last.media.as_ref().expect("a file");
        assert_eq!(
            (last.kind, media.name.as_deref(), media.path.as_str()),
            (Kind::Document, Some("Budget.pdf"), ""),
            "uploaded again, not pointing at the original"
        );
        assert_eq!(media.file.as_deref(), Some(file.to_str().unwrap()));
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn locations_contacts_polls_and_stickers_are_forwarded_with_what_they_hold() {
        use crate::model::{Card, Detail, Media};
        let mut state = linked();
        state.select(ASTRID);
        let now = state.clock.now;
        let held = |id: &str, kind, text: &str, detail: Option<Detail>, media| Message {
            id: id.into(),
            kind,
            text: text.into(),
            ts: now,
            status: Status::Delivered,
            detail: detail.map(Box::new),
            media,
            ..Message::default()
        };
        let place = Detail::Location {
            lat: 55.68,
            lng: 12.57,
            address: None,
        };
        let card = Detail::Contacts {
            cards: vec![Card {
                name: "Mads Kjær".into(),
                vcard: "BEGIN:VCARD\nEND:VCARD".into(),
            }],
        };
        let poll = Detail::Poll {
            options: vec!["Lørdag".into(), "Søndag".into()],
            choose: 1,
            votes: Vec::new(),
            key: None,
        };
        let sticker = Media {
            path: "/v/sticker".into(),
            key: "a2V5".into(),
            ..Media::default()
        };
        state.apply_all(
            [
                held("p1", Kind::Location, "Broen", Some(place.clone()), None),
                held("c1", Kind::Contact, "Mads Kjær", Some(card.clone()), None),
                held("q1", Kind::Poll, "Hvornår?", Some(poll.clone()), None),
                held("s1", Kind::Sticker, "", None, Some(sticker.clone())),
                held("old", Kind::Location, "Fra før", None, None),
            ]
            .map(|message| Update::Message {
                chat: ASTRID.into(),
                message,
            }),
        );
        let can = |s: &State, id: &str| s.can_forward(s.chats[ASTRID].message(id).unwrap());
        assert!(!can(&state, "old"), "kept before its detail was");
        for (id, kind, detail, forwarded) in [
            ("p1", Kind::Location, Some(place), true),
            ("c1", Kind::Contact, Some(card), true),
            ("q1", Kind::Poll, Some(poll), false),
            ("s1", Kind::Sticker, None, true),
        ] {
            assert!(can(&state, id), "{id} can be forwarded");
            state.forward(id, GROUP);
            let last = state.chats[GROUP].last().expect("the copy");
            assert_eq!(
                (last.kind, last.detail.as_deref(), last.forwarded),
                (kind, detail.as_ref(), forwarded),
                "{id}"
            );
        }
        let last = state.chats[GROUP].last().expect("the sticker");
        assert_eq!(last.media.as_ref(), Some(&sticker), "same keys, no upload");
    }

    #[test]
    fn a_reaction_is_given_and_taken_back() {
        let mut state = linked();
        state.select(ASTRID);
        state.react("a7", "👍");
        let mine = |s: &State| {
            s.chats[ASTRID]
                .message("a7")
                .and_then(|m| m.my_reaction().map(str::to_owned))
        };
        assert_eq!(mine(&state).as_deref(), Some("👍"));
        state.react("a7", "❤️");
        assert_eq!(mine(&state).as_deref(), Some("❤️"), "one reaction a person");
        state.react("a7", "❤️");
        assert_eq!(mine(&state), None);
        // Someone else's stays, and counts with the same emoji from others.
        let g3 = state.chats[GROUP].message("g3").expect("a message");
        assert_eq!(g3.reaction_counts()[0], ("❤️", 2, false));
    }

    #[test]
    fn a_reply_carries_what_it_answers() {
        let mut state = linked();
        state.select(ASTRID);
        state.reply_to("a7");
        state.draft = rune::TextEdit::new("Onsdag?");
        state.send_draft();
        let last = state.chats[ASTRID].last().expect("a message");
        let quote = last.quote.as_ref().expect("a quote");
        assert_eq!((quote.id.as_str(), quote.from_me), ("a7", false));
        assert!(quote.text.starts_with("Jo, og der er elevator"));
        assert!(state.replying.is_none());
        let rt = runtime(state);
        assert!(
            rt.find(&format!(
                "msg-{}/line/stack/bubble/quote",
                rt.state.chats[ASTRID].last().unwrap().id
            ))
            .is_some()
        );
    }

    #[test]
    fn picked_files_go_out_with_the_draft_as_caption() {
        let dir = std::env::temp_dir().join(format!("whatsapp-rune-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let (photo, note) = (dir.join("Tegning æøå.png"), dir.join("Noter.txt"));
        std::fs::write(&photo, b"not really a png").expect("a file");
        std::fs::write(&note, b"hej").expect("a file");

        let mut state = linked();
        state.select(ASTRID);
        let mut rt = runtime(state);
        tap(&mut rt, "attach");
        rt.resolve_popup(Some("files")).expect("the attach menu");
        settle(&mut rt);
        assert!(rt.file_dialog().is_some(), "attach asks for files");
        rt.resolve_file_dialog_files(Some(vec![photo.clone(), note.clone()]))
            .expect("the dialog answers");
        settle(&mut rt);
        assert_eq!(rt.state.staged.len(), 2);
        assert!(rt.find("staged").is_some());
        rt.state.draft = rune::TextEdit::new("Se her");
        settle(&mut rt);
        let before = rt.state.chats[ASTRID].messages.len();
        tap(&mut rt, "send");
        let sent = &rt.state.chats[ASTRID].messages[before..];
        assert_eq!(
            sent.len(),
            2,
            "one message a file, the text as the first one's caption"
        );
        assert_eq!(
            (sent[0].kind, sent[0].text.as_str()),
            (Kind::Photo, "Se her")
        );
        assert_eq!((sent[1].kind, sent[1].text.as_str()), (Kind::Document, ""));
        assert_eq!(
            sent[1].media.as_ref().and_then(|m| m.name.as_deref()),
            Some("Noter.txt")
        );
        assert!(rt.state.staged.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_failed_message_can_be_sent_again() {
        let mut state = linked();
        state.select(crate::sample::LONG);
        let mut rt = runtime(state);
        tap(&mut rt, "msg-l4/line/stack/failed/retry");
        let status = rt.state.chats[crate::sample::LONG]
            .message("l4")
            .map(|m| m.status);
        assert_eq!(status, Some(Status::Pending));
        assert!(rt.find("msg-l4/line/stack/failed/retry").is_none());
    }

    #[test]
    fn a_hidden_address_joins_its_phone_number() {
        const HIDDEN: &str = "88112233445566@lid";
        let mut state = linked();
        let now = state.clock.now;
        state.apply(Update::Message {
            chat: HIDDEN.into(),
            message: incoming("h1", "Hvem er det?", now),
        });
        assert_eq!(state.chat_name(&state.chats[HIDDEN]), "Unknown");
        state.select(HIDDEN);
        let before = state.chats[ASTRID].messages.len();
        state.apply(Update::Alias {
            from: HIDDEN.into(),
            to: ASTRID.into(),
        });
        assert!(!state.chats.contains_key(HIDDEN), "the two chats are one");
        assert_eq!(state.chats[ASTRID].messages.len(), before + 1);
        assert_eq!(state.selected.as_deref(), Some(ASTRID));
        // What still arrives under the hidden address lands in the same chat.
        state.apply(Update::Message {
            chat: HIDDEN.into(),
            message: incoming("h2", "Nå, det er mig", now + 1),
        });
        assert_eq!(
            state.chats[ASTRID].last().map(|m| m.id.as_str()),
            Some("h2")
        );
        // And a relaunch remembers.
        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        assert_eq!(
            relaunched.aliases.get(HIDDEN).map(String::as_str),
            Some(ASTRID)
        );
        assert!(!relaunched.chats.contains_key(HIDDEN));
    }

    #[test]
    fn a_long_chat_builds_only_the_rows_near_the_window() {
        let mut state = linked();
        let now = state.clock.now;
        let messages = (0..3000)
            .map(|n| {
                incoming(
                    &format!("old-{n}"),
                    "Endnu en besked",
                    now - 90 * 86_400 + n * 60,
                )
            })
            .collect();
        state.apply(Update::History {
            chat: ASTRID.into(),
            messages,
            earlier: false,
        });
        state.select(ASTRID);
        let rt = runtime(state);
        assert!(rt.find("msg-a9").is_some(), "the latest message is drawn");
        assert!(rt.find("msg-old-0").is_none(), "the oldest is not built");
        let built = rt.elements().len();
        assert!(built < 1500, "{built} elements for 3000 messages");
    }

    #[test]
    fn earlier_messages_are_asked_for_until_the_phone_has_none() {
        let mut state = linked();
        state.select(ASTRID);
        let mut rt = runtime(state);
        let (_, before) = rt.find("earlier").expect("the way further back");
        rt.wheel(700.0, 300.0, 4000.0);
        settle(&mut rt);
        if rt.find("earlier").is_some_and(|(_, y)| y <= before) {
            rt.wheel(700.0, 300.0, -8000.0);
            settle(&mut rt);
        }
        tap(&mut rt, "earlier");
        assert_eq!(rt.state.earlier.as_deref(), Some(ASTRID));
        let oldest = rt.state.chats[ASTRID].messages[0].clone();
        let older = || Update::History {
            chat: ASTRID.into(),
            messages: vec![incoming("before-1", "Fra før", oldest.ts - 86_400)],
            earlier: true,
        };
        rt.update(|s, _| s.apply(older()));
        assert!(rt.state.earlier.is_none());
        assert!(!rt.state.chats[ASTRID].complete);
        // An answer that brings nothing new was the last one.
        rt.update(|s, _| {
            s.load_earlier();
            s.apply(older());
        });
        assert!(rt.state.chats[ASTRID].complete);
        settle(&mut rt);
        assert!(rt.find("earlier").is_none());
    }

    #[test]
    fn a_typed_number_or_a_contact_starts_a_chat() {
        use crate::model::Finding;
        use crate::sample::JORGEN;
        let mut rt = runtime(linked());
        // The plus offers a new chat or a new group.
        let new_chat = |rt: &mut Runtime<State>| {
            tap(rt, "new-chat");
            rt.resolve_popup(Some("chat")).expect("the plus's menu");
            settle(rt);
        };
        new_chat(&mut rt);
        assert!(rt.state.searching);
        rt.paste("jørgen");
        settle(&mut rt);
        tap(&mut rt, &format!("contact-{JORGEN}"));
        assert_eq!(rt.state.selected.as_deref(), Some(JORGEN));
        assert!(!rt.state.searching);
        assert!(rt.find("draft").is_some(), "the new chat can be written in");

        new_chat(&mut rt);
        rt.paste("+45 61 22 33 44");
        settle(&mut rt);
        tap(&mut rt, "number");
        assert_eq!(
            rt.state.finding,
            Some(Finding::Looking("4561223344".into()))
        );
        rt.state.found("4561223344", None);
        settle(&mut rt);
        assert_eq!(
            rt.state.finding,
            Some(Finding::Missing("4561223344".into()))
        );
        rt.state.finding = Some(Finding::Looking("4561223344".into()));
        rt.state
            .found("4561223344", Some("4561223344@s.whatsapp.net".into()));
        assert_eq!(
            rt.state.selected.as_deref(),
            Some("4561223344@s.whatsapp.net")
        );
        assert_eq!(crate::model::phone_number("hej 12345678"), None);
        assert_eq!(
            crate::model::phone_number("0045 61-22 33 44").as_deref(),
            Some("4561223344")
        );
    }

    #[test]
    fn a_secondary_press_offers_what_a_message_can_do() {
        let mut state = linked();
        state.select(ASTRID);
        let mut rt = runtime(state);
        let (x, y) = rt.find("msg-a9/line/stack/bubble").expect("a bubble");
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        settle(&mut rt);
        let menu = rt.popup_menu().expect("a menu");
        assert!(menu.find("reply").is_some());
        assert!(menu.find("copy").is_some());
        assert!(menu.find("react:👍").is_some());
        assert!(menu.find(&format!("forward:{GROUP}")).is_some());
        assert!(menu.find(&format!("forward:{ASTRID}")).is_none());
        rt.resolve_popup(Some("reply")).expect("the menu answers");
        settle(&mut rt);
        assert_eq!(rt.state.replying.as_deref(), Some("a9"));
        assert!(rt.find("replying").is_some());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        });
        settle(&mut rt);
        assert!(rt.state.replying.is_none());
    }

    /// Opens the menu of a chat in the list.
    fn chat_menu(rt: &mut Runtime<State>, chat: &str) -> rune::PopupMenu {
        let (x, y) = rt.find(&format!("chat-{chat}")).expect("a chat row");
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        settle(rt);
        rt.popup_menu().expect("a menu").clone()
    }

    #[test]
    fn a_chat_pinned_from_its_menu_leads_the_list() {
        use crate::sample::MOR;
        let mut rt = runtime(linked());
        assert_ne!(rt.state.order[0], MOR);
        let menu = chat_menu(&mut rt, MOR);
        assert!(menu.find("pin").is_some_and(|i| i.is_enabled()));
        assert!(menu.find("unpin").is_none());
        assert!(menu.find("mute:8h").is_some());
        rt.resolve_popup(Some("pin")).expect("the menu answers");
        settle(&mut rt);
        assert!(rt.state.chats[MOR].is_pinned());
        assert_eq!(rt.state.order[0], MOR, "a pinned chat goes to the top");
        assert!(
            rt.find(&format!("chat-{MOR}/lines/line2/pinned")).is_some(),
            "and shows it is pinned"
        );
        assert!(chat_menu(&mut rt, MOR).find("unpin").is_some());
        rt.resolve_popup(Some("unpin")).expect("the menu answers");
        settle(&mut rt);
        assert!(!rt.state.chats[MOR].is_pinned());
        assert_ne!(rt.state.order[0], MOR);
    }

    #[test]
    fn pinned_chats_come_first_latest_pin_first_and_survive_a_relaunch() {
        use crate::sample::{MADS, MOR, SOREN};
        let mut state = linked();
        let rest: Vec<String> = state.order.clone();
        state.apply_all([
            Update::Pin {
                id: SOREN.into(),
                at: 100,
            },
            Update::Pin {
                id: MOR.into(),
                at: 200,
            },
        ]);
        assert_eq!(&state.order[..2], [MOR, SOREN]);
        let unpinned: Vec<&String> = rest
            .iter()
            .filter(|id| ![MOR, SOREN].contains(&id.as_str()))
            .collect();
        assert_eq!(
            state.order[2..].iter().collect::<Vec<_>>(),
            unpinned,
            "the rest keep their order"
        );

        // Search still finds what it finds, pinned or not.
        state.search = rune::TextEdit::new("mads");
        let found: Vec<&str> = state.visible().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(found.len(), 1);
        assert_ne!(found[0], MOR);
        state.search = rune::TextEdit::new("");

        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        assert_eq!(relaunched.order, state.order);
        assert_eq!(relaunched.chats[MOR].pinned, 200);

        // A pin taken back from another device.
        relaunched.apply(Update::Pin {
            id: MOR.into(),
            at: 0,
        });
        assert_eq!(relaunched.order[0], SOREN);
        assert!(!relaunched.chats[MADS].is_pinned());
    }

    #[test]
    fn a_fourth_pin_is_refused() {
        use crate::sample::{MADS, MOR, SOREN};
        let mut state = linked();
        for (at, id) in [MOR, SOREN, GROUP].into_iter().enumerate() {
            state.pin(id, true);
            assert!(state.chats[id].is_pinned(), "pin {at} is taken");
        }
        assert!(!state.can_pin());
        state.pin(MADS, true);
        assert!(!state.chats[MADS].is_pinned(), "WhatsApp allows three");
        let mut rt = runtime(state);
        let menu = chat_menu(&mut rt, MADS);
        assert!(
            menu.find("pin").is_some_and(|i| !i.is_enabled()),
            "the menu offers no fourth"
        );
    }

    #[test]
    fn a_chat_muted_from_its_menu_is_muted_and_can_be_unmuted() {
        let mut rt = runtime(linked());
        let now = rt.state.clock.now;
        assert!(!rt.state.chats[GROUP].is_muted(now));
        let menu = chat_menu(&mut rt, GROUP);
        assert!(menu.find("unmute").is_none());
        assert!(menu.find("read").is_some(), "it has unread messages");
        rt.resolve_popup(Some("mute:8h")).expect("the menu answers");
        settle(&mut rt);
        assert_eq!(rt.state.chats[GROUP].muted, now + 8 * 60 * 60);
        assert!(chat_menu(&mut rt, GROUP).find("unmute").is_some());
        rt.resolve_popup(Some("unmute")).expect("the menu answers");
        settle(&mut rt);
        assert_eq!(rt.state.chats[GROUP].muted, 0);
        chat_menu(&mut rt, GROUP);
        rt.resolve_popup(Some("mute:always"))
            .expect("the menu answers");
        settle(&mut rt);
        assert_eq!(rt.state.chats[GROUP].muted, i64::MAX);
    }

    #[test]
    fn mark_as_read_from_the_menu_reads_the_chat() {
        let mut rt = runtime(linked());
        assert_eq!(rt.state.chats[GROUP].unread, 2);
        chat_menu(&mut rt, GROUP);
        rt.resolve_popup(Some("read")).expect("the menu answers");
        settle(&mut rt);
        assert_eq!(rt.state.chats[GROUP].unread, 0);
        assert_ne!(
            rt.state.selected.as_deref(),
            Some(GROUP),
            "without opening it"
        );
        assert!(
            chat_menu(&mut rt, GROUP).find("read").is_none(),
            "a read chat offers nothing to read"
        );
    }

    #[test]
    fn a_pin_is_kept_in_the_log_and_merged_by_an_alias() {
        use crate::sample::MOR;
        let pin = Update::Pin {
            id: MOR.into(),
            at: 42,
        };
        let line = serde_json::to_string(&pin).expect("it serializes");
        let back: Update = serde_json::from_str(&line).expect("it reads back");
        assert!(matches!(back, Update::Pin { at: 42, .. }));

        let hidden = "123456789@lid";
        let mut state = linked();
        state.apply_all([
            Update::Message {
                chat: hidden.into(),
                message: incoming("h1", "Hej", 1),
            },
            Update::Pin {
                id: hidden.into(),
                at: 7,
            },
            Update::Alias {
                from: hidden.into(),
                to: MOR.into(),
            },
        ]);
        assert_eq!(state.chats[MOR].pinned, 7, "the pin follows the person");
        state.reset();
        assert_eq!(state.pinned_count(), 0);
    }

    #[test]
    fn an_archived_chat_leaves_the_list_and_waits_in_the_archive() {
        use crate::sample::MADS;
        let mut rt = runtime(linked());
        assert!(
            rt.find("archived").is_none(),
            "nothing archived, no archive row"
        );
        let menu = chat_menu(&mut rt, MADS);
        assert!(menu.find("unarchive").is_none());
        rt.resolve_popup(Some("archive")).expect("the menu answers");
        settle(&mut rt);
        assert!(rt.state.chats[MADS].archived);
        assert!(
            rt.find(&format!("chat-{MADS}")).is_none(),
            "out of the list"
        );
        assert_eq!(rt.state.archived_count(), 1);
        assert!(rt.find("archived").is_some(), "the way into the archive");

        tap(&mut rt, "archived");
        assert!(rt.state.archive_open);
        let shown: Vec<&str> = rt.state.visible().iter().map(|c| c.id.as_str()).collect();
        assert_eq!(shown, [MADS], "the archive shows only what is in it");
        assert!(rt.find("archive-back").is_some());
        let menu = chat_menu(&mut rt, MADS);
        assert!(menu.find("pin").is_none(), "an archived chat isn't pinned");
        rt.resolve_popup(Some("unarchive"))
            .expect("the menu answers");
        settle(&mut rt);
        assert!(!rt.state.chats[MADS].archived);
        assert!(rt.find("no-chats").is_some(), "the archive is empty now");
        tap(&mut rt, "archive-back");
        assert!(!rt.state.archive_open);
        assert!(
            rt.find(&format!("chat-{MADS}")).is_some(),
            "back in the list"
        );
        assert!(rt.find("archived").is_none());
    }

    #[test]
    fn archiving_a_pinned_chat_unpins_it_and_search_still_finds_it() {
        use crate::sample::MADS;
        let mut state = linked();
        state.pin(MADS, true);
        state.archive(MADS, true);
        assert!(state.chats[MADS].archived);
        assert!(
            !state.chats[MADS].is_pinned(),
            "WhatsApp unpins what it archives"
        );
        assert!(state.visible().iter().all(|c| c.id != MADS));

        let mut rt = runtime(state);
        tap(&mut rt, "search");
        rt.paste("mads");
        settle(&mut rt);
        assert_eq!(rt.state.visible().len(), 1);
        assert!(
            rt.find(&format!("chat-{MADS}/lines/line2/archived-mark"))
                .is_some(),
            "found, and marked as archived"
        );
        assert!(
            rt.find("archived").is_none(),
            "no archive row while searching"
        );
    }

    #[test]
    fn a_new_message_brings_a_chat_out_of_the_archive_only_when_the_account_says_so() {
        use crate::sample::{MADS, MOR};
        let mut state = linked();
        let now = state.clock.now;
        state.archive(MADS, true);
        state.archive(MOR, true);
        state.apply(Update::Mute {
            id: MOR.into(),
            until: i64::MAX,
        });
        let arrive = |state: &mut State, chat: &str, id: &str| {
            state.apply(Update::Message {
                chat: chat.into(),
                message: incoming(id, "Hej", now),
            })
        };

        // WhatsApp's "keep chats archived".
        arrive(&mut state, MADS, "x1");
        assert!(state.chats[MADS].archived);

        state.apply(Update::Unarchiving { on: true });
        arrive(&mut state, MOR, "x2");
        assert!(state.chats[MOR].archived, "a muted chat stays archived");
        arrive(&mut state, MADS, "x3");
        assert!(!state.chats[MADS].archived, "news brings it back");
    }

    #[test]
    fn the_archive_survives_a_relaunch_follows_an_alias_and_goes_with_a_logout() {
        use crate::sample::MOR;
        let line = serde_json::to_string(&Update::Archive {
            id: MOR.into(),
            archived: true,
        })
        .expect("it serializes");
        let back: Update = serde_json::from_str(&line).expect("it reads back");
        assert!(matches!(back, Update::Archive { archived: true, .. }));

        let mut state = linked();
        state.archive(MOR, true);
        state.apply(Update::Unarchiving { on: true });
        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        assert!(relaunched.chats[MOR].archived);
        assert!(relaunched.unarchiving);
        assert_eq!(relaunched.visible().len(), state.visible().len());

        let hidden = "987654321@lid";
        let mut state = linked();
        state.apply_all([
            Update::Message {
                chat: hidden.into(),
                message: incoming("h1", "Hej", 1),
            },
            Update::Archive {
                id: hidden.into(),
                archived: true,
            },
            Update::Alias {
                from: hidden.into(),
                to: MOR.into(),
            },
        ]);
        assert!(state.chats[MOR].archived, "the archive follows the person");
        state.archive_open = true;
        state.reset();
        assert!(!state.archive_open && !state.unarchiving);
        assert_eq!(state.archived_count(), 0);
    }

    #[test]
    fn media_and_profile_pictures_survive_a_relaunch() {
        use crate::model::Media;
        let mut state = linked();
        state.apply_all([
            Update::Media {
                chat: ASTRID.into(),
                id: "a5".into(),
                media: Media {
                    file: Some("a5.jpg".into()),
                    ..state.chats[ASTRID]
                        .message("a5")
                        .and_then(|m| m.media.clone())
                        .expect("a photo")
                },
            },
            Update::Avatar {
                id: ASTRID.into(),
                file: Some("astrid-1.jpg".into()),
                pic: Some("1".into()),
                at: 100,
            },
        ]);
        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        let photo = relaunched.chats[ASTRID].message("a5").expect("a photo");
        assert_eq!(
            photo.media.as_ref().and_then(|m| m.file.as_deref()),
            Some("a5.jpg")
        );
        assert_eq!(relaunched.avatars[ASTRID].pic.as_deref(), Some("1"));
        assert_eq!(
            relaunched.chats[GROUP]
                .message("g3")
                .map(|m| m.reactions.len()),
            Some(3)
        );
    }

    #[test]
    fn a_message_to_a_background_window_is_announced() {
        use crate::sample::{MADS, MOR};
        let mut state = linked();
        state.select(ASTRID);
        let now = state.clock.now;
        let arrive = |state: &mut State, chat: &str, message: Message| {
            state.apply(Update::Message {
                chat: chat.into(),
                message,
            })
        };
        // In front: nothing is announced, whichever chat it lands in.
        arrive(&mut state, MOR, incoming("n0", "Ringer du?", now));
        assert!(state.announced.is_empty());

        state.set_focused(false);
        arrive(&mut state, ASTRID, incoming("n1", "Er du der?", now));
        let mut grouped = incoming("n2", "Vi løber kl. 9", now);
        grouped.sender = Some(MADS.into());
        arrive(&mut state, GROUP, grouped);
        let said: Vec<(&str, &str)> = state
            .announced
            .iter()
            .map(|n| (n.title.as_str(), n.body.as_str()))
            .collect();
        assert_eq!(
            said,
            [
                ("Astrid Holm", "Er du der?"),
                ("Søndagsløb", "Mads Kjær: Vi løber kl. 9")
            ]
        );

        // Not announced: what this account sent, what waited for the connection, what
        // arrives twice, and anything in a muted chat. Unread still counts.
        let mut mine = incoming("n3", "Sendt fra telefonen", now);
        mine.from_me = true;
        arrive(&mut state, ASTRID, mine);
        arrive(
            &mut state,
            ASTRID,
            incoming("n4", "Fra i morges", now - 3600),
        );
        arrive(&mut state, ASTRID, incoming("n1", "Er du der?", now));
        state.apply(Update::Mute {
            id: MOR.into(),
            until: i64::MAX,
        });
        let before = state.badge_total();
        arrive(&mut state, MOR, incoming("n5", "Hallo?", now));
        assert_eq!(state.announced.len(), 2);
        assert_eq!(state.chats[ASTRID].unread, 2);
        assert_eq!(state.chats[MOR].unread, 3);
        assert_eq!(
            state.badge_total(),
            before,
            "a muted chat stays off the icon"
        );

        let mut relaunched = State::new();
        relaunched.restore(state.snapshot());
        assert!(relaunched.chats[MOR].is_muted(now));
        assert!(
            relaunched.announced.is_empty(),
            "a relaunch announces nothing"
        );
    }

    #[test]
    fn a_notification_opens_its_chat_or_carries_a_reply() {
        let mut state = linked();
        state.select(ASTRID);
        state.set_focused(false);
        let mut rt = runtime(state);
        let before = rt.state.chats[GROUP].messages.len();
        rt.update(|s, tx| s.notice_clicked(GROUP, Some("  Jeg er med  ".into()), tx));
        let group = &rt.state.chats[GROUP];
        assert_eq!(group.messages.len(), before + 1);
        assert_eq!(
            group.last().map(|m| (m.text.as_str(), m.status)),
            Some(("Jeg er med", Status::Pending))
        );
        assert_eq!(group.unread, 0, "answering reads the chat");
        assert_eq!(
            rt.state.selected.as_deref(),
            Some(ASTRID),
            "and opens nothing"
        );

        rt.update(|s, tx| s.notice_clicked(crate::sample::MOR, None, tx));
        settle(&mut rt);
        assert_eq!(rt.state.selected.as_deref(), Some(crate::sample::MOR));
        assert_eq!(rt.state.chats[crate::sample::MOR].unread, 0);
        assert!(rt.find("msg-m2").is_some());
    }

    #[test]
    fn rows_and_messages_reach_assistive_technology() {
        let mut state = linked();
        state.select(ASTRID);
        let rt = runtime(state);
        let tree = rt.accessibility_json().to_string();
        for words in [
            "Søndagsløb",
            "2 unread",
            "Search",
            "Message Astrid Holm",
            "Record voice message",
            "You: Skal jeg tage noget med i morgen?",
            "Delivered",
            "Attach files",
            "New chat",
            "In reply to Astrid Holm",
            "👍, 1",
            "Photo, fetching",
        ] {
            assert!(tree.contains(words), "the tree names {words:?}");
        }
    }

    #[test]
    fn a_changed_security_code_shows_as_a_line_in_the_chat() {
        let mut state = linked();
        state.select(ASTRID);
        let last = state.chats[ASTRID].last().expect("a message").clone();
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: Message::security_code_changed(&last),
        });
        let rt = runtime(state);
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("Your security code with Astrid Holm changed"));
    }

    #[test]
    fn pasted_files_and_images_stage_and_send() {
        use rune::{ClipboardContent, ClipboardImage};

        let dir = std::env::temp_dir().join(format!("whatsapp-rune-paste-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let note = dir.join("Noter.txt");
        std::fs::write(&note, b"hej").expect("a file");

        let rgba: Vec<u8> = (0..16u8).flat_map(|i| [i * 15, 80, 200, 255]).collect();
        let rgba2: Vec<u8> = (0..16u8).flat_map(|i| [200, i * 12, 60, 255]).collect();
        let shot = ClipboardImage::from_rgba(4, 4, &rgba).expect("a png");
        let shot2 = ClipboardImage::from_rgba(4, 4, &rgba2).expect("a second png");
        let icon = ClipboardImage::from_rgba(2, 2, &rgba[..16]).expect("an icon png");

        let mut state = linked();
        state.media_dir = dir.join("media");
        state.select(ASTRID);
        let board = rune::clipboard::memory();
        let mut rt = runtime(state);
        rt.use_clipboard(&board);
        let paste = |rt: &mut Runtime<State>| {
            rt.update(|_, tx| tx.request_paste());
            settle(rt);
        };

        // Plain text still pastes into the draft field as usual.
        board.set_content(ClipboardContent::new("Se her"));
        paste(&mut rt);
        assert_eq!(rt.state.draft.text, "Se her");
        assert!(rt.state.staged.is_empty());

        // Finder-style file paste carries file URLs alongside the filename text and an icon image:
        // only the file is staged, and the draft text is untouched.
        board.set_content(
            ClipboardContent::new("Noter.txt")
                .with_image(icon)
                .with_files([note.clone()]),
        );
        paste(&mut rt);
        assert_eq!(rt.state.draft.text, "Se her");
        assert_eq!(rt.state.staged.len(), 1);
        assert_eq!(
            (rt.state.staged[0].name.as_str(), rt.state.staged[0].kind),
            ("Noter.txt", Kind::Document)
        );

        // Pasting the exact same screenshot twice deduplicates; a second distinct screenshot gets its own slot.
        board.set_content(ClipboardContent::default().with_image(shot.clone()));
        paste(&mut rt);
        paste(&mut rt);
        assert_eq!(
            rt.state.staged.len(),
            2,
            "identical pasted image is not duplicated"
        );
        board.set_content(ClipboardContent::default().with_image(shot2));
        paste(&mut rt);
        assert_eq!(rt.state.staged.len(), 3);
        assert_eq!(rt.state.staged[1].name, "Image.png");
        assert_eq!(rt.state.staged[2].name, "Image 2.png");
        assert_eq!((rt.state.staged[1].w, rt.state.staged[1].h), (4, 4));
        let first_temp = rt.state.staged[1].path.clone();
        let second_temp = rt.state.staged[2].path.clone();
        assert!(first_temp.exists() && second_temp.exists());

        rt.update(|s, _| s.unstage(&first_temp));
        settle(&mut rt);
        assert!(!first_temp.exists(), "unstaged clipboard image is deleted");
        assert!(second_temp.exists());

        // Sending turns the staged file and pasted image into outgoing messages.
        let before = rt.state.chats[ASTRID].messages.len();
        tap(&mut rt, "send");
        let sent = &rt.state.chats[ASTRID].messages[before..];
        assert_eq!(sent.len(), 2);
        assert_eq!(
            (sent[0].kind, sent[0].text.as_str()),
            (Kind::Document, "Se her")
        );
        assert_eq!((sent[1].kind, sent[1].text.as_str()), (Kind::Photo, ""));
        let media = sent[1].media.as_ref().expect("photo media");
        assert_eq!((media.w, media.h), (4, 4));
        let out = crate::files::outgoing(&second_temp, Kind::Photo).expect("decodes pasted png");
        assert_eq!((out.w, out.h, out.mime.as_str()), (4, 4, "image/png"));

        drop(rt);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pasting_an_image_works_without_focus_and_ignores_closed_chats() {
        use rune::{ClipboardContent, ClipboardImage};

        let dir =
            std::env::temp_dir().join(format!("whatsapp-rune-root-paste-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let rgba: Vec<u8> = (0..16u8).flat_map(|i| [i * 10, 40, 180, 255]).collect();
        let shot = ClipboardImage::from_rgba(4, 4, &rgba).expect("a png");

        let mut state = linked();
        state.media_dir = dir.join("media");
        let board = rune::clipboard::memory();
        let mut rt = runtime(state);
        rt.use_clipboard(&board);
        board.set_content(ClipboardContent::default().with_image(shot));

        // No chat open: pasting does nothing.
        rt.update(|_, tx| tx.request_paste());
        settle(&mut rt);
        assert!(rt.state.staged.is_empty());

        // Open a chat, unfocus the draft, and paste: root handler stages it and focuses draft.
        tap(&mut rt, &format!("chat-{ASTRID}"));
        rt.update(|s, _| s.draft.focused = false);
        settle(&mut rt);
        rt.update(|_, tx| tx.request_paste());
        settle(&mut rt);
        assert_eq!(rt.state.staged.len(), 1);
        assert_eq!(rt.state.staged[0].name, "Image.png");
        assert!(rt.state.draft.focused);
        let temp = rt.state.staged[0].path.clone();
        assert!(temp.exists());

        // Switching chats clears staged files and deletes the temporary clipboard copy.
        tap(&mut rt, &format!("chat-{GROUP}"));
        assert!(rt.state.staged.is_empty());
        assert!(!temp.exists());

        // Search field stays plain text and never triggers file staging.
        tap(&mut rt, "search");
        board.set_content(ClipboardContent::new("mads"));
        rt.update(|_, tx| tx.request_paste());
        settle(&mut rt);
        assert_eq!(rt.state.search.text, "mads");
        assert!(rt.state.staged.is_empty());

        drop(rt);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_echoed_sent_image_never_shows_twice() {
        use crate::model::Media;

        let mut state = linked();
        state.select(ASTRID);
        let before = state.chats[ASTRID].messages.len();
        let dir =
            std::env::temp_dir().join(format!("whatsapp-rune-echo-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let photo = dir.join("shot.png");
        std::fs::write(&photo, b"png").expect("a file");
        state.stage(&[photo]);
        state.send_draft();

        let local = state.chats[ASTRID]
            .last()
            .expect("pending photo")
            .id
            .clone();
        let ts = state.clock.now;

        // WhatsApp echoes the sent photo under its server id before Update::Sent arrives.
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: Message {
                id: "3EB0PHOTO".into(),
                from_me: true,
                kind: Kind::Photo,
                ts,
                status: Status::Sent,
                media: Some(Media {
                    path: "/v/photo".into(),
                    ..Media::default()
                }),
                ..Message::default()
            },
        });
        assert_eq!(state.chats[ASTRID].messages.len(), before + 2);

        // Update::Media + Update::Sent fold the local copy into the echoed message.
        state.apply_all([
            Update::Media {
                chat: ASTRID.into(),
                id: local.clone(),
                media: Media {
                    path: "/v/photo".into(),
                    w: 800,
                    h: 600,
                    file: Some("local-kept.png".into()),
                    ..Media::default()
                },
            },
            Update::Sent {
                chat: ASTRID.into(),
                local,
                id: "3EB0PHOTO".into(),
                ts,
            },
        ]);

        let chat = &state.chats[ASTRID];
        assert_eq!(chat.messages.len(), before + 1, "merged into one message");
        let last = chat.last().expect("the photo");
        assert_eq!(last.id, "3EB0PHOTO");
        let media = last.media.as_ref().expect("media kept");
        assert_eq!(media.file.as_deref(), Some("local-kept.png"));
        assert_eq!((media.w, media.h), (800, 600));

        let _ = std::fs::remove_dir_all(dir);
    }

    /// The platform's shortcut modifier with a character: ⌘ on a Mac, Ctrl elsewhere.
    fn command(c: char) -> KeyEvent {
        KeyEvent {
            key: Key::Command(c),
            mods: rune::Mods {
                cmd: true,
                ctrl: !cfg!(target_os = "macos"),
                logo: cfg!(target_os = "macos"),
                ..Default::default()
            },
        }
    }

    fn escape() -> KeyEvent {
        KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        }
    }

    /// A runtime that routes unhandled keys to the app's shortcuts, as the window does.
    fn keyed(state: State) -> Runtime<State> {
        let mut rt = runtime(state);
        rt.on_key = Some(on_key);
        rt
    }

    #[test]
    fn the_shortcuts_parse_and_read_per_platform() {
        use rune::KeyPlatform::{Linux, Mac, Windows};
        assert_eq!(SETTINGS.label_on(Mac), "⌘,");
        assert_eq!(SEARCH.label_on(Mac), "⌘K");
        for platform in [Windows, Linux] {
            assert_eq!(SETTINGS.label_on(platform), "Ctrl+,");
            assert_eq!(SEARCH.label_on(platform), "Ctrl+K");
            assert_eq!(PROFILE.label_on(platform), "Ctrl+I");
            assert!(SEND_KEYS.label_on(platform).starts_with("Ctrl+"));
        }
    }

    #[test]
    fn the_settings_shortcut_opens_settings_and_escape_closes_them() {
        let mut rt = keyed(linked());
        rt.key(command(','));
        settle(&mut rt);
        assert!(rt.state.settings_open);
        assert!(rt.find("settings").is_some(), "the page is drawn");
        assert!(rt.find("sidebar").is_none(), "over the chats");
        rt.key(escape());
        settle(&mut rt);
        assert!(!rt.state.settings_open);
        rt.key(command(','));
        settle(&mut rt);
        rt.key(command(','));
        settle(&mut rt);
        assert!(!rt.state.settings_open, "the shortcut closes them too");
        tap(&mut rt, "account");
        tap(&mut rt, "settings");
        assert!(rt.state.settings_open, "and the account menu opens them");
        tap(&mut rt, "settings-back");
        assert!(!rt.state.settings_open);
    }

    #[test]
    fn the_status_button_and_shortcut_open_status_and_escape_closes_it() {
        assert_eq!(STATUS.label_on(rune::KeyPlatform::Mac), "⌘U");
        let mut rt = keyed(crate::sample::with_stories(linked()));
        tap(&mut rt, "status-open");
        assert!(rt.state.stories.open);
        assert!(rt.find("status-column").is_some(), "the page is drawn");
        assert!(rt.find("sidebar").is_none(), "over the chats");
        rt.key(escape());
        settle(&mut rt);
        assert!(!rt.state.stories.open);
        rt.key(command('u'));
        settle(&mut rt);
        assert!(rt.state.stories.open, "the shortcut opens it");
        rt.key(command('u'));
        settle(&mut rt);
        assert!(!rt.state.stories.open, "and closes it");
    }

    #[test]
    fn settings_need_a_linked_account() {
        let mut state = State::new();
        state.link = crate::qr::qr("2@code,key,key,key").map_or(Link::Starting, Link::Code);
        let mut rt = keyed(state);
        rt.key(command(','));
        settle(&mut rt);
        assert!(!rt.state.settings_open);
    }

    #[test]
    fn a_switch_flips_its_setting_and_a_dimmed_one_does_nothing() {
        let mut state = linked();
        state.settings_open = true;
        let mut rt = runtime(state);
        tap(&mut rt, "section-notifications/rows/notify/switch");
        assert!(!rt.state.settings.notifications);
        tap(&mut rt, "section-notifications/rows/sound/switch");
        assert!(rt.state.settings.sound, "sound waits for notifications");
        tap(&mut rt, "section-notifications/rows/notify/switch");
        tap(&mut rt, "section-notifications/rows/sound/switch");
        assert!(!rt.state.settings.sound);
        let tree = rt.accessibility_json().to_string();
        for words in [
            "Show notifications",
            "Show when I'm online",
            "Theme",
            "24-hour time",
        ] {
            assert!(tree.contains(words), "the tree names {words:?}");
        }
    }

    #[test]
    fn notifications_follow_their_settings() {
        let mut state = linked();
        state.select(ASTRID);
        state.set_focused(false);
        let now = state.clock.now;
        state.settings.previews = false;
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: incoming("p1", "Hemmeligt", now),
        });
        assert_eq!(
            state.announced.last().map(|n| n.body.as_str()),
            Some("New message")
        );
        state.settings.notifications = false;
        state.apply(Update::Message {
            chat: GROUP.into(),
            message: incoming("p2", "Hej", now),
        });
        assert_eq!(state.announced.len(), 1, "no notification at all");
        assert_eq!(state.chats[GROUP].unread, 3, "still unread");
    }

    #[test]
    fn photos_wait_to_be_opened_when_downloads_are_off() {
        let mut state = linked();
        state.online = true;
        state.settings.auto_download = false;
        state.select(ASTRID);
        state.shown(ASTRID, "a5");
        assert!(state.fetching.is_empty());
        state.settings.auto_download = true;
        state.shown(ASTRID, "a5");
        assert!(state.fetching.contains("a5"));
    }

    #[test]
    fn return_starts_a_line_when_settings_say_so() {
        let mut state = linked();
        state.select(ASTRID);
        state.settings.enter_sends = false;
        state.draft = rune::TextEdit::new("Første linje");
        state.draft.focused = true;
        let mut rt = runtime(state);
        let before = rt.state.chats[ASTRID].messages.len();
        rt.key(KeyEvent {
            key: Key::Enter,
            mods: Default::default(),
        });
        settle(&mut rt);
        assert_eq!(
            rt.state.chats[ASTRID].messages.len(),
            before,
            "nothing sent"
        );
        assert!(rt.state.draft.text.contains('\n'));
    }

    #[test]
    fn appearance_settings_change_the_conversation() {
        use crate::settings::{Appearance, TextSize};
        let mut state = linked();
        state.select(ASTRID);
        state.settings.clock_24h = false;
        state.settings.appearance = Appearance::Dark;
        state.settings.text_size = TextSize::Large;
        let rt = runtime(state);
        let tree = rt.accessibility_json().to_string();
        assert!(
            tree.contains(" PM") || tree.contains(" AM"),
            "times on a 12-hour clock"
        );
        assert!(rt.find("msg-a9").is_some());
    }

    #[test]
    fn the_chat_identity_opens_its_profile_and_a_sender_opens_theirs() {
        use crate::sample::MADS;
        let mut state = linked();
        state.select(ASTRID);
        let mut rt = keyed(state);
        tap(&mut rt, "chat-identity");
        assert!(rt.state.profile.is_open());
        assert_eq!(rt.state.profile_id(), Some(ASTRID));
        assert!(rt.find("profile").is_some());
        rt.key(escape());
        settle(&mut rt);
        assert!(!rt.state.profile.is_open());
        rt.key(command('i'));
        settle(&mut rt);
        assert!(rt.state.profile.is_open(), "the shortcut opens it");

        tap(&mut rt, &format!("chat-{GROUP}"));
        tap(&mut rt, "msg-g1/line/stack/bubble/sender");
        assert_eq!(rt.state.profile_id(), Some(MADS));
        tap(&mut rt, "hue-3");
        assert_eq!(rt.state.custom[MADS].hue, Some(3));
        tap(&mut rt, "profile-back");
        assert_eq!(rt.state.profile_id(), Some(GROUP));
        // The people are further down the panel.
        rt.update(|_, tx| tx.scroll_into_view(format!("person-{MADS}")));
        settle(&mut rt);
        tap(&mut rt, &format!("person-{MADS}"));
        tap(&mut rt, "profile-message");
        assert_eq!(rt.state.selected.as_deref(), Some(MADS));
    }

    #[test]
    fn someone_typing_shows_as_a_bubble_until_their_message_lands() {
        let mut state = linked();
        state.select(ASTRID);
        state.set_typing(ASTRID, Some(ASTRID.into()), 1);
        let mut rt = runtime(state);
        assert!(rt.find("typing").is_some());
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("Astrid Holm is typing"));
        let now = rt.state.clock.now;
        rt.update(|s, _| {
            s.apply(Update::Message {
                chat: ASTRID.into(),
                message: incoming("t1", "Her er jeg", now),
            })
        });
        settle(&mut rt);
        assert!(rt.find("typing").is_none());
        assert!(rt.find("msg-t1").is_some());
    }

    #[test]
    fn the_sticker_button_opens_the_picker_and_a_pick_is_sent() {
        use crate::model::Picker;
        let mut state = crate::sample::with_stickers(linked());
        state.select(ASTRID);
        let mut rt = keyed(state);
        tap(&mut rt, "composer-row/composer-tools/stickers");
        assert_eq!(rt.state.picker, Some(Picker::Stickers));
        assert!(rt.find("picker").is_some());
        assert!(rt.find("pick-st4").is_some(), "the latest sun, once");
        assert!(rt.find("pick-st1").is_none(), "not the same sun again");
        tap(&mut rt, "tab-gifs");
        assert_eq!(rt.state.picker, Some(Picker::Gifs));
        let before = rt.state.chats[ASTRID].messages.len();
        tap(&mut rt, "pick-gf2");
        let last = rt.state.chats[ASTRID].last().expect("the GIF");
        assert_eq!(rt.state.chats[ASTRID].messages.len(), before + 1);
        assert!(last.is_gif() && last.from_me);
        assert!(rt.state.picker.is_none(), "the picker closes");

        tap(&mut rt, "composer-row/composer-tools/stickers");
        rt.key(escape());
        settle(&mut rt);
        assert!(rt.state.picker.is_none(), "escape closes it");
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("Stickers and GIFs"));
    }

    #[test]
    fn an_empty_picker_says_where_stickers_come_from() {
        let mut state = linked();
        state.select(ASTRID);
        state.picker = Some(crate::model::Picker::Stickers);
        let rt = runtime(state);
        assert!(rt.find("picker-empty").is_some());
    }

    #[test]
    fn a_sticker_in_a_chat_can_be_kept_with_the_favourites() {
        let mut state = crate::sample::with_stickers(linked());
        state.select(ASTRID);
        let mut rt = runtime(state);
        rt.update(|_, tx| tx.scroll_into_view("msg-st3"));
        settle(&mut rt);
        let (x, y) = rt.find("msg-st3/line/stack/bubble").expect("the sticker");
        rt.secondary_down(x, y);
        rt.secondary_up(x, y);
        settle(&mut rt);
        let menu = rt.popup_menu().expect("a menu");
        assert!(menu.find("favorite").is_some());
        rt.resolve_popup(Some("favorite"))
            .expect("the menu answers");
        settle(&mut rt);
        assert_eq!(rt.state.favorites.len(), 1);
        assert_eq!(rt.state.favorites[0].kind, Kind::Sticker);
    }

    #[test]
    fn a_ringing_call_is_answered_or_declined_from_the_bar() {
        use crate::calls::Phase;
        let mut rt = keyed(linked());
        rt.update(|s, _| s.call_ringing("c1", ASTRID, None, false));
        settle(&mut rt);
        assert!(rt.find("call-card").is_some(), "the bar shows over no chat");
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("Call with Astrid Holm, Incoming voice call"));
        tap(&mut rt, "call-answer");
        assert_eq!(
            rt.state.call.as_ref().map(|c| c.phase.clone()),
            Some(Phase::Connecting)
        );
        assert!(rt.find("call-mute").is_some() && rt.find("call-answer").is_none());
        tap(&mut rt, "call-mute");
        assert!(rt.state.call.as_ref().is_some_and(|c| c.muted));

        let mut rt = keyed(linked());
        rt.update(|s, _| s.call_ringing("c2", ASTRID, None, false));
        settle(&mut rt);
        tap(&mut rt, "call-decline");
        assert!(rt.state.call.as_ref().is_some_and(|c| c.ended()));
    }

    #[test]
    fn a_person_is_called_from_their_profile_or_their_chat_menu() {
        let mut state = linked();
        state.select(ASTRID);
        let mut rt = keyed(state);
        tap(&mut rt, "chat-identity");
        tap(&mut rt, "profile-call");
        assert!(
            rt.state
                .call
                .as_ref()
                .is_some_and(|c| c.outgoing && c.chat == ASTRID)
        );
        assert!(rt.find("call-end").is_some());
        tap(&mut rt, "call-end");

        let mut rt = runtime(linked());
        let menu = chat_menu(&mut rt, ASTRID);
        assert!(menu.find("call").is_some_and(|i| i.is_enabled()));
        rt.resolve_popup(Some("call")).expect("the menu answers");
        settle(&mut rt);
        assert!(rt.state.call.is_some());
    }

    #[test]
    fn a_video_call_is_answered_with_video_and_the_camera_turns_off_and_on() {
        let mut rt = keyed(linked());
        rt.update(|s, _| s.call_ringing("v1", ASTRID, None, true));
        settle(&mut rt);
        assert!(rt.find("call-answer").is_some(), "with voice");
        tap(&mut rt, "call-answer-video");
        assert!(rt.state.call.as_ref().is_some_and(|c| c.camera));
        rt.update(|s, _| {
            s.call_connected("v1");
            s.call_picture(None, rune::Pixels::new());
        });
        settle(&mut rt);
        assert!(rt.find("call-stage").is_some(), "their picture shows");
        tap(&mut rt, "call-camera");
        assert!(rt.state.call.as_ref().is_some_and(|c| !c.camera));
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("Turn camera on"));
        // The other side asks for video; the camera button says yes.
        rt.update(|s, _| s.call_video_asked(true));
        settle(&mut rt);
        assert!(
            rt.accessibility_json()
                .to_string()
                .contains("asks to turn on video")
        );
        tap(&mut rt, "call-camera");
        let call = rt.state.call.as_ref().unwrap();
        assert!(call.camera && !call.video_asked);
    }

    #[test]
    fn a_group_is_called_from_its_menu_or_its_profile() {
        let mut rt = runtime(linked());
        let menu = chat_menu(&mut rt, GROUP);
        assert!(menu.find("video-call").is_some_and(|i| i.is_enabled()));
        rt.resolve_popup(Some("video-call"))
            .expect("the menu answers");
        settle(&mut rt);
        let call = rt.state.call.as_ref().expect("a call");
        assert!(call.group() && call.video && call.outgoing);
        assert!(
            rt.accessibility_json()
                .to_string()
                .contains("Calling the group")
        );

        let mut state = linked();
        state.select(GROUP);
        let mut rt = keyed(state);
        tap(&mut rt, "chat-identity");
        tap(&mut rt, "profile-call");
        assert!(
            rt.state
                .call
                .as_ref()
                .is_some_and(|c| c.group() && !c.video)
        );
    }

    #[test]
    fn the_microphone_for_calls_is_chosen_in_settings() {
        let mut state = linked();
        state.settings_open = true;
        crate::sample::sample_devices(&mut state);
        state.settings.microphone = None;
        let mut rt = runtime(state);
        rt.update(|_, tx| tx.scroll_into_view("microphone-choice"));
        settle(&mut rt);
        tap(&mut rt, "microphone-choice");
        let menu = rt.popup_menu().expect("the list of microphones");
        assert!(menu.find("default").is_some_and(|i| i.is_checked()));
        assert!(menu.find("coreaudio:headset-in").is_some());
        rt.resolve_popup(Some("coreaudio:headset-in"))
            .expect("the menu answers");
        settle(&mut rt);
        assert_eq!(
            rt.state
                .settings
                .microphone
                .as_ref()
                .map(|d| d.name.as_str()),
            Some("Jabra Evolve2 65")
        );
        // Unplugged: still chosen, and said so.
        rt.update(|s, _| {
            if let Some(devices) = s.devices.as_mut() {
                devices
                    .microphones
                    .retain(|d| d.id != "coreaudio:headset-in");
            }
        });
        settle(&mut rt);
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("Microphone: Jabra Evolve2 65 (not connected)"));
        tap(&mut rt, "microphone-choice");
        rt.resolve_popup(Some("default")).expect("the menu answers");
        settle(&mut rt);
        assert!(rt.state.settings.microphone.is_none());
    }

    #[test]
    fn sidebar_uses_system_material_unless_reduced_transparency() {
        let mut state = linked();
        state.select(ASTRID);
        let mut rt = runtime(state);
        assert!(
            rt.system_materials()
                .iter()
                .any(|m| m.material == rune::SystemMaterial::Sidebar),
            "shell backs the sidebar with the native sidebar material"
        );

        rt.set_system_reduced_transparency(true);
        rt.frame(0.0);
        assert!(
            rt.system_materials().is_empty(),
            "reduced transparency falls back to solid fill"
        );
    }

    /// The texts drawn, as the window shows them.
    fn shown_texts(rt: &Runtime<State>) -> Vec<String> {
        rt.elements().into_iter().filter_map(|e| e.text).collect()
    }

    #[test]
    fn formatted_words_draw_without_their_markers() {
        let mut state = linked();
        state.select(ASTRID);
        let now = state.clock.now;
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: incoming(
                "x1",
                "*Fed* og _skrå_ ~væk~ `kode`\n- Rugbrød\n- Æbler\n```\nPort: 4512#\n```",
                now,
            ),
        });
        let rt = runtime(state);
        let texts = shown_texts(&rt);
        for words in [
            "Fed og skrå væk kode",
            "Rugbrød",
            "Æbler",
            "•",
            "Port: 4512#",
        ] {
            assert!(texts.iter().any(|t| t == words), "{words:?} in {texts:?}");
        }
        assert!(
            !texts
                .iter()
                .any(|t| t.contains("*Fed*") || t.contains("```"))
        );
        // The chat list shows the words without markers too.
        assert_eq!(
            rt.state.chats[ASTRID]
                .last()
                .map(Message::preview)
                .as_deref(),
            Some("Fed og skrå væk kode • Rugbrød • Æbler Port: 4512#")
        );
    }

    #[test]
    fn a_mention_inside_bold_reads_as_a_name_and_opens_its_profile() {
        use crate::sample::{MADS, SOREN};
        let mut state = linked();
        state.select(GROUP);
        let now = state.clock.now;
        let mut said = incoming("mb1", "*Tak @4526778899* for _i går_", now);
        said.sender = Some(SOREN.into());
        said.mentions = vec![MADS.into()];
        state.apply(Update::Message {
            chat: GROUP.into(),
            message: said,
        });
        let mut rt = runtime(state);
        let texts = shown_texts(&rt);
        assert!(
            texts.iter().any(|t| t == "Tak @Mads Kjær for i går"),
            "{texts:?}"
        );
        let last = rt.state.chats[GROUP].last().expect("a message");
        assert_eq!(rt.state.preview_of(last), "Tak @Mads Kjær for i går");
        tap(&mut rt, MADS);
        assert_eq!(rt.state.profile_of.as_deref(), Some(MADS));
    }

    #[test]
    fn notifications_show_words_without_markers() {
        let mut state = linked();
        state.select(GROUP);
        state.set_focused(false);
        let now = state.clock.now;
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: incoming("n1", "Kommer du *i morgen*? _Sig til_", now),
        });
        let said: Vec<&str> = state.announced.iter().map(|n| n.body.as_str()).collect();
        assert_eq!(said, ["Kommer du i morgen? Sig til"]);
    }

    #[test]
    fn pressing_a_link_opens_it_in_the_browser_and_nothing_is_fetched() {
        let mut state = linked();
        state.select(ASTRID);
        let now = state.clock.now;
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: incoming("x1", "Billetterne ligger på tivoli.dk/billetter.", now),
        });
        let mut rt = runtime(state);
        tap(&mut rt, "web:https://tivoli.dk/billetter");
        assert_eq!(rt.take_url_requests(), ["https://tivoli.dk/billetter"]);
        // A link someone else sent is never fetched: only the draft's link has a preview.
        assert!(rt.state.link_preview.link.is_none());
    }

    #[test]
    fn a_link_preview_that_arrives_draws_a_card_that_opens_the_page() {
        use crate::links::Preview;
        use crate::model::Detail;
        let mut state = linked();
        state.select(ASTRID);
        let now = state.clock.now;
        let mut shared = incoming("x1", "Se dr.dk/fyr i dag", now);
        shared.detail = Some(Box::new(Detail::Link(Preview {
            matched: "dr.dk/fyr".into(),
            url: "https://dr.dk/fyr".into(),
            title: "Fyret flytter".into(),
            ..Preview::default()
        })));
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: shared,
        });
        let mut rt = runtime(state);
        assert!(shown_texts(&rt).iter().any(|t| t == "Fyret flytter"));
        tap(&mut rt, "link-card");
        assert_eq!(rt.take_url_requests(), ["https://dr.dk/fyr"]);
        // An edit that takes the link out takes the card with it.
        rt.update(|s, _| {
            s.apply(Update::Edited {
                chat: ASTRID.into(),
                id: "x1".into(),
                text: "Glem det".into(),
                from_me: Some(false),
                sender: None,
            })
        });
        settle(&mut rt);
        assert!(rt.find("link-card").is_none());
    }

    #[test]
    fn the_drafts_link_preview_goes_with_the_message_unless_taken_away() {
        use crate::links::{Preview, Shown};
        use crate::model::Detail;
        let url = "https://eksempel.dk/fyr";
        let mut state = linked();
        state.select(ASTRID);
        state.draft = rune::TextEdit::new(format!("Se {url}"));
        state.draft_links();
        assert!(matches!(state.link_preview.link, Some((_, Shown::Loading))));
        let mut rt = runtime(state);
        assert!(shown_texts(&rt).iter().any(|t| t == "Fetching preview"));
        rt.update(move |s, _| {
            s.preview_fetched(
                url.into(),
                Some(Preview {
                    url: url.into(),
                    title: "Fyret".into(),
                    ..Preview::default()
                }),
            )
        });
        settle(&mut rt);
        assert!(shown_texts(&rt).iter().any(|t| t == "Fyret"));
        tap(&mut rt, "send");
        let sent = rt.state.chats[ASTRID].last().expect("sent");
        match sent.detail.as_deref() {
            Some(Detail::Link(p)) => {
                assert_eq!((p.matched.as_str(), p.title.as_str()), (url, "Fyret"))
            }
            other => panic!("a preview, not {other:?}"),
        }
        assert!(
            rt.find("link-preview").is_none(),
            "the strip goes with the draft"
        );
        assert!(rt.find("link-card").is_some(), "the sent message shows it");

        // The same link again shows its preview at once, and taken away it isn't sent.
        rt.update(move |s, _| {
            s.draft = rune::TextEdit::new(format!("Igen: {url}"));
            s.draft_links();
        });
        settle(&mut rt);
        assert!(rt.find("link-preview").is_some());
        tap(&mut rt, "link-preview-remove");
        assert!(rt.find("link-preview").is_none());
        rt.state.draft_links();
        assert!(rt.state.link_preview.link.is_none(), "it stays away");
        tap(&mut rt, "send");
        let sent = rt.state.chats[ASTRID].last().expect("sent");
        assert_eq!(sent.text, format!("Igen: {url}"));
        assert!(sent.detail.is_none());
    }

    /// A small PNG written to `path`.
    fn png(path: &std::path::Path) {
        let rgba: Vec<u8> = (0..16u8).flat_map(|i| [i * 15, 80, 200, 255]).collect();
        let image = rune::ClipboardImage::from_rgba(4, 4, &rgba).expect("a png");
        std::fs::write(path, image.png()).expect("a file");
    }

    #[test]
    fn a_timed_chat_shows_its_timer_and_the_profile_picks_another() {
        use crate::ephemeral::TIMERS;
        let mut state = linked();
        state.select(ASTRID);
        let mut rt = runtime(state);
        assert!(rt.find("chat-timer").is_none());
        tap(&mut rt, "chat-identity");
        assert!(rt.find("profile-timer").is_some());
        assert!(
            rt.accessibility_json()
                .to_string()
                .contains("Disappearing messages: Off")
        );
        tap(&mut rt, "profile-timer");
        let menu = rt.popup_menu().expect("a picker").clone();
        for secs in TIMERS {
            assert!(menu.find(&secs.to_string()).is_some(), "{secs} is offered");
        }
        rt.resolve_popup(Some("604800"))
            .expect("the picker answers");
        settle(&mut rt);
        assert_eq!(rt.state.timer_of(ASTRID), TIMERS[2]);
        assert!(
            rt.find("chat-timer").is_some(),
            "the header shows the timer"
        );
        let tree = rt.accessibility_json().to_string();
        for words in [
            "Disappearing messages: 7 days",
            "You turned on disappearing messages. New messages will disappear after 7 days.",
        ] {
            assert!(tree.contains(words), "the tree names {words:?}");
        }
        // What goes out now carries the timer.
        rt.update(|s, _| {
            s.draft = rune::TextEdit::new("Hej");
            s.send_draft();
        });
        let sent = rt.state.chats[ASTRID].last().expect("sent");
        assert_eq!(sent.text, "Hej");
        assert_eq!(sent.ephemeral.timer, TIMERS[2]);
    }

    #[test]
    fn a_view_once_photo_opens_once_then_reads_opened_and_its_file_is_gone() {
        use crate::ephemeral::{Ephemeral, Once};
        use crate::model::Media;
        let dir = std::env::temp_dir().join(format!("whatsapp-rune-once-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder");
        png(&dir.join("once.png"));
        let mut state = linked();
        state.media_dir = dir.clone();
        state.select(ASTRID);
        let now = state.clock.now;
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: Message {
                id: "once-1".into(),
                kind: Kind::Photo,
                text: "Kun til dig".into(),
                ts: now,
                status: Status::Delivered,
                media: Some(Media {
                    path: "/v/t62.7118-24/once.enc".into(),
                    key: "a2V5".into(),
                    mime: "image/png".into(),
                    file: Some("once.png".into()),
                    ..Media::default()
                }),
                ephemeral: Ephemeral {
                    timer: 0,
                    once: Some(Once::Waiting),
                },
                ..Message::default()
            },
        });
        let mut rt = keyed(state);
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("Open view once photo"));
        assert!(
            !tree.contains("Kun til dig"),
            "the caption waits for the viewer"
        );
        assert!(
            rt.find("msg-once-1/stack/bubble/picture").is_none(),
            "no picture"
        );
        assert!(
            rt.state.chats[ASTRID]
                .last()
                .map(Message::preview)
                .as_deref()
                == Some("Photo")
        );

        tap(&mut rt, "once");
        assert!(rt.find("viewer-media").is_some(), "the viewer shows it");
        assert!(rt.find("viewer-caption").is_some(), "with its caption");
        assert!(!dir.join("once.png").exists(), "set aside while it shows");
        let m = rt.state.chats[ASTRID].message("once-1").expect("kept");
        assert_eq!(m.ephemeral.once, Some(Once::Opened));
        assert!(m.media.is_none() && m.text.is_empty());

        rt.key(escape());
        settle(&mut rt);
        assert!(rt.find("viewer-media").is_none(), "Escape closes it");
        let left: Vec<_> = std::fs::read_dir(&dir).expect("the folder").collect();
        assert!(left.is_empty(), "and the file is gone");
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("View once message, opened"));
        assert!(!tree.contains("Open view once photo"));

        // It never opens again, here or after a relaunch.
        tap(&mut rt, "once");
        assert!(rt.state.ephemeral.viewer.is_none());
        rt.update(|s, tx| s.open_media("once-1", tx));
        assert!(rt.state.ephemeral.viewer.is_none());
        let mut relaunched = State::new();
        relaunched.restore(rt.state.snapshot());
        let m = relaunched.chats[ASTRID].message("once-1").expect("kept");
        assert_eq!(m.ephemeral.once, Some(Once::Opened));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_view_once_file_a_quit_left_showing_is_deleted_at_launch() {
        let dir = std::env::temp_dir().join(format!("whatsapp-rune-left-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a folder");
        png(&dir.join("view-once-x1.png"));
        png(&dir.join("kept.png"));
        let mut relaunched = State::new();
        relaunched.media_dir = dir.clone();
        relaunched.restore(linked().snapshot());
        assert!(!dir.join("view-once-x1.png").exists());
        assert!(dir.join("kept.png").exists(), "other files stay");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_staged_photo_goes_as_view_once_and_leaves_the_caption_to_the_next_file() {
        use crate::ephemeral::Once;
        let dir = std::env::temp_dir().join(format!("whatsapp-rune-stage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a folder");
        let (photo, note) = (dir.join("Altan.png"), dir.join("Noter.txt"));
        png(&photo);
        std::fs::write(&note, b"hej").expect("a file");
        let mut state = linked();
        state.select(ASTRID);
        state.stage(&[photo.clone(), note]);
        state.draft = rune::TextEdit::new("Se her");
        let mut rt = runtime(state);
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("Send Altan.png as view once"));
        assert!(
            !tree.contains("Send Noter.txt as view once"),
            "only photos and videos"
        );

        tap(&mut rt, "once-toggle");
        assert!(rt.state.staged[0].view_once);
        tap(&mut rt, "once-toggle");
        assert!(!rt.state.staged[0].view_once, "it turns off again");
        tap(&mut rt, "once-toggle");

        let before = rt.state.chats[ASTRID].messages.len();
        tap(&mut rt, "send");
        let sent = &rt.state.chats[ASTRID].messages[before..];
        assert_eq!(sent.len(), 2);
        assert_eq!(
            (sent[0].kind, sent[0].text.as_str(), sent[0].ephemeral.once),
            (Kind::Photo, "", Some(Once::Waiting))
        );
        assert_eq!(
            (sent[1].kind, sent[1].text.as_str(), sent[1].ephemeral.once),
            (Kind::Document, "Se her", None)
        );
        // One this account sent shows as a chip that never opens, as on the phone.
        assert!(!sent[0].can_open_once());
        let tree = rt.accessibility_json().to_string();
        assert!(tree.contains("View once photo"));
        assert!(!tree.contains("Open view once photo"));
        assert!(
            !rt.state
                .can_forward(&rt.state.chats[ASTRID].messages[before])
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
