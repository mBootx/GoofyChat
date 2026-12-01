use crate::{
    api::{is_blocked, member_ids},
    auth::user_for_token,
    friends, presence,
    state::{AppState, GroupCall, PendingCall, RING_TIMEOUT},
};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    response::Response,
};
use proto::{CallAction, CallSignal, ClientEvent, ServerEvent, User};
use std::time::{Duration, Instant};
use tokio::{sync::mpsc, time::timeout};

pub async fn handler(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(64 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |socket| run(state, socket))
}

fn parse(frame: Message) -> Option<ClientEvent> {
    match frame {
        Message::Text(text) => serde_json::from_str(&text).ok(),
        _ => None,
    }
}

async fn push(socket: &mut WebSocket, event: &ServerEvent) -> bool {
    let Ok(text) = serde_json::to_string(event) else {
        return false;
    };
    let sent = timeout(Duration::from_secs(15), socket.send(Message::Text(text.into()))).await;
    matches!(sent, Ok(Ok(())))
}

const SILENCE: Duration = Duration::from_secs(90);

async fn run(state: AppState, mut socket: WebSocket) {
    // The token travels in the first frame so it never appears in proxy logs.
    let Ok(Some(Ok(first))) = timeout(Duration::from_secs(10), socket.recv()).await else {
        return;
    };
    let Some(ClientEvent::Auth { token, version }) = parse(first) else {
        return;
    };
    if crate::version::refused(&state, Some(&version)) {
        let _ = push(&mut socket, &ServerEvent::Outdated).await;
        return;
    }
    let Ok(user) = user_for_token(&state, &token).await else {
        return;
    };

    let (tx, mut rx) = mpsc::channel::<ServerEvent>(64);
    {
        let mut sockets = state.sockets.lock().unwrap();
        let list = sockets.entry(user.id).or_default();
        list.retain(|t| !t.is_closed());
        // Bound the number of devices per account.
        if list.len() >= 8 {
            list.remove(0);
        }
        list.push(tx.clone());
    }
    if !push(&mut socket, &ServerEvent::Ready).await {
        return;
    }
    let ringing: Vec<ServerEvent> = state
        .calls
        .lock()
        .unwrap()
        .values()
        .filter(|c| c.to == user.id && c.at.elapsed() < RING_TIMEOUT)
        .map(|c| ServerEvent::Call { from: c.from.clone(), signal: c.signal.clone() })
        .collect();
    for event in ringing {
        let _ = tx.try_send(event);
    }
    // 0.8.1: the group calls under way in the user's conversations ("Rejoindre").
    let ongoing: Vec<(i64, proto::GroupCallInfo)> =
        state.group_calls.lock().unwrap().iter().map(|(&conv, c)| (conv, c.info())).collect();
    for (conversation_id, call) in ongoing {
        if member_ids(&state, conversation_id).await.is_ok_and(|m| m.contains(&user.id)) {
            let _ = tx.try_send(ServerEvent::GroupCall { conversation_id, call: Some(call), ended: None });
        }
    }
    // The map now holds the only sender: removing it there closes this socket.
    drop(tx);

    // Counts towards presence from `active: true` until `active: false` or close.
    let mut active = false;
    // Neither deadline is reset by outgoing events.
    let mut deadline = tokio::time::Instant::now() + SILENCE;
    let mut recheck = tokio::time::interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            outgoing = rx.recv() => {
                let Some(event) = outgoing else { break };
                if !push(&mut socket, &event).await { break }
            }
            _ = recheck.tick() => {
                // A deleted or expired session closes the socket.
                if user_for_token(&state, &token).await.is_err() { break }
            }
            _ = tokio::time::sleep_until(deadline) => break,
            incoming = socket.recv() => {
                let Some(Ok(frame)) = incoming else { break };
                deadline = tokio::time::Instant::now() + SILENCE;
                if matches!(frame, Message::Close(_)) { break }
                match parse(frame) {
                    Some(ClientEvent::Ping) => {
                        if !push(&mut socket, &ServerEvent::Pong).await { break }
                    }
                    Some(ClientEvent::Call { signal }) => {
                        if call_allowed(&state, user.id, &signal).await {
                            relay(&state, &user, signal).await
                        }
                    }
                    Some(ClientEvent::Active { active: now }) => {
                        if now && !active {
                            presence::activate(&state, user.id).await;
                        } else if !now && active {
                            presence::deactivate(&state, user.id);
                        }
                        active = now;
                    }
                    Some(ClientEvent::Typing { conversation_id }) => {
                        typing(&state, user.id, conversation_id).await
                    }
                    _ => {}
                }
            }
        }
    }
    drop(rx);
    let gone = match state.sockets.lock().unwrap().get_mut(&user.id) {
        Some(list) => {
            list.retain(|t| !t.is_closed());
            list.is_empty()
        }
        None => true,
    };
    // The last device went: its group calls lose it.
    if gone {
        leave_group_calls(&state, &user).await;
    }
    if active {
        presence::deactivate(&state, user.id);
    }
}

