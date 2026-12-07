//! Calls: the offers that ring here, the one call in progress, and what ends it. One person or
//! a group, voice or video. The window hears of each step through [`State`]'s call methods; the
//! sound runs in [`super::audio`], the pictures in [`super::video`].
//!
//! One call at a time. An offer that comes during a call is declined, as a phone that is busy
//! does.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::AppHandle;
use tokio::time::timeout;
use whatsapp_rust::CallError;
use whatsapp_rust::prelude::*;
use whatsapp_rust::voip::{CallEvent, CallHandle, KeyframeUrgency, VideoUpgradeToken};
use whatsapp_rust::wacore::types::call::VideoState;
use whatsapp_rust::wacore::types::call::{CallAction, IncomingCall};
use whatsapp_rust::wacore_binary::JidExt;

use crate::calls::Ended;
use crate::model::State;

use super::audio::{self, CallAudio, Choice};
use super::send::address;
use super::video::{self, Camera, Incoming, Outgoing};
use super::{Settle, Shared, note};

/// How long an outgoing call rings before it gives up, as WhatsApp's own does.
const RING_FOR: Duration = Duration::from_secs(60);
/// How long setting a call up may take before it counts as failed.
const SETUP: Duration = Duration::from_secs(30);

/// The offers ringing here and the call in progress, for one connection.
#[derive(Default)]
pub(super) struct Calls {
    /// Offers ringing here, by call id.
    ringing: HashMap<String, IncomingCall>,
    /// The call in progress.
    active: Option<Active>,
    /// An outgoing call is being placed and has no id yet.
    placing: bool,
    /// The person hung up while the call was being placed.
    cancelled: bool,
}

impl Calls {
    pub(super) fn busy(&self) -> bool {
        self.active.is_some() || self.placing
    }
}

/// The call in progress and what it holds open.
struct Active {
    id: String,
    call: CallHandle,
    /// A group call: one person declining doesn't end it.
    group: bool,
    _sound: CallAudio,
    /// Where the other side's pictures go: made once, the first time the call has video.
    sink: Option<Incoming>,
    /// The camera, while this side sends pictures.
    camera: Option<Camera>,
    /// This side has sent pictures in this call, so turning the camera on again resumes them.
    sent_video: bool,
    /// The other side asked to turn video on, and this is how to say yes.
    asked: Option<VideoUpgradeToken>,
    /// The camera the person chose, for turning it on later.
    camera_name: Option<String>,
}

/// The call in progress, as the parts that ask for keyframes and decode pictures reach it. Set
/// once the call has a handle.
type Slot = Arc<Mutex<Option<CallHandle>>>;

/// Where the other side's pictures go: each sender's picture reaches the window as it first
/// arrives, and a picture that won't decode asks for a whole one.
fn sink(handle: &AppHandle<State>, slot: &Slot) -> Incoming {
    let handle = handle.clone();
    let slot = slot.clone();
    video::incoming(
        move |who, pixels| handle.update(move |s, _| s.call_picture(who, pixels)),
        move || {
            if let Some(call) = slot.lock().ok().and_then(|c| c.clone()) {
                call.request_peer_keyframe(KeyframeUrgency::Coalesced);
            }
        },
    )
}

/// Turns the camera on, and shows the window what it sends.
async fn camera(
    handle: &AppHandle<State>,
    name: Option<String>,
) -> Result<(Outgoing, Camera), String> {
    let preview = rune::Pixels::new();
    let opened = {
        let preview = preview.clone();
        tokio::task::spawn_blocking(move || video::open_camera(name, preview))
            .await
            .map_err(|_| "the camera didn't open".to_owned())?
    }?;
    handle.update(move |s, _| s.call_preview(Some(preview)));
    Ok(opened)
}

