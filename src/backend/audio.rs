//! A call's sound: the system's default microphone and speaker, in the 60 ms frames of 16 kHz
//! mono a call carries. The devices run at whatever rate they run at, and sound is converted
//! both ways.
//!
//! The streams live on a thread of their own for as long as the call does: on some systems a
//! stream can't move between threads. The microphone is ducked while the other side speaks and
//! ours is quiet, so a laptop's speaker isn't sent back to them as an echo.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use whatsapp_rust::async_channel::{self, Receiver, Sender};
use whatsapp_rust::voip::{AudioSink, AudioSource};

use crate::settings::AudioDevice;

/// The rate and frame a call carries: 60 ms of 16 kHz mono.
pub const RATE: u32 = 16_000;
pub const FRAME: usize = 960;
/// Sound waits this long before it plays, so the frames arriving unevenly play evenly.
const PRIME_MS: usize = 120;
/// More waiting than this and the oldest sound goes: lateness is worse than a gap.
const MOST_MS: usize = 400;
/// The other side counts as speaking this long after their sound last played loud.
const FAR_HOLD_MS: u64 = 300;
/// How loud (RMS, 0..1) the other side must be to count as speaking.
const FAR_LOUD: f32 = 0.02;
/// What the microphone is turned down to while only the other side speaks.
const DUCKED: f32 = 0.2;

/// The microphone, as a call takes it.
#[derive(Clone)]
pub struct Mic(Receiver<Vec<i16>>);

impl AudioSource for Mic {
    fn frames(&self) -> Receiver<Vec<i16>> {
        self.0.clone()
    }
}

/// The speaker, as a call gives to it.
#[derive(Clone)]
pub struct Speaker(Sender<Vec<i16>>);

impl AudioSink for Speaker {
    fn playout(&self) -> Sender<Vec<i16>> {
        self.0.clone()
    }
}

/// The open devices. Dropping it closes them.
pub struct CallAudio {
    stop: Option<mpsc::Sender<()>>,
}

impl Drop for CallAudio {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

/// What the speaker side tells the microphone side: how loud the other person was, and when.
#[derive(Default)]
struct Far {
    level: AtomicU32,
    at_ms: AtomicU64,
}

impl Far {
    fn heard(&self, level: f32, now_ms: u64) {
        if level >= FAR_LOUD {
            self.level.store(level.to_bits(), Ordering::Relaxed);
            self.at_ms.store(now_ms, Ordering::Relaxed);
        }
    }

    /// How loud the other side is now, or 0 when they have been quiet a while.
    fn level(&self, now_ms: u64) -> f32 {
        let at = self.at_ms.load(Ordering::Relaxed);
        if at == 0 || now_ms.saturating_sub(at) > FAR_HOLD_MS {
            0.0
        } else {
            f32::from_bits(self.level.load(Ordering::Relaxed))
        }
    }
}

/// Which devices a call opens, and how.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    /// The system's ids for the chosen microphone and speaker; none for its own choice. A
    /// device that isn't there any more falls back to the system's.
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    pub reduce_echo: bool,
    /// The camera a video call turns on, by name; none for the first there is.
    pub camera: Option<String>,
}

/// The microphones and speakers there are, by the system's id and name.
pub fn devices() -> (Vec<AudioDevice>, Vec<AudioDevice>) {
    let host = cpal::default_host();
    let list = |devices: Option<Vec<cpal::Device>>| -> Vec<AudioDevice> {
        devices
            .unwrap_or_default()
            .into_iter()
            .filter_map(|device| {
                Some(AudioDevice {
                    id: device.id().ok()?.to_string(),
                    name: device.description().ok()?.name().to_owned(),
                })
            })
            .collect()
    };
    (
        list(host.input_devices().ok().map(Iterator::collect)),
        list(host.output_devices().ok().map(Iterator::collect)),
    )
}

/// The device with this id when it is there, else the system's choice.
fn chosen(host: &cpal::Host, id: Option<&str>, input: bool) -> Option<cpal::Device> {
    let wanted = id
        .and_then(|id| id.parse::<cpal::DeviceId>().ok())
        .and_then(|id| host.device_by_id(&id));
    wanted.or_else(|| {
        if input {
            host.default_input_device()
        } else {
            host.default_output_device()
        }
    })
}

