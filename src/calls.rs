//! A call as the window shows it: ringing, calling, connecting, talking, and how it ended; with
//! one person or a group, by voice or with video. The connection carries it out (see
//! `backend::calls`); this keeps what the call bar and its pictures draw, rings while it rings,
//! and writes a line in the chat once it is over.

use std::time::Duration;

use crate::backend::Command;
use crate::backend::audio::Choice;
use crate::model::{self, ChatId, Kind, Message, State, Status, Update};

/// How long the call bar says how a call ended before it goes.
const ENDED_FOR: f64 = 3.0;

/// How a call ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Ended {
    /// It was answered, and one side hung up.
    Done,
    /// This side declined it, or (outgoing) the other side did.
    Declined,
    /// Another of this account's devices declined it.
    DeclinedElsewhere,
    /// Another of this account's devices answered it.
    AnsweredElsewhere,
    /// It stopped ringing before anyone answered.
    Missed,
    /// An outgoing call nobody answered.
    NoAnswer,
    /// The connection to WhatsApp ended with it.
    Lost,
    Failed(String),
}

/// What this side's video sends, as the window asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feed {
    Off,
    Camera,
    /// A screen, by its id; `None` for the main one.
    Screen(Option<u32>),
}

/// What this side's video sends, as the connection reports it, with what it shows of it.
pub enum Sending {
    Nothing,
    Camera(rune::Pixels),
    Screen(rune::Pixels),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    /// An offer ringing here, waiting to be answered.
    Ringing,
    /// An outgoing call ringing there.
    Calling,
    /// Answered; the sound is being set up.
    Connecting,
    Connected,
    /// Over, and how: shown a moment, then the bar goes.
    Ended(String),
}

pub struct Call {
    /// WhatsApp's id for the call; empty while an outgoing one is being placed.
    pub id: String,
    /// The chat the call belongs to: the person's, or the group's.
    pub chat: ChatId,
    /// Who rang, for an incoming call: in a group, one of its people.
    pub from: ChatId,
    pub outgoing: bool,
    /// It was offered, or placed, as a video call.
    pub video: bool,
    pub phase: Phase,
    pub muted: bool,
    /// This side's camera is on.
    pub camera: bool,
    /// This side shares its screen.
    pub sharing: bool,
    /// The camera was on when sharing began: it comes back when sharing ends.
    resume_camera: bool,
    /// What this side sends: its camera, as a mirror shows it, or its screen.
    pub preview: Option<rune::Pixels>,
    /// The other side's pictures: by who sends each in a group, `None` with one person.
    pub pictures: Vec<(Option<String>, rune::Pixels)>,
    /// Who is in a group call, and where each stands ("connected", "ringing", …).
    pub people: Vec<(String, String)>,
    /// Who shares their screen in a group call: their address, without its device.
    pub shared_by: Option<String>,
    /// The other side asks to turn video on.
    pub video_asked: bool,
    /// Why the camera didn't turn on, said in the bar until something else happens.
    pub notice: Option<String>,
    /// Seconds connected, as the bar counts them.
    pub secs: u64,
    /// When the call connected, or ended, on the window's clock (`poll`'s `now`).
    since: Option<f64>,
    /// The other side declined an outgoing call.
    declined: bool,
    /// The ringtone, or the tone that says it rings there.
    tone: Option<rune::Player>,
}

impl Call {
    fn new(id: &str, chat: &str, outgoing: bool, video: bool, phase: Phase) -> Call {
        Call {
            id: id.to_owned(),
            chat: chat.to_owned(),
            from: chat.to_owned(),
            outgoing,
            video,
            phase,
            muted: false,
            camera: false,
            sharing: false,
            resume_camera: false,
            preview: None,
            pictures: Vec::new(),
            people: Vec::new(),
            shared_by: None,
            video_asked: false,
            notice: None,
            secs: 0,
            since: None,
            declined: false,
            tone: None,
        }
    }

    pub fn ringing(&self) -> bool {
        self.phase == Phase::Ringing
    }

    pub fn ended(&self) -> bool {
        matches!(self.phase, Phase::Ended(_))
    }

    pub fn group(&self) -> bool {
        model::is_group(&self.chat)
    }

