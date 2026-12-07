//! Sample conversations for headless scenes and tests. The running app never loads them.

use crate::ephemeral::{Change, Once, TIMERS, Viewer};
use crate::model::{
    Detail, Finding, Kind, Link, ME, Media, Menu, Message, Quote, Staged, State, Status, Update,
};
use crate::pictures::to_base64;
use crate::polls::{PollKey, Vote};
use crate::qr;
use crate::time::Clock;

/// Sunday 6 December 2026, 14:32 in Copenhagen.
const NOW: i64 = 1_796_563_920;
const MIN: i64 = 60;
const HOUR: i64 = 3600;
const DAY: i64 = 86_400;

/// A named state worth looking at.
type Scene = (&'static str, fn(&mut State));

pub const SCENES: &[Scene] = &[
    ("starting", |s| *s = base()),
    ("linking", |s| {
        *s = base();
        s.link = qr::qr("2@Qm9ndXNMaW5raW5nQ29kZUZvclNjZW5lcw==,c2FtcGxlS2V5T25l,c2FtcGxlS2V5VHdv,c2FtcGxlS2V5VGhyZWU=").map_or(Link::Starting, Link::Code);
    }),
    ("empty", |s| {
        *s = base();
        s.apply(me());
        s.online = true;
    }),
    ("none", |s| *s = linked()),
    ("chats", |s| open(s, ASTRID)),
    ("group", |s| open(s, GROUP)),
    ("voice", |s| open(s, MOR)),
    ("document", |s| open(s, SOREN)),
    ("draft", |s| {
        open(s, ASTRID);
        s.draft = rune::TextEdit::new("Jeg tager kage med, så har vi også noget til kaffen");
    }),
    ("reply", |s| {
        open(s, ASTRID);
        s.reply_to("a7");
        s.draft = rune::TextEdit::new("Skal vi sige onsdag?");
        s.draft.focused = true;
    }),
    ("edit", |s| {
        open(s, ASTRID);
        s.apply(Update::Edited {
            chat: ASTRID.into(),
            id: "a8".into(),
            text: "Enig. Jeg ringer til banken mandag kl. 9".into(),
            from_me: Some(true),
            sender: None,
        });
        s.apply(Update::Message {
            chat: ASTRID.into(),
            message: status(
                Status::Read,
                msg("a10", true, "Jeg tager kage med", NOW - 2 * MIN),
            ),
        });
        s.draft = rune::TextEdit::new("Halvfærdig");
        s.start_edit("a10");
        s.draft = rune::TextEdit::new("Jeg tager kage og kaffe med");
        s.draft.focused = true;
    }),
    ("forward", |s| {
        open(s, ASTRID);
        s.forward("a7", GROUP);
        s.select(GROUP);
    }),
    ("attach", |s| {
        open(s, ASTRID);
        for (name, size, kind) in [
            ("Plantegning 3. tv.png", 1_482_000, Kind::Photo),
            ("Budget_lejlighed.xlsx", 48_300, Kind::Document),
        ] {
            s.staged.push(Staged {
                path: format!("/sample/{name}").into(),
                name: name.into(),
                size,
                kind,
                w: 0,
                h: 0,
                temporary: false,
                view_once: false,
            });
        }
        s.draft = rune::TextEdit::new("Her er tegningen og budgettet");
    }),
    ("search", |s| {
        open(s, ASTRID);
        s.open_search();
        s.search = rune::TextEdit::new("ma");
        s.search.focused = true;
    }),
    ("contacts", |s| {
        open(s, ASTRID);
        s.open_search();
        s.search = rune::TextEdit::new("jø");
        s.search.focused = true;
    }),
    ("number", |s| {
        open(s, ASTRID);
        s.open_search();
        s.search = rune::TextEdit::new("+45 61 22 33 44");
        s.search.focused = true;
    }),
    ("missing", |s| {
        open(s, ASTRID);
        s.open_search();
        s.search = rune::TextEdit::new("+45 61 22 33 44");
        s.search.focused = true;
        s.finding = Some(Finding::Missing("4561223344".into()));
    }),
    ("menu", |s| {
        open(s, ASTRID);
        s.menu = Some(Menu::Profile);
    }),
    ("offline", |s| {
        open(s, ASTRID);
        s.online = false;
    }),
    ("long", |s| open(s, LONG)),
    ("many", |s| {
        *s = linked();
        for n in 0..60 {
            let id = format!("45200000{n:02}@s.whatsapp.net");
            s.apply_all([
                Update::Name {
                    id: id.clone(),
                    name: format!("Kontakt {}", n + 1),
                    weak: false,
                },
                Update::Message {
                    chat: id,
                    message: msg(
                        &format!("m{n}"),
                        false,
                        "Vi ses i morgen",
                        NOW - 3 * DAY - n * HOUR,
                    ),
                },
            ]);
        }
        s.select(ASTRID);
        ready(s);
    }),
    ("settings", |s| {
        open(s, ASTRID);
        s.settings_open = true;
        sample_devices(s);
    }),
    ("settings-off", |s| {
        open(s, ASTRID);
        s.settings_open = true;
        s.settings.notifications = false;
        s.settings.online = false;
        s.settings.appearance = crate::settings::Appearance::Dark;
        s.settings.density = crate::settings::Density::Compact;
    }),
    ("profile", |s| {
        open(s, ASTRID);
        s.toggle_profile();
    }),
    ("profile-custom", |s| {
        open(s, ASTRID);
        s.toggle_profile();
        s.set_hue(ASTRID, Some(7));
        s.nickname = rune::TextEdit::new("Søs");
        s.nickname_typed();
    }),
    ("group-profile", |s| {
        open(s, GROUP);
        s.toggle_profile();
    }),
    ("group-info", |s| {
        open(s, GROUP);
        with_members(s);
        s.toggle_profile();
    }),
    ("group-rename", |s| {
        open(s, GROUP);
        with_members(s);
        s.toggle_profile();
        s.start_rename(GROUP);
    }),
    ("group-new", |s| {
        open(s, ASTRID);
        s.open_new_group();
        for id in [ASTRID, MADS] {
            s.toggle_pick(id);
        }
    }),
    ("group-name", |s| {
        open(s, ASTRID);
        s.open_new_group();
        for id in [ASTRID, MADS, FREJA] {
            s.toggle_pick(id);
        }
        s.flow_next();
        s.group_desk.name = rune::TextEdit::new("Lejligheden på Nørrebro");
    }),
    ("group-add", |s| {
        open(s, GROUP);
        with_members(s);
        s.toggle_profile();
        s.open_add_people(GROUP);
        s.toggle_pick(JORGEN);
    }),
    ("member-profile", |s| {
        open(s, GROUP);
        s.open_profile(MADS);
        s.set_hue(MADS, Some(2));
        s.nickname = rune::TextEdit::new("Løbe-Mads");
        s.nickname_typed();
    }),
    ("typing", |s| {
        open(s, ASTRID);
        s.set_typing(ASTRID, Some(ASTRID.into()), 1);
    }),
    ("group-typing", |s| {
        open(s, GROUP);
        s.set_typing(GROUP, Some(MADS.into()), 1);
    }),
    ("roomy", |s| {
        open(s, GROUP);
        s.settings.text_size = crate::settings::TextSize::Large;
        s.settings.clock_24h = false;
    }),
    ("compact", |s| {
        open(s, GROUP);
        s.settings.text_size = crate::settings::TextSize::Small;
        s.settings.density = crate::settings::Density::Compact;
    }),
    ("mention-suggest", |s| {
        open(s, GROUP);
        s.draft = rune::TextEdit::new("Tager @Freja Lund og @");
        s.draft.set_marks(vec![rune::MarkRange::new(
            6..17,
            rune::Mark::Pill(FREJA.into()),
        )]);
        s.draft.focused = true;
    }),
    ("mentions", |s| {
        open(s, GROUP);
        with_mentions(s);
    }),
    ("stickers", |s| {
        open(s, GROUP);
        *s = with_stickers(std::mem::replace(s, State::new()));
        s.picker = Some(crate::model::Picker::Stickers);
        let heart = s.recent(Kind::Sticker)[2]
            .1
            .media
            .clone()
            .expect("a sticker");
        s.set_favorite(Kind::Sticker, &heart, true);
        ready(s);
    }),
    ("gifs", |s| {
        open(s, GROUP);
        *s = with_stickers(std::mem::replace(s, State::new()));
        s.picker = Some(crate::model::Picker::Gifs);
        ready(s);
    }),
    ("stickers-empty", |s| {
        open(s, GROUP);
        s.picker = Some(crate::model::Picker::Stickers);
    }),
    ("gif", |s| {
        open(s, ASTRID);
        *s = with_stickers(std::mem::replace(s, State::new()));
        let gif = s.recent(Kind::Video)[0].1.media.clone().expect("a GIF");
        s.send_pick(Kind::Video, &gif);
        let sun = s.recent(Kind::Sticker)[0]
            .1
            .media
            .clone()
            .expect("a sticker");
        s.send_pick(Kind::Sticker, &sun);
        ready(s);
    }),
    ("recording", |s| {
        open(s, ASTRID);
        s.start_recording();
        if let Some(recording) = &s.recording {
            recording.hear(&speech(12.4));
        }
    }),
    ("poll", |s| {
        open(s, GROUP);
        with_polls(s);
    }),
    ("poll-create", |s| {
        open(s, ASTRID);
        s.open_poll_form();
        if let Some(form) = &mut s.polls.form {
            form.question = rune::TextEdit::new("Hvornår skal vi se lejligheden?");
            form.options[0].1 = rune::TextEdit::new("Tirsdag kl. 17");
            form.options[1].1 = rune::TextEdit::new("Onsdag kl. 16.30");
        }
        s.poll_typed();
    }),
    ("status", |s| {
        open(s, ASTRID);
        *s = with_stories(std::mem::replace(s, State::new()));
        s.open_status();
    }),
    ("status-view", |s| {
        open(s, ASTRID);
        *s = with_stories(std::mem::replace(s, State::new()));
        s.open_status();
        s.view_story(ASTRID);
        s.wait_stories();
    }),
    ("disappearing", |s| {
        open(s, MADS);
        disappearing(s);
    }),
    ("disappearing-profile", |s| {
        open(s, MADS);
        disappearing(s);
        s.toggle_profile();
    }),
    ("disappearing-group", |s| {
        open(s, GROUP);
        s.group_answered(GROUP, TIMERS[1], false);
        s.toggle_profile();
    }),
    ("view-once", |s| {
        open(s, ASTRID);
        view_once(s);
    }),
    ("view-once-open", |s| {
        open(s, ASTRID);
        view_once(s);
        let m = s.chats[ASTRID]
            .message("v3")
            .cloned()
            .expect("a view-once photo");
        s.ephemeral.viewer = Some(Viewer::scene(ASTRID, &m, plan()));
    }),
    ("view-once-attach", |s| {
        open(s, ASTRID);
        for (name, size, kind, view_once) in [
            ("Nøglerne.jpg", 2_140_000, Kind::Photo, true),
            ("Lejekontrakt.pdf", 312_000, Kind::Document, false),
        ] {
            s.staged.push(Staged {
                path: format!("/sample/{name}").into(),
                name: name.into(),
                size,
                kind,
                w: 0,
                h: 0,
                temporary: false,
                view_once,
            });
        }
    }),
    ("my-status", |s| {
        open(s, ASTRID);
        *s = with_my_status(with_stories(std::mem::replace(s, State::new())));
        s.open_status();
    }),
    ("my-status-view", |s| {
        open(s, ASTRID);
        *s = with_my_status(with_stories(std::mem::replace(s, State::new())));
        s.open_status();
        s.view_story(ME);
        s.story_forward();
        s.wait_stories();
    }),
    ("status-compose", |s| {
        open(s, ASTRID);
        *s = with_my_status(with_stories(std::mem::replace(s, State::new())));
        s.open_status();
        s.compose_text();
        if let Some(compose) = s.stories.compose.as_mut() {
            compose.background = 0;
            compose.text =
                rune::TextEdit::new("God søndag fra Amager. Kaffe på altanen før alle vågner");
        }
    }),
    ("recording-audio", |s| {
        open(s, ASTRID);
        s.set_activity(ASTRID, Some(ASTRID.into()), true, 1);
    }),
    ("call-ringing", |s| {
        open(s, GROUP);
        s.call_ringing("sample-call", ASTRID, None, false);
    }),
    ("call-active", |s| {
        open(s, ASTRID);
        s.start_call(ASTRID, false);
        s.call_placed("sample-call");
        s.call_connected("sample-call");
        if let Some(call) = s.call.as_mut() {
            call.secs = 151;
        }
    }),
    ("call-muted", |s| {
        open(s, ASTRID);
        s.start_call(ASTRID, false);
        s.call_placed("sample-call");
        s.call_connected("sample-call");
        s.toggle_mute();
        if let Some(call) = s.call.as_mut() {
            call.secs = 8;
        }
    }),
    ("call-ended", |s| {
        open(s, ASTRID);
        s.call_ringing("sample-call", ASTRID, None, true);
        s.call_over("sample-call", crate::calls::Ended::Missed);
    }),
    ("video-ringing", |s| {
        open(s, GROUP);
        s.call_ringing("sample-call", ASTRID, None, true);
    }),
    ("video-call", |s| {
        open(s, ASTRID);
        s.start_call(ASTRID, true);
        s.call_placed("sample-call");
        s.call_connected("sample-call");
        s.call_picture(None, picture(640, 480, 35.0));
        s.call_sending(crate::calls::Sending::Camera(picture(320, 240, 220.0)));
    }),
    ("group-ringing", |s| {
        open(s, ASTRID);
        s.call_ringing("sample-call", MADS, Some(GROUP), true);
    }),
    ("group-call", |s| {
        open(s, GROUP);
        s.start_call(GROUP, true);
        s.call_placed("sample-call");
        s.call_connected("sample-call");
        s.call_people(vec![
            (MADS.into(), "connected".into()),
            (FREJA.into(), "connected".into()),
            (SOREN.into(), "ringing".into()),
        ]);
        s.call_picture(Some(MADS.to_string()), picture(480, 360, 35.0));
        s.call_picture(Some(FREJA.to_string()), picture(480, 360, 150.0));
        s.call_sending(crate::calls::Sending::Camera(picture(320, 240, 220.0)));
    }),
    ("screen-share", |s| {
        open(s, ASTRID);
        s.start_call(ASTRID, true);
        s.call_placed("sample-call");
        s.call_connected("sample-call");
        s.call_picture(None, picture(640, 480, 35.0));
        s.call_sending(crate::calls::Sending::Screen(desktop(480, 300)));
    }),
    ("group-screen", |s| {
        open(s, GROUP);
        s.start_call(GROUP, true);
        s.call_placed("sample-call");
        s.call_connected("sample-call");
        s.call_people(vec![
            (MADS.into(), "connected".into()),
            (FREJA.into(), "connected".into()),
        ]);
        s.call_picture(Some(MADS.to_string()), picture(480, 360, 35.0));
        s.call_picture(Some(FREJA.replace('@', ":2@")), desktop(1152, 720));
        s.call_screen_shared(FREJA, true);
        s.call_sending(crate::calls::Sending::Camera(picture(320, 240, 220.0)));
    }),
    ("formatting", formatting),
    ("link-preview-compose", |s| {
        formatting(s);
        s.draft = rune::TextEdit::new(format!("Se lige den her: {LIGHTHOUSE}"));
        s.draft.focused = true;
        s.draft_links();
        s.preview_fetched(LIGHTHOUSE.into(), Some(lighthouse()));
        ready(s);
    }),
    ("big-group", |s| {
        open(s, GROUP);
        s.start_call(GROUP, true);
        s.call_placed("sample-call");
        s.call_connected("sample-call");
        let people = [
            MADS,
            FREJA,
            SOREN,
            ASTRID,
            MOR,
            JORGEN,
            BJORK,
            LONG,
            UNSAVED,
            "4529990011@s.whatsapp.net",
            "4529990022@s.whatsapp.net",
            "4529990033@s.whatsapp.net",
        ];
        s.call_people(
            people
                .iter()
                .map(|p| (p.to_string(), "connected".into()))
                .collect(),
        );
        for (i, who) in people.iter().enumerate() {
            s.call_picture(Some(who.to_string()), picture(320, 240, i as f32 * 30.0));
        }
        s.call_sending(crate::calls::Sending::Camera(picture(320, 240, 220.0)));
    }),
];

/// The running group's members, this account one of its admins, and two lines about what
/// changed in it lately.
fn with_members(s: &mut State) {
    use crate::groups::{Change, Group, Member, Role};
    let member = |id: &str, role| Member {
        id: id.into(),
        role,
    };
    s.apply_all([
        Update::Group {
            id: GROUP.into(),
            group: Group {
                members: vec![
                    member(MADS, Role::Creator),
                    member("4529384756@s.whatsapp.net", Role::Admin),
                    member(FREJA, Role::Member),
                    member(SOREN, Role::Member),
                    member(ASTRID, Role::Member),
                    member(BJORK, Role::Member),
                ],
                description: Some(
                    "Vi løber søndag kl. 9.30 fra Dronning Louises Bro. 10 til 15 km i roligt tempo, kaffe bagefter."
                        .into(),
                ),
                locked: false,
                open: false,
                size: 6,
            },
        },
        Update::GroupEvent {
            chat: GROUP.into(),
            id: "group-sample-1".into(),
            ts: NOW - 50 * MIN,
            by: Some(MADS.into()),
            change: Change::Added {
                who: vec![BJORK.into()],
            },
        },
        Update::GroupEvent {
            chat: GROUP.into(),
            id: "group-sample-2".into(),
            ts: NOW - 30 * MIN,
            by: Some(MADS.into()),
            change: Change::Promoted {
                who: vec![FREJA.into()],
            },
        },
    ]);
}

/// The page Freja shares: a lighthouse on a dune.
const LIGHTHOUSE: &str = "https://www.eksempel.dk/kultur/fyrtaarnet-ved-rubjerg-knude";

/// The preview of [`LIGHTHOUSE`], as a phone would attach it.
fn lighthouse() -> crate::links::Preview {
    const SKY: [u8; 3] = [222, 228, 232];
    const SAND: [u8; 3] = [214, 196, 160];
    const WHITE: [u8; 3] = [246, 245, 241];
    const LAMP: [u8; 3] = [52, 52, 52];
    let picture = jpeg(192, 144, |x, y| {
        let dune = 104.0 - 26.0 * (-((x - 96.0) / 60.0).powi(2)).exp();
        let tower = (x - 96.0).abs() < 9.0 - (y - 40.0).max(0.0) * 0.03;
        match () {
            _ if tower && (28.0..40.0).contains(&y) => LAMP,
            _ if tower && (40.0..dune + 4.0).contains(&y) => WHITE,
            _ if y >= dune => SAND,
            _ => SKY,
        }
    });
    crate::links::Preview {
        matched: LIGHTHOUSE.into(),
        url: LIGHTHOUSE.into(),
        title: "Fyrtårnet ved Rubjerg Knude blev flyttet 70 meter ind i landet".into(),
        description: "Klitten æder sig ind på fyret, så det blev kørt væk fra kanten på skinner."
            .into(),
        thumb: Some(to_base64(&picture)),
    }
}

/// A chat with Freja that shows every kind of formatting, and a link she shared with its
/// preview.
fn formatting(s: &mut State) {
    *s = linked();
    let said = |id: &str, mine: bool, text: &str, ago: i64| {
        let m = msg(id, mine, text, NOW - ago);
        Update::Message {
            chat: FREJA.into(),
            message: m,
        }
    };
    let shared = Update::Message {
        chat: FREJA.into(),
        message: Message {
            detail: Some(Box::new(crate::model::Detail::Link(lighthouse()))),
            ..msg(
                "f6",
                false,
                &format!("Har du set den her? {LIGHTHOUSE}"),
                NOW - 9 * MIN,
            )
        },
    };
    s.apply_all([
        said("f1", false, "Vi mødes *fredag kl. 18*, _ikke_ lørdag. ~Kl. 17~ er for tidligt for de fleste.", 50 * MIN),
        said("f2", true, "Perfekt. Kan du tage `nøglen` med? Den ligger i skuffen", 48 * MIN),
        said("f3", false, "Indkøb til i morgen:\n- Rugbrød\n- Æbler og pærer\n- *Kaffe*, den gode", 40 * MIN),
        said("f4", true, "> Hvem tager sig af maden?\nDet gør jeg. Planen er:\n1. Handle ind fredag\n2. Lave suppen lørdag\n3. Dække bord søndag", 30 * MIN),
        said("f5", false, "Koden til porten og nettet:\n```\nPort: 4512#\nWi-Fi: Lund_5G\nKode: blåbær-2026\n```", 20 * MIN),
        shared,
        said("f7", true, "Flot! Billetterne til Tivoli ligger på tivoli.dk/billetter", 2 * MIN),
    ]);
    s.select(FREJA);
    s.link_shown(FREJA, "f6");
    ready(s);
}

/// Someone speaking, for a voice message: mono at 16 kHz, `secs` long. Syllables of a low voice
/// swell and fade at uneven strengths, with a breath between phrases. The same every time.
pub fn speech(secs: f32) -> Vec<i16> {
    use std::f32::consts::TAU;
    const RATE: f32 = 16_000.0;
    (0..(secs * RATE) as usize)
        .map(|i| {
            let t = i as f32 / RATE;
            let syllable = (t * 4.4) as u32;
            // How strongly each syllable is said, from a hash of its number.
            let stress = (syllable.wrapping_mul(2_654_435_761) >> 24) as f32 / 255.0;
            let swell = (t * 4.4 * std::f32::consts::PI).sin().abs();
            let breath = if t % 3.1 > 2.6 { 0.04 } else { 1.0 };
            let voice = (t * TAU * 165.0).sin() + 0.5 * (t * TAU * 330.0).sin();
            (voice * swell * swell * breath * (0.1 + 0.9 * stress * stress) * 9_000.0) as i16
        })
        .collect()
}

/// A linked account with `chat` open and its pictures decoded.
fn open(s: &mut State, chat: &str) {
    *s = linked();
    s.select(chat);
    ready(s);
}

/// Decodes what the open chat shows before the scene is drawn.
fn ready(s: &mut State) {
    if let Some(chat) = s.current() {
        let id = chat.id.clone();
        let shown: Vec<String> = chat
            .messages
            .iter()
            .filter(|m| m.media.is_some())
            .map(|m| m.id.clone())
            .collect();
        for message in shown {
            s.shown(&id, &message);
        }
    }
    s.pictures.wait();
}

/// Mads turned on disappearing messages earlier today; what came after carries the timer.
fn disappearing(s: &mut State) {
    let week = TIMERS[2];
    let timed = |mut m: Message| {
        m.ephemeral.timer = week;
        m
    };
    s.apply_all([
        Update::Timer {
            chat: MADS.into(),
            secs: week,
            change: Some(Change {
                id: "t1".into(),
                from_me: false,
                sender: None,
                ts: NOW - 3 * HOUR,
            }),
        },
        Update::History {
            chat: MADS.into(),
            messages: vec![
                timed(msg("k3", false, "Jeg har slået forsvindende beskeder til, så rapporten ikke ligger her for evigt", NOW - 3 * HOUR + MIN)),
                timed(msg("k4", true, "God idé. Jeg sender mine kommentarer i aften", NOW - 2 * HOUR)),
                timed(msg("k5", false, "Perfekt, tak", NOW - 95 * MIN)),
            ],
            earlier: false,
        },
    ]);
}

/// View-once messages with Astrid: a video opened here, a photo sent from here, a photo not
/// opened yet, and one only her phone can open.
fn view_once(s: &mut State) {
    let once = |state: Once, mut m: Message| {
        m.ephemeral.once = Some(state);
        m
    };
    let photo = || Media {
        w: 960,
        h: 720,
        ..stored("image/jpeg", 284_000)
    };
    s.apply(Update::History {
        chat: ASTRID.into(),
        messages: vec![
            once(
                Once::Opened,
                kind(Kind::Video, msg("v1", false, "", NOW - 30 * MIN)),
            ),
            once(
                Once::Waiting,
                media(
                    photo(),
                    kind(Kind::Photo, msg("v2", true, "", NOW - 25 * MIN)),
                ),
            ),
            once(
                Once::Waiting,
                media(
                    photo(),
                    kind(
                        Kind::Photo,
                        msg("v3", false, "Den nye altan", NOW - 12 * MIN),
                    ),
                ),
            ),
            once(
                Once::Phone,
                kind(Kind::Other, msg("v4", false, "", NOW - 6 * MIN)),
            ),
        ],
        earlier: false,
    });
}

pub const ASTRID: &str = "4520112233@s.whatsapp.net";
pub const GROUP: &str = "120363041234567890@g.us";
pub const MADS: &str = "4526778899@s.whatsapp.net";
pub const MOR: &str = "4540556677@s.whatsapp.net";
pub const SOREN: &str = "4531445566@s.whatsapp.net";
/// Saved contacts there is no chat with yet.
pub const JORGEN: &str = "4523456789@s.whatsapp.net";
const BJORK: &str = "4527654321@s.whatsapp.net";
const UNSAVED: &str = "4571239045@s.whatsapp.net";
pub const LONG: &str = "4522334455@s.whatsapp.net";
const FREJA: &str = "4528901234@s.whatsapp.net";

fn base() -> State {
    let mut s = State::new();
    s.clock = Clock::fixed(NOW, HOUR as i32);
    s
}

fn me() -> Update {
    Update::Me {
        id: "4529384756@s.whatsapp.net".into(),
        name: "Lasse".into(),
    }
}

fn msg(id: &str, from_me: bool, text: &str, ts: i64) -> Message {
    Message {
        id: id.into(),
        from_me,
        text: text.into(),
        ts,
        status: if from_me {
            Status::Read
        } else {
            Status::Delivered
        },
        ..Message::default()
    }
}

fn from(sender: &str, mut m: Message) -> Message {
    m.sender = Some(sender.into());
    m
}

fn kind(kind: Kind, mut m: Message) -> Message {
    m.kind = kind;
    m
}

fn status(status: Status, mut m: Message) -> Message {
    m.status = status;
    m
}

fn media(media: Media, mut m: Message) -> Message {
    m.media = Some(media);
    m
}

fn reacted(by: &[(&str, &str)], mut m: Message) -> Message {
    m.reactions = by
        .iter()
        .map(|(who, emoji)| ((*who).to_owned(), (*emoji).to_owned()))
        .collect();
    m
}

fn answering(quote: Quote, mut m: Message) -> Message {
    m.quote = Some(quote);
    m
}

/// A file WhatsApp still has, as a message describes it.
fn stored(mime: &str, size: u64) -> Media {
    Media {
        path: "/sample".into(),
        mime: mime.into(),
        size,
        ..Media::default()
    }
}

fn jpeg(w: u32, h: u32, paint: impl Fn(f32, f32) -> [u8; 3]) -> Vec<u8> {
    let picture = image::RgbImage::from_fn(w, h, |x, y| image::Rgb(paint(x as f32, y as f32)));
    let mut out = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88);
    picture
        .write_with_encoder(encoder)
        .expect("a sample picture encodes");
    out
}

