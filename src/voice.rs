//! Voice messages recorded in the composer. The microphone chosen in Settings is heard until
//! the message is sent or let go; the sound is recorded and encoded off the window's thread (see
//! `backend::record`). This keeps what the composer draws while it records, and sends the
//! finished note the way other files go: shown in the chat at once, uploaded behind it. While it
//! records, the other side sees "recording audio", as it sees "typing", unless Settings turned
//! that off.

use std::time::Duration;

use crate::backend::Command;
use crate::backend::record::{self, Recorder};
use crate::calls::Phase;
use crate::model::{ChatId, Kind, Media, Message, State, Status, Update};
use crate::pictures::to_base64;

/// A recording shorter than this goes nowhere: it was a tap, not a message.
pub const SHORTEST: f64 = 1.0;
/// How often the composer's time and level move while recording.
const TICK: Duration = Duration::from_millis(100);
/// "Recording audio" is said again after this many seconds of recording, as WhatsApp does, so
/// the other side doesn't take it back.
pub const SAY_EVERY: f64 = 10.0;

/// A voice message being recorded.
pub struct Recording {
    /// The chat it was started in, and goes to.
    pub chat: ChatId,
    recorder: Recorder,
    /// What the composer last drew: frames heard, and whether the microphone failed. The view
    /// is drawn again only when it changes.
    drawn: (usize, bool),
    /// The second of the recording at which the other side was last told "recording audio";
    /// none when it wasn't told.
    said: Option<f64>,
}

impl Recording {
    /// Seconds recorded so far.
    pub fn secs(&self) -> f64 {
        self.recorder.secs()
    }

    /// How loud the last `last` moments were, 0 to 1, oldest first: one for every 60 ms.
    pub fn levels(&self, last: usize) -> Vec<f32> {
        self.recorder.levels(last)
    }

    /// Why nothing is being recorded, when the microphone didn't open.
    pub fn problem(&self) -> Option<String> {
        self.recorder.problem()
    }

    /// Hands in sound as the microphone would (mono, 16 kHz): for tests and rendered scenes.
    pub fn hear(&self, pcm: &[i16]) {
        self.recorder.hear(pcm);
    }
}

impl State {
    /// Whether a voice message can be recorded in the open chat now: not while a message is
    /// being edited or files wait to go, and not in a call, which has the microphone.
    pub fn can_record(&self) -> bool {
        let in_call = self.call.as_ref().is_some_and(|c| {
            matches!(
                c.phase,
                Phase::Calling | Phase::Connecting | Phase::Connected
            )
        });
        self.selected.is_some()
            && self.recording.is_none()
            && self.editing.is_none()
            && self.staged.is_empty()
            && !in_call
    }

    /// The recording in the open chat, if there is one.
    pub fn recording_here(&self) -> Option<&Recording> {
        self.recording
            .as_ref()
            .filter(|r| self.selected.as_deref() == Some(r.chat.as_str()))
    }

    /// Starts recording a voice message in the open chat. Without a connection (tests and
    /// rendered scenes) no microphone opens: sound comes from [`Recording::hear`].
    pub fn start_recording(&mut self) {
        if !self.can_record() {
            return;
        }
        let Some(chat) = self.selected.clone() else {
            return;
        };
        // Tests never open the microphone, even when they read what the connection is asked.
        let recorder = if self.backend.is_none() || cfg!(test) {
            Recorder::detached()
        } else {
            Recorder::start(self.settings.microphone.as_ref().map(|d| d.id.clone()))
        };
        self.picker = None;
        self.recording = Some(Recording {
            chat,
            recorder,
            drawn: (0, false),
            said: None,
        });
        self.say_recording();
    }

    /// Lets the recording go: nothing is sent, and the microphone closes.
    pub fn cancel_recording(&mut self) {
        if let Some(recording) = self.recording.take() {
            self.stop_saying(&recording);
        }
    }

    /// Tells the other side this records, when Settings allow it, and again every
    /// [`SAY_EVERY`] seconds of recording. When Settings stop allowing it mid-way, it is taken
    /// back.
    fn say_recording(&mut self) {
        let allowed = self.settings.typing;
        let Some(recording) = self.recording.as_mut() else {
            return;
        };
        let secs = recording.secs();
        let due = match recording.said {
            None => allowed,
            Some(_) if !allowed => {
                recording.said = None;
                let chat = recording.chat.clone();
                self.send(Command::Recording { chat, on: false });
                return;
            }
            Some(at) => secs - at >= SAY_EVERY,
        };
        if due {
            recording.said = Some(secs);
            let chat = recording.chat.clone();
            self.send(Command::Recording { chat, on: true });
        }
    }

