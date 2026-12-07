//! A call's pictures: what this side sends, from its camera or its screen, encoded as the H.264 a
//! call carries; and the pictures that come in, decoded into one image for each person who sends
//! one.
//!
//! WhatsApp takes H.264 Constrained Baseline. This side sends up to 720p at 15 pictures a second,
//! a step smaller while the other side reports pictures lost, and back up once they arrive whole.
//! The camera or the screen is read on a thread of its own while it is on, and its pictures are
//! encoded there; incoming pictures decode on another. Pictures reach the window as
//! [`rune::Pixels`], which redraw without the view running.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use image::RgbaImage;
use openh264::OpenH264API;
use openh264::Timestamp;
use openh264::decoder::Decoder;
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, RateControlMode,
    UsageType,
};
use openh264::formats::{RgbaSliceU8, YUVBuffer, YUVSource};
use whatsapp_rust::async_channel::{self, Receiver, Sender};
use whatsapp_rust::voip::{TimedVideoFrame, VideoFrame, VideoSink, VideoSource};

/// Pictures a second sent, at most.
const FPS: f32 = 15.0;
/// How soon after one picture the next may go: a little under a fifteenth of a second, so a
/// camera running at 30 sends every other picture rather than every third.
const EVERY: Duration = Duration::from_millis(56);
/// The sizes this side sends, best first: the longest side, and the bits a second it gets. The
/// shorter side is held to 9/16 of the longest, so the best is 720p.
const STEPS: [(usize, u32); 4] = [
    (1280, 1_200_000),
    (960, 800_000),
    (640, 500_000),
    (480, 300_000),
];
/// The best step a camera takes in a group call, where each picture is a small tile.
const GROUP_CAMERA: usize = 2;
/// The step pictures start at: a step under the best, so the first seconds don't flood the line.
const FIRST: usize = 1;
/// How long pictures must arrive whole before the next step up.
const CLIMB_AFTER: Duration = Duration::from_secs(6);
/// How long after a step down before trying a step up again.
const HOLD_AFTER_LOSS: Duration = Duration::from_secs(12);
/// Steps down come at most this often: one bad stretch is reported more than once.
const DOWN_AT_MOST_EVERY: Duration = Duration::from_secs(2);
/// The share of pictures lost, out of 256 as a receiver report counts it, that steps down
/// (about 10%), and that keeps the step where it is (about 2%).
const LOSS_STEPS_DOWN: u8 = 26;
const LOSS_HOLDS: u8 = 5;
/// The largest preview: the window shows it in a corner, or as a tile.
const PREVIEW: (u32, u32) = (480, 360);
/// A screen that doesn't change sends no new pictures: the last one goes again this often, so
/// someone who joins, or lost one, still sees it.
const RESEND: Duration = Duration::from_secs(1);

/// Where this side's pictures come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Camera,
    Screen,
}

/// This side's pictures, encoded, as a call takes them: timed by when each was taken, as a
/// screen sends pictures only when it changes.
#[derive(Clone)]
pub struct Outgoing {
    timed: Receiver<TimedVideoFrame>,
    /// The untimed stream a call reads only from sources that have no timed one: never used.
    idle: (Sender<Vec<u8>>, Receiver<Vec<u8>>),
}

impl VideoSource for Outgoing {
    fn frames(&self) -> Receiver<Vec<u8>> {
        self.idle.1.clone()
    }

    fn timed_frames(&self) -> Option<Receiver<TimedVideoFrame>> {
        Some(self.timed.clone())
    }
}

/// Where a call puts the pictures that come in.
#[derive(Clone)]
pub struct Incoming(Sender<VideoFrame>);

impl VideoSink for Incoming {
    fn playout(&self) -> Sender<VideoFrame> {
        self.0.clone()
    }
}

/// The steps pictures take: down while the other side loses them, back up once they arrive whole.
#[derive(Debug)]
struct Ladder {
    /// The step sent now, an index into [`STEPS`].
    step: usize,
    /// The best step allowed.
    best: usize,
    /// Since when no report said pictures were lost.
    clean_since: Instant,
    /// The last step down.
    down_at: Option<Instant>,
}