/// Opens the chosen microphone and speaker. Fails, saying why, when either is missing or
/// won't open.
pub fn open(choice: &Choice) -> Result<(Mic, Speaker, CallAudio), String> {
    let (mic_tx, mic_rx) = async_channel::bounded::<Vec<i16>>(8);
    let (play_tx, play_rx) = async_channel::bounded::<Vec<i16>>(16);
    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
    let far = Arc::new(Far::default());
    let start = Instant::now();
    let choice = choice.clone();
    std::thread::Builder::new()
        .name("call-audio".into())
        .spawn(move || {
            let streams = match streams(&choice, mic_tx, play_rx, far, start) {
                Ok(streams) => streams,
                Err(why) => {
                    let _ = ready_tx.send(Err(why));
                    return;
                }
            };
            let _ = ready_tx.send(Ok(()));
            // Held until the call ends; dropping them closes the devices.
            let _ = stop_rx.recv();
            drop(streams);
        })
        .map_err(|e| format!("the sound thread didn't start: {e}"))?;
    ready_rx
        .recv()
        .map_err(|_| "the sound devices didn't open".to_owned())??;
    Ok((
        Mic(mic_rx),
        Speaker(play_tx),
        CallAudio {
            stop: Some(stop_tx),
        },
    ))
}

/// Opens the chosen microphone alone, for a voice message: the same 60 ms frames of 16 kHz mono
/// a call takes, never ducked. Call this on the thread that keeps the stream: on some systems a
/// stream can't move between threads. Dropping the stream closes the microphone.
pub(super) fn microphone(
    id: Option<&str>,
    frames: Sender<Vec<i16>>,
) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let input = chosen(&host, id, true).ok_or("no microphone was found")?;
    let config = input
        .default_input_config()
        .map_err(|e| format!("the microphone won't open: {e}"))?;
    // Nobody speaks on the other side, so nothing is ducked.
    let quiet = Arc::new(Far::default());
    let start = Instant::now();
    let stream = match config.sample_format() {
        SampleFormat::F32 => input_stream::<f32>(&input, &config, frames, quiet, start),
        SampleFormat::I16 => input_stream::<i16>(&input, &config, frames, quiet, start),
        SampleFormat::I32 => input_stream::<i32>(&input, &config, frames, quiet, start),
        SampleFormat::U16 => input_stream::<u16>(&input, &config, frames, quiet, start),
        other => Err(format!("the microphone's format ({other}) isn't supported")),
    }?;
    stream
        .play()
        .map_err(|e| format!("the microphone won't start: {e}"))?;
    Ok(stream)
}

fn streams(
    choice: &Choice,
    mic: Sender<Vec<i16>>,
    playout: Receiver<Vec<i16>>,
    far: Arc<Far>,
    start: Instant,
) -> Result<(cpal::Stream, cpal::Stream), String> {
    let host = cpal::default_host();
    let input =
        chosen(&host, choice.microphone.as_deref(), true).ok_or("no microphone was found")?;
    let output = chosen(&host, choice.speaker.as_deref(), false).ok_or("no speaker was found")?;
    // Without echo reduction the microphone never hears that the other side speaks.
    let heard = if choice.reduce_echo {
        far.clone()
    } else {
        Arc::new(Far::default())
    };
    let in_config = input
        .default_input_config()
        .map_err(|e| format!("the microphone won't open: {e}"))?;
    let out_config = output
        .default_output_config()
        .map_err(|e| format!("the speaker won't open: {e}"))?;

    let queue = Arc::new(Mutex::new(Playout::new(out_config.sample_rate())));
    feed_speaker(playout, queue.clone(), far.clone(), start);

    let input_stream = match in_config.sample_format() {
        SampleFormat::F32 => input_stream::<f32>(&input, &in_config, mic, heard, start),
        SampleFormat::I16 => input_stream::<i16>(&input, &in_config, mic, heard, start),
        SampleFormat::I32 => input_stream::<i32>(&input, &in_config, mic, heard, start),
        SampleFormat::U16 => input_stream::<u16>(&input, &in_config, mic, heard, start),
        other => Err(format!("the microphone's format ({other}) isn't supported")),
    }?;
    let output_stream = match out_config.sample_format() {
        SampleFormat::F32 => output_stream::<f32>(&output, &out_config, queue),
        SampleFormat::I16 => output_stream::<i16>(&output, &out_config, queue),
        SampleFormat::I32 => output_stream::<i32>(&output, &out_config, queue),
        SampleFormat::U16 => output_stream::<u16>(&output, &out_config, queue),
        other => Err(format!("the speaker's format ({other}) isn't supported")),
    }?;
    input_stream
        .play()
        .map_err(|e| format!("the microphone won't start: {e}"))?;
    output_stream
        .play()
        .map_err(|e| format!("the speaker won't start: {e}"))?;
    Ok((input_stream, output_stream))
}