    /// The recording ended: the other side is told, if it was told it began.
    fn stop_saying(&self, recording: &Recording) {
        if recording.said.is_some() {
            self.send(Command::Recording {
                chat: recording.chat.clone(),
                on: false,
            });
        }
    }

    /// Ends the recording and sends it as a voice message, answering the reply in progress. It
    /// shows in the chat at once, playable, and waits to go like any other file. Less than
    /// [`SHORTEST`] goes nowhere.
    pub fn send_recording(&mut self) {
        let Some(recording) = self.recording.take() else {
            return;
        };
        self.stop_saying(&recording);
        if recording.secs() < SHORTEST {
            return;
        }
        let chat = recording.chat;
        let Some(voice) = recording.recorder.finish() else {
            return;
        };
        let id = self.local_id();
        let Some(file) = self.keep_voice(&chat, &id, &voice.ogg) else {
            return;
        };
        let ts = self
            .clock
            .now
            .max(self.chats.get(&chat).map_or(0, |c| c.last_ts()));
        let quote = if self.selected.as_deref() == Some(chat.as_str()) {
            self.take_quote(&chat)
        } else {
            None
        };
        let message = Message {
            id,
            from_me: true,
            kind: Kind::Voice,
            ts,
            status: Status::Pending,
            media: Some(Media {
                size: voice.ogg.len() as u64,
                mime: record::MIME.to_owned(),
                secs: voice.secs,
                waveform: Some(to_base64(&voice.waveform)),
                file: Some(file),
                ..Media::default()
            }),
            quote,
            ..Message::default()
        };
        // In a chat whose messages disappear, so does this one.
        let message = self.timed(&chat, message);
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

    /// Writes a finished note where its message keeps its file: in the media folder, under the
    /// name a sent file is kept by (see `backend::media`), so sending it makes no second copy.
    /// Without a media folder (tests, rendered scenes) it goes to the temporary folder.
    fn keep_voice(&self, chat: &str, id: &str, ogg: &[u8]) -> Option<String> {
        let name = format!(
            "{}-{}.ogg",
            crate::files::safe(chat),
            crate::files::safe(id)
        );
        if self.media_dir.as_os_str().is_empty() {
            let dir = std::env::temp_dir().join("whatsapp-rune");
            std::fs::create_dir_all(&dir).ok()?;
            let path = dir.join(name);
            std::fs::write(&path, ogg).ok()?;
            Some(path.to_string_lossy().into_owned())
        } else {
            std::fs::create_dir_all(&self.media_dir).ok()?;
            std::fs::write(self.media_dir.join(&name), ogg).ok()?;
            Some(name)
        }
    }

    /// Keeps the composer's time and level moving while recording. True when they changed.
    pub fn tick_recording(&mut self, tx: &mut rune::Tx) -> bool {
        self.say_recording();
        let Some(recording) = self.recording.as_mut() else {
            return false;
        };
        let now = (
            recording.recorder.frames(),
            recording.recorder.problem().is_some(),
        );
        if !now.1 {
            tx.wake_after(TICK);
        }
        let changed = now != recording.drawn;
        recording.drawn = now;
        changed
    }
}

#[cfg(test)]
mod tests {
    use rune::{Key, KeyEvent, Runtime};

    use super::*;
    use crate::pictures::from_base64;
    use crate::sample::{ASTRID, linked, speech};

    fn open() -> State {
        let mut state = linked();
        state.select(ASTRID);
        state
    }