/// A floor plan: the photo in Astrid's chat.
fn plan() -> Vec<u8> {
    const PAPER: [u8; 3] = [245, 243, 238];
    const WALL: [u8; 3] = [43, 43, 43];
    const ROOM: [u8; 3] = [236, 233, 225];
    let within = |v: f32, a: f32, b: f32| v >= a && v <= b;
    jpeg(960, 720, move |x, y| {
        let wall = 5.0;
        let outer = (within(x, 60.0, 900.0) && within(y, 60.0, 660.0))
            && !(within(x, 60.0 + wall, 900.0 - wall) && within(y, 60.0 + wall, 660.0 - wall));
        let inner =
            (within(x, 450.0, 450.0 + wall) && within(y, 60.0, 390.0) && !within(y, 230.0, 310.0))
                || (within(y, 390.0, 390.0 + wall)
                    && within(x, 60.0, 630.0)
                    && !within(x, 180.0, 260.0))
                || (within(x, 630.0, 630.0 + wall)
                    && within(y, 390.0, 660.0)
                    && !within(y, 470.0, 550.0));
        // The balcony, hatched, on the south side.
        let balcony = within(x, 660.0, 880.0)
            && within(y, 600.0, 652.0)
            && ((x + y) as i32).rem_euclid(14) < 2;
        if outer || inner || balcony {
            WALL
        } else if within(x, 60.0, 900.0) && within(y, 60.0, 660.0) {
            ROOM
        } else {
            PAPER
        }
    })
}

