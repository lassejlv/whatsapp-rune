//! Voice messages: the microphone chosen in Settings, heard on a thread of its own and encoded
//! as the sound comes, the way WhatsApp's own voice notes are made: Opus, mono, in an Ogg file
//! ("audio/ogg; codecs=opus"), with its length in whole seconds and a waveform of 64 points.
//!
//! The Ogg pages are written here (RFC 7845): the Opus header and comment pages, then about a
//! second of sound per page, each page with its checksum.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use opus::{Application, Bitrate, Channels, Signal};
use whatsapp_rust::async_channel;

use super::audio::{self, FRAME, RATE};

/// What a voice note is sent as.
pub const MIME: &str = "audio/ogg; codecs=opus";
/// How many points WhatsApp's waveform has, each 0 to 100.
pub const WAVEFORM: usize = 64;
/// The rate Ogg counts Opus sound in, whatever rate it was made at.
const OGG_RATE: u32 = 48_000;
/// 48 kHz samples in one frame.
const FRAME_48K: u64 = FRAME as u64 * (OGG_RATE / RATE) as u64;
/// Plenty for a voice, and small to send: about 180 kB a minute.
const BITRATE: i32 = 24_000;
/// The largest Opus packet there is.
const LARGEST_PACKET: usize = 1275;
/// Packets on one Ogg page: about a second of sound. Even the largest packets take six lacing
/// values each, so a page never runs out of its 255.
const PAGE_PACKETS: usize = 16;
/// The stream's serial number in its Ogg file: any number, the same on every page.
const SERIAL: u32 = 0x5741_564e;
/// How often the recording thread takes what the microphone heard, and looks for a stop.
const LOOK: Duration = Duration::from_millis(20);

/// The first page of a stream.
const BEGINS: u8 = 0x02;
/// The last page of a stream.
const ENDS: u8 = 0x04;

/// A finished voice note, ready to send.
pub struct Voice {
    /// The Ogg file.
    pub ogg: Vec<u8>,
    /// Its length, rounded to whole seconds, as the message carries it.
    pub secs: u32,
    /// How loud it is along its length: [`WAVEFORM`] points, 0 to 100.
    pub waveform: Vec<u8>,
}

/// A voice note being made: sound goes in, Opus packets come out and are laid in Ogg pages.
pub struct Note {
    encoder: opus::Encoder,
    /// Sound waiting to fill a frame.
    pending: Vec<i16>,
    ogg: Ogg,
    /// How loud each frame was, 0 to 1, oldest first.
    levels: Vec<f32>,
    /// The encoder's delay at the start, in 48 kHz samples: what a player skips.
    pre_skip: u64,
}

impl Note {
    pub fn new() -> Result<Note, String> {
        let failed = |e: opus::Error| format!("the voice encoder won't start: {e}");
        let mut encoder =
            opus::Encoder::new(RATE, Channels::Mono, Application::Voip).map_err(failed)?;
        encoder
            .set_bitrate(Bitrate::Bits(BITRATE))
            .map_err(failed)?;
        encoder.set_signal(Signal::Voice).map_err(failed)?;
        // Silence is encoded like the rest (no DTX): every player takes a whole packet.
        encoder.set_dtx(false).map_err(failed)?;
        let lookahead = encoder.get_lookahead().map_err(failed)?.max(0) as u64;
        let pre_skip = lookahead * u64::from(OGG_RATE / RATE);
        let mut ogg = Ogg::default();
        ogg.page(BEGINS, 0, &[&head(pre_skip as u16)]);
        ogg.page(0, 0, &[&tags()]);
        Ok(Note {
            encoder,
            pending: Vec::with_capacity(FRAME * 2),
            ogg,
            levels: Vec::new(),
            pre_skip,
        })
    }