/// An offer came in: it rings, unless this account is in a call already. `chat` is the caller's
/// chat, as the app names it, and `group` the group's for a group call.
pub(super) async fn offered(
    client: Arc<Client>,
    handle: AppHandle<State>,
    shared: Arc<Shared>,
    chat: String,
    group: Option<String>,
    incoming: IncomingCall,
) {
    let CallAction::Offer {
        call_id, is_video, ..
    } = &incoming.action
    else {
        return;
    };
    let (id, video) = (call_id.clone(), *is_video);
    let busy = shared.calls.lock().map(|c| c.busy()).unwrap_or(true);
    if busy {
        let _ = timeout(SETUP, client.voip().reject(&incoming)).await;
        let chat = group.unwrap_or(chat);
        handle.update(move |s, _| s.call_missed(&chat, &id, video));
        return;
    }
    if let Ok(mut calls) = shared.calls.lock() {
        calls.ringing.insert(id.clone(), incoming);
    }
    handle.update(move |s, _| s.call_ringing(&id, &chat, group.as_deref(), video));
}

/// The caller hung up, or another of this account's devices answered: it stops ringing here.
pub(super) fn stopped_ringing(handle: &AppHandle<State>, shared: &Shared, id: &str, ended: Ended) {
    let was = shared
        .calls
        .lock()
        .ok()
        .and_then(|mut calls| calls.ringing.remove(id));
    if was.is_some() {
        let id = id.to_owned();
        handle.update(move |s, _| s.call_over(&id, ended));
    }
}

/// Answers an offer ringing here, with the camera on when `with_video`: the sound opens and the
/// call starts.
pub(super) async fn answer(
    client: Arc<Client>,
    handle: AppHandle<State>,
    shared: Arc<Shared>,
    id: String,
    choice: Choice,
    with_video: bool,
) {
    let Some(incoming) = shared
        .calls
        .lock()
        .ok()
        .and_then(|mut calls| calls.ringing.remove(&id))
    else {
        return;
    };
    let offered_video = matches!(incoming.action, CallAction::Offer { is_video: true, .. });
    let group = incoming.group.is_some()
        || matches!(
            &incoming.action,
            CallAction::Offer {
                group_jid: Some(_),
                ..
            }
        );
    let fail = |handle: &AppHandle<State>, id: &str, why: String| {
        let id = id.to_owned();
        handle.update(move |s, _| s.call_over(&id, Ended::Failed(why)));
    };
    let (mic, speaker, sound) = match audio::open(&choice) {
        Ok(opened) => opened,
        Err(why) => {
            let _ = timeout(SETUP, client.voip().reject(&incoming)).await;
            return fail(&handle, &id, why);
        }
    };
    let slot: Slot = Arc::default();
    // A video call answered with voice still shows the other side's pictures.
    let incoming_sink = offered_video.then(|| sink(&handle, &slot));
    let mut camera_on = None;
    if with_video && offered_video {
        match camera(&handle, choice.camera.clone()).await {
            Ok(opened) => camera_on = Some(opened),
            Err(why) => note(&format!("the camera didn't open: {why}")),
        }
    }
    let voip = client.voip();
    let accept = |opus: bool| {
        let builder = voip.accept(&incoming);
        let builder = if opus {
            builder.audio_opus(mic.clone(), speaker.clone())
        } else {
            builder.audio(mic.clone(), speaker.clone())
        };
        match (&camera_on, &incoming_sink) {
            (Some((source, _)), Some(sink)) => builder.video(source.clone(), sink.clone()),
            _ => builder,
        }
    };
    // Opus is asked for first: MLOW loses the start of what the other side says. A caller
    // that offers only MLOW is answered in it.
    let mut answered = timeout(SETUP, accept(true).start()).await;
    if matches!(answered, Ok(Err(CallError::AudioFormatNotOffered(_)))) {
        answered = timeout(SETUP, accept(false).start()).await;
    }
    match answered {
        Ok(Ok(call)) => {
            if let Ok(mut slot) = slot.lock() {
                *slot = Some(call.clone());
            }
            let sent_video = camera_on.is_some();
            if let Ok(mut calls) = shared.calls.lock() {
                calls.active = Some(Active {
                    id: id.clone(),
                    call: call.clone(),
                    group,
                    _sound: sound,
                    sink: incoming_sink,
                    camera: camera_on.map(|(_, camera)| camera),
                    sent_video,
                    asked: None,
                    camera_name: choice.camera.clone(),
                });
            }
            handle.update({
                let id = id.clone();
                move |s, _| s.call_answered(&id)
            });
            watch(handle, shared, id, call, slot, false).await;
        }
        failed => {
            let why = match failed {
                Ok(Err(e)) => e.to_string(),
                _ => "answering took too long".to_owned(),
            };
            note(&format!("answering a call failed: {why}"));
            handle.update(move |s, _| s.call_preview(None));
            fail(&handle, &id, why);
        }
    }
}