/// Small landscapes that stand in for profile pictures.
fn portrait(which: u8) -> Vec<u8> {
    jpeg(144, 144, move |x, y| {
        let wave = (x / 26.0).sin();
        match which {
            // Dunes under a low sun.
            0 => {
                let sun = (x - 100.0).hypot(y - 46.0) < 15.0;
                if y > 92.0 + 9.0 * wave {
                    [201, 173, 127]
                } else if y > 78.0 - 7.0 * wave {
                    [219, 196, 152]
                } else if sun {
                    [246, 231, 190]
                } else {
                    [187, 211, 224]
                }
            }
            // The sea, and one sail.
            1 => {
                let sail = y > 52.0 && y < 84.0 && x > 62.0 && x < 62.0 + (y - 52.0) * 0.6;
                if sail {
                    [247, 246, 242]
                } else if y > 84.0 {
                    [54, 98, 124]
                } else {
                    [213, 225, 230]
                }
            }
            // Hills with a path.
            _ => {
                let path = (x - (72.0 + 16.0 * (y / 20.0).sin())).abs() < 5.0 && y > 84.0;
                if path {
                    [222, 208, 178]
                } else if y > 96.0 - 10.0 * wave {
                    [93, 135, 92]
                } else if y > 74.0 + 8.0 * wave {
                    [128, 163, 118]
                } else {
                    [224, 233, 219]
                }
            }
        }
    })
}