/// Calls in a one-to-one conversation need the two to be friends: a locked conversation
/// relays nothing, except the signals that end a call already under way.
pub async fn call_allowed(state: &AppState, from: i64, signal: &CallSignal) -> bool {
    if matches!(signal.action, CallAction::Hangup | CallAction::Reject) {
        return true;
    }
    let found: Result<Option<(bool,)>, _> = sqlx::query_as("SELECT is_group FROM conversations WHERE id = ?")
        .bind(signal.conversation_id)
        .fetch_optional(&state.db)
        .await;
    let Ok(Some((is_group,))) = found else { return false };
    if is_group {
        return true;
    }
    let Ok(members) = member_ids(state, signal.conversation_id).await else { return false };
    match members.iter().find(|&&m| m != from) {
        Some(&other) => matches!(friends::are_friends(state, from, other).await, Ok(true)),
        None => false,
    }
}

async fn typing(state: &AppState, from: i64, conversation_id: i64) {
    if !state.allow(from.to_string(), "typing", 10, Duration::from_secs(10)) {
        return;
    }
    let Ok(members) = member_ids(state, conversation_id).await else {
        return;
    };
    if !members.contains(&from) {
        return;
    }
    for &to in members.iter().filter(|&&id| id != from) {
        if matches!(is_blocked(state, from, to).await, Ok(false)) {
            state.send(&[to], &ServerEvent::Typing { conversation_id, user_id: from });
        }
    }
}

/// Forwards call ringing and hangup to the other member of a one-to-one conversation, or
/// within a group conversation's call. SDP offers/answers, ICE candidates and screen-share
/// stream ids travel end-to-end as Olm to-device messages and are never relayed here.
pub(crate) async fn relay(state: &AppState, from: &User, signal: CallSignal) {
    if matches!(signal.action, CallAction::Offer | CallAction::Answer | CallAction::Ice | CallAction::Screen) {
        return;
    }
    if signal.call_id.len() > 64
        || !state.allow(from.id.to_string(), "signal", 120, Duration::from_secs(10))
    {
        return;
    }
    let Ok(members) = member_ids(state, signal.conversation_id).await else {
        return;
    };
    if !members.contains(&from.id) {
        return;
    }
    let found: Result<Option<(bool,)>, _> = sqlx::query_as("SELECT is_group FROM conversations WHERE id = ?")
        .bind(signal.conversation_id)
        .fetch_optional(&state.db)
        .await;
    if matches!(found, Ok(Some((true,)))) {
        return relay_group(state, from, &members, signal).await;
    }
    if members.len() != 2 {
        return;
    }
    let Some(&to) = members.iter().find(|&&id| id != from.id) else {
        return;
    };
    if !matches!(is_blocked(state, from.id, to).await, Ok(false)) {
        return;
    }
    {
        let mut calls = state.calls.lock().unwrap();
        calls.retain(|_, c| c.at.elapsed() < RING_TIMEOUT);
        match signal.action {
            CallAction::Invite => {
                // One ringing call per caller.
                calls.retain(|_, c| c.from.id != from.id);
                calls.insert(
                    signal.call_id.clone(),
                    PendingCall { from: from.clone(), to, signal: signal.clone(), at: Instant::now() },
                );
            }
            CallAction::Accept | CallAction::Reject | CallAction::Hangup => {
                if calls
                    .get(&signal.call_id)
                    .is_some_and(|c| c.from.id == from.id || c.to == from.id)
                {
                    calls.remove(&signal.call_id);
                }
            }
            _ => {}
        }
    }
    let answered = matches!(signal.action, CallAction::Accept | CallAction::Reject);
    let event = ServerEvent::Call { from: from.clone(), signal };
    state.send(&[to], &event);
    // Tell the user's other devices to stop ringing.
    if answered {
        state.send(&[from.id], &event);
    }
}