    /// There are pictures to show: this side's camera, or someone else's.
    pub fn has_pictures(&self) -> bool {
        !self.ended() && (self.preview.is_some() || !self.pictures.is_empty())
    }

    /// Whether `who`, as a picture names its sender, is the one sharing their screen.
    pub fn shares_screen(&self, who: Option<&str>) -> bool {
        who.is_some_and(|who| self.shared_by.as_deref() == Some(bare(who).as_str()))
    }

    /// How many people are connected in a group call, this side included.
    pub fn connected(&self) -> usize {
        1 + self
            .people
            .iter()
            .filter(|(_, state)| state == "connected")
            .count()
    }

    fn quiet(&mut self) {
        if let Some(tone) = self.tone.take() {
            tone.pause();
        }
    }
}

impl State {
    /// Whether a chat can be called from here: a person or a group, not this account, and no
    /// call going already.
    pub fn can_call(&self, chat: &str) -> bool {
        self.me.as_ref().is_none_or(|(me, _)| me != chat)
            && !model::is_hidden(chat)
            && self.call.as_ref().is_none_or(Call::ended)
            && self.online
    }

    /// Calls a person, or everyone in a group; with the camera on for a video call.
    pub fn start_call(&mut self, chat: &str, video: bool) {
        if !self.can_call(chat) {
            return;
        }
        let mut call = Call::new("", chat, true, video, Phase::Calling);
        call.camera = video;
        call.tone = self.tone(Tone::Ringback);
        self.call = Some(call);
        self.send(Command::Call {
            chat: chat.to_owned(),
            audio: self.audio_choice(),
            video,
        });
    }

    /// The outgoing call went out and has its id.
    pub fn call_placed(&mut self, id: &str) {
        if let Some(call) = self.call.as_mut().filter(|c| c.outgoing && c.id.is_empty()) {
            call.id = id.to_owned();
        }
    }

    /// An offer rings here: the bar asks, the ringtone plays, and a window in the background
    /// shows a notification.
    /// An offer rings here, from `from`, in `group` for a group call: the bar asks, the
    /// ringtone plays, and a window in the background shows a notification.
    pub fn call_ringing(&mut self, id: &str, from: &str, group: Option<&str>, video: bool) {
        if self.call.as_ref().is_some_and(|c| !c.ended()) {
            return;
        }
        let chat = group.unwrap_or(from);
        let mut call = Call::new(id, chat, false, video, Phase::Ringing);
        call.from = from.to_owned();
        call.tone = self.tone(Tone::Ring);
        self.call = Some(call);
        if !self.focused && self.settings.notifications && !self.is_testing() {
            let name = self
                .chats
                .get(chat)
                .map_or_else(|| self.person(chat), |c| self.chat_name(c));
            let body = match (group.is_some(), video) {
                (true, true) => format!("{} is calling, group video call", self.person(from)),
                (true, false) => format!("{} is calling, group voice call", self.person(from)),
                (false, true) => "Incoming video call".to_owned(),
                (false, false) => "Incoming voice call".to_owned(),
            };
            rune_notify::post(
                &rune_notify::Notification::new(notice(id), &name)
                    .body(&body)
                    .info("chat", chat)
                    .sound(false),
            );
        }
    }

    /// Answers the offer ringing here: with the camera on when `video` and it is a video call.
    pub fn answer_call(&mut self, video: bool) {
        let Some(call) = self.call.as_mut().filter(|c| c.ringing()) else {
            return;
        };
        call.quiet();
        call.phase = Phase::Connecting;
        let video = video && call.video;
        call.camera = video;
        let id = call.id.clone();
        self.forget_notice(&id);
        let audio = self.audio_choice();
        self.send(Command::AnswerCall { id, audio, video });
    }

    /// Turns this side's camera on, or off. On also says yes when the other side asked for
    /// video, turns a voice call into a video call, and stops sharing the screen.
    pub fn toggle_camera(&mut self) {
        let Some(call) = self.call.as_mut().filter(|c| !c.ended() && !c.ringing()) else {
            return;
        };
        call.video_asked = false;
        call.notice = None;
        let feed = if call.camera {
            call.camera = false;
            call.preview = None;
            Feed::Off
        } else {
            call.camera = true;
            call.sharing = false;
            Feed::Camera
        };
        self.send(Command::Video { feed });
    }