/// A linked account with a handful of conversations.
pub fn linked() -> State {
    let mut s = base();
    s.online = true;
    let name = |id: &str, name: &str| Update::Name {
        id: id.into(),
        name: name.into(),
        weak: false,
    };
    let m = |chat: &str, message: Message| Update::History {
        chat: chat.into(),
        messages: vec![message],
        earlier: false,
    };
    s.apply_all([
        me(),
        name(ASTRID, "Astrid Holm"),
        name(MADS, "Mads Kjær"),
        name(MOR, "Mor"),
        name(SOREN, "Søren Østergaard"),
        name(LONG, "Åse Bækgaard"),
        name(FREJA, "Freja Lund"),
        name(JORGEN, "Jørgen Ærø"),
        name(BJORK, "Bjørk Sønderby"),
        Update::Chat { id: GROUP.into(), name: Some("Søndagsløb".into()), unread: None },
        // Astrid: today, the open conversation in most scenes.
        m(ASTRID, msg("a1", false, "Hej! Er du stadig frisk på at kigge på lejligheden i morgen?", NOW - DAY - 5 * HOUR)),
        m(ASTRID, msg("a2", true, "Ja, helt sikkert. Hvornår passer det dig?", NOW - DAY - 5 * HOUR + 4 * MIN)),
        m(ASTRID, msg("a3", false, "Mægleren har tid kl. 16.30", NOW - DAY - 5 * HOUR + 6 * MIN)),
        m(ASTRID, msg("a4", false, "Adressen er Nørrebrogade 48, 3. tv", NOW - DAY - 5 * HOUR + 6 * MIN + 20)),
        m(ASTRID, media(
            Media { w: 960, h: 720, thumb: Some(to_base64(&plan())), ..stored("image/jpeg", 284_000) },
            kind(Kind::Photo, msg("a5", false, "Plantegningen", NOW - 3 * HOUR)),
        )),
        m(ASTRID, reacted(&[(ASTRID, "👍")], msg("a6", true, "Den ser god ud. Altanen vender mod syd, ikke?", NOW - 3 * HOUR + 9 * MIN))),
        m(ASTRID, msg("a7", false, "Jo, og der er elevator. Jeg tror den ryger hurtigt, så vi skal nok beslutte os i løbet af ugen.", NOW - 2 * HOUR)),
        m(ASTRID, answering(
            Quote {
                id: "a7".into(),
                from_me: false,
                sender: None,
                kind: Kind::Text,
                text: "Jo, og der er elevator. Jeg tror den ryger hurtigt, så vi skal nok beslutte os i løbet af ugen.".into(),
            },
            msg("a8", true, "Enig. Jeg ringer til banken mandag morgen", NOW - 40 * MIN),
        )),
        m(ASTRID, status(Status::Delivered, msg("a9", true, "Skal jeg tage noget med i morgen?", NOW - 38 * MIN))),
        // The running group, with an unread tail.
        m(GROUP, from(MADS, msg("g1", false, "Hvem er med på søndag? Jeg tænker 12 km rundt om søerne", NOW - DAY - 2 * HOUR))),
        m(GROUP, from(FREJA, msg("g2", false, "Jeg er på, hvis vi starter efter 9", NOW - DAY - 2 * HOUR + 3 * MIN))),
        m(GROUP, reacted(
            &[(MADS, "❤️"), (FREJA, "❤️"), (ME, "😂")],
            msg("g3", true, "Med. 9.30 ved Dronning Louises Bro?", NOW - DAY - 2 * HOUR + 10 * MIN),
        )),
        m(GROUP, from(MADS, msg("g4", false, "Perfekt", NOW - DAY - 2 * HOUR + 11 * MIN))),
        m(GROUP, from(MADS, kind(Kind::Location, msg("g5", false, "", NOW - DAY - 2 * HOUR + 12 * MIN)))),
        m(GROUP, from(SOREN, msg("g6", false, "Jeg må melde fra, knæet driller stadig", NOW - 70 * MIN))),
        m(GROUP, from(FREJA, msg("g7", false, "God bedring Søren! Vi tager en kaffe bagefter, du kan bare støde til der", NOW - 12 * MIN))),
        // Mor: a voice message, unread.
        m(MOR, msg("m1", true, "Vi kommer til frokost søndag", NOW - 2 * DAY)),
        m(MOR, media(
            Media { secs: 42, ..stored("audio/ogg; codecs=opus", 96_000) },
            kind(Kind::Voice, msg("m2", false, "", NOW - 95 * MIN)),
        )),
        // Mads: yesterday, my message last, still sending states.
        m(MADS, msg("k1", false, "Har du set den nye udgave af rapporten?", NOW - DAY - 3 * HOUR)),
        m(MADS, status(Status::Sent, msg("k2", true, "Ikke endnu, jeg læser den i aften", NOW - DAY - 2 * HOUR - 50 * MIN))),
        // Søren, earlier this week.
        m(SOREN, media(
            Media { name: Some("Tilbud_tagrenovering.pdf".into()), ..stored("application/pdf", 1_482_000) },
            kind(Kind::Document, msg("s1", false, "", NOW - 4 * DAY)),
        )),
        m(SOREN, msg("s2", false, "Sig til hvis prisen skal justeres", NOW - 4 * DAY + 2 * MIN)),
        // A number that isn't a saved contact.
        m(UNSAVED, msg("u1", false, "Din pakke er klar til afhentning i pakkeshoppen", NOW - 9 * DAY)),
        // Long text and an unbroken string.
        m(LONG, msg("l1", false, "Jeg har samlet noterne fra mødet: vi blev enige om at flytte lanceringen to uger, så designet kan nå en ekstra runde med brugertest, og så vi ikke rammer ind i efterårsferien, hvor halvdelen af teamet er væk. Økonomien holder stadig, men vi skal have bekræftet trykkeriets nye leveringsdato inden fredag.", NOW - 20 * DAY)),
        m(LONG, msg("l2", true, "https://eksempel.dk/dokumenter/2026/lancering/endelig-plan-version-7-godkendt-af-styregruppen-med-rettelser?visning=fuld&kommentarer=alle", NOW - 20 * DAY + 5 * MIN)),
        m(LONG, kind(Kind::Deleted, msg("l3", false, "", NOW - 20 * DAY + 6 * MIN))),
        m(LONG, status(Status::Failed, msg("l4", true, "Tak, jeg kigger på det", NOW - 20 * DAY + 8 * MIN))),
    ]);
    s.apply_all([(GROUP, 2), (MOR, 1)].map(|(id, n)| Update::Chat {
        id: id.into(),
        name: None,
        unread: Some(n),
    }));
    // Some have a profile picture; the rest keep their initials.
    for (id, which) in [(ASTRID, 0), (MOR, 1), (GROUP, 2)] {
        s.pictures.avatar_bytes(id, portrait(which));
    }
    s.pictures.wait();
    s
}