/// The members of a group, other than `from`, that `from` may reach (no block either way).
async fn reachable(state: &AppState, from: i64, members: &[i64]) -> Vec<i64> {
    let mut out = Vec::new();
    for &m in members.iter().filter(|&&m| m != from) {
        if matches!(is_blocked(state, from, m).await, Ok(false)) {
            out.push(m);
        }
    }
    out
}

fn group_signal(call_id: String, conversation_id: i64, action: CallAction, video: bool, payload: serde_json::Value) -> CallSignal {
    CallSignal { call_id, conversation_id, action, video, payload, to: None, group: true }
}

/// 0.8.1: tells every member of the group who is in its call now (none: it ended, with
/// its summary since 0.8.2).
async fn announce_group_call(state: &AppState, conversation_id: i64, ended: Option<proto::GroupCallEnded>) {
    let call = state.group_calls.lock().unwrap().get(&conversation_id).map(|c| c.info());
    if let Ok(members) = member_ids(state, conversation_id).await {
        state.send(&members, &ServerEvent::GroupCall { conversation_id, call, ended });
    }
}

/// 0.8.1: someone in the call rings one member again (who refused or missed it).
async fn ring_again(state: &AppState, from: &User, members: &[i64], conv: i64, target: i64) {
    let ongoing = {
        let calls = state.group_calls.lock().unwrap();
        calls
            .get(&conv)
            .filter(|c| c.participants.contains(&from.id) && !c.participants.contains(&target))
            .map(|c| (c.call_id.clone(), c.video))
    };
    let Some((call_id, video)) = ongoing else { return };
    if !members.contains(&target)
        || !matches!(is_blocked(state, from.id, target).await, Ok(false))
        || !state.allow(from.id.to_string(), "ring-again", 10, Duration::from_secs(60))
    {
        return;
    }
    let ring = group_signal(call_id, conv, CallAction::Invite, video, serde_json::json!({ "again": true }));
    state.send(&[target], &ServerEvent::Call { from: from.clone(), signal: ring });
}

