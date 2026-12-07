//! A call's pictures: this computer's camera, encoded as the H.264 a call carries, and the
//! pictures that come in, decoded into one image for each person who sends one.
//!
//! WhatsApp sends H.264 Constrained Baseline, 15 frames a second in its compatible mode. The
//! camera runs on a thread of its own for as long as it is on; incoming pictures decode on
//! another. Pictures reach the window as [`rune::Pixels`], which redraw without the view running.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use openh264::OpenH264API;
use openh264::decoder::Decoder;
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, IntraFramePeriod, Profile, UsageType,
};
use openh264::formats::{RgbSliceU8, YUVBuffer, YUVSource};
use whatsapp_rust::async_channel::{self, Receiver, Sender};
use whatsapp_rust::voip::{VideoFrame, VideoSink, VideoSource};

/// The widest picture sent: what the compatible mode carries well.
const WIDTH: usize = 640;
/// Pictures a second sent, as the call's clock expects of a plain source.
const FPS: f32 = 15.0;
const BITRATE: u32 = 600_000;

/// The camera's pictures, encoded, as a call takes them.
#[derive(Clone)]
pub struct Outgoing(Receiver<Vec<u8>>);

impl VideoSource for Outgoing {
    fn frames(&self) -> Receiver<Vec<u8>> {
        self.0.clone()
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

/// The camera while it is on. Dropping it turns it off.
pub struct Camera {
    stop: Arc<AtomicBool>,
    keyframe: Arc<AtomicBool>,
}

impl Camera {
    /// The next picture goes out whole, so a decoder that lost its place starts again.
    pub fn keyframe(&self) {
        self.keyframe.store(true, Ordering::Relaxed);
    }
}

impl Drop for Camera {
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

/// Turns the camera on: `name` names one, else the first there is. `preview` shows what it
/// sends, mirrored as a mirror shows it. Fails, saying why, when there is no camera or it won't
/// open; the first time on a Mac it waits for the person to allow it.
pub fn open_camera(
    name: Option<String>,
    preview: rune::Pixels,
) -> Result<(Outgoing, Camera), String> {
    let (tx, rx) = async_channel::bounded::<Vec<u8>>(4);
    let (stop, keyframe) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(true)),
    );
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let (stopped, wanted) = (stop.clone(), keyframe.clone());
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
            capture(camera, tx, preview, stopped, wanted);
        })
        .map_err(|e| format!("the camera thread didn't start: {e}"))?;
    ready_rx
        .recv_timeout(Duration::from_secs(60))
        .map_err(|_| "the camera didn't open".to_owned())??;
    Ok((Outgoing(rx), Camera { stop, keyframe }))
}

