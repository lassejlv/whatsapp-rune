//! What the other side sees of this account: that it is typing or recording a voice message in
//! a chat, and whether it is online.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, sleep_until};
use whatsapp_rust::Jid;
use whatsapp_rust::prelude::*;

use super::{Shared, Typed};

/// "Typing" is said again this often while the draft keeps changing, and taken back after
/// this long without a change.
const TYPING_EVERY: Duration = Duration::from_secs(5);
const TYPING_IDLE: Duration = Duration::from_secs(6);
/// "Recording audio" is taken back after this long unless the window says it again, which it
/// does every ten seconds while it records.
const RECORDING_IDLE: Duration = Duration::from_secs(25);

/// What the other side was last told about one chat.
struct Saying {
    to: Jid,
    /// When it was said.
    said: Instant,
    /// When it is taken back unless said again.
    lapse: Instant,
    /// "Recording audio" rather than "typing".
    recording: bool,
}

/// Tells the other side when this account is typing or recording a voice message: said once,
/// repeated while it goes on, and taken back when it rests or ends.
pub(super) async fn typing(
    client: Arc<Client>,
    shared: Arc<Shared>,
    mut typed: UnboundedReceiver<Typed>,
) {
    let mut current: Option<Saying> = None;
    loop {
        let lapse = current.as_ref().map(|c| c.lapse);
        tokio::select! {
            typed = typed.recv() => match typed {
                None => return,
                Some(Typed::Sent) => current = None,
                Some(Typed::Key(chat)) => {
                    let Some(to) = shared.wire(&chat) else { continue };
                    let now = Instant::now();
                    let said = match &current {
                        Some(c) if c.to == to && !c.recording && now.duration_since(c.said) < TYPING_EVERY => c.said,
                        _ => {
                            if let Some(old) = current.take().filter(|c| c.to != to) {
                                let _ = client.chatstate().send_paused(&old.to).await;
                            }
                            let _ = client.chatstate().send_composing(&to).await;
                            now
                        }
                    };
                    current = Some(Saying { to, said, lapse: now + TYPING_IDLE, recording: false });
                }
                Some(Typed::Recording(chat)) => {
                    let Some(to) = shared.wire(&chat) else { continue };
                    if let Some(old) = current.take().filter(|c| c.to != to) {
                        let _ = client.chatstate().send_paused(&old.to).await;
                    }
                    let _ = client.chatstate().send_recording(&to).await;
                    let now = Instant::now();
                    current = Some(Saying { to, said: now, lapse: now + RECORDING_IDLE, recording: true });
                }
                Some(Typed::Stopped(chat)) => {
                    let Some(to) = shared.wire(&chat) else { continue };
                    if current.as_ref().is_some_and(|c| c.to == to) {
                        current = None;
                    }
                    let _ = client.chatstate().send_paused(&to).await;
                }
            },
            _ = async {
                match lapse {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(old) = current.take() {
                    let _ = client.chatstate().send_paused(&old.to).await;
                }
            }
        }
    }
}

pub(super) async fn show_presence(client: &Client, available: bool) {
    let presence = client.presence();
    let _ = if available {
        presence.set_available().await
    } else {
        presence.set_unavailable().await
    };
}