/// Declines an offer ringing here.
pub(super) async fn decline(
    client: Arc<Client>,
    handle: AppHandle<State>,
    shared: Arc<Shared>,
    id: String,
) {
    let incoming = shared
        .calls
        .lock()
        .ok()
        .and_then(|mut calls| calls.ringing.remove(&id));
    if let Some(incoming) = incoming {
        let _ = timeout(SETUP, client.voip().reject(&incoming)).await;
    }
    handle.update(move |s, _| s.call_over(&id, Ended::Declined));
}

/// Calls a person, or everyone in a group, with the camera on when `with_video`: the sound
/// opens, the offer goes out, and it rings until someone answers, it is declined, or a minute
/// passes.
pub(super) async fn place(
    client: Arc<Client>,
    handle: AppHandle<State>,
    shared: Arc<Shared>,
    chat: String,
    choice: Choice,
    with_video: bool,
) {
    let fail = |handle: &AppHandle<State>, why: String| {
        handle.update(move |s, _| {
            s.call_preview(None);
            s.call_over("", Ended::Failed(why));
        });
    };
    let Some(peer) = shared.wire(&chat).or_else(|| address(&chat)) else {
        return fail(&handle, "this chat can't be called".to_owned());
    };
    {
        let Ok(mut calls) = shared.calls.lock() else {
            return;
        };
        if calls.busy() {
            return fail(&handle, "a call is already going".to_owned());
        }
        calls.placing = true;
        calls.cancelled = false;
    }
    let slot: Slot = Arc::default();
    let placed = async {
        let (mic, speaker, sound) = audio::open(&choice)?;
        let (video, camera_on) = if with_video {
            let (source, camera_on) = camera(&handle, choice.camera.clone()).await?;
            (Some((source, sink(&handle, &slot))), Some(camera_on))
        } else {
            (None, None)
        };
        let voip = client.voip();
        let started = if peer.is_group() {
            let mut builder = voip.group_call_by_id(&peer).audio_opus(mic, speaker);
            if let Some((source, sink)) = &video {
                builder = builder.video(source.clone(), sink.clone());
            }
            timeout(SETUP, builder.start()).await
        } else {
            let mut builder = voip.call(&peer).audio_opus(mic, speaker);
            if let Some((source, sink)) = &video {
                builder = builder.video(source.clone(), sink.clone());
            }
            timeout(SETUP, builder.start()).await
        };
        let call = started
            .map_err(|_| "calling took too long".to_owned())?
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((call, sound, video.map(|(_, sink)| sink), camera_on))
    }
    .await;
    let (call, sound, incoming_sink, camera_on) = match placed {
        Ok(placed) => placed,
        Err(why) => {
            if let Ok(mut calls) = shared.calls.lock() {
                calls.placing = false;
            }
            note(&format!("a call failed: {why}"));
            return fail(&handle, why);
        }
    };
    if let Ok(mut slot) = slot.lock() {
        *slot = Some(call.clone());
    }
    let id = call.call_id().to_owned();
    let sent_video = camera_on.is_some();
    let cancelled = match shared.calls.lock() {
        Ok(mut calls) => {
            calls.placing = false;
            calls.active = Some(Active {
                id: id.clone(),
                call: call.clone(),
                group: peer.is_group(),
                _sound: sound,
                sink: incoming_sink,
                camera: camera_on,
                sent_video,
                asked: None,
                camera_name: choice.camera.clone(),
            });
            calls.cancelled
        }
        Err(_) => true,
    };
    handle.update({
        let id = id.clone();
        move |s, _| s.call_placed(&id)
    });
    if cancelled {
        let _ = call.terminate().await;
    }
    watch(handle, shared, id, call, slot, true).await;
}