/// Two polls at the end of the group: Mads's, where one may be picked, and one of this
/// account's, where more may, both with answers.
fn with_polls(s: &mut State) {
    let me = "4529384756@s.whatsapp.net";
    let poll =
        |creator: &str, options: &[&str], choose: u32, votes: &[(&str, &[u32])]| Detail::Poll {
            options: options.iter().map(|o| (*o).to_owned()).collect(),
            choose,
            votes: votes
                .iter()
                .enumerate()
                .map(|(i, (who, picked))| Vote {
                    who: (*who).to_owned(),
                    picked: picked.to_vec(),
                    at: (NOW - 4 * MIN + i as i64) * 1000,
                })
                .collect(),
            key: Some(PollKey {
                secret: to_base64(&[5; 32]),
                creator: creator.to_owned(),
            }),
        };
    let eat = poll(
        MADS,
        &["Café Pixie", "Mad & Kaffe", "Hjemme hos mig"],
        1,
        &[(MADS, &[1]), (FREJA, &[1]), (SOREN, &[0]), (ME, &[1])],
    );
    let days = poll(
        me,
        &["Tirsdag", "Torsdag", "Lørdag"],
        3,
        &[(MADS, &[0, 2]), (FREJA, &[2]), (ME, &[2])],
    );
    let detailed = |detail: Detail, mut m: Message| {
        m.kind = Kind::Poll;
        m.detail = Some(Box::new(detail));
        m
    };
    s.apply(Update::History {
        chat: GROUP.into(),
        messages: vec![
            detailed(
                eat,
                from(
                    MADS,
                    msg("g8", false, "Hvor skal vi spise bagefter?", NOW - 9 * MIN),
                ),
            ),
            detailed(
                days,
                msg(
                    "g9",
                    true,
                    "Hvilke dage kan I løbe næste uge?",
                    NOW - 6 * MIN,
                ),
            ),
        ],
        earlier: false,
    });
}