/// Opens the camera, asking for the Mac's permission first.
fn start(name: Option<&str>) -> Result<nokhwa::Camera, String> {
    use nokhwa::pixel_format::RgbFormat;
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
    let near = |format| {
        RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(CameraFormat::new(
            Resolution::new(WIDTH as u32, 480),
            format,
            30,
        )))
    };
    let mut camera = nokhwa::Camera::new(index.clone(), near(FrameFormat::MJPEG))
        .or_else(|_| nokhwa::Camera::new(index.clone(), near(FrameFormat::NV12)))
        .or_else(|_| {
            nokhwa::Camera::new(
                index,
                RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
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
    out: Sender<Vec<u8>>,
    preview: rune::Pixels,
    stop: Arc<AtomicBool>,
    keyframe: Arc<AtomicBool>,
) {
    use nokhwa::pixel_format::RgbFormat;
    let Ok(mut encoder) = encoder() else {
        super::note("the video encoder didn't start");
        return;
    };
    let every = Duration::from_secs_f32(1.0 / FPS);
    let mut last: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        let Ok(frame) = camera.frame() else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        // The camera may run faster than a call sends; the pictures between go.
        if last.is_some_and(|at| at.elapsed() < every) {
            continue;
        }
        last = Some(Instant::now());
        let Ok(image) = frame.decode_image::<RgbFormat>() else {
            continue;
        };
        let (w, h) = (image.width() as usize, image.height() as usize);
        let (rgb, w, h) = fit(image.as_raw(), w, h, WIDTH);
        preview.set(w as u32, h as u32, mirrored_rgba(&rgb, w, h));
        if keyframe.swap(false, Ordering::Relaxed) {
            encoder.force_intra_frame();
        }
        let yuv = YUVBuffer::from_rgb8_source(RgbSliceU8::new(&rgb, (w, h)));
        match encoder.encode(&yuv) {
            Ok(encoded) => {
                let bytes = encoded.to_vec();
                if !bytes.is_empty() {
                    let _ = out.try_send(bytes);
                }
            }
            Err(e) => super::note(&format!("video encoding: {e}")),
        }
    }
    let _ = camera.stop_stream();
}

/// An H.264 encoder as WhatsApp's calls take it: Baseline, made for a camera in real time.
pub fn encoder() -> Result<Encoder, openh264::Error> {
    let config = EncoderConfig::new()
        .usage_type(UsageType::CameraVideoRealTime)
        .profile(Profile::Baseline)
        .bitrate(BitRate::from_bps(BITRATE))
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

/// Scales a picture down to `widest` pixels across (keeping its shape), with even sides, as the
/// encoder needs. A narrower picture keeps its size.
fn fit(rgb: &[u8], w: usize, h: usize, widest: usize) -> (Vec<u8>, usize, usize) {
    let scale = (widest as f32 / w as f32).min(1.0);
    let (nw, nh) = (
        (((w as f32 * scale) as usize) & !1).max(2),
        (((h as f32 * scale) as usize) & !1).max(2),
    );
    if (nw, nh) == (w, h) {
        return (rgb.to_vec(), w, h);
    }
    let mut out = vec![0u8; nw * nh * 3];
    for y in 0..nh {
        let sy = (y * h / nh).min(h - 1);
        for x in 0..nw {
            let sx = (x * w / nw).min(w - 1);
            let (s, d) = ((sy * w + sx) * 3, (y * nw + x) * 3);
            out[d..d + 3].copy_from_slice(&rgb[s..s + 3]);
        }
    }
    (out, nw, nh)
}

/// RGB to RGBA, left and right swapped: the preview shows this side as a mirror does.
fn mirrored_rgba(rgb: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![255u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (s, d) = ((y * w + x) * 3, (y * w + (w - 1 - x)) * 4);
            out[d..d + 3].copy_from_slice(&rgb[s..s + 3]);
        }
    }
    out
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

/// What a decoded picture holds, for tests.
#[cfg(test)]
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture: red on the left half, blue on the right.
    fn halves(w: usize, h: usize) -> Vec<u8> {
        (0..w * h)
            .flat_map(|i| {
                if i % w < w / 2 {
                    [220, 40, 40]
                } else {
                    [40, 60, 220]
                }
            })
            .collect()
    }

    #[test]
    fn a_picture_survives_encoding_and_decoding_as_a_call_carries_it() {
        let (w, h) = (320, 240);
        let rgb = halves(w, h);
        let mut encoder = encoder().expect("an encoder");
        let mut frames = Vec::new();
        for _ in 0..3 {
            let yuv = YUVBuffer::from_rgb8_source(RgbSliceU8::new(&rgb, (w, h)));
            frames.push(encoder.encode(&yuv).expect("it encodes").to_vec());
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

    #[test]
    fn a_large_picture_is_scaled_to_the_width_a_call_sends_with_even_sides() {
        let (rgb, w, h) = fit(&halves(1281, 721), 1281, 721, WIDTH);
        assert_eq!((w, h), (640, 360));
        assert_eq!(rgb.len(), w * h * 3);
        let (_, w, h) = fit(&halves(320, 240), 320, 240, WIDTH);
        assert_eq!((w, h), (320, 240), "a small one keeps its size");
    }

    #[test]
    fn the_preview_is_a_mirror() {
        let rgba = mirrored_rgba(&halves(4, 1), 4, 1);
        assert_eq!(&rgba[0..4], &[40, 60, 220, 255], "blue on the left now");
        assert_eq!(&rgba[12..16], &[220, 40, 40, 255]);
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