impl Ladder {
    fn new(best: usize, now: Instant) -> Ladder {
        Ladder {
            step: best.max(FIRST),
            best,
            clean_since: now,
            down_at: None,
        }
    }

    /// The best step changed, as when the camera gives way to the screen. Pictures start over a
    /// step under it, unless they were lost a moment ago.
    fn set_best(&mut self, best: usize, now: Instant) {
        self.best = best;
        self.step = if self.held(now) {
            self.step.max(best)
        } else {
            best.max(FIRST)
        };
        self.clean_since = now;
    }

    /// A receiver report: `fraction` of 256 pictures were lost.
    fn lost(&mut self, fraction: u8, now: Instant) {
        if fraction >= LOSS_STEPS_DOWN {
            self.down(now);
        } else if fraction >= LOSS_HOLDS {
            self.clean_since = now;
        }
    }

    /// The line is full: a step down.
    fn down(&mut self, now: Instant) {
        self.clean_since = now;
        if self
            .down_at
            .is_some_and(|at| now.duration_since(at) < DOWN_AT_MOST_EVERY)
        {
            return;
        }
        self.down_at = Some(now);
        self.step = (self.step + 1).min(STEPS.len() - 1);
    }

    fn held(&self, now: Instant) -> bool {
        self.down_at
            .is_some_and(|at| now.duration_since(at) < HOLD_AFTER_LOSS)
    }

    /// The step to send at now: a step up once pictures have arrived whole for a while.
    fn step(&mut self, now: Instant) -> usize {
        if self.step > self.best
            && !self.held(now)
            && now.duration_since(self.clean_since) >= CLIMB_AFTER
        {
            self.step -= 1;
            self.clean_since = now;
        }
        self.step
    }
}

/// How pictures should be sent, as the call and the capture both reach it.
struct Control {
    source: Mutex<Source>,
    keyframe: AtomicBool,
    ladder: Mutex<Ladder>,
    group: bool,
}

/// The encoder, as the capture that feeds it holds it.
struct Coder {
    out: Sender<TimedVideoFrame>,
    /// Made for a source and a step: either changing makes a new one.
    encoder: Option<(Encoder, Source, usize)>,
    /// When the last picture went.
    last: Option<Instant>,
}

/// This side's pictures while its video is on, fed by the camera or the screen.
#[derive(Clone)]
pub struct Pictures {
    control: Arc<Control>,
    coder: Arc<Mutex<Coder>>,
}

impl Pictures {
    /// Pictures for a call, fed first by `source`. In a `group` call the camera's are smaller.
    pub fn new(source: Source, group: bool) -> (Pictures, Outgoing) {
        let (tx, rx) = async_channel::bounded(4);
        let pictures = Pictures {
            control: Arc::new(Control {
                source: Mutex::new(source),
                keyframe: AtomicBool::new(true),
                ladder: Mutex::new(Ladder::new(best(source, group), Instant::now())),
                group,
            }),
            coder: Arc::new(Mutex::new(Coder {
                out: tx,
                encoder: None,
                last: None,
            })),
        };
        let outgoing = Outgoing {
            timed: rx,
            idle: async_channel::bounded(1),
        };
        (pictures, outgoing)
    }

    /// Where pictures come from now.
    pub fn source(&self) -> Source {
        self.control
            .source
            .lock()
            .map(|s| *s)
            .unwrap_or(Source::Camera)
    }

    /// Pictures come from `source` now, starting with a whole one.
    pub fn switch(&self, source: Source) {
        if let Ok(mut current) = self.control.source.lock() {
            *current = source;
        }
        if let Ok(mut ladder) = self.control.ladder.lock() {
            ladder.set_best(best(source, self.control.group), Instant::now());
        }
        self.keyframe();
    }

    /// The next picture goes out whole, so a decoder that lost its place starts again.
    pub fn keyframe(&self) {
        self.control.keyframe.store(true, Ordering::Relaxed);
    }

    fn wants_keyframe(&self) -> bool {
        self.control.keyframe.load(Ordering::Relaxed)
    }