    /// Takes mono sound at 16 kHz, in pieces of any length.
    pub fn push(&mut self, pcm: &[i16]) {
        self.pending.extend_from_slice(pcm);
        while self.pending.len() >= FRAME {
            let frame: Vec<i16> = self.pending.drain(..FRAME).collect();
            if self.encode(&frame) {
                self.levels.push(level(&frame));
                if self.ogg.waiting.len() >= PAGE_PACKETS {
                    let granule = self.ogg.decoded;
                    self.ogg.flush(0, granule);
                }
            }
        }
    }

    /// Encodes one frame and keeps its packet. False when the encoder failed it.
    fn encode(&mut self, frame: &[i16]) -> bool {
        match self.encoder.encode_vec(frame, LARGEST_PACKET) {
            Ok(packet) => {
                self.ogg.add(packet);
                true
            }
            Err(e) => {
                super::note(&format!("a voice frame didn't encode: {e}"));
                false
            }
        }
    }

    /// Seconds of sound encoded so far.
    pub fn secs(&self) -> f64 {
        self.levels.len() as f64 * FRAME as f64 / f64::from(RATE)
    }

    /// How loud each frame was, 0 to 1, oldest first: one for every 60 ms.
    pub fn levels(&self) -> &[f32] {
        &self.levels
    }

    /// Ends the note: what the encoder still holds comes out, and the last page says where the
    /// sound ends. Less than a frame of sound at the very end is left out.
    pub fn finish(mut self) -> Voice {
        let heard = self.levels.len() as u64 * FRAME_48K;
        // One frame of silence carries out the sound the encoder's lookahead still holds.
        self.encode(&[0; FRAME]);
        // The last page ends where the sound does: the decoder drops the silence after it.
        let end = (self.pre_skip + heard).max(self.ogg.granule);
        self.ogg.flush(ENDS, end);
        Voice {
            ogg: self.ogg.bytes,
            secs: (heard as f64 / f64::from(OGG_RATE)).round() as u32,
            waveform: waveform(&self.levels),
        }
    }
}

/// An Ogg file being written: its pages so far, and the packets waiting for the next one.
#[derive(Default)]
struct Ogg {
    bytes: Vec<u8>,
    sequence: u32,
    waiting: Vec<Vec<u8>>,
    /// 48 kHz samples decoded through every packet added, the waiting ones too.
    decoded: u64,
    /// The granule position of the last page written.
    granule: u64,
}

impl Ogg {
    fn add(&mut self, packet: Vec<u8>) {
        self.waiting.push(packet);
        self.decoded += FRAME_48K;
    }

    /// Writes the waiting packets on one page, ending at `granule`.
    fn flush(&mut self, flags: u8, granule: u64) {
        let waiting = std::mem::take(&mut self.waiting);
        let packets: Vec<&[u8]> = waiting.iter().map(Vec::as_slice).collect();
        self.page(flags, granule, &packets);
    }

    /// Writes one page holding whole packets.
    fn page(&mut self, flags: u8, granule: u64, packets: &[&[u8]]) {
        let mut lacing = Vec::new();
        for packet in packets {
            // A packet is told in pieces of 255 bytes, and ends with a piece shorter than that
            // (none at all when it is a multiple of 255).
            lacing.extend(std::iter::repeat_n(255u8, packet.len() / 255));
            lacing.push((packet.len() % 255) as u8);
        }
        debug_assert!(lacing.len() <= 255, "a page holds 255 lacing values");
        let start = self.bytes.len();
        let out = &mut self.bytes;
        out.extend_from_slice(b"OggS");
        out.push(0); // version
        out.push(flags);
        out.extend_from_slice(&granule.to_le_bytes());
        out.extend_from_slice(&SERIAL.to_le_bytes());
        out.extend_from_slice(&self.sequence.to_le_bytes());
        out.extend_from_slice(&[0; 4]); // the checksum, once the page is whole
        out.push(lacing.len() as u8);
        out.extend_from_slice(&lacing);
        for packet in packets {
            out.extend_from_slice(packet);
        }
        let sum = crc(&out[start..]);
        out[start + 22..start + 26].copy_from_slice(&sum.to_le_bytes());
        self.sequence += 1;
        self.granule = granule;
    }
}