fn input_stream<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    mic: Sender<Vec<i16>>,
    far: Arc<Far>,
    start: Instant,
) -> Result<cpal::Stream, String>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels()).max(1);
    let mut framer = Framer::new(config.sample_rate());
    let mut mono = Vec::new();
    device
        .build_input_stream::<T, _, _>(
            config.config(),
            move |data: &[T], _| {
                mono.clear();
                mono.extend(data.chunks(channels).map(|frame| {
                    frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / frame.len() as f32
                }));
                let now = start.elapsed().as_millis() as u64;
                for frame in framer.push(&mono, far.level(now)) {
                    // A full queue drops the frame: the call is behind, and a gap beats lateness.
                    let _ = mic.try_send(frame);
                }
            },
            |e| super::note(&format!("microphone: {e}")),
            None,
        )
        .map_err(|e| format!("the microphone won't open: {e}"))
}

fn output_stream<T>(
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    queue: Arc<Mutex<Playout>>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels()).max(1);
    device
        .build_output_stream::<T, _, _>(
            config.config(),
            move |data: &mut [T], _| {
                let Ok(mut queue) = queue.lock() else {
                    data.fill(T::EQUILIBRIUM);
                    return;
                };
                for frame in data.chunks_mut(channels) {
                    let sample = T::from_sample(queue.pop());
                    frame.fill(sample);
                }
            },
            |e| super::note(&format!("speaker: {e}")),
            None,
        )
        .map_err(|e| format!("the speaker won't open: {e}"))
}

/// Takes the call's frames as they arrive and queues them at the speaker's rate.
fn feed_speaker(
    playout: Receiver<Vec<i16>>,
    queue: Arc<Mutex<Playout>>,
    far: Arc<Far>,
    start: Instant,
) {
    let rate = queue.lock().map_or(48_000, |q| q.rate);
    let _ = std::thread::Builder::new()
        .name("call-speaker".into())
        .spawn(move || {
            let mut up = Resampler::new(RATE, rate);
            let mut out = Vec::new();
            while let Ok(frame) = playout.recv_blocking() {
                let samples: Vec<f32> = frame.iter().map(|s| s.to_sample::<f32>()).collect();
                far.heard(rms(&samples), start.elapsed().as_millis() as u64);
                out.clear();
                up.process(&samples, &mut out);
                if let Ok(mut queue) = queue.lock() {
                    queue.push(&out);
                }
            }
        });
}

/// What waits to play, at the speaker's rate. It fills up a little before it plays, and starts
/// over after it runs dry, so sound that arrives unevenly plays evenly.
struct Playout {
    rate: u32,
    samples: VecDeque<f32>,
    playing: bool,
}

impl Playout {
    fn new(rate: u32) -> Playout {
        Playout {
            rate,
            samples: VecDeque::new(),
            playing: false,
        }
    }

    fn ms(&self, ms: usize) -> usize {
        self.rate as usize * ms / 1000
    }

    fn push(&mut self, samples: &[f32]) {
        self.samples.extend(samples);
        let most = self.ms(MOST_MS);
        if self.samples.len() > most {
            let extra = self.samples.len() - self.ms(PRIME_MS);
            self.samples.drain(..extra);
        }
    }