    fn runtime(state: State) -> Runtime<State> {
        let mut rt = Runtime::new(
            state,
            crate::ui::view,
            crate::SIZE,
            rune::Env::new(true, 2.0),
        );
        // Keys and the per-frame tick reach the app as they do in the window.
        rt.on_key = Some(crate::on_key);
        rt.poll = Some(crate::poll);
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

    fn hear(state: &State, secs: f32) {
        state
            .recording
            .as_ref()
            .expect("recording")
            .hear(&speech(secs));
    }

    #[test]
    fn a_cancelled_recording_leaves_nothing() {
        let mut state = open();
        let before = state.chats[ASTRID].messages.clone();
        state.start_recording();
        assert!(state.recording_here().is_some());
        hear(&state, 2.0);
        state.cancel_recording();
        assert!(state.recording.is_none());
        assert_eq!(state.chats[ASTRID].messages, before);
    }

    #[test]
    fn a_sent_recording_is_an_outgoing_voice_message_at_once() {
        let mut state = open();
        state.reply_to("a7");
        state.start_recording();
        hear(&state, 3.0);
        state.send_recording();
        assert!(state.recording.is_none());
        let m = state.chats[ASTRID].last().expect("a message").clone();
        assert!(m.from_me);
        assert_eq!((m.kind, m.status), (Kind::Voice, Status::Pending));
        assert_eq!(m.quote.as_ref().map(|q| q.id.as_str()), Some("a7"));
        assert!(state.replying.is_none());
        let media = m.media.as_ref().expect("its file");
        assert_eq!(media.mime, "audio/ogg; codecs=opus");
        assert_eq!(media.secs, 3);
        let waveform = media.waveform.as_deref().and_then(from_base64);
        assert_eq!(waveform.map(|w| w.len()), Some(record::WAVEFORM));
        // The file is there to play before anything was uploaded.
        let path = state.file_of(media).expect("a file on this computer");
        let ogg = std::fs::read(&path).expect("the note was written");
        assert_eq!(&ogg[..4], b"OggS");
        assert_eq!(ogg.len() as u64, media.size);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_tap_on_the_microphone_is_not_a_message() {
        let mut state = open();
        let count = state.chats[ASTRID].messages.len();
        state.start_recording();
        hear(&state, 0.5);
        state.send_recording();
        assert!(state.recording.is_none());
        assert_eq!(state.chats[ASTRID].messages.len(), count);
    }

    #[test]
    fn leaving_the_chat_lets_the_recording_go() {
        let mut state = open();
        state.start_recording();
        state.select(crate::sample::GROUP);
        assert!(state.recording.is_none());
    }

    #[test]
    fn nothing_records_while_a_message_is_edited_or_files_wait() {
        let mut state = open();
        state.apply(Update::Message {
            chat: ASTRID.into(),
            message: Message {
                id: "mine".into(),
                from_me: true,
                text: "Jeg tager kage med".into(),
                ts: state.clock.now - 60,
                ..Message::default()
            },
        });
        state.start_edit("mine");
        assert!(state.editing.is_some());
        state.start_recording();
        assert!(state.recording.is_none(), "editing");
        state.cancel_edit();
        state.staged.push(crate::model::Staged {
            path: "/sample/Plantegning.png".into(),
            name: "Plantegning.png".into(),
            size: 1,
            kind: Kind::Photo,
            w: 0,
            h: 0,
            temporary: false,
            view_once: false,
        });
        state.start_recording();
        assert!(state.recording.is_none(), "files wait");
        state.staged.clear();
        state.start_call(ASTRID, false);
        state.start_recording();
        assert!(state.recording.is_none(), "in a call");
    }

    #[test]
    fn the_composer_records_from_the_microphone_button_and_escape_lets_it_go() {
        let mut rt = runtime(open());
        assert!(rt.find("send").is_none(), "an empty field has no send");
        tap(&mut rt, "record");
        assert!(rt.state.recording.is_some());
        assert!(rt.find("recording").is_some());
        assert!(
            rt.find("draft").is_none(),
            "the row stands in for the field"
        );
        // Under a second, send waits.
        assert!(rt.state.recording.as_ref().unwrap().secs() < SHORTEST);
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Default::default(),
        });
        settle(&mut rt);
        assert!(rt.state.recording.is_none());
        assert!(rt.find("draft").is_some());

        // Again, and this time it is sent from the row's send button.
        let count = rt.state.chats[ASTRID].messages.len();
        tap(&mut rt, "record");
        hear(&rt.state, 2.0);
        settle(&mut rt);
        assert!(rt.find("record-time").is_some());
        tap(&mut rt, "record-send");
        assert!(rt.state.recording.is_none());
        let chat = &rt.state.chats[ASTRID];
        assert_eq!(chat.messages.len(), count + 1);
        let last = chat.last().unwrap();
        assert_eq!(last.kind, Kind::Voice);
        assert!(
            rt.find(&format!("msg-{}", last.id)).is_some(),
            "it shows at once"
        );
        if let Some(path) = last.media.as_ref().and_then(|m| rt.state.file_of(m)) {
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn a_microphone_that_wont_open_says_so() {
        let mut rt = runtime(open());
        tap(&mut rt, "record");
        rt.state
            .recording
            .as_mut()
            .unwrap()
            .recorder
            .fail("no microphone was found".into());
        settle(&mut rt);
        assert!(rt.find("record-problem").is_some());
        assert!(
            rt.accessibility_json()
                .to_string()
                .contains("No microphone was found")
        );
    }

    /// What the connection was told about "recording audio", in order: the chat, and whether
    /// this records there.
    fn said(sent: &mut tokio::sync::mpsc::UnboundedReceiver<Command>) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        while let Ok(command) = sent.try_recv() {
            if let Command::Recording { chat, on } = command {
                out.push((chat, on));
            }
        }
        out
    }

    fn told(on: bool) -> Vec<(String, bool)> {
        vec![(ASTRID.to_owned(), on)]
    }

    #[test]
    fn the_other_side_hears_recording_audio_again_every_ten_seconds_until_it_is_sent() {
        let mut state = open();
        let (backend, mut sent) = crate::backend::Backend::capture();
        state.backend = Some(backend);
        let mut rt = runtime(state);
        tap(&mut rt, "record");
        assert_eq!(said(&mut sent), told(true), "said as it starts");
        hear(&rt.state, 6.0);
        settle(&mut rt);
        assert!(said(&mut sent).is_empty(), "not again yet");
        hear(&rt.state, 5.0);
        settle(&mut rt);
        assert_eq!(said(&mut sent), told(true), "said again after ten seconds");
        hear(&rt.state, 9.0);
        settle(&mut rt);
        assert!(said(&mut sent).is_empty());
        hear(&rt.state, 1.5);
        settle(&mut rt);
        assert_eq!(said(&mut sent), told(true));
        tap(&mut rt, "record-send");
        assert_eq!(said(&mut sent), told(false), "taken back once sent");
        let last = rt.state.chats[ASTRID].last().unwrap().clone();
        assert_eq!(last.kind, Kind::Voice);
        if let Some(path) = last.media.as_ref().and_then(|m| rt.state.file_of(m)) {
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn letting_a_recording_go_takes_recording_audio_back() {
        let mut state = open();
        let (backend, mut sent) = crate::backend::Backend::capture();
        state.backend = Some(backend);
        state.start_recording();
        state.cancel_recording();
        assert_eq!(said(&mut sent), [told(true), told(false)].concat());
        // Leaving the chat lets it go, and takes it back too.
        state.start_recording();
        state.select(crate::sample::GROUP);
        assert_eq!(said(&mut sent), [told(true), told(false)].concat());
        // A tap too short to send still takes it back.
        state.select(ASTRID);
        state.start_recording();
        hear(&state, 0.4);
        state.send_recording();
        assert_eq!(said(&mut sent), [told(true), told(false)].concat());
    }

    #[test]
    fn with_typing_off_in_settings_nothing_is_said() {
        let mut state = open();
        let (backend, mut sent) = crate::backend::Backend::capture();
        state.backend = Some(backend);
        state.settings.typing = false;
        state.start_recording();
        hear(&state, 12.0);
        state.say_recording();
        state.cancel_recording();
        assert!(said(&mut sent).is_empty());
        // Turned off while recording: it is taken back then, and not said again.
        state.settings.typing = true;
        state.start_recording();
        state.settings.typing = false;
        hear(&state, 12.0);
        state.say_recording();
        state.cancel_recording();
        assert_eq!(said(&mut sent), [told(true), told(false)].concat());
    }

    #[test]
    fn someone_recording_audio_shows_where_typing_does() {
        let mut state = open();
        state.set_activity(ASTRID, Some(ASTRID.into()), true, 1);
        let rt = runtime(state);
        assert!(rt.find("typing").is_some(), "the bubble");
        assert!(rt.find("typing-mic").is_some());
        let said = rt.accessibility_json().to_string();
        assert!(said.contains("Recording audio…"), "the header line");
        assert!(said.contains("Astrid Holm is recording audio"));
        // Typing again, the microphone goes.
        let mut state = open();
        state.set_activity(ASTRID, Some(ASTRID.into()), true, 1);
        state.set_typing(ASTRID, Some(ASTRID.into()), 2);
        assert!(!state.chats[ASTRID].voice);
        state.set_activity(ASTRID, None, true, 3);
        assert!(!state.chats[ASTRID].voice, "stopped is neither");
    }
}