    /// Whether this side can share its screen now: in a call that is going, on a computer whose
    /// screen this app can read.
    pub fn can_share_screen(&self) -> bool {
        cfg!(any(target_os = "macos", target_os = "windows"))
            && self
                .call
                .as_ref()
                .is_some_and(|c| !c.ended() && !c.ringing())
    }

    /// The screens there are to share, the main one first. None in tests and rendered scenes.
    pub fn screens_to_share(&self) -> Vec<(u32, String)> {
        if self.is_testing() {
            return Vec::new();
        }
        crate::backend::video::screens()
    }

    /// Shares a screen (`None`: the main one) in place of the camera, which comes back after.
    pub fn share_screen(&mut self, screen: Option<u32>) {
        if !self.can_share_screen() {
            return;
        }
        let Some(call) = self.call.as_mut() else {
            return;
        };
        if !call.sharing {
            call.resume_camera = call.camera;
        }
        call.camera = false;
        call.sharing = true;
        call.video_asked = false;
        call.notice = None;
        self.send(Command::Video {
            feed: Feed::Screen(screen),
        });
    }

    /// Stops sharing the screen: the camera comes back if it was on before.
    pub fn stop_sharing(&mut self) {
        let Some(call) = self.call.as_mut().filter(|c| c.sharing && !c.ended()) else {
            return;
        };
        call.sharing = false;
        call.notice = None;
        call.camera = call.resume_camera;
        let feed = if call.camera {
            Feed::Camera
        } else {
            call.preview = None;
            Feed::Off
        };
        self.send(Command::Video { feed });
    }

    /// What this side's video sends now, as the connection says.
    pub fn call_sending(&mut self, sending: Sending) {
        let Some(call) = self.call.as_mut().filter(|c| !c.ended()) else {
            return;
        };
        let (camera, sharing, preview) = match sending {
            Sending::Nothing => (false, false, None),
            Sending::Camera(preview) => (true, false, Some(preview)),
            Sending::Screen(preview) => (false, true, Some(preview)),
        };
        if camera || sharing {
            call.video_asked = false;
        }
        (call.camera, call.sharing, call.preview) = (camera, sharing, preview);
    }

    /// The camera, or the screen, didn't turn on, and why: said in the bar until something
    /// else happens.
    pub fn call_video_failed(&mut self, screen: bool, why: &str) {
        if let Some(call) = self.call.as_mut().filter(|c| !c.ended()) {
            let what = if screen { "Screen" } else { "Camera" };
            call.notice = Some(format!("{what}: {why}"));
        }
    }

    /// Someone in a group call started sharing their screen, or stopped.
    pub fn call_screen_shared(&mut self, who: &str, on: bool) {
        let Some(call) = self.call.as_mut().filter(|c| !c.ended()) else {
            return;
        };
        let who = bare(who);
        if on {
            call.shared_by = Some(who);
        } else if call.shared_by.as_deref() == Some(who.as_str()) {
            call.shared_by = None;
        }
    }

    /// Someone's pictures started arriving: `who` sends them in a group, `None` with one person.
    pub fn call_picture(&mut self, who: Option<String>, pixels: rune::Pixels) {
        if let Some(call) = self.call.as_mut().filter(|c| !c.ended()) {
            call.pictures.retain(|(sender, _)| *sender != who);
            call.pictures.push((who, pixels));
        }
    }

    /// Someone turned their camera off.
    pub fn call_picture_gone(&mut self, who: &str) {
        if let Some(call) = self.call.as_mut() {
            let group = call.group();
            call.pictures
                .retain(|(sender, _)| group && sender.as_deref() != Some(who));
        }
    }

    /// Who is in a group call now.
    pub fn call_people(&mut self, people: Vec<(String, String)>) {
        if let Some(call) = self.call.as_mut().filter(|c| !c.ended()) {
            call.people = people;
        }
    }

    /// The other side asks to turn video on, or no longer does.
    pub fn call_video_asked(&mut self, asked: bool) {
        if let Some(call) = self.call.as_mut().filter(|c| !c.ended()) {
            call.video_asked = asked && !call.camera;
        }
    }

    /// The answer went out; the sound is being set up.
    pub fn call_answered(&mut self, id: &str) {
        if let Some(call) = self.call_with(id) {
            call.phase = Phase::Connecting;
        }
    }