/// Status updates from the last day: Astrid's morning photo and a text after one already
/// viewed, Mads's text and Søren's video not viewed yet; Freja's and Mor's viewed.
pub fn with_stories(mut s: State) -> State {
    use crate::status::{Change, Font, Story};
    let post = |who: &str, story: Story| {
        Update::Story(Change::Posted {
            who: who.into(),
            story,
        })
    };
    let photo = |id: &str, ago: i64, w: u32, h: u32, picture: Vec<u8>, caption: &str| Story {
        id: id.into(),
        ts: NOW - ago,
        kind: Kind::Photo,
        text: caption.into(),
        media: Some(Media {
            w,
            h,
            mime: "image/jpeg".into(),
            thumb: Some(to_base64(&picture)),
            ..Media::default()
        }),
        ..Story::default()
    };
    let written = |id: &str, ago: i64, words: &str, background: u32, font: Font| Story {
        id: id.into(),
        ts: NOW - ago,
        kind: Kind::Text,
        text: words.into(),
        background: Some(background),
        font,
        ..Story::default()
    };
    let mut video = photo(
        "so1",
        3 * HOUR + 10 * MIN,
        1280,
        960,
        field(),
        "Første tur i år",
    );
    video.kind = Kind::Video;
    if let Some(media) = video.media.as_mut() {
        media.secs = 12;
        media.mime = "video/mp4".into();
    }
    s.apply_all([
        post(
            ASTRID,
            written(
                "as0",
                55 * MIN,
                "Kaffe på altanen før alle vågner",
                0xFF6B5A4A,
                Font::Plain,
            ),
        ),
        post(
            ASTRID,
            photo(
                "as1",
                40 * MIN,
                720,
                1280,
                harbour(),
                "Havnen i morges, helt stille",
            ),
        ),
        post(
            ASTRID,
            written(
                "as2",
                18 * MIN,
                "Hvem vil med på loppemarked på lørdag?",
                0xFF3E5C4A,
                Font::Plain,
            ),
        ),
        post(
            MADS,
            written(
                "ma1",
                2 * HOUR,
                "12 km rundt om søerne. Benene kan mærke det",
                0xFF8C5A3C,
                Font::Bold,
            ),
        ),
        post(SOREN, video),
        post(
            FREJA,
            written(
                "fr1",
                5 * HOUR,
                "Første frost i haven",
                0xFF4A5560,
                Font::Plain,
            ),
        ),
        post(
            MOR,
            written(
                "mo1",
                9 * HOUR,
                "Husk at ringe til farmor på søndag",
                0xFF5B5148,
                Font::Script,
            ),
        ),
        Update::Story(Change::Seen {
            ids: vec!["as0".into(), "fr1".into(), "mo1".into()],
        }),
    ]);
    s
}

