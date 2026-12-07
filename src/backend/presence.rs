//! What the other side sees of this account: that it is typing in a chat, and whether it is
//! online.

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

/// Tells the other side when this account is typing: said once, repeated while the draft
/// keeps changing, and taken back when it rests.
pub(super) async fn typing(
    client: Arc<Client>,
    shared: Arc<Shared>,
    mut typed: UnboundedReceiver<Typed>,
) {
    // The chat being typed in, when "typing" was last said, and when it lapses.
    let mut current: Option<(Jid, Instant, Instant)> = None;
    loop {
        let lapse = current.as_ref().map(|c| c.2);
        tokio::select! {
            typed = typed.recv() => match typed {
                None => return,
                Some(Typed::Sent) => current = None,
                Some(Typed::Key(chat)) => {
                    let Some(to) = shared.wire(&chat) else { continue };
                    let now = Instant::now();
                    let said = match &current {
                        Some((at, said, _)) if *at == to && now.duration_since(*said) < TYPING_EVERY => *said,
                        _ => {
                            if let Some((old, ..)) = current.take().filter(|c| c.0 != to) {
                                let _ = client.chatstate().send_paused(&old).await;
                            }
                            let _ = client.chatstate().send_composing(&to).await;
                            now
                        }
                    };
                    current = Some((to, said, now + TYPING_IDLE));
                }
            },
            _ = async {
                match lapse {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some((to, ..)) = current.take() {
                    let _ = client.chatstate().send_paused(&to).await;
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