    /// The call's sound is connected: the timer starts.
    pub fn call_connected(&mut self, id: &str) {
        if let Some(call) = self.call_with(id) {
            call.quiet();
            call.phase = Phase::Connected;
            call.since = None;
        }
    }

    /// Declines the offer ringing here, or ends the call going.
    pub fn hang_up(&mut self) {
        let Some(call) = self.call.as_ref().filter(|c| !c.ended()) else {
            return;
        };
        if call.ringing() {
            let id = call.id.clone();
            self.send(Command::DeclineCall { id: id.clone() });
            self.call_over(&id, Ended::Declined);
        } else {
            self.send(Command::HangUp);
            if let Some(call) = self.call.as_mut() {
                call.quiet();
            }
        }
    }

    pub fn toggle_mute(&mut self) {
        let Some(call) = self.call.as_mut().filter(|c| !c.ended() && !c.ringing()) else {
            return;
        };
        call.muted = !call.muted;
        let muted = call.muted;
        self.send(Command::MuteCall { muted });
    }

    /// The other side declined an outgoing call.
    pub fn call_declined(&mut self, id: &str) {
        if let Some(call) = self.call_with(id) {
            call.declined = true;
        }
    }

    /// A call is over. The bar says how a moment longer, and the chat keeps a line about it.
    /// `id` is empty for an outgoing call that failed before it had one.
    pub fn call_over(&mut self, id: &str, ended: Ended) {
        let Some(call) = self.call.as_mut().filter(|c| {
            !c.ended() && (c.id == id || (id.is_empty() && c.outgoing && c.id.is_empty()))
        }) else {
            return;
        };
        call.quiet();
        let ended = match ended {
            Ended::NoAnswer | Ended::Done if call.declined => Ended::Declined,
            other => other,
        };
        let (secs, outgoing, chat, video) =
            (call.secs, call.outgoing, call.chat.clone(), call.video);
        let connected = call.phase == Phase::Connected;
        let words = match &ended {
            Ended::Failed(why) => format!("Call failed: {why}"),
            Ended::Lost => "Connection lost".to_owned(),
            Ended::AnsweredElsewhere => "Answered on another device".to_owned(),
            Ended::DeclinedElsewhere | Ended::Declined => "Declined".to_owned(),
            Ended::Missed => "Missed".to_owned(),
            Ended::NoAnswer => "No answer".to_owned(),
            Ended::Done if connected => format!("Call ended, {}", model::length_words(secs as f64)),
            Ended::Done => "Call ended".to_owned(),
        };
        call.phase = Phase::Ended(words);
        call.since = None;
        let call_id = call.id.clone();
        self.forget_notice(&call_id);
        let group = model::is_group(&chat);
        let what = match (group, video) {
            (true, true) => "group video call",
            (true, false) => "group voice call",
            (false, true) => "video call",
            (false, false) => "voice call",
        };
        let title = capital(what);
        let line = match (&ended, outgoing) {
            (_, _) if connected => Some(format!("{title}, {}", model::length_words(secs as f64))),
            (Ended::Missed, false) => Some(format!("Missed {what}")),
            (Ended::Declined, false) => Some(format!("Declined {what}")),
            (Ended::Declined, true) => Some(format!("{title}, declined")),
            (Ended::NoAnswer, true) => Some(format!("{title}, no answer")),
            (Ended::Failed(_) | Ended::Lost, _) => Some(format!("{title} failed")),
            _ => None,
        };
        if let Some(call) = self.call.as_mut() {
            call.preview = None;
            call.pictures.clear();
            call.camera = false;
            call.sharing = false;
            call.shared_by = None;
        }
        if let Some(line) = line {
            let missed = matches!(ended, Ended::Missed) && !outgoing;
            self.log_call(&chat, &call_id, outgoing, line, missed);
        }
    }

    /// A call that rang while this account was busy, or while this computer was offline: the
    /// chat keeps a line, and a window in the background tells.
    pub fn call_missed(&mut self, chat: &str, id: &str, video: bool) {
        let what = if video { "video call" } else { "voice call" };
        self.log_call(chat, id, false, format!("Missed {what}"), true);
    }