/// This account's own updates: a text from the morning and a photo a little while ago, seen by
/// a few, and what posting needs: the status privacy (My contacts) and every saved contact.
pub fn with_my_status(mut s: State) -> State {
    use crate::status::{Change, Privacy, Story};
    let viewers = |who: &[&str]| who.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let written = Story {
        id: "me1".into(),
        ts: NOW - 2 * HOUR,
        kind: Kind::Text,
        text: "God søndag fra Amager".into(),
        background: Some(0xFF1E6E4F),
        ink: Some(0xFFFFFFFF),
        viewers: viewers(&[ASTRID, MADS, MOR]),
        ..Story::default()
    };
    let photo = Story {
        id: "me2".into(),
        ts: NOW - 18 * MIN,
        kind: Kind::Photo,
        text: "Første kaffe udenfor i år".into(),
        media: Some(Media {
            w: 1280,
            h: 960,
            mime: "image/jpeg".into(),
            thumb: Some(to_base64(&field())),
            ..Media::default()
        }),
        viewers: viewers(&[ASTRID, SOREN, FREJA, MADS]),
        ..Story::default()
    };
    let mut updates: Vec<Update> = [written, photo]
        .into_iter()
        .map(|story| {
            Update::Story(Change::Posted {
                who: ME.into(),
                story,
            })
        })
        .collect();
    updates.extend(
        [ASTRID, MADS, MOR, SOREN, FREJA, JORGEN, BJORK, LONG].map(|id| {
            Update::Story(Change::Contact {
                id: id.into(),
                saved: true,
            })
        }),
    );
    updates.push(Update::Story(Change::Contacts { complete: true }));
    s.apply_all(updates);
    s.set_privacy(Some(Privacy::Contacts));
    s
}

/// A harbour at dawn: one sailboat on still water, for a status photo.
fn harbour() -> Vec<u8> {
    jpeg(720, 1280, |x, y| {
        let horizon = 760.0;
        let sun = (x - 470.0).hypot(y - 610.0) < 70.0;
        let hull = y > 700.0
            && y < 742.0
            && x > 230.0 + (y - 700.0) * 0.5
            && x < 470.0 - (y - 700.0) * 0.5;
        let mast = (x - 340.0).abs() < 3.0 && y > 380.0 && y < 700.0;
        let sail = y > 400.0 && y < 690.0 && x > 346.0 && x < 346.0 + (y - 400.0) * 0.42;
        let jib = y > 440.0 && y < 690.0 && x < 334.0 && x > 334.0 - (y - 440.0) * 0.3;
        let ripple = y > horizon
            && ((y - horizon) / 9.0).sin().abs() < 0.12
            && ((x / 40.0) + y / 23.0).sin() > 0.6;
        let t = y / horizon;
        if mast || hull {
            [40, 44, 50]
        } else if sail || jib {
            [244, 240, 232]
        } else if sun {
            [250, 228, 190]
        } else if y < horizon {
            let lerp = |a: f32, b: f32| (a + (b - a) * t) as u8;
            [lerp(176.0, 238.0), lerp(196.0, 206.0), lerp(214.0, 186.0)]
        } else if ripple {
            [196, 186, 172]
        } else {
            let d = ((y - horizon) / (1280.0 - horizon)).min(1.0);
            let lerp = |a: f32, b: f32| (a + (b - a) * d) as u8;
            [lerp(150.0, 52.0), lerp(160.0, 84.0), lerp(170.0, 104.0)]
        }
    })
}

/// A field with one tree, for a status photo.
fn field() -> Vec<u8> {
    jpeg(1280, 960, |x, y| {
        let crown = (x - 820.0).hypot((y - 430.0) * 1.2) < 150.0;
        let trunk = (x - 820.0).abs() < 14.0 && y > 500.0 && y < 640.0;
        let hill = 600.0 + 40.0 * (x / 300.0).sin();
        if crown {
            [62, 96, 66]
        } else if trunk {
            [74, 60, 48]
        } else if y > hill {
            let row = ((y - hill) / 18.0) as i32 % 2 == 0;
            if row { [158, 170, 92] } else { [146, 160, 84] }
        } else {
            [214, 226, 232]
        }
    })
}

/// A few stickers and GIFs from a week ago, in the group and with Astrid: what the picker
/// offers. They sit below everything else in their chats, so the chats read as before.
pub fn with_stickers(mut s: State) -> State {
    let keyed = |n: usize, mime: &str, size: u64| Media {
        path: format!("/v/t62.15575-24/sample-{n}.enc"),
        key: to_base64(&[n as u8; 32]),
        sha: to_base64(&[n as u8 + 100; 32]),
        enc: to_base64(&[n as u8 + 200; 32]),
        ..stored(mime, size)
    };
    let sticker = |n: usize, shape: Shape| Media {
        w: 512,
        h: 512,
        thumb: Some(to_base64(&sticker_png(shape))),
        ..keyed(n, "image/webp", 21_000)
    };
    let gif = |n: usize, paint: fn(f32, f32) -> [u8; 3]| Media {
        w: 320,
        h: 240,
        secs: 3,
        gif: true,
        thumb: Some(to_base64(&jpeg(160, 120, paint))),
        ..keyed(n, "video/mp4", 182_000)
    };
    let week = NOW - 7 * DAY;
    let m = |chat: &str, message: Message| Update::History {
        chat: chat.into(),
        messages: vec![message],
        earlier: false,
    };
    s.apply_all([
        m(
            GROUP,
            from(
                MADS,
                media(
                    sticker(1, Shape::Sun),
                    kind(Kind::Sticker, msg("st1", false, "", week)),
                ),
            ),
        ),
        m(
            GROUP,
            from(
                FREJA,
                media(
                    sticker(2, Shape::Heart),
                    kind(Kind::Sticker, msg("st2", false, "", week + 60)),
                ),
            ),
        ),
        m(
            GROUP,
            media(
                gif(3, waves),
                kind(Kind::Video, msg("gf1", true, "", week + 120)),
            ),
        ),
        m(
            ASTRID,
            media(
                sticker(4, Shape::Star),
                kind(Kind::Sticker, msg("st3", true, "", week + 180)),
            ),
        ),
        m(
            ASTRID,
            media(
                gif(5, confetti),
                kind(Kind::Video, msg("gf2", false, "", week + 240)),
            ),
        ),
        // The same sun again: the picker shows it once.
        m(
            ASTRID,
            media(
                sticker(1, Shape::Sun),
                kind(Kind::Sticker, msg("st4", false, "", week + 300)),
            ),
        ),
    ]);
    s
}