/// The Opus header (RFC 7845, 5.1): one channel, made at 16 kHz.
fn head(pre_skip: u16) -> Vec<u8> {
    let mut head = b"OpusHead".to_vec();
    head.push(1); // version
    head.push(1); // channels
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&RATE.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes()); // output gain
    head.push(0); // mono or stereo, no mapping table
    head
}

/// The Opus comment header (RFC 7845, 5.2): who made it, and no comments.
fn tags() -> Vec<u8> {
    let vendor = format!("whatsapp-rune, {}", opus::version());
    let mut tags = b"OpusTags".to_vec();
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor.as_bytes());
    tags.extend_from_slice(&0u32.to_le_bytes());
    tags
}

/// Ogg's page checksum: CRC-32 with the polynomial 0x04C11DB7, not reflected, starting at 0.
fn crc(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut r = (i as u32) << 24;
            let mut bit = 0;
            while bit < 8 {
                r = if r & 0x8000_0000 != 0 {
                    (r << 1) ^ 0x04c1_1db7
                } else {
                    r << 1
                };
                bit += 1;
            }
            table[i] = r;
            i += 1;
        }
        table
    };
    bytes.iter().fold(0u32, |crc, &b| {
        (crc << 8) ^ TABLE[((crc >> 24) as u8 ^ b) as usize]
    })
}

/// How loud a frame is, 0 to 1: its RMS on a decibel scale, from -54 dB (a quiet room) to
/// -12 dB (a raised voice close to the microphone).
fn level(frame: &[i16]) -> f32 {
    let power = frame
        .iter()
        .map(|&s| (f32::from(s) / 32768.0).powi(2))
        .sum::<f32>()
        / frame.len().max(1) as f32;
    let db = 20.0 * power.sqrt().max(1e-6).log10();
    ((db + 54.0) / 42.0).clamp(0.0, 1.0)
}

/// WhatsApp's waveform of a note: its levels in [`WAVEFORM`] even parts, each the average of
/// its part, scaled so the loudest is 100. A note shorter than that repeats its levels.
pub fn waveform(levels: &[f32]) -> Vec<u8> {
    let n = levels.len();
    if n == 0 {
        return vec![0; WAVEFORM];
    }
    let points: Vec<f32> = (0..WAVEFORM)
        .map(|i| {
            let from = i * n / WAVEFORM;
            let to = ((i + 1) * n / WAVEFORM).clamp(from + 1, n);
            let part = &levels[from..to];
            part.iter().sum::<f32>() / part.len() as f32
        })
        .collect();
    let loudest = points.iter().copied().fold(0.0, f32::max);
    points
        .iter()
        .map(|p| {
            if loudest > 0.0 {
                (p / loudest * 100.0).round() as u8
            } else {
                0
            }
        })
        .collect()
}

/// What the recording thread and the window share.
struct Take {
    /// The note being made. Gone once it is finished or let go: the microphone's sound then
    /// goes nowhere.
    note: Option<Note>,
    /// Why the microphone (or the encoder) didn't start.
    problem: Option<String>,
}

/// A voice note being recorded: from the microphone, on a thread of its own, or (in tests and
/// rendered scenes) from sound handed to it. Dropping it lets the recording go and closes the
/// microphone.
pub struct Recorder {
    take: Arc<Mutex<Take>>,
    stop: Option<mpsc::Sender<()>>,
}

impl Recorder {
    /// Starts recording from the microphone with this id (none for the system's choice). Returns
    /// at once: the microphone opens on the recording thread, and [`Recorder::problem`] says
    /// when it didn't.
    pub fn start(microphone: Option<String>) -> Recorder {
        let mut recorder = Recorder::detached();
        if recorder.problem().is_some() {
            return recorder;
        }
        let (stop_tx, stop_rx) = mpsc::channel();
        let take = recorder.take.clone();
        let started = std::thread::Builder::new()
            .name("voice-recording".into())
            .spawn(move || listen(microphone, take, stop_rx));
        match started {
            Ok(_) => recorder.stop = Some(stop_tx),
            Err(e) => recorder.fail(format!("the recording didn't start: {e}")),
        }
        recorder
    }