    /// Keeps the bar's timer moving, and takes the bar away a moment after the call ended.
    /// True when something on screen changed.
    pub fn tick_call(&mut self, now: f64, tx: &mut rune::Tx) -> bool {
        let Some(call) = self.call.as_mut() else {
            return false;
        };
        match &call.phase {
            Phase::Connected => {
                let since = *call.since.get_or_insert(now);
                let secs = (now - since).max(0.0) as u64;
                tx.wake_after(Duration::from_millis(250));
                let changed = secs != call.secs;
                call.secs = secs;
                changed
            }
            Phase::Ended(_) => {
                let since = *call.since.get_or_insert(now);
                if now - since >= ENDED_FOR {
                    self.call = None;
                    true
                } else {
                    tx.wake_after(Duration::from_secs_f64(ENDED_FOR - (now - since)));
                    false
                }
            }
            _ => false,
        }
    }

    /// The devices calls use, as Settings chose them.
    fn audio_choice(&self) -> Choice {
        Choice {
            microphone: self.settings.microphone.as_ref().map(|d| d.id.clone()),
            speaker: self.settings.speaker.as_ref().map(|d| d.id.clone()),
            reduce_echo: self.settings.reduce_echo,
            camera: self.settings.camera.clone(),
        }
    }

    /// Lists the microphones and speakers there are, off the window's thread: asking the system
    /// can take a moment. Settings shows them once they are here.
    pub fn list_audio_devices(&mut self) {
        if self.is_testing() {
            return;
        }
        let (slot, wake) = (self.audio_listed.clone(), self.waker());
        std::thread::spawn(move || {
            let (microphones, speakers) = crate::backend::audio::devices();
            let devices = crate::settings::Devices {
                microphones,
                speakers,
                cameras: crate::backend::video::cameras(),
            };
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(devices);
            }
            if let Some(wake) = wake {
                wake();
            }
        });
    }

    /// Takes the devices a listing found, once it is done. True when there were new ones.
    pub fn take_audio_devices(&mut self) -> bool {
        let listed = self
            .audio_listed
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        match listed {
            Some(devices) => {
                self.devices = Some(devices);
                true
            }
            None => false,
        }
    }

    fn call_with(&mut self, id: &str) -> Option<&mut Call> {
        self.call.as_mut().filter(|c| c.id == id && !c.ended())
    }

    /// Writes a line about a call in its chat, and keeps it. A missed call counts as unread
    /// and is announced like a message; the others are just there.
    fn log_call(&mut self, chat: &str, id: &str, outgoing: bool, text: String, missed: bool) {
        let message = Message {
            id: format!("call-{id}"),
            from_me: outgoing,
            kind: Kind::Call,
            text,
            ts: self
                .clock
                .now
                .max(self.chats.get(chat).map_or(0, |c| c.last_ts())),
            status: Status::Read,
            ..Message::default()
        };
        let update = if missed {
            Update::Message {
                chat: chat.to_owned(),
                message,
            }
        } else {
            Update::History {
                chat: chat.to_owned(),
                messages: vec![message],
                earlier: false,
            }
        };
        if let Some(store) = &self.store {
            store.append(vec![update.clone()]);
        }
        self.apply(update);
    }

    fn forget_notice(&self, id: &str) {
        if !id.is_empty() && !self.is_testing() {
            rune_notify::remove(&[notice(id).as_str()]);
        }
    }

    /// No sound and no notifications without a connection: in tests and rendered scenes.
    fn is_testing(&self) -> bool {
        self.backend.is_none()
    }

    fn tone(&self, tone: Tone) -> Option<rune::Player> {
        if self.is_testing() {
            return None;
        }
        let path = tone.file()?;
        let player = rune::Player::audio(path);
        player.set_looping(true);
        player.play();
        Some(player)
    }
}

/// An address without its device: `4512345678:3@s.whatsapp.net` → `4512345678@s.whatsapp.net`.
pub fn bare(who: &str) -> String {
    let (user, server) = who.split_once('@').unwrap_or((who, ""));
    let user = user.split(':').next().unwrap_or(user);
    if server.is_empty() {
        user.to_owned()
    } else {
        format!("{user}@{server}")
    }
}