    /// The other side reports `fraction` of 256 pictures lost.
    pub fn lost(&self, fraction: u8) {
        if let Ok(mut ladder) = self.control.ladder.lock() {
            ladder.lost(fraction, Instant::now());
        }
    }

    /// Pictures were dropped before they left: the line is full.
    pub fn congested(&self) {
        if let Ok(mut ladder) = self.control.ladder.lock() {
            ladder.down(Instant::now());
        }
    }

    /// Whether a picture from `from` would go now: it is the source, and it's time.
    fn due(&self, from: Source) -> bool {
        self.source() == from
            && self
                .coder
                .lock()
                .is_ok_and(|c| c.last.is_none_or(|at| at.elapsed() >= EVERY))
    }

    /// Encodes and sends a picture from `from`, at the size the line takes now.
    fn send(&self, from: Source, picture: &RgbaImage) {
        if self.source() != from {
            return;
        }
        let step = self
            .control
            .ladder
            .lock()
            .map(|mut l| l.step(Instant::now()))
            .unwrap_or(STEPS.len() - 1);
        let Ok(mut coder) = self.coder.lock() else {
            return;
        };
        let (longest, bitrate) = STEPS[step];
        if coder
            .encoder
            .as_ref()
            .is_none_or(|(_, source, at)| (*source, *at) != (from, step))
        {
            match encoder(from, bitrate) {
                // A new encoder starts with a whole picture.
                Ok(made) => coder.encoder = Some((made, from, step)),
                Err(e) => {
                    super::note(&format!("the video encoder didn't start: {e}"));
                    return;
                }
            }
        }
        let (w, h) = (picture.width() as usize, picture.height() as usize);
        let (nw, nh) = fitted(w, h, longest);
        let scaled;
        let picture = if (nw, nh) == (w, h) {
            picture
        } else {
            scaled = image::imageops::thumbnail(picture, nw as u32, nh as u32);
            &scaled
        };
        let yuv = YUVBuffer::from_rgba8_source(RgbaSliceU8::new(picture.as_raw(), (nw, nh)));
        let (ticks, millis) = clock();
        let Coder { out, encoder, last } = &mut *coder;
        let Some((encoder, _, _)) = encoder.as_mut() else {
            return;
        };
        if self.control.keyframe.swap(false, Ordering::Relaxed) {
            encoder.force_intra_frame();
        }
        match encoder.encode_at(&yuv, Timestamp::from_millis(millis)) {
            Ok(encoded) => {
                let bytes = encoded.to_vec();
                if !bytes.is_empty() {
                    let _ = out.try_send(
                        TimedVideoFrame::builder()
                            .data(bytes)
                            .timestamp(ticks)
                            .build(),
                    );
                }
            }
            Err(e) => super::note(&format!("video encoding: {e}")),
        }
        *last = Some(Instant::now());
    }
}

/// The best step for a source: a camera in a group is a small tile; a screen is read in full.
fn best(source: Source, group: bool) -> usize {
    match source {
        Source::Camera if group => GROUP_CAMERA,
        _ => 0,
    }
}

/// The time now in the call's 90 kHz video clock, and in milliseconds, both from one start for
/// every picture this computer sends, so a new camera or a screen carries on where the last left.
fn clock() -> (u32, u64) {
    static START: OnceLock<Instant> = OnceLock::new();
    let at = START.get_or_init(Instant::now).elapsed();
    ((at.as_micros() * 9 / 100) as u32, at.as_millis() as u64)
}

