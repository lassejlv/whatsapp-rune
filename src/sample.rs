//! Sample conversations for headless scenes and tests. The running app never loads them.

use crate::model::{
    Finding, Kind, Link, ME, Media, Menu, Message, Quote, Staged, State, Status, Update,
};
use crate::pictures::to_base64;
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
];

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