    fn pop(&mut self) -> f32 {
        if !self.playing && self.samples.len() >= self.ms(PRIME_MS) {
            self.playing = true;
        }
        if !self.playing {
            return 0.0;
        }
        match self.samples.pop_front() {
            Some(sample) => sample,
            None => {
                self.playing = false;
                0.0
            }
        }
    }
}

/// Turns the microphone's sound, at its own rate, into the call's frames.
struct Framer {
    down: Resampler,
    resampled: Vec<f32>,
    pending: Vec<i16>,
    /// The microphone's level now, eased between frames so ducking doesn't click.
    gain: f32,
}

impl Framer {
    fn new(rate: u32) -> Framer {
        Framer {
            down: Resampler::new(rate, RATE),
            resampled: Vec::new(),
            pending: Vec::with_capacity(FRAME * 2),
            gain: 1.0,
        }
    }

    /// Takes mono sound at the microphone's rate; gives every whole frame it completes. `far`
    /// is how loud the other side is speaking now.
    fn push(&mut self, mono: &[f32], far: f32) -> Vec<Vec<i16>> {
        self.resampled.clear();
        self.down.process(mono, &mut self.resampled);
        // The microphone is ducked when the other side speaks and this one is quieter than
        // what plays: that is their own voice coming back.
        let near = rms(&self.resampled);
        let target = if far > 0.0 && near < far * 2.0 {
            DUCKED
        } else {
            1.0
        };
        let steps = self.resampled.len().max(1) as f32;
        let step = (target - self.gain) / steps;
        for sample in &self.resampled {
            self.gain += step;
            self.pending
                .push(i16::from_sample((sample * self.gain).clamp(-1.0, 1.0)));
        }
        let mut frames = Vec::new();
        while self.pending.len() >= FRAME {
            frames.push(self.pending.drain(..FRAME).collect());
        }
        frames
    }
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Changes sound from one rate to another: a low-pass filter where the lower rate can't carry
/// what is above it, and a straight line between neighbouring samples. Plenty for a voice.
struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Where the next output falls, from the last input sample.
    at: f64,
    last: f32,
    /// Two filters in a row: steep enough that what the lower rate can't carry doesn't fold
    /// back into the voice.
    filter: Option<[Biquad; 2]>,
    /// Filter after a rise in rate, before a fall.
    after: bool,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Resampler {
        let (from, to) = (from.max(1), to.max(1));
        let lower = from.min(to) as f32;
        let filter = (from != to).then(|| {
            let (rate, cutoff) = (from.max(to) as f32, lower * 0.42);
            [
                Biquad::low_pass(rate, cutoff),
                Biquad::low_pass(rate, cutoff),
            ]
        });
        Resampler {
            step: f64::from(from) / f64::from(to),
            at: 0.0,
            last: 0.0,
            filter,
            after: to > from,
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.step == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        let start = out.len();
        for &raw in input {
            let sample = match (&mut self.filter, self.after) {
                (Some([a, b]), false) => b.run(a.run(raw)),
                _ => raw,
            };
            while self.at <= 1.0 {
                out.push(self.last + (sample - self.last) * self.at as f32);
                self.at += self.step;
            }
            self.at -= 1.0;
            self.last = sample;
        }
        if let (Some([a, b]), true) = (&mut self.filter, self.after) {
            for sample in &mut out[start..] {
                *sample = b.run(a.run(*sample));
            }
        }
    }
}

/// A second-order low-pass filter (the RBJ cookbook's), Butterworth.
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    x: [f32; 2],
    y: [f32; 2],
}