/// "voice call" → "Voice call".
fn capital(words: &str) -> String {
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn notice(id: &str) -> String {
    format!("call-{id}")
}

/// The sounds a call makes before it is answered.
#[derive(Clone, Copy)]
enum Tone {
    /// A call ringing here: two soft notes, then a pause.
    Ring,
    /// A call ringing there: a low tone a second long, then three quiet.
    Ringback,
}

impl Tone {
    /// The tone as a WAV file, written once in the temporary folder.
    fn file(self) -> Option<std::path::PathBuf> {
        let (name, notes): (&str, &[(f32, f32, f32)]) = match self {
            // (frequency, seconds, loudness); a frequency of 0 is silence.
            Tone::Ring => (
                "whatsapp-rune-ring.wav",
                &[
                    (880.0, 0.18, 0.22),
                    (0.0, 0.06, 0.0),
                    (660.0, 0.30, 0.22),
                    (0.0, 1.8, 0.0),
                ],
            ),
            Tone::Ringback => (
                "whatsapp-rune-ringback.wav",
                &[(425.0, 1.0, 0.12), (0.0, 3.0, 0.0)],
            ),
        };
        let path = std::env::temp_dir().join(name);
        if !path.exists() {
            std::fs::write(&path, wav(notes)).ok()?;
        }
        Some(path)
    }
}

/// 16-bit mono WAV at 16 kHz of `notes`, each faded in and out so it doesn't click.
fn wav(notes: &[(f32, f32, f32)]) -> Vec<u8> {
    const RATE: u32 = 16_000;
    let mut samples: Vec<i16> = Vec::new();
    for &(hz, secs, loud) in notes {
        let n = (secs * RATE as f32) as usize;
        let fade = (RATE as usize / 100).min(n / 2).max(1);
        for i in 0..n {
            let edge = (i.min(n - 1 - i) as f32 / fade as f32).min(1.0);
            let v = (2.0 * std::f32::consts::PI * hz * i as f32 / RATE as f32).sin() * loud * edge;
            samples.push((v * i16::MAX as f32) as i16);
        }
    }
    let data = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::{ASTRID, GROUP, linked};

    fn tx_frame(state: &mut State, now: f64) -> bool {
        let mut rt = rune::Runtime::new(
            std::mem::replace(state, State::new()),
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        let mut changed = false;
        rt.update(|s, tx| changed = s.tick_call(now, tx));
        *state = std::mem::replace(&mut rt.state, State::new());
        changed
    }

    #[test]
    fn an_answered_call_counts_its_time_and_leaves_a_line() {
        let mut state = linked();
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        rt.update(|s, _| s.call_ringing("c1", ASTRID, None, false));
        assert!(rt.state.call.as_ref().is_some_and(Call::ringing));
        rt.update(|s, _| s.answer_call(false));
        assert_eq!(
            rt.state.call.as_ref().map(|c| c.phase.clone()),
            Some(Phase::Connecting)
        );
        rt.update(|s, _| s.call_connected("c1"));
        rt.update(|s, tx| {
            s.tick_call(10.0, tx);
        });
        rt.update(|s, tx| {
            s.tick_call(161.4, tx);
        });
        assert_eq!(rt.state.call.as_ref().map(|c| c.secs), Some(151));
        let unread = rt.state.chats[ASTRID].unread;
        rt.update(|s, _| s.call_over("c1", Ended::Done));
        state = std::mem::replace(&mut rt.state, State::new());
        let last = state.chats[ASTRID].last().expect("the line");
        assert_eq!(
            (last.kind, last.text.as_str()),
            (Kind::Call, "Voice call, 2:31")
        );
        assert_eq!(
            state.chats[ASTRID].unread, unread,
            "an answered call isn't unread"
        );
        assert_eq!(last.preview(), "Voice call, 2:31");
        assert!(
            matches!(&state.call.as_ref().unwrap().phase, Phase::Ended(words) if words == "Call ended, 2:31")
        );
        // A moment later the bar goes.
        assert!(!tx_frame(&mut state, 0.0));
        assert!(tx_frame(&mut state, 3.5));
        assert!(state.call.is_none());
    }

    #[test]
    fn a_call_that_stops_ringing_is_missed_and_unread() {
        let mut state = linked();
        let before = state.chats[GROUP].unread;
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        rt.update(|s, _| s.call_ringing("c2", ASTRID, None, true));
        rt.update(|s, _| s.call_over("c2", Ended::Missed));
        state = std::mem::replace(&mut rt.state, State::new());
        let last = state.chats[ASTRID].last().unwrap();
        assert_eq!(last.text, "Missed video call");
        assert!(!last.from_me);
        assert_eq!(state.chats[GROUP].unread, before);
        assert!(state.chats[ASTRID].unread > 0);
        // Answered on the phone instead: no line.
        let mut rt = rune::Runtime::new(
            linked(),
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        let lines = rt.state.chats[ASTRID].messages.len();
        rt.update(|s, _| s.call_ringing("c3", ASTRID, None, false));
        rt.update(|s, _| s.call_over("c3", Ended::AnsweredElsewhere));
        assert_eq!(rt.state.chats[ASTRID].messages.len(), lines);
    }

    #[test]
    fn an_outgoing_call_is_placed_declined_or_unanswered() {
        let mut state = linked();
        assert!(state.can_call(ASTRID));
        assert!(state.can_call(GROUP), "a group too");
        state.start_call(ASTRID, false);
        assert!(!state.can_call(ASTRID), "one call at a time");
        assert_eq!(
            state.call.as_ref().map(|c| c.phase.clone()),
            Some(Phase::Calling)
        );
        state.call_placed("c4");
        state.call_declined("c4");
        state.call_over("c4", Ended::NoAnswer);
        let last = state.chats[ASTRID].last().unwrap();
        assert_eq!(
            (last.text.as_str(), last.from_me),
            ("Voice call, declined", true)
        );

        let mut state = linked();
        state.start_call(ASTRID, false);
        // It failed before it had an id.
        state.call_over("", Ended::Failed("no microphone was found".into()));
        assert!(
            matches!(&state.call.as_ref().unwrap().phase, Phase::Ended(words) if words.contains("no microphone"))
        );
    }

    #[test]
    fn declining_ends_a_ringing_call_here_at_once() {
        let mut rt = rune::Runtime::new(
            linked(),
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        rt.update(|s, _| s.call_ringing("c5", ASTRID, None, false));
        rt.update(|s, _| s.hang_up());
        assert!(rt.state.call.as_ref().is_some_and(Call::ended));
        assert_eq!(
            rt.state.chats[ASTRID].last().unwrap().text,
            "Declined voice call"
        );
        // The connection's own word on it, after, changes nothing.
        let lines = rt.state.chats[ASTRID].messages.len();
        rt.update(|s, _| s.call_over("c5", Ended::Declined));
        assert_eq!(rt.state.chats[ASTRID].messages.len(), lines);
    }

    #[test]
    fn a_video_call_shows_who_sends_pictures_and_says_what_it_was() {
        use crate::sample::MADS;
        let mut rt = rune::Runtime::new(
            linked(),
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        rt.update(|s, _| s.call_ringing("v1", ASTRID, None, true));
        rt.update(|s, _| s.answer_call(true));
        assert!(rt.state.call.as_ref().is_some_and(|c| c.camera && c.video));
        rt.update(|s, _| {
            s.call_connected("v1");
            s.call_sending(Sending::Camera(rune::Pixels::new()));
            s.call_picture(None, rune::Pixels::new());
            // Pictures from the same sender replace the ones before.
            s.call_picture(None, rune::Pixels::new());
        });
        assert_eq!(rt.state.call.as_ref().unwrap().pictures.len(), 1);
        assert!(rt.state.call.as_ref().unwrap().has_pictures());
        // The other side turns their camera off.
        rt.update(|s, _| s.call_picture_gone(MADS));
        assert!(rt.state.call.as_ref().unwrap().pictures.is_empty());
        // This side's too.
        rt.update(|s, _| s.toggle_camera());
        let call = rt.state.call.as_ref().unwrap();
        assert!(!call.camera && call.preview.is_none());
        rt.update(|s, _| s.call_over("v1", Ended::Done));
        assert_eq!(
            rt.state.chats[ASTRID].last().unwrap().text,
            "Video call, 0:00"
        );
        assert!(rt.state.call.as_ref().unwrap().pictures.is_empty());
    }

    #[test]
    fn a_group_call_rings_in_its_group_and_counts_who_is_in_it() {
        use crate::sample::MADS;
        let mut rt = rune::Runtime::new(
            linked(),
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        rt.update(|s, _| s.call_ringing("g1", MADS, Some(GROUP), false));
        let call = rt.state.call.as_ref().unwrap();
        assert_eq!((call.chat.as_str(), call.from.as_str()), (GROUP, MADS));
        assert!(call.group());
        rt.update(|s, _| {
            s.answer_call(false);
            s.call_connected("g1");
            s.call_people(vec![
                (MADS.into(), "connected".into()),
                (ASTRID.into(), "ringing".into()),
            ]);
        });
        assert_eq!(rt.state.call.as_ref().unwrap().connected(), 2);
        // Someone in a group turning their camera off leaves the others' pictures.
        rt.update(|s, _| {
            s.call_picture(Some(MADS.into()), rune::Pixels::new());
            s.call_picture(Some(ASTRID.into()), rune::Pixels::new());
            s.call_picture_gone(MADS);
        });
        assert_eq!(rt.state.call.as_ref().unwrap().pictures.len(), 1);
        rt.update(|s, _| s.call_over("g1", Ended::Missed));
        assert_eq!(
            rt.state.chats[GROUP].last().unwrap().text,
            "Group voice call, 0:00"
        );
    }

    #[test]
    fn sharing_the_screen_takes_the_cameras_place_and_gives_it_back() {
        let mut rt = rune::Runtime::new(
            linked(),
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        rt.update(|s, _| {
            s.select(ASTRID);
            s.start_call(ASTRID, true);
            s.call_placed("s1");
            s.call_connected("s1");
            s.call_sending(Sending::Camera(rune::Pixels::new()));
        });
        // The share button shares the main screen: the only one there is in a test.
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            rt.try_click("call-share").expect("the share button");
        } else {
            rt.update(|s, _| s.share_screen(None));
        }
        let call = rt.state.call.as_ref().unwrap();
        assert!(
            call.sharing && !call.camera,
            "the screen replaces the camera"
        );
        rt.update(|s, _| s.call_sending(Sending::Screen(rune::Pixels::new())));
        // Stopping gives the camera back, as it was before.
        rt.update(|s, _| s.stop_sharing());
        let call = rt.state.call.as_ref().unwrap();
        assert!(!call.sharing && call.camera);
        // With the camera off before, stopping leaves nothing on.
        rt.update(|s, _| {
            s.toggle_camera();
            s.share_screen(None);
            s.stop_sharing();
        });
        let call = rt.state.call.as_ref().unwrap();
        assert!(!call.sharing && !call.camera && call.preview.is_none());
        // Turning the camera on while sharing stops sharing.
        rt.update(|s, _| {
            s.share_screen(None);
            s.toggle_camera();
        });
        let call = rt.state.call.as_ref().unwrap();
        assert!(!call.sharing && call.camera);
        // A screen that can't be read says why, and what was sent before stays.
        rt.update(|s, _| {
            s.call_video_failed(true, "not allowed");
            s.call_sending(Sending::Camera(rune::Pixels::new()));
        });
        let call = rt.state.call.as_ref().unwrap();
        assert_eq!(call.notice.as_deref(), Some("Screen: not allowed"));
        assert!(call.camera && !call.sharing);
    }

    #[test]
    fn a_group_shows_whose_screen_is_shared_whatever_device_it_comes_from() {
        use crate::sample::MADS;
        let mut state = linked();
        state.call_ringing("g2", MADS, Some(GROUP), true);
        state.answer_call(false);
        state.call_connected("g2");
        state.call_screen_shared(MADS, true);
        let call = state.call.as_ref().unwrap();
        let from_device = MADS.replace('@', ":4@");
        assert!(call.shares_screen(Some(&from_device)));
        assert!(!call.shares_screen(Some(ASTRID)) && !call.shares_screen(None));
        // Someone else stopping changes nothing; Mads stopping does.
        state.call_screen_shared(ASTRID, false);
        assert!(state.call.as_ref().unwrap().shared_by.is_some());
        state.call_screen_shared(&from_device, false);
        assert!(state.call.as_ref().unwrap().shared_by.is_none());
    }

    #[test]
    fn the_tones_are_wav_files() {
        let bytes = wav(&[(440.0, 0.1, 0.2), (0.0, 0.1, 0.0)]);
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(bytes.len(), 44 + 3200 * 2);
    }
}