/// A camera or a screen being read. Dropping it stops it.
pub struct Capture {
    stop: Arc<AtomicBool>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The cameras there are, by name. On a Mac only once the camera is allowed: asking sooner
/// would ask the person for it while they only look at Settings.
pub fn cameras() -> Vec<String> {
    #[cfg(target_os = "macos")]
    if !nokhwa::nokhwa_check() {
        return Vec::new();
    }
    nokhwa::query(nokhwa::utils::ApiBackend::Auto)
        .map(|found| found.iter().map(|c| c.human_name()).collect())
        .unwrap_or_default()
}

/// Turns the camera on, feeding `pictures`: `name` names one, else the first there is. `preview`
/// shows what it sends, mirrored as a mirror shows it. Fails, saying why, when there is no camera
/// or it won't open; the first time on a Mac it waits for the person to allow it.
pub fn open_camera(
    name: Option<String>,
    preview: rune::Pixels,
    pictures: Pictures,
) -> Result<Capture, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let stopped = stop.clone();
    std::thread::Builder::new()
        .name("call-camera".into())
        .spawn(move || {
            let camera = match start(name.as_deref()) {
                Ok(camera) => camera,
                Err(why) => {
                    let _ = ready_tx.send(Err(why));
                    return;
                }
            };
            let _ = ready_tx.send(Ok(()));
            capture(camera, pictures, preview, stopped);
        })
        .map_err(|e| format!("the camera thread didn't start: {e}"))?;
    ready_rx
        .recv_timeout(Duration::from_secs(60))
        .map_err(|_| "the camera didn't open".to_owned())??;
    Ok(Capture { stop })
}

/// Opens the camera, asking for the Mac's permission first.
fn start(name: Option<&str>) -> Result<nokhwa::Camera, String> {
    use nokhwa::pixel_format::RgbAFormat;
    use nokhwa::utils::{
        ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType,
        Resolution,
    };
    #[cfg(target_os = "macos")]
    {
        let (granted_tx, granted_rx) = std::sync::mpsc::channel();
        nokhwa::nokhwa_initialize(move |granted| {
            let _ = granted_tx.send(granted);
        });
        if !granted_rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or(false)
        {
            return Err("the camera isn't allowed: allow it in System Settings, Privacy".into());
        }
    }
    let found = nokhwa::query(ApiBackend::Auto).map_err(|e| format!("no camera was found: {e}"))?;
    let index = name
        .and_then(|name| found.iter().find(|c| c.human_name() == name))
        .or_else(|| found.first())
        .map(|c| c.index().clone())
        .unwrap_or(CameraIndex::Index(0));
    let (longest, _) = STEPS[0];
    let near = |format| {
        RequestedFormat::new::<RgbAFormat>(RequestedFormatType::Closest(CameraFormat::new(
            Resolution::new(longest as u32, (longest * 9 / 16) as u32),
            format,
            30,
        )))
    };
    let mut camera = nokhwa::Camera::new(index.clone(), near(FrameFormat::MJPEG))
        .or_else(|_| nokhwa::Camera::new(index.clone(), near(FrameFormat::NV12)))
        .or_else(|_| {
            nokhwa::Camera::new(
                index,
                RequestedFormat::new::<RgbAFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
            )
        })
        .map_err(|e| format!("the camera won't open: {e}"))?;
    camera
        .open_stream()
        .map_err(|e| format!("the camera won't start: {e}"))?;
    Ok(camera)
}

fn capture(
    mut camera: nokhwa::Camera,
    pictures: Pictures,
    preview: rune::Pixels,
    stop: Arc<AtomicBool>,
) {
    use nokhwa::pixel_format::RgbAFormat;
    while !stop.load(Ordering::Relaxed) {
        let Ok(frame) = camera.frame() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        // The camera may run faster than a call sends; the pictures between go undecoded.
        if !pictures.due(Source::Camera) {
            continue;
        }
        let Ok(image) = frame.decode_image::<RgbAFormat>() else {
            continue;
        };
        show(&preview, &image, true);
        pictures.send(Source::Camera, &image);
    }
    let _ = camera.stop_stream();
}

/// Shows a picture, small, in `preview`; mirrored for a camera, as a mirror shows a face.
fn show(preview: &rune::Pixels, picture: &RgbaImage, mirrored: bool) {
    let (w, h) = (picture.width(), picture.height());
    let scale = (PREVIEW.0 as f32 / w as f32)
        .min(PREVIEW.1 as f32 / h as f32)
        .min(1.0);
    let (pw, ph) = (
        ((w as f32 * scale) as u32).max(1),
        ((h as f32 * scale) as u32).max(1),
    );
    let mut small = image::imageops::thumbnail(picture, pw, ph);
    if mirrored {
        image::imageops::flip_horizontal_in_place(&mut small);
    }
    preview.set(pw, ph, small.into_raw());
}