/// Mentions in the running group, of this account and of others, and a muted group whose
/// unread message mentions this account.
fn with_mentions(s: &mut State) {
    const MINE: &str = "4529384756@s.whatsapp.net";
    const STAIRS: &str = "120363055512340000@g.us";
    let mentioning = |ids: &[&str], mut m: Message| {
        m.mentions = ids.iter().map(|id| (*id).to_owned()).collect();
        m
    };
    let m = |chat: &str, message: Message| Update::History {
        chat: chat.into(),
        messages: vec![message],
        earlier: false,
    };
    s.apply_all([
        m(
            GROUP,
            mentioning(
                &[MINE],
                from(
                    MADS,
                    msg(
                        "gm1",
                        false,
                        "@4529384756 tager du kaffen med på søndag?",
                        NOW - 9 * MIN,
                    ),
                ),
            ),
        ),
        m(
            GROUP,
            mentioning(
                &[SOREN],
                from(
                    FREJA,
                    msg(
                        "gm2",
                        false,
                        "Og @4531445566, kom forbi caféen bagefter. Vi sidder ved vinduet",
                        NOW - 6 * MIN,
                    ),
                ),
            ),
        ),
        m(
            GROUP,
            mentioning(
                &[MADS, FREJA],
                msg(
                    "gm3",
                    true,
                    "Klart. @4526778899 @4528901234 skal I have noget med?",
                    NOW - 4 * MIN,
                ),
            ),
        ),
        Update::Chat {
            id: STAIRS.into(),
            name: Some("Opgang 48".into()),
            unread: None,
        },
        Update::Mute {
            id: STAIRS.into(),
            until: i64::MAX,
        },
        Update::Message {
            chat: STAIRS.into(),
            message: mentioning(
                &[MINE],
                from(
                    BJORK,
                    msg(
                        "o1",
                        false,
                        "@4529384756 din pakke står hos mig på 2. sal",
                        NOW - 20 * MIN,
                    ),
                ),
            ),
        },
    ]);
}

#[derive(Clone, Copy)]
enum Shape {
    Sun,
    Heart,
    Star,
}

/// A sample sticker: a bold shape with a white edge on a clear ground, 256 px.
fn sticker_png(shape: Shape) -> Vec<u8> {
    const SIZE: u32 = 256;
    let fill: [u8; 3] = match shape {
        Shape::Sun => [247, 190, 58],
        Shape::Heart => [232, 76, 88],
        Shape::Star => [120, 170, 240],
    };
    // Signed distance-ish: negative inside the shape, in units of the half size.
    let inside = move |x: f32, y: f32| -> f32 {
        let (r, a) = ((x * x + y * y).sqrt(), y.atan2(x));
        match shape {
            Shape::Sun => {
                let disc = r - 0.42;
                let rays = if (a * 12.0).cos() > 0.55 {
                    r - 0.72
                } else {
                    1.0
                };
                disc.min(rays)
            }
            Shape::Heart => {
                let (hx, hy) = (x * 1.25, -y * 1.25 + 0.25);
                let f = (hx * hx + hy * hy - 1.0).powi(3) - hx * hx * hy.powi(3);
                f.signum() * f.abs().powf(1.0 / 3.0) * 0.4
            }
            Shape::Star => r - (0.48 + 0.24 * (a * 5.0 - std::f32::consts::FRAC_PI_2).cos()),
        }
    };
    let picture = image::RgbaImage::from_fn(SIZE, SIZE, |px, py| {
        let half = SIZE as f32 / 2.0;
        let (x, y) = ((px as f32 - half) / half, (py as f32 - half) / half);
        let d = inside(x, y);
        let edge = 0.07;
        let soft = |v: f32| (0.5 - v * 60.0).clamp(0.0, 1.0);
        let body = soft(d);
        let outline = soft(d - edge);
        let [r, g, b] = fill;
        let mix = |c: u8| (c as f32 * body + 255.0 * (1.0 - body)) as u8;
        image::Rgba([mix(r), mix(g), mix(b), (outline * 255.0) as u8])
    });
    let mut out = Vec::new();
    picture
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("a sample sticker encodes");
    out
}

/// A sample GIF's first frame: sea and sky.
fn waves(x: f32, y: f32) -> [u8; 3] {
    let sea = y > 70.0 + (x / 12.0).sin() * 6.0;
    if sea { [38, 92, 128] } else { [196, 222, 236] }
}

/// A sample GIF's first frame: confetti on a warm ground.
fn confetti(x: f32, y: f32) -> [u8; 3] {
    let cell = ((x / 14.0) as i32 * 7 + (y / 14.0) as i32 * 13).rem_euclid(9);
    match cell {
        0 => [232, 76, 88],
        3 => [247, 190, 58],
        6 => [80, 160, 120],
        _ => [242, 232, 218],
    }
}

/// The microphones and speakers of a laptop with a headset plugged in, the headset chosen.
pub fn sample_devices(s: &mut State) {
    use crate::settings::AudioDevice;
    let device = |id: &str, name: &str| AudioDevice {
        id: id.into(),
        name: name.into(),
    };
    let headset = device("coreaudio:headset-in", "Jabra Evolve2 65");
    s.devices = Some(crate::settings::Devices {
        microphones: vec![
            device("coreaudio:built-in-mic", "MacBook Pro Microphone"),
            headset.clone(),
        ],
        speakers: vec![
            device("coreaudio:built-in-out", "MacBook Pro Speakers"),
            device("coreaudio:headset-out", "Jabra Evolve2 65"),
        ],
        cameras: vec!["FaceTime HD Camera".into(), "Studio Display Camera".into()],
    });
    s.settings.microphone = Some(headset);
}

/// A stand-in for someone's camera: a soft wall in `hue` and a head and shoulders in front of
/// it. Drawn, so scenes need no camera.
/// A stand-in shared screen: a desktop with one window of text on it.
fn desktop(w: u32, h: u32) -> rune::Pixels {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let window = (0.12..0.88).contains(&fx) && (0.1..0.9).contains(&fy);
            let bar = window && fy < 0.17;
            // Lines of text: every other band of the window, ragged on the right.
            let band = ((fy - 0.22) * 28.0) as i32;
            let length = 0.5 + 0.3 * ((band * 37 % 11) as f32 / 11.0);
            let line =
                window && fy > 0.22 && band % 2 == 0 && (0.17..0.17 + length * 0.66).contains(&fx);
            let c: [u8; 3] = if line {
                [70, 72, 78]
            } else if bar {
                [226, 226, 230]
            } else if window {
                [248, 248, 250]
            } else {
                [
                    (60.0 + fy * 40.0) as u8,
                    (80.0 + fy * 40.0) as u8,
                    (110.0 + fy * 30.0) as u8,
                ]
            };
            rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
    rune::Pixels::from_rgba(w, h, rgba)
}

fn picture(w: u32, h: u32, hue: f32) -> rune::Pixels {
    let wall = rune::oklch(0.72, 0.05, hue);
    let person = rune::oklch(0.32, 0.03, hue + 180.0);
    let bytes = |c: rune::Color| {
        let e = |v: f32| (rune::color::srgb_encode(v.clamp(0.0, 1.0)) * 255.0) as u8;
        [e(c.r), e(c.g), e(c.b), 255]
    };
    let (wall, person) = (bytes(wall), bytes(person));
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32 - 0.5, y as f32 / h as f32);
            let head = (fx * 1.6).powi(2) + ((fy - 0.42) * 2.0).powi(2) < 0.05;
            let shoulders = fy > 0.72 && (fx * 2.2).powi(2) + ((fy - 1.05) * 1.6).powi(2) < 0.3;
            let shade = 1.0 - fy * 0.25;
            let [r, g, b, _] = if head || shoulders { person } else { wall };
            let lit = |c: u8| (c as f32 * if head || shoulders { 1.0 } else { shade }) as u8;
            rgba.extend_from_slice(&[lit(r), lit(g), lit(b), 255]);
        }
    }
    rune::Pixels::from_rgba(w, h, rgba)
}