    /// A recorder no microphone feeds: its sound comes from [`Recorder::hear`].
    pub fn detached() -> Recorder {
        let (note, problem) = match Note::new() {
            Ok(note) => (Some(note), None),
            Err(why) => (None, Some(why)),
        };
        Recorder {
            take: Arc::new(Mutex::new(Take { note, problem })),
            stop: None,
        }
    }

    /// Stops recording, saying why: the microphone or the encoder didn't start.
    pub(crate) fn fail(&mut self, why: String) {
        if let Ok(mut take) = self.take.lock() {
            take.note = None;
            take.problem = Some(why);
        }
    }

    /// Takes sound as the microphone gives it: mono, at 16 kHz.
    pub fn hear(&self, pcm: &[i16]) {
        if let Ok(mut take) = self.take.lock()
            && let Some(note) = take.note.as_mut()
        {
            note.push(pcm);
        }
    }

    /// Seconds recorded so far.
    pub fn secs(&self) -> f64 {
        self.with_note(Note::secs).unwrap_or(0.0)
    }

    /// How many 60 ms frames have been recorded: it changes as the recording grows.
    pub fn frames(&self) -> usize {
        self.with_note(|n| n.levels().len()).unwrap_or(0)
    }

    /// The loudness of the last `last` frames, 0 to 1, oldest first.
    pub fn levels(&self, last: usize) -> Vec<f32> {
        self.with_note(|n| {
            let levels = n.levels();
            levels[levels.len().saturating_sub(last)..].to_vec()
        })
        .unwrap_or_default()
    }

    /// Why nothing is being recorded, when the microphone didn't open.
    pub fn problem(&self) -> Option<String> {
        self.take.lock().ok().and_then(|t| t.problem.clone())
    }

    fn with_note<T>(&self, read: impl FnOnce(&Note) -> T) -> Option<T> {
        self.take.lock().ok()?.note.as_ref().map(read)
    }

    /// Stops recording and gives the finished note; none when nothing could be recorded. The
    /// microphone closes on its own thread, without waiting for it here.
    pub fn finish(mut self) -> Option<Voice> {
        self.close();
        let note = self.take.lock().ok()?.note.take()?;
        Some(note.finish())
    }

    fn close(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.close();
    }
}