/// Ends the call in progress, or stops one being placed.
pub(super) async fn hang_up(shared: Arc<Shared>) {
    let call = match shared.calls.lock() {
        Ok(mut calls) => {
            if calls.placing {
                calls.cancelled = true;
            }
            calls.active.as_ref().map(|a| a.call.clone())
        }
        Err(_) => None,
    };
    if let Some(call) = call {
        let _ = call.terminate().await;
    }
}

pub(super) async fn mute(shared: Arc<Shared>, muted: bool) {
    let call = shared
        .calls
        .lock()
        .ok()
        .and_then(|calls| calls.active.as_ref().map(|a| a.call.clone()));
    if let Some(call) = call
        && call.set_muted(muted).await.is_err()
    {
        note("muting failed");
    }
}

/// Turns this side's camera on in the call in progress, or off. On, it answers the other side's
/// request for video when there is one, resumes this side's pictures when they were sent before,
/// and else asks to turn the call into a video call.
pub(super) async fn set_camera(handle: AppHandle<State>, shared: Arc<Shared>, on: bool) {
    let Some((call, sink_ready, asked, sent, name)) =
        shared.calls.lock().ok().and_then(|mut calls| {
            let active = calls.active.as_mut()?;
            Some((
                active.call.clone(),
                active.sink.clone(),
                if on { active.asked.take() } else { None },
                active.sent_video,
                active.camera_name.clone(),
            ))
        })
    else {
        return;
    };
    if !on {
        let _ = call.stop_video().await;
        if let Ok(mut calls) = shared.calls.lock()
            && let Some(active) = calls.active.as_mut()
        {
            active.camera = None;
        }
        handle.update(|s, _| s.call_preview(None));
        return;
    }
    let (source, camera_on) = match camera(&handle, name).await {
        Ok(opened) => opened,
        Err(why) => {
            note(&format!("the camera didn't open: {why}"));
            handle.update(move |s, _| s.call_camera_failed(&why));
            return;
        }
    };
    let slot: Slot = Arc::new(Mutex::new(Some(call.clone())));
    let sink = sink_ready.unwrap_or_else(|| sink(&handle, &slot));
    let done = match asked {
        Some(token) => call.accept_video(token, source, sink.clone()).await,
        None if sent => call.resume_video(source, sink.clone()).await,
        None => call.start_video(source, sink.clone()).await,
    };
    match done {
        Ok(()) => {
            if let Ok(mut calls) = shared.calls.lock()
                && let Some(active) = calls.active.as_mut()
            {
                active.camera = Some(camera_on);
                active.sink = Some(sink);
                active.sent_video = true;
            }
        }
        Err(e) => {
            note(&format!("turning video on failed: {e}"));
            let why = e.to_string();
            handle.update(move |s, _| {
                s.call_preview(None);
                s.call_camera_failed(&why);
            });
        }
    }
}

