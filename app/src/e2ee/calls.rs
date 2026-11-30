//! E2EE step 5 (docs/plan-e2ee.md): WebRTC SDP offers/answers, ICE candidates and
//! screen-share notices travel end-to-end as Olm to-device messages so the server can
//! never swap DTLS fingerprints or inspect candidate addresses.
//!
//! Signals queued within a short tick (an offer followed by local ICE candidates) are
//! encrypted and posted together in one batch, preserving FIFO order.

use super::{claim, crypto_error, devices_of, locked, need, post_envelopes, ready, save, NOT_READY};
use crate::{js, Ctx};
use crypto::identity::PeerDevice;
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use futures_channel::oneshot;
use proto::User;
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
};

struct Queued {
    peer_id: i64,
    signal: String,
    done: oneshot::Sender<Result<(), String>>,
}

thread_local! {
    static OUTBOX: RefCell<VecDeque<Queued>> = const { RefCell::new(VecDeque::new()) };
    static DRAINING: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn reset() {
    OUTBOX.with(|q| q.borrow_mut().clear());
    DRAINING.with(|d| d.set(false));
}

/// Sends `signal` (`proto::CallSignal` JSON) over Olm to `peer_id`'s verified devices.
pub async fn send_signal(ctx: Ctx, peer_id: i64, signal: String) -> Result<(), String> {
    if !ready() {
        return Err(NOT_READY.into());
    }
    if peer_id <= 0 {
        return Err("Correspondant introuvable.".into());
    }
    let (tx, rx) = oneshot::channel();
    OUTBOX.with(|q| q.borrow_mut().push_back(Queued { peer_id, signal, done: tx }));
    if !DRAINING.with(|d| d.replace(true)) {
        spawn_forever(drain_loop(ctx));
    }
    rx.await.unwrap_or_else(|_| Err("Appel interrompu.".into()))
}

async fn drain_loop(ctx: Ctx) {
    loop {
        // Coalesces an SDP offer/answer with the local ICE candidates gathered right after it.
        gloo_timers::future::TimeoutFuture::new(15).await;
        let batch: Vec<Queued> = OUTBOX.with(|q| q.borrow_mut().drain(..).collect());
        if batch.is_empty() {
            DRAINING.with(|d| d.set(false));
            if !OUTBOX.with(|q| q.borrow().is_empty()) && !DRAINING.with(|d| d.replace(true)) {
                continue;
            }
            return;
        }
        send_batch(ctx, batch).await;
    }
}

async fn send_batch(ctx: Ctx, batch: Vec<Queued>) {
    let lock = locked().await;
    let _guard = lock.lock().await;

    let mut by_peer: HashMap<i64, Result<Vec<PeerDevice>, String>> = HashMap::new();
    for item in &batch {
        if !by_peer.contains_key(&item.peer_id) {
            by_peer.insert(item.peer_id, devices_of(ctx, item.peer_id).await);
        }
    }

    let mut all_devices: Vec<PeerDevice> = Vec::new();
    for found in by_peer.values().flatten() {
        for dev in found {
            if !all_devices.iter().any(|d| d.address() == dev.address()) {
                all_devices.push(dev.clone());
            }
        }
    }

    let to_claim = need(|k| k.call_devices_to_claim(&all_devices)).unwrap_or_default();
    let claimed = match claim(ctx, &to_claim).await {
        Ok(c) => c,
        Err(err) => {
            for item in batch {
                let _ = item.done.send(Err(err.clone()));
            }
            return;
        }
    };

    let mut envelopes = Vec::new();
    let mut waiters = Vec::new();
    for item in batch {
        match by_peer.get(&item.peer_id) {
            Some(Err(err)) => {
                let _ = item.done.send(Err(err.clone()));
            }
            Some(Ok(devices)) if devices.is_empty() => {
                let _ = item
                    .done
                    .send(Err("Votre correspondant n'a pas encore activé le chiffrement.".into()));
            }
            Some(Ok(devices)) => match need(|k| k.encrypt_call(devices, &claimed, item.signal)) {
                Ok(Ok(envs)) => {
                    envelopes.extend(envs);
                    waiters.push(item.done);
                }
                Ok(Err(e)) => {
                    let _ = item.done.send(Err(crypto_error(e)));
                }
                Err(msg) => {
                    let _ = item.done.send(Err(msg));
                }
            },
            None => {
                let _ = item.done.send(Err("Correspondant introuvable.".into()));
            }
        }
    }

    let _ = save().await;
    if envelopes.is_empty() {
        for done in waiters {
            let _ = done.send(Ok(()));
        }
        return;
    }
    let outcome = post_envelopes(ctx, &envelopes).await;
    for done in waiters {
        let _ = done.send(outcome.clone());
    }
}

fn lookup_user(ctx: Ctx, id: i64) -> User {
    if let Some(session) = ctx.session.peek().as_ref().filter(|s| s.user.id == id) {
        return session.user.clone();
    }
    if let Some(friend) = ctx.friends.peek().iter().find(|f| f.user.id == id) {
        return friend.user.clone();
    }
    if let Some(member) = ctx.conversations.peek().iter().flat_map(|c| c.members.iter()).find(|u| u.id == id) {
        return member.clone();
    }
    User { id, display_name: "Correspondant".into(), ..Default::default() }
}

/// Forwards Olm-decrypted call signals to `bridge.js` in arrival order.
pub(super) fn deliver(ctx: Ctx, signals: Vec<(i64, String)>) {
    for (sender_id, signal) in signals {
        let user = lookup_user(ctx, sender_id);
        if let Ok(from_json) = serde_json::to_string(&user) {
            js::deliver_call_signal(&from_json, &signal);
        }
    }
}