/// The recording thread: opens the microphone, encodes what it hears until told to stop (or
/// until the recorder is gone), then closes it.
fn listen(microphone: Option<String>, take: Arc<Mutex<Take>>, stop: mpsc::Receiver<()>) {
    let (frames_tx, frames) = async_channel::unbounded::<Vec<i16>>();
    let stream = match audio::microphone(microphone.as_deref(), frames_tx) {
        Ok(stream) => stream,
        Err(why) => {
            if let Ok(mut take) = take.lock() {
                take.note = None;
                take.problem = Some(why);
            }
            return;
        }
    };
    loop {
        let mut heard = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            heard.push(frame);
        }
        if !heard.is_empty()
            && let Ok(mut take) = take.lock()
            && let Some(note) = take.note.as_mut()
        {
            for frame in &heard {
                note.push(frame);
            }
        }
        match stop.recv_timeout(LOOK) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Told to stop, or the recorder is gone.
            _ => break,
        }
    }
    drop(stream);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One Ogg page as read back: its header fields and its packets.
    struct Page {
        flags: u8,
        granule: u64,
        serial: u32,
        sequence: u32,
        packets: Vec<Vec<u8>>,
    }

    /// Reads every page of an Ogg file, checking each checksum. Packets here never span pages.
    fn pages(mut ogg: &[u8]) -> Vec<Page> {
        let mut pages = Vec::new();
        while !ogg.is_empty() {
            assert_eq!(
                &ogg[..4],
                b"OggS",
                "page {} starts with its capture pattern",
                pages.len()
            );
            assert_eq!(ogg[4], 0, "Ogg version 0");
            let count = ogg[26] as usize;
            let lacing = &ogg[27..27 + count];
            let body: usize = lacing.iter().map(|&l| l as usize).sum();
            let len = 27 + count + body;
            let mut page = ogg[..len].to_vec();
            let stated = u32::from_le_bytes(page[22..26].try_into().unwrap());
            page[22..26].copy_from_slice(&[0; 4]);
            assert_eq!(crc(&page), stated, "page {} checksum", pages.len());
            let mut packets = Vec::new();
            let mut packet = Vec::new();
            let mut at = 27 + count;
            for &l in lacing {
                packet.extend_from_slice(&ogg[at..at + l as usize]);
                at += l as usize;
                if l < 255 {
                    packets.push(std::mem::take(&mut packet));
                }
            }
            assert!(packet.is_empty(), "no packet runs on to the next page");
            pages.push(Page {
                flags: ogg[5],
                granule: u64::from_le_bytes(ogg[6..14].try_into().unwrap()),
                serial: u32::from_le_bytes(ogg[14..18].try_into().unwrap()),
                sequence: u32::from_le_bytes(ogg[18..22].try_into().unwrap()),
                packets,
            });
            ogg = &ogg[len..];
        }
        pages
    }

    /// A voice-like sound: a low tone that swells and fades like syllables, with pauses.
    fn speech(secs: f32) -> Vec<i16> {
        let n = (secs * RATE as f32) as usize;
        (0..n)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let syllables = (t * std::f32::consts::PI * 3.0).sin().abs();
                let phrase = if (t % 2.0) < 1.6 { 1.0 } else { 0.05 };
                let tone = (t * 2.0 * std::f32::consts::PI * 180.0).sin()
                    + 0.4 * (t * 2.0 * std::f32::consts::PI * 360.0).sin();
                (tone * syllables * phrase * 9000.0) as i16
            })
            .collect()
    }

    fn voice(secs: f32) -> Voice {
        let mut note = Note::new().expect("the encoder starts");
        // In uneven pieces, as a microphone gives them.
        for piece in speech(secs).chunks(700) {
            note.push(piece);
        }
        note.finish()
    }

    #[test]
    fn the_checksum_is_oggs() {
        // CRC-32/CKSUM's check value (0x765E7680) without its final inversion: the same
        // polynomial and start, which is what Ogg uses. Not the zip CRC.
        assert_eq!(crc(b"123456789"), 0x89a1_897f);
        assert_eq!(crc(b""), 0);
    }

    #[test]
    fn a_voice_note_is_ogg_opus_with_its_headers_first_and_its_length_last() {
        let note = voice(3.0);
        let pages = pages(&note.ogg);
        assert!(
            pages.len() >= 4,
            "head, tags and sound: {} pages",
            pages.len()
        );

        // The header page, alone and first.
        let head = &pages[0];
        assert_eq!(head.flags, BEGINS);
        assert_eq!((head.granule, head.sequence), (0, 0));
        assert_eq!(head.packets.len(), 1);
        let h = &head.packets[0];
        assert_eq!(&h[..8], b"OpusHead");
        assert_eq!(h.len(), 19);
        assert_eq!((h[8], h[9]), (1, 1), "version 1, one channel");
        let pre_skip = u16::from_le_bytes([h[10], h[11]]) as u64;
        assert!(pre_skip > 0 && pre_skip < FRAME_48K, "pre-skip {pre_skip}");
        assert_eq!(u32::from_le_bytes(h[12..16].try_into().unwrap()), RATE);
        assert_eq!(h[18], 0, "mapping family 0");

        // The comment page, alone and second.
        let tags = &pages[1];
        assert_eq!((tags.flags, tags.granule, tags.sequence), (0, 0, 1));
        assert_eq!(&tags.packets[0][..8], b"OpusTags");

        // The sound: pages in order, one stream, granules rising, the last one marked.
        let sound = &pages[2..];
        for (i, page) in pages.iter().enumerate() {
            assert_eq!(page.serial, SERIAL);
            assert_eq!(page.sequence, i as u32);
        }
        assert!(sound.windows(2).all(|p| p[0].granule <= p[1].granule));
        assert!(sound[..sound.len() - 1].iter().all(|p| p.flags == 0));
        let last = sound.last().unwrap();
        assert_eq!(last.flags, ENDS);
        // Three seconds is 50 frames, and the frame that carries the lookahead out.
        let packets: usize = sound.iter().map(|p| p.packets.len()).sum();
        assert_eq!(packets, 51);
        // The last granule, less the pre-skip, is the length at 48 kHz.
        let length = (last.granule - pre_skip) as f64 / f64::from(OGG_RATE);
        assert!((length - 3.0).abs() < 0.001, "{length} s");
        assert_eq!(note.secs, 3);

        // Every packet is a 60 ms mono Opus frame, and decodes back to sound.
        let mut decoder = opus::Decoder::new(RATE, Channels::Mono).unwrap();
        let mut out = vec![0i16; FRAME * 2];
        let mut loud = 0usize;
        for packet in sound.iter().flat_map(|p| &p.packets) {
            assert_eq!(
                opus::packet::get_nb_samples(packet, OGG_RATE).unwrap(),
                2880
            );
            assert_eq!(
                opus::packet::get_nb_channels(packet).unwrap(),
                Channels::Mono
            );
            let n = decoder.decode(packet, &mut out, false).unwrap();
            assert_eq!(n, FRAME);
            if out[..n].iter().any(|s| s.unsigned_abs() > 1000) {
                loud += 1;
            }
        }
        assert!(loud > 25, "the voice comes back: {loud} loud frames");
    }

    #[test]
    fn the_waveform_has_64_points_up_to_100() {
        let note = voice(5.0);
        assert_eq!(note.waveform.len(), WAVEFORM);
        assert_eq!(note.waveform.iter().copied().max(), Some(100));
        // The pauses between phrases (from 1.6 s to 2 s of every two) are quieter.
        assert!(note.waveform.iter().any(|&p| p < 50), "{:?}", note.waveform);

        // Shorter than 64 frames, longer, and nothing at all: always 64 points.
        for n in [0, 1, 7, 64, 65, 1000] {
            let levels: Vec<f32> = (0..n).map(|i| (i % 5) as f32 / 4.0).collect();
            let points = waveform(&levels);
            assert_eq!(points.len(), WAVEFORM, "{n} levels");
            assert!(points.iter().all(|&p| p <= 100));
        }
        assert!(waveform(&[]).iter().all(|&p| p == 0));
        assert!(
            waveform(&[0.0; 10]).iter().all(|&p| p == 0),
            "silence stays flat"
        );
    }

    #[test]
    fn levels_follow_loudness() {
        assert_eq!(level(&[0; FRAME]), 0.0);
        let quiet = level(&vec![300; FRAME]);
        let loud = level(&vec![12_000; FRAME]);
        assert!(quiet < loud, "{quiet} < {loud}");
        assert_eq!(level(&vec![i16::MAX; FRAME]), 1.0);
    }

    #[test]
    fn a_detached_recorder_takes_sound_and_counts_it() {
        let recorder = Recorder::detached();
        assert_eq!(recorder.problem(), None);
        recorder.hear(&speech(1.5));
        assert_eq!(recorder.frames(), 25);
        assert!((recorder.secs() - 1.5).abs() < 1e-9);
        assert_eq!(recorder.levels(10).len(), 10);
        assert_eq!(recorder.levels(100).len(), 25);
        let voice = recorder.finish().expect("a note");
        assert_eq!(voice.secs, 2, "1.5 s rounds to 2");
        assert_eq!(voice.waveform.len(), WAVEFORM);
    }
}