/// The screens there are to share: an id and a name for each, the main one first.
pub fn screens() -> Vec<(u32, String)> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let Ok(mut monitors) = xcap::Monitor::all() else {
            return Vec::new();
        };
        monitors.sort_by_key(|m| !m.is_primary().unwrap_or(false));
        monitors
            .iter()
            .filter_map(|m| {
                let name = m
                    .friendly_name()
                    .or_else(|_| m.name())
                    .unwrap_or_else(|_| "Screen".to_owned());
                Some((m.id().ok()?, name))
            })
            .collect()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Vec::new()
}

/// Starts reading a screen, feeding `pictures`: `id` names one, else the main one. `preview`
/// shows what it sends. This app's own windows stay out of the pictures on a Mac. Fails, saying
/// why, when the screen can't be read; the first time on a Mac the person is asked to allow it.
pub fn share_screen(
    id: Option<u32>,
    preview: rune::Pixels,
    pictures: Pictures,
) -> Result<Capture, String> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let stopped = stop.clone();
        std::thread::Builder::new()
            .name("call-screen".into())
            .spawn(move || {
                let (recorder, frames) = match record(id) {
                    Ok(recording) => recording,
                    Err(why) => {
                        let _ = ready_tx.send(Err(why));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                read_screen(&frames, &pictures, &preview, &stopped);
                let _ = recorder.stop();
            })
            .map_err(|e| format!("the screen thread didn't start: {e}"))?;
        ready_rx
            .recv_timeout(Duration::from_secs(60))
            .map_err(|_| "the screen can't be read".to_owned())??;
        Ok(Capture { stop })
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (id, preview, pictures);
        Err("sharing the screen isn't supported here".to_owned())
    }
}

/// Starts recording the screen `id` names, else the main one.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn record(
    id: Option<u32>,
) -> Result<(xcap::VideoRecorder, std::sync::mpsc::Receiver<xcap::Frame>), String> {
    use xcap::{OutputSize, VideoRecorderOptions};
    let refused = |e: xcap::XCapError| {
        if cfg!(target_os = "macos") {
            format!(
                "the screen can't be recorded: allow it in System Settings, Privacy & Security ({e})"
            )
        } else {
            format!("the screen can't be recorded: {e}")
        }
    };
    let monitors = xcap::Monitor::all().map_err(refused)?;
    let monitor = id
        .and_then(|id| monitors.iter().find(|m| m.id().ok() == Some(id)))
        .or_else(|| monitors.iter().find(|m| m.is_primary().unwrap_or(false)))
        .or_else(|| monitors.first())
        .ok_or("there is no screen to share")?;
    let options = VideoRecorderOptions::default()
        .fps(FPS as u32)
        .output_size(OutputSize::Logical)
        .captures_cursor(true)
        .excludes_own_windows(true);
    let (recorder, frames) = monitor
        .video_recorder_with_options(options)
        .map_err(refused)?;
    recorder.start().map_err(refused)?;
    Ok((recorder, frames))
}