/// Group calls are a mesh. Invite rings every member and opens the call; Accept joins it,
/// and the participants already in it then send an offer to the newcomer (so two offers
/// never cross); Offer, Answer and ICE go to the one participant in `to`; Hangup leaves,
/// and the last one out stops the ringing everywhere.
async fn relay_group(state: &AppState, from: &User, members: &[i64], mut signal: CallSignal) {
    signal.group = true;
    let conv = signal.conversation_id;
    let event = |s: CallSignal| ServerEvent::Call { from: from.clone(), signal: s };
    match signal.action {
        CallAction::Invite if signal.to.is_some() => {
            ring_again(state, from, members, conv, signal.to.unwrap_or_default()).await;
        }
        CallAction::Invite => {
            let ongoing = {
                let mut calls = state.group_calls.lock().unwrap();
                match calls.get(&conv) {
                    Some(c) if c.participants.contains(&from.id) => return,
                    Some(c) => Some((c.call_id.clone(), c.video)),
                    None => {
                        calls.insert(conv, GroupCall::new(signal.call_id.clone(), signal.video, from.id));
                        None
                    }
                }
            };
            match ongoing {
                // A call is already under way here: the caller is told to join it.
                Some((call_id, video)) => {
                    let join = group_signal(call_id, conv, CallAction::Invite, video, serde_json::json!({ "ongoing": true }));
                    state.send(&[from.id], &event(join));
                }
                None => {
                    let to = reachable(state, from.id, members).await;
                    state.send(&to, &event(signal));
                    announce_group_call(state, conv, None).await;
                }
            }
        }
        CallAction::Accept => {
            let joined = {
                let mut calls = state.group_calls.lock().unwrap();
                match calls.get_mut(&conv).filter(|c| c.call_id == signal.call_id) {
                    None => Err("ended"),
                    Some(c) if c.participants.contains(&from.id) => return,
                    Some(c) if c.participants.len() >= proto::GROUP_CALL_MAX => Err("full"),
                    Some(c) => {
                        let others = c.participants.clone();
                        c.join(from.id);
                        Ok(others)
                    }
                }
            };
            match joined {
                Ok(others) => {
                    let to = reachable(state, from.id, &others).await;
                    state.send(&to, &event(signal.clone()));
                    // The user's other devices stop ringing.
                    state.send(&[from.id], &event(signal));
                    announce_group_call(state, conv, None).await;
                }
                Err(reason) => {
                    let action = if reason == "full" { CallAction::Reject } else { CallAction::Hangup };
                    let no = group_signal(signal.call_id, conv, action, signal.video, serde_json::json!({ "reason": reason }));
                    state.send(&[from.id], &event(no));
                }
            }
        }
        // Only the user's other devices hear of a refusal.
        CallAction::Reject => state.send(&[from.id], &event(signal)),
        CallAction::Hangup => {
            let (rest, ended) = {
                let mut calls = state.group_calls.lock().unwrap();
                let Some(c) = calls.get_mut(&conv).filter(|c| c.call_id == signal.call_id) else { return };
                if !c.participants.contains(&from.id) {
                    return;
                }
                c.participants.retain(|&p| p != from.id);
                c.left = Some(from.id);
                let rest = c.participants.clone();
                let ended = rest.is_empty().then(|| c.ended(from.id));
                if rest.is_empty() {
                    calls.remove(&conv);
                }
                (rest, ended)
            };
            let to = if rest.is_empty() { reachable(state, from.id, members).await } else { rest };
            state.send(&to, &event(signal));
            announce_group_call(state, conv, ended).await;
        }
        CallAction::Offer | CallAction::Answer | CallAction::Ice | CallAction::Screen => {}
    }
}

/// A user whose last device disconnected leaves every group call they were in.
pub(crate) async fn leave_group_calls(state: &AppState, user: &User) {
    type Left = (i64, String, Vec<i64>, Option<proto::GroupCallEnded>);
    let left: Vec<Left> = {
        let mut calls = state.group_calls.lock().unwrap();
        let mut left = Vec::new();
        calls.retain(|&conv, c| {
            if !c.participants.contains(&user.id) {
                return true;
            }
            c.participants.retain(|&p| p != user.id);
            // Offline: the call line falls to the last one who hung up, if anyone did.
            let ended = if c.participants.is_empty() { c.left.map(|last| c.ended(last)) } else { None };
            left.push((conv, c.call_id.clone(), c.participants.clone(), ended));
            !c.participants.is_empty()
        });
        left
    };
    for (conv, call_id, rest, ended) in left {
        let to = if rest.is_empty() { member_ids(state, conv).await.unwrap_or_default() } else { rest };
        let signal = group_signal(call_id, conv, CallAction::Hangup, false, serde_json::json!({ "reason": "offline" }));
        state.send(&to, &ServerEvent::Call { from: user.clone(), signal });
        announce_group_call(state, conv, ended).await;
    }
}