/// Follows a call until it ends: its sound connecting, its failures, its pictures and who is in
/// it, and for an outgoing call, no answer within a minute. Then the devices close and the window
/// hears how it ended.
async fn watch(
    handle: AppHandle<State>,
    shared: Arc<Shared>,
    id: String,
    call: CallHandle,
    _slot: Slot,
    outgoing: bool,
) {
    // If the connection ends with the call, the window still hears that it ended.
    let lost = {
        let (handle, id) = (handle.clone(), id.clone());
        Settle::new(move || handle.update(move |s, _| s.call_over(&id, Ended::Lost)))
    };
    let connected = Arc::new(AtomicBool::new(false));
    let failure: Arc<Mutex<Option<String>>> = Arc::default();
    if let Some(mut events) = call.take_events() {
        let (handle, shared_events, id, call, connected, failure) = (
            handle.clone(),
            shared.clone(),
            id.clone(),
            call.clone(),
            connected.clone(),
            failure.clone(),
        );
        shared.spawn(async move {
            while let Ok(event) = events.recv().await {
                let why = match event {
                    CallEvent::MediaConnected => {
                        connected.store(true, Ordering::Relaxed);
                        let id = id.clone();
                        handle.update(move |s, _| s.call_connected(&id));
                        continue;
                    }
                    CallEvent::VideoKeyframeNeeded => {
                        if let Ok(calls) = shared_events.calls.lock()
                            && let Some(camera) =
                                calls.active.as_ref().and_then(|a| a.camera.as_ref())
                        {
                            camera.keyframe();
                        }
                        continue;
                    }
                    CallEvent::PeerVideoStateChanged {
                        state,
                        upgrade_token,
                        source,
                        ..
                    } => {
                        peer_video(
                            &handle,
                            &shared_events,
                            state,
                            upgrade_token,
                            source.to_string(),
                        );
                        continue;
                    }
                    CallEvent::GroupUpdated(update) => {
                        let people: Vec<(String, String)> = update
                            .participants
                            .iter()
                            .map(|p| {
                                let who = p.pn.as_ref().unwrap_or(&p.jid).to_non_ad_string();
                                (who, p.state.clone().unwrap_or_default())
                            })
                            .collect();
                        handle.update(move |s, _| s.call_people(people));
                        continue;
                    }
                    CallEvent::RelayAllocateFailed(code) => {
                        format!("the call server refused ({code})")
                    }
                    CallEvent::RelayAllocateTimedOut => "the call server didn't answer".to_owned(),
                    CallEvent::MediaSetupFailed(why) => why,
                    CallEvent::RelayReconnectTimedOut => "the connection was lost".to_owned(),
                    _ => continue,
                };
                note(&format!("call: {why}"));
                if let Ok(mut failure) = failure.lock() {
                    *failure = Some(why);
                }
                let _ = call.terminate().await;
            }
        });
    }
    // An outgoing call nobody answers ends after a while.
    if outgoing {
        let (call, connected) = (call.clone(), connected.clone());
        shared.spawn(async move {
            tokio::time::sleep(RING_FOR).await;
            if !connected.load(Ordering::Relaxed) {
                let _ = call.terminate().await;
            }
        });
    }
    call.wait_ended().await;
    if let Ok(mut calls) = shared.calls.lock()
        && calls.active.as_ref().is_some_and(|a| a.id == id)
    {
        // Dropping it closes the microphone, the speaker and the camera.
        calls.active = None;
    }
    let ended = match failure.lock().ok().and_then(|mut f| f.take()) {
        Some(why) => Ended::Failed(why),
        None if connected.load(Ordering::Relaxed) => Ended::Done,
        None if outgoing => Ended::NoAnswer,
        None => Ended::Done,
    };
    lost.defuse();
    handle.update(move |s, _| s.call_over(&id, ended));
}

/// The other side's video changed: they ask to turn it on, they turned it on, or off.
fn peer_video(
    handle: &AppHandle<State>,
    shared: &Shared,
    state: VideoState,
    token: Option<VideoUpgradeToken>,
    who: String,
) {
    match state {
        VideoState::UpgradeRequest | VideoState::UpgradeRequestV2 => {
            if let Ok(mut calls) = shared.calls.lock()
                && let Some(active) = calls.active.as_mut()
            {
                active.asked = token;
            }
            handle.update(|s, _| s.call_video_asked(true));
        }
        VideoState::UpgradeCancel | VideoState::UpgradeCancelByTimeout => {
            if let Ok(mut calls) = shared.calls.lock()
                && let Some(active) = calls.active.as_mut()
            {
                active.asked = None;
            }
            handle.update(|s, _| s.call_video_asked(false));
        }
        VideoState::Stopped | VideoState::Disabled => {
            handle.update(move |s, _| s.call_picture_gone(&who));
        }
        _ => {}
    }
}

/// The other side declined an outgoing call: it ends here. A device that is only busy or can't
/// decrypt the offer isn't a decline: the person's other devices keep ringing.
pub(super) async fn declined(handle: AppHandle<State>, shared: Arc<Shared>, id: String) {
    let call = shared.calls.lock().ok().and_then(|calls| {
        calls
            .active
            .as_ref()
            .filter(|a| a.id == id && !a.group)
            .map(|a| a.call.clone())
    });
    if let Some(call) = call {
        handle.update({
            let id = id.clone();
            move |s, _| s.call_declined(&id)
        });
        let _ = call.terminate().await;
    }
}