/// Sends the screen's pictures as they change, and the last one again now and then while it
/// doesn't.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn read_screen(
    frames: &std::sync::mpsc::Receiver<xcap::Frame>,
    pictures: &Pictures,
    preview: &rune::Pixels,
    stop: &AtomicBool,
) {
    use std::sync::mpsc::RecvTimeoutError;
    let mut last: Option<RgbaImage> = None;
    // The last picture hasn't gone yet.
    let mut fresh = false;
    let mut sent: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        match frames.recv_timeout(EVERY) {
            Ok(frame) => {
                if let Some(picture) = RgbaImage::from_raw(frame.width, frame.height, frame.raw) {
                    last = Some(picture);
                    fresh = true;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        let Some(picture) = &last else {
            continue;
        };
        let again = sent.is_none_or(|at| at.elapsed() >= RESEND) || pictures.wants_keyframe();
        if !(fresh || again) || !pictures.due(Source::Screen) {
            continue;
        }
        if fresh {
            show(preview, picture, false);
        }
        pictures.send(Source::Screen, picture);
        fresh = false;
        sent = Some(Instant::now());
    }
}

/// An H.264 encoder as WhatsApp's calls take it: Baseline, in real time, held to `bitrate`.
pub fn encoder(source: Source, bitrate: u32) -> Result<Encoder, openh264::Error> {
    let (usage, camera) = match source {
        Source::Camera => (UsageType::CameraVideoRealTime, true),
        Source::Screen => (UsageType::ScreenContentRealTime, false),
    };
    let config = EncoderConfig::new()
        .usage_type(usage)
        // Made for a camera's pictures; the encoder would turn them off for a screen anyway.
        .adaptive_quantization(camera)
        .background_detection(camera)
        .profile(Profile::Baseline)
        .rate_control_mode(RateControlMode::Bitrate)
        .bitrate(BitRate::from_bps(bitrate))
        .max_frame_rate(FrameRate::from_hz(FPS))
        // A whole picture every two seconds, so someone joining late sees something soon.
        .intra_frame_period(IntraFramePeriod::from_num_frames(30));
    Encoder::with_api_config(OpenH264API::from_source(), config)
}

/// Makes a call's place for incoming pictures. Each person sending one gets a decoder and a
/// picture; `shown` hears of each new one, by who sends it (`None` in a call with one person).
/// `stuck` asks the sender for a whole picture when one can't be decoded.
pub fn incoming(
    shown: impl Fn(Option<String>, rune::Pixels) + Send + 'static,
    stuck: impl Fn() + Send + 'static,
) -> Incoming {
    let (tx, rx) = async_channel::bounded::<VideoFrame>(16);
    let _ = std::thread::Builder::new()
        .name("call-pictures".into())
        .spawn(move || {
            let mut decoders: HashMap<Option<String>, (Decoder, rune::Pixels)> = HashMap::new();
            let mut asked: Option<Instant> = None;
            while let Ok(frame) = rx.recv_blocking() {
                let who = frame.sender.as_ref().map(|jid| jid.to_string());
                if !decoders.contains_key(&who) {
                    let Ok(decoder) = Decoder::with_api_config(
                        OpenH264API::from_source(),
                        openh264::decoder::DecoderConfig::new(),
                    ) else {
                        continue;
                    };
                    let pixels = rune::Pixels::new();
                    shown(who.clone(), pixels.clone());
                    decoders.insert(who.clone(), (decoder, pixels));
                }
                let Some((decoder, pixels)) = decoders.get_mut(&who) else {
                    continue;
                };
                match decoder.decode(&frame.data) {
                    Ok(Some(yuv)) => {
                        let (w, h) = yuv.dimensions();
                        let mut rgba = vec![0u8; w * h * 4];
                        yuv.write_rgba8(&mut rgba);
                        let (rgba, w, h) = rotated(rgba, w, h, frame.orientation);
                        pixels.set(w as u32, h as u32, rgba);
                    }
                    Ok(None) => {}
                    Err(_) => {
                        // A picture that won't decode means one was lost: ask for a whole one,
                        // once a second at most.
                        if asked.is_none_or(|at| at.elapsed() > Duration::from_secs(1)) {
                            asked = Some(Instant::now());
                            stuck();
                        }
                    }
                }
            }
        });
    Incoming(tx)
}

/// The size a picture is sent at, keeping its shape: its longest side at most `longest`, its
/// shorter at most 9/16 of that, and both even, as the encoder needs. A smaller picture keeps
/// its size.
fn fitted(w: usize, h: usize, longest: usize) -> (usize, usize) {
    let shortest = longest * 9 / 16;
    let (long, short) = if w >= h { (w, h) } else { (h, w) };
    let scale = (longest as f32 / long as f32)
        .min(shortest as f32 / short as f32)
        .min(1.0);
    // The nearest even size when it shrinks; when it doesn't, at most its own.
    let even = |side: usize| {
        if scale >= 1.0 {
            (side & !1).max(2)
        } else {
            (((side as f32 * scale) / 2.0).round() as usize * 2).max(2)
        }
    };
    (even(w), even(h))
}

/// Turns a picture upright: the sender says how many quarter turns clockwise it needs.
fn rotated(rgba: Vec<u8>, w: usize, h: usize, quarters: u8) -> (Vec<u8>, usize, usize) {
    let quarters = quarters % 4;
    if quarters == 0 {
        return (rgba, w, h);
    }
    let (nw, nh) = if quarters % 2 == 1 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; rgba.len()];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = match quarters {
                1 => (h - 1 - y, x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (y, w - 1 - x),
            };
            let (s, d) = ((y * w + x) * 4, (dy * nw + dx) * 4);
            out[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    (out, nw, nh)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture: red on the left half, blue on the right.
    fn halves(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, _| {
            if x < w / 2 {
                image::Rgba([220, 40, 40, 255])
            } else {
                image::Rgba([40, 60, 220, 255])
            }
        })
    }

    /// What decoding `frames` leaves on screen.
    fn decode_all(frames: &[Vec<u8>]) -> Option<(usize, usize, Vec<u8>)> {
        let mut decoder = Decoder::with_api_config(
            OpenH264API::from_source(),
            openh264::decoder::DecoderConfig::new(),
        )
        .ok()?;
        let mut last = None;
        for frame in frames {
            if let Ok(Some(yuv)) = decoder.decode(frame) {
                let (w, h) = yuv.dimensions();
                let mut rgba = vec![0u8; w * h * 4];
                yuv.write_rgba8(&mut rgba);
                last = Some((w, h, rgba));
            }
        }
        last
    }

    #[test]
    fn a_picture_survives_encoding_and_decoding_as_a_call_carries_it() {
        for source in [Source::Camera, Source::Screen] {
            let (w, h) = (320usize, 240usize);
            let picture = halves(w as u32, h as u32);
            let mut encoder = encoder(source, STEPS[2].1).expect("an encoder");
            let mut frames = Vec::new();
            for i in 0..3 {
                let yuv = YUVBuffer::from_rgba8_source(RgbaSliceU8::new(picture.as_raw(), (w, h)));
                let at = Timestamp::from_millis(i * 66);
                frames.push(encoder.encode_at(&yuv, at).expect("it encodes").to_vec());
            }
            // Annex-B, starting with a start code, the first carrying the parameter sets.
            assert!(frames[0].starts_with(&[0, 0, 0, 1]));
            let (dw, dh, rgba) = decode_all(&frames).expect("it decodes");
            assert_eq!((dw, dh), (w, h));
            let at = |x: usize, y: usize| &rgba[(y * w + x) * 4..(y * w + x) * 4 + 3];
            let (left, right) = (at(40, 120), at(280, 120));
            assert!(left[0] > 150 && left[2] < 100, "red stays red: {left:?}");
            assert!(
                right[2] > 150 && right[0] < 100,
                "blue stays blue: {right:?}"
            );
        }
    }

    #[test]
    fn pictures_go_out_timed_and_shrunk_to_the_step_the_line_takes() {
        let (pictures, outgoing) = Pictures::new(Source::Camera, false);
        let timed = outgoing.timed_frames().expect("a timed stream");
        pictures.send(Source::Camera, &halves(1920, 1080));
        let first = timed.try_recv().expect("a picture went");
        // Sent at the first step, 960 across, and decodable as that.
        let (w, h, _) = decode_all(std::slice::from_ref(&first.data)).expect("it decodes");
        assert_eq!((w, h), (960, 540));
        // A picture from a source that isn't on goes nowhere.
        pictures.send(Source::Screen, &halves(640, 360));
        assert!(timed.try_recv().is_err());
        // The screen takes over: the next is due at once and is a whole picture.
        pictures.switch(Source::Screen);
        assert!(!pictures.due(Source::Camera));
        std::thread::sleep(EVERY);
        assert!(pictures.due(Source::Screen));
        pictures.send(Source::Screen, &halves(640, 360));
        let second = timed.try_recv().expect("the screen's picture went");
        assert!(second.timestamp.wrapping_sub(first.timestamp) > 0);
        assert!(decode_all(&[second.data]).is_some(), "it starts whole");
    }

    #[test]
    fn the_ladder_steps_down_on_loss_and_climbs_back_once_pictures_arrive_whole() {
        let start = Instant::now();
        let mut ladder = Ladder::new(0, start);
        assert_eq!(ladder.step(start), FIRST, "it starts a step under the best");
        let later = start + CLIMB_AFTER;
        assert_eq!(ladder.step(later), 0, "then climbs to 720p");
        ladder.lost(40, later);
        assert_eq!(ladder.step(later), 1);
        // The same bad stretch, reported again at once, is one step.
        ladder.lost(40, later + Duration::from_millis(500));
        assert_eq!(ladder.step(later), 1);
        ladder.lost(40, later + DOWN_AT_MOST_EVERY);
        assert_eq!(ladder.step(later + DOWN_AT_MOST_EVERY), 2);
        // A little loss holds it there; it climbs only once loss stops and the hold is over.
        let quiet = later + DOWN_AT_MOST_EVERY + HOLD_AFTER_LOSS;
        ladder.lost(10, quiet);
        assert_eq!(ladder.step(quiet + Duration::from_secs(1)), 2);
        assert_eq!(ladder.step(quiet + CLIMB_AFTER), 1);
        // The bottom is the bottom.
        let mut ladder = Ladder::new(0, start);
        for i in 0..10 {
            ladder.down(start + DOWN_AT_MOST_EVERY * i);
        }
        assert_eq!(ladder.step(start), STEPS.len() - 1);
    }

    #[test]
    fn a_groups_camera_stays_small_but_its_screen_goes_to_720p() {
        let start = Instant::now();
        let mut ladder = Ladder::new(best(Source::Camera, true), start);
        assert_eq!(ladder.step(start + CLIMB_AFTER * 4), GROUP_CAMERA);
        ladder.set_best(best(Source::Screen, true), start + CLIMB_AFTER * 4);
        assert_eq!(ladder.step(start + CLIMB_AFTER * 5), 0);
    }

    #[test]
    fn a_large_picture_is_sent_at_720p_at_most_with_even_sides() {
        assert_eq!(fitted(1281, 721, 1280), (1280, 720));
        assert_eq!(fitted(2560, 1600, 1280), (1152, 720), "a 16:10 screen");
        assert_eq!(
            fitted(1080, 1920, 1280),
            (720, 1280),
            "a screen on its side"
        );
        assert_eq!(fitted(1920, 1080, 640), (640, 360));
        assert_eq!(
            fitted(320, 240, 1280),
            (320, 240),
            "a small one keeps its size"
        );
    }

    #[test]
    fn the_preview_is_a_mirror_for_a_camera_only() {
        let preview = rune::Pixels::new();
        show(&preview, &halves(4, 2), true);
        let (w, _, rgba) = preview.to_rgba().expect("a preview");
        assert_eq!(w, 4);
        assert_eq!(&rgba[0..4], &[40, 60, 220, 255], "blue on the left now");
        show(&preview, &halves(4, 2), false);
        let (_, _, rgba) = preview.to_rgba().expect("a preview");
        assert_eq!(&rgba[0..4], &[220, 40, 40, 255], "a screen as it is");
    }

    #[test]
    fn a_sideways_picture_is_turned_upright() {
        // 2×1: a red pixel, then a blue one.
        let rgba = vec![255, 0, 0, 255, 0, 0, 255, 255];
        let (turned, w, h) = rotated(rgba.clone(), 2, 1, 1);
        assert_eq!((w, h), (1, 2));
        assert_eq!(
            &turned[0..4],
            &[255, 0, 0, 255],
            "red on top after a clockwise turn"
        );
        let (back, w, h) = rotated(turned, 1, 2, 3);
        assert_eq!((w, h, back), (2, 1, rgba.clone()));
        let (half, _, _) = rotated(rgba, 2, 1, 2);
        assert_eq!(&half[0..4], &[0, 0, 255, 255]);
    }
}