impl Biquad {
    fn low_pass(rate: f32, cutoff: f32) -> Biquad {
        let w = 2.0 * std::f32::consts::PI * cutoff / rate;
        let alpha = w.sin() / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let cos = w.cos();
        let a0 = 1.0 + alpha;
        Biquad {
            b: [
                (1.0 - cos) / 2.0 / a0,
                (1.0 - cos) / a0,
                (1.0 - cos) / 2.0 / a0,
            ],
            a: [-2.0 * cos / a0, (1.0 - alpha) / a0],
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f32, secs: f32) -> Vec<f32> {
        (0..(rate as f32 * secs) as usize)
            .map(|n| (2.0 * std::f32::consts::PI * hz * n as f32 / rate as f32).sin() * 0.5)
            .collect()
    }

    /// How many times the sound crosses zero going up: its pitch, in whole seconds.
    fn rises(samples: &[f32]) -> usize {
        samples
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count()
    }

    #[test]
    fn a_voice_keeps_its_pitch_and_length_through_a_change_of_rate() {
        for (from, to) in [
            (48_000, RATE),
            (44_100, RATE),
            (RATE, 48_000),
            (RATE, 44_100),
        ] {
            let input = sine(from, 440.0, 1.0);
            let mut out = Vec::new();
            let mut resampler = Resampler::new(from, to);
            // In uneven pieces, as a device delivers it.
            for piece in input.chunks(437) {
                resampler.process(piece, &mut out);
            }
            let expected = to as usize;
            assert!(
                out.len().abs_diff(expected) <= 2,
                "{from}→{to}: {}",
                out.len()
            );
            assert!(
                rises(&out).abs_diff(440) <= 2,
                "{from}→{to}: {}",
                rises(&out)
            );
        }
    }

    #[test]
    fn what_the_lower_rate_cant_carry_is_filtered_out() {
        let input = sine(48_000, 12_000.0, 0.5);
        let mut out = Vec::new();
        Resampler::new(48_000, RATE).process(&input, &mut out);
        // A quarter of what came in at most, from half (a full-scale sine's RMS is 0.35 here).
        assert!(rms(&out[200..]) < 0.05, "{}", rms(&out[200..]));
    }

    #[test]
    fn the_microphone_comes_out_in_whole_frames() {
        let mut framer = Framer::new(48_000);
        let mut frames = Vec::new();
        for piece in sine(48_000, 300.0, 1.0).chunks(512) {
            frames.extend(framer.push(piece, 0.0));
        }
        assert!(frames.iter().all(|f| f.len() == FRAME));
        // 16 000 samples a second, 960 a frame.
        assert_eq!(frames.len(), 16);
    }

    #[test]
    fn the_microphone_ducks_while_only_the_other_side_speaks() {
        let quiet: Vec<f32> = sine(RATE, 300.0, 0.6).iter().map(|s| s * 0.1).collect();
        let level = |far: f32| {
            let mut framer = Framer::new(RATE);
            let frames = framer.push(&quiet, far);
            let last = frames.last().expect("a frame");
            rms(&last
                .iter()
                .map(|s| s.to_sample::<f32>())
                .collect::<Vec<_>>())
        };
        let (alone, over) = (level(0.0), level(0.3));
        assert!(over < alone * 0.5, "{over} vs {alone}");
        // Louder than the other side: this side is talking, and is heard whole.
        let mut framer = Framer::new(RATE);
        let loud = sine(RATE, 300.0, 0.6);
        let frames = framer.push(&loud, 0.05);
        let last = frames.last().unwrap();
        let level = rms(&last
            .iter()
            .map(|s| s.to_sample::<f32>())
            .collect::<Vec<_>>());
        assert!(level > 0.3, "{level}");
    }

    #[test]
    fn sound_waits_until_there_is_enough_to_play_evenly_and_late_sound_goes() {
        let mut playout = Playout::new(48_000);
        playout.push(&[0.5; 960]);
        assert_eq!(playout.pop(), 0.0, "not enough to start");
        playout.push(&vec![0.5; 48 * PRIME_MS]);
        assert_eq!(playout.pop(), 0.5);
        playout.push(&vec![0.25; 48 * 1000]);
        assert!(playout.samples.len() <= 48 * MOST_MS, "the backlog is cut");
        assert_eq!(playout.samples.back(), Some(&0.25), "keeping the newest");
    }

    #[test]
    fn the_other_side_counts_as_speaking_only_while_loud_and_recent() {
        let far = Far::default();
        assert_eq!(far.level(1_000), 0.0);
        far.heard(0.001, 1_000);
        assert_eq!(far.level(1_000), 0.0, "too quiet to count");
        far.heard(0.2, 1_000);
        assert_eq!(far.level(1_100), 0.2);
        assert_eq!(far.level(1_000 + FAR_HOLD_MS + 1), 0.0);
    }
}
