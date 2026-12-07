//! Who an address belongs to: hidden addresses matched to phone numbers, and phone numbers
//! looked up on WhatsApp.

use std::sync::Arc;
use std::time::Duration;

use rune::AppHandle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::{sleep, timeout};
use whatsapp_rust::Jid;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore_binary::JidExt;

use crate::model::{State, Update};

use super::session::Session;
use super::{LOOKUP_TIMEOUT, Settle};

/// How many hidden addresses one session asks WhatsApp to name.
const RESOLVE_CAP: usize = 100;

impl Session {
    /// Records that a hidden address stands for a phone number. Gives the update that says
    /// so, the first time.
    pub(super) fn learn(&mut self, hidden: &str, phone: &str) -> Option<Update> {
        if hidden == phone {
            return None;
        }
        self.aliases.insert(hidden.to_owned(), phone.to_owned());
        self.handed.remove(hidden).then(|| Update::Alias {
            from: hidden.to_owned(),
            to: phone.to_owned(),
        })
    }

    /// The address the app uses for a person: their phone number's, whenever it is known.
    pub(super) async fn person(&mut self, jid: &Jid, alt: Option<&Jid>) -> String {
        let hidden = jid.to_non_ad_string();
        let id = if !jid.is_lid() {
            hidden
        } else if let Some(phone) = alt.filter(|a| a.is_pn()) {
            let id = phone.to_non_ad_string();
            let update = self.learn(&hidden, &id);
            self.emit(update.into_iter().collect());
            id
        } else if let Some(id) = self.aliases.get(&hidden) {
            id.clone()
        } else if self.asked.contains(&hidden) {
            hidden
        } else {
            match self.client.get_lid_pn_entry(jid).await {
                Ok(Some(entry)) => {
                    let id = Jid::pn(&*entry.phone_number).to_string();
                    let update = self.learn(&hidden, &id);
                    self.emit(update.into_iter().collect());
                    id
                }
                _ => {
                    // Nothing on this device says who this is: ask WhatsApp, once.
                    self.asked.insert(hidden.clone());
                    self.handed.insert(hidden.clone());
                    let _ = self.resolve.send(jid.to_non_ad());
                    hidden
                }
            }
        };
        if let Ok(mut wire) = self.shared.wire.lock() {
            wire.insert(id.clone(), jid.to_non_ad());
        }
        id
    }

    pub(super) async fn address(&mut self, text: &str) -> Option<String> {
        let jid = text.parse::<Jid>().ok()?;
        Some(self.person(&jid, None).await)
    }

    /// A chat's address: a group's own, or the person's.
    pub(super) async fn chat(&mut self, jid: &Jid, alt: Option<&Jid>) -> String {
        if jid.is_group() {
            jid.to_non_ad_string()
        } else {
            self.person(jid, alt).await
        }
    }
}

/// Asks WhatsApp which phone numbers hidden addresses stand for, a few at a time.
pub(super) async fn resolve(
    client: Arc<Client>,
    mut hidden: UnboundedReceiver<Jid>,
    learned: UnboundedSender<(Jid, Jid)>,
) {
    let mut asked = 0;
    while let Some(first) = hidden.recv().await {
        let mut batch = vec![first];
        while batch.len() < 20
            && let Ok(next) = hidden.try_recv()
        {
            batch.push(next);
        }
        if asked >= RESOLVE_CAP {
            continue;
        }
        asked += batch.len();
        if let Ok(Ok(found)) =
            timeout(LOOKUP_TIMEOUT, client.contacts().get_user_info(&batch)).await
        {
            for (jid, info) in found {
                if let Some(phone) = info.pn_jid.filter(|p| p.is_pn()) {
                    let _ = learned.send((jid, phone));
                }
            }
        }
        sleep(Duration::from_secs(3)).await;
    }
}

/// Asks whether a phone number is on WhatsApp.
pub(super) async fn find(client: Arc<Client>, handle: AppHandle<State>, number: String) {
    let failed = {
        let (handle, number) = (handle.clone(), number.clone());
        Settle::new(move || handle.update(move |s, _| s.find_failed(&number)))
    };
    let asked = Jid::pn(number.as_str());
    let answer = timeout(
        LOOKUP_TIMEOUT,
        client
            .contacts()
            .is_on_whatsapp(std::slice::from_ref(&asked)),
    )
    .await;
    // Otherwise dropping `failed` says so.
    if let Ok(Ok(found)) = answer {
        let id = found.into_iter().find(|r| r.is_registered).map(|r| {
            r.pn_jid
                .or_else(|| r.jid.is_pn().then_some(r.jid))
                .unwrap_or(asked)
                .to_non_ad_string()
        });
        failed.defuse();
        handle.update(move |s, _| s.found(&number, id));
    }
}
