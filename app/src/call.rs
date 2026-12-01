//! Call UI: Discord-like desktop stage with participant tiles, speaking indicators, and
//! screen sharing, plus mobile/ringing call screen (contract 0.4.0 §9).

use crate::{api, js, ui, Ctx};
use dioxus::prelude::*;
use serde::Deserialize;

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CallView {
    pub state: String,
    pub video: bool,
    pub peer: String,
    pub muted: bool,
    pub camera_off: bool,
    pub message: String,
    /// Media id of the other person's profile photo.
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub peer_id: i64,
    #[serde(default)]
    pub screen_local: bool,
    #[serde(default)]
    pub screen_remote: bool,
    #[serde(default)]
    pub can_share: bool,
    #[serde(default)]
    pub speaking_local: bool,
    #[serde(default)]
    pub speaking_remote: bool,
    #[serde(default)]
    pub remote_camera: bool,
    #[serde(default)]
    pub since: i64,
    /// A group conversation's call (a mesh, see `startGroupCall` in bridge.js).
    #[serde(default)]
    pub group: bool,
    #[serde(default)]
    pub conversation: i64,
    /// Group calls: everyone else in the call.
    #[serde(default)]
    pub participants: Vec<Participant>,
    /// 0.8.2: one-to-one: the other person's microphone is off.
    #[serde(default)]
    pub remote_muted: bool,
    /// 0.8.2: a one-to-one call this device started just ended: its line to write.
    #[serde(default)]
    pub log: Option<EndedCall>,
}

/// 0.8.2: what `bridge.js` reports when a call it started ends.
#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EndedCall {
    pub conversation: i64,
    pub video: bool,
    /// 0: nobody answered.
    pub duration_ms: i64,
}

thread_local! {
    /// The group conversation whose call this device was last in (0: none), so only that
    /// device writes the call's line (`take_group_call`).
    static GROUP_CALL: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

/// Remembers the group call this device is in, from each call state.
pub fn note_group_call(view: &CallView) {
    let active = !view.state.is_empty() && view.state != "idle" && view.state != "incoming";
    if active && view.group && view.conversation > 0 {
        GROUP_CALL.with(|c| c.set(view.conversation));
    }
}

/// Whether this device was in `conversation`'s call (asked once, when it ends).
pub fn take_group_call(conversation: i64) -> bool {
    GROUP_CALL.with(|c| {
        let was = c.get() == conversation;
        if was {
            c.set(0);
        }
        was
    })
}

#[derive(Clone, Default, Deserialize, PartialEq)]
pub struct Participant {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub speaking: bool,
    #[serde(default)]
    pub camera: bool,
    #[serde(default)]
    pub connected: bool,
    /// Sharing their screen (0.8.1): shown in `remote-screen-{id}`.
    #[serde(default)]
    pub screen: bool,
    /// 0.8.2: their microphone is off.
    #[serde(default)]
    pub muted: bool,
}

/// Whose screen the group stage shows large: 0 is this user's own.
fn screen_focus(call: &CallView, chosen: Option<i64>) -> Option<i64> {
    let sharing = |id: i64| if id == 0 { call.screen_local } else { call.participants.iter().any(|p| p.id == id && p.screen) };
    chosen
        .filter(|&id| sharing(id))
        .or_else(|| call.participants.iter().find(|p| p.screen).map(|p| p.id))
        .or(if call.screen_local { Some(0) } else { None })
}

/// Group call: members of the conversation who are not in the call, to ring again.
#[component]
fn RingPanel(call: CallView, on_close: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let mut rung = use_signal(Vec::<i64>::new);
    let me = ctx.my_id();
    let members: Vec<proto::User> = ctx
        .conversations
        .read()
        .iter()
        .find(|c| c.id == call.conversation)
        .map(|c| c.members.iter().filter(|u| u.id != me && !call.participants.iter().any(|p| p.id == u.id)).cloned().collect())
        .unwrap_or_default();
    rsx! {
        div { class: "call-ring-panel",
            div { class: "call-ring-head",
                b { "Faire sonner" }
                button { class: "icon", title: "Fermer", onclick: move |_| on_close.call(()), ui::Icon { name: "hangup" } }
            }
            if members.is_empty() {
                div { class: "call-ring-empty", "Tout le monde est déjà dans l'appel." }
            }
            for user in members {
                {
                    let id = user.id;
                    let ringing = rung.read().contains(&id);
                    rsx! {
                        div { key: "{id}", class: "call-ring-row",
                            ui::UserAvatar { user: user.clone(), small: true }
                            span { class: "call-ring-name", "{user.display_name}" }
                            button { class: if ringing { "call-ring-btn done" } else { "call-ring-btn" }, disabled: ringing,
                                onclick: move |_| {
                                    js::ring_member(id as f64);
                                    rung.write().push(id);
                                    // Can ring again once this ring is over.
                                    spawn(async move {
                                        gloo_timers::future::TimeoutFuture::new(30_000).await;
                                        rung.write().retain(|&r| r != id);
                                    });
                                },
                                ui::Icon { name: "phone" }
                                if ringing { "Ça sonne…" } else { "Faire sonner" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Columns of the group call grid for `tiles` tiles.
fn group_columns(tiles: usize, wide: bool) -> usize {
    match (tiles, wide) {
        (0..=1, _) => 1,
        (2, false) => 1,
        (2..=4, _) => 2,
        (_, true) => 3,
        _ => 2,
    }
}

/// Group call screen: a tile per participant (camera or photo), speaking rings, a shared
/// screen large above the tiles, and ringing members again.
#[component]
fn GroupStage(call: CallView, wide: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let mut chosen = use_signal(|| None::<i64>);
    let mut ring_open = use_signal(|| false);
    let mut fullscreen = use_signal(|| false);
    let focus = screen_focus(&call, chosen());
    let sharers: Vec<(i64, String)> = call
        .participants
        .iter()
        .filter(|p| p.screen)
        .map(|p| (p.id, p.name.clone()))
        .chain(call.screen_local.then(|| (0, "Vous".to_string())))
        .collect();
    let sharing_now = call.screen_local;
    let toggle_share = move |_| {
        if sharing_now {
            js::stop_screen_share();
        } else {
            spawn(async move {
                if let Err(e) = js::start_screen_share().await {
                    let msg = e.as_string().unwrap_or_else(|| "Partage d'écran impossible.".into());
                    if !msg.is_empty() {
                        ctx.notify(msg);
                    }
                }
            });
        }
    };
    let toggle_fs = move |_| {
        js::toggle_fullscreen("call-stage");
        fullscreen.set(!fullscreen());
    };
    let me = ctx.session.read().as_ref().map(|s| s.user.clone());
    let me_name = me.as_ref().map(|u| u.display_name.clone()).unwrap_or_else(|| "Vous".to_string());
    let me_photo = me.as_ref().and_then(|u| u.avatar.clone());
    let title = ctx
        .conversations
        .read()
        .iter()
        .find(|c| c.id == call.conversation)
        .map(|c| c.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| call.peer.clone());
    let kind = if call.video { "Appel vidéo de groupe" } else { "Appel de groupe" };
    let show_local_cam = call.video && !call.camera_off;
    let columns = group_columns(call.participants.len() + 1, wide);
    let status = match call.state.as_str() {
        "calling" => "Ça sonne chez les membres…",
        "connecting" => "Connexion…",
        _ => "",
    };
    let count = call.participants.len() + 1;
    let class = if wide { "call stage group-call" } else { "call stage group-call full" };
    let focus_name = match focus {
        Some(0) => "Vous partagez votre écran".to_string(),
        Some(id) => {
            let name = call.participants.iter().find(|p| p.id == id).map(|p| p.name.clone()).unwrap_or_default();
            format!("Écran de {name}")
        }
        None => String::new(),
    };
    let grid_class = if focus.is_some() { "call-grid group call-strip" } else { "call-grid group" };
    let grid_style = if focus.is_some() { String::new() } else { format!("grid-template-columns: repeat({columns}, minmax(0, 1fr))") };
    rsx! {
        div { id: "call-stage", class: if focus.is_some() { format!("{class} sharing") } else { class.to_string() },
            onmounted: move |_| js::sync_call_media(),
            div { class: "call-top",
                div { class: "call-meta",
                    h2 { "{title}" }
                    span { class: "call-badge", "{kind} · {count}" }
                    if call.state == "connected" {
                        span { class: "call-timer", id: "call-timer", "data-t": "0:00" }
                    } else {
                        span { class: "call-badge", "{status}" }
                    }
                }
            }
            if let Some(id) = focus {
                div { class: "call-focus", title: "Double-clic pour le plein écran", ondoubleclick: toggle_fs,
                    if id == 0 {
                        video { key: "screen-{id}", id: "local-screen", autoplay: true, playsinline: true, muted: true,
                            onmounted: move |_| js::sync_call_media() }
                    } else {
                        video { key: "screen-{id}", id: "remote-screen-{id}", autoplay: true, playsinline: true, muted: true,
                            onmounted: move |_| js::sync_call_media() }
                    }
                    div { class: "call-screen-pill",
                        ui::Icon { name: "screen" }
                        "{focus_name}"
                    }
                    if sharers.len() > 1 {
                        div { class: "call-screen-switch",
                            for (sid, name) in sharers.clone() {
                                button { key: "{sid}", class: if sid == id { "on" } else { "" },
                                    onclick: move |e| { e.stop_propagation(); chosen.set(Some(sid)); },
                                    "{name}"
                                }
                            }
                        }
                    }
                }
            }
            div { class: grid_class, style: grid_style,
                div { class: ui::pick(call.speaking_local, "call-tile speaking", "call-tile"), style: "{tile_tint(&me_name)}",
                    video { id: "local-video", class: ui::pick(show_local_cam, "mirror", "media-hidden"),
                        autoplay: true, playsinline: true, muted: true }
                    if !show_local_cam {
                        div { class: "call-tile-avatar",
                            ui::Avatar { name: me_name.clone(), photo: me_photo.clone(), animate: true }
                        }
                    }
                    div { class: "call-tile-label",
                        if call.muted { ui::Icon { name: "micoff" } }
                        "{me_name}"
                    }
                }
                for p in call.participants.iter().cloned() {
                    div { key: "{p.id}",
                        class: if p.speaking { "call-tile speaking" } else if p.connected { "call-tile" } else { "call-tile waiting" },
                        style: "{tile_tint(&p.name)}",
                        video { id: "remote-video-{p.id}", class: ui::pick(p.camera, "", "media-hidden"),
                            autoplay: true, playsinline: true, onmounted: move |_| js::sync_call_media() }
                        if !p.camera {
                            div { class: "call-tile-avatar",
                                ui::Avatar { name: p.name.clone(), photo: p.avatar.clone().filter(|a| !a.is_empty()), animate: true }
                            }
                        }
                        div { class: "call-tile-label",
                            if p.muted { ui::Icon { name: "micoff" } }
                            if p.screen { ui::Icon { name: "screen" } }
                            "{p.name}"
                            if !p.connected { " · connexion…" }
                        }
                    }
                }
            }
            if ring_open() {
                RingPanel { call: call.clone(), on_close: move |_| ring_open.set(false) }
            }
            div { class: "call-dock",
                div { class: "call-bar",
                    button {
                        class: ui::pick(call.muted, "round on", "round"),
                        title: ui::pick(call.muted, "Activer le micro", "Couper le micro"),
                        onclick: move |_| js::toggle_mute(),
                        ui::Icon { name: ui::pick(call.muted, "micoff", "mic") }
                    }
                    if call.video {
                        button {
                            class: ui::pick(call.camera_off, "round on", "round"),
                            title: ui::pick(call.camera_off, "Activer la caméra", "Couper la caméra"),
                            onclick: move |_| js::toggle_camera(),
                            ui::Icon { name: ui::pick(call.camera_off, "videooff", "video") }
                        }
                    }
                    if call.can_share && call.state == "connected" {
                        button {
                            class: ui::pick(call.screen_local, "round accent", "round"),
                            title: ui::pick(call.screen_local, "Arrêter le partage", "Partager l'écran"),
                            onclick: toggle_share,
                            ui::Icon { name: ui::pick(call.screen_local, "screenoff", "screen") }
                        }
                    }
                    button {
                        class: ui::pick(ring_open(), "round accent", "round"),
                        title: "Faire sonner un membre",
                        onclick: move |_| ring_open.set(!ring_open()),
                        ui::Icon { name: "userplus" }
                    }
                    if focus.is_some() {
                        button {
                            class: "round",
                            title: ui::pick(fullscreen(), "Quitter le plein écran", "Plein écran"),
                            onclick: toggle_fs,
                            ui::Icon { name: ui::pick(fullscreen(), "shrink", "expand") }
                        }
                    }
                    button { class: "round red", title: "Quitter l'appel", onclick: move |_| js::hangup(),
                        ui::Icon { name: "hangup" }
                    }
                }
            }
        }
    }
}

fn tile_tint(name: &str) -> String {
    let hue = name.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 360;
    format!("background: linear-gradient(180deg, hsl({hue} 28% 20%), hsl({hue} 22% 13%))")
}

#[component]
pub fn CallOverlay(call: Signal<CallView>, #[props(default)] wide: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let mut fullscreen = use_signal(|| false);

    // Re-attach active MediaStreams whenever call state or wide layout changes DOM video nodes.
    use_effect(move || {
        let _ = *ctx.wide.read();
        let c = call.read();
        let active = !c.state.is_empty() && c.state != "idle";
        if !active && *fullscreen.peek() {
            fullscreen.set(false);
        }
        let _ = (&c.state, c.screen_local, c.screen_remote, c.remote_camera, c.camera_off);
        js::sync_call_media();
    });

    let call_view = call.read().clone();
    let active = !call_view.state.is_empty() && call_view.state != "idle";
    let connected = call_view.state == "connected";
    let is_stage = active && wide && connected;

    let me = ctx.session.read().as_ref().map(|s| s.user.clone());
    let me_name = me.as_ref().map(|u| u.display_name.clone()).unwrap_or_else(|| "Vous".to_string());
    let me_photo = me.as_ref().and_then(|u| u.avatar.clone());

    let peer_photo = call_view.avatar.clone().filter(|a| !a.is_empty());
    let show_local_cam = call_view.video && !call_view.camera_off;
    let show_remote_cam = call_view.remote_camera;
    let has_screen = call_view.screen_remote || call_view.screen_local;
    let focus_remote_screen = call_view.screen_remote;

    let toggle_share = move |_| {
        if call.peek().screen_local {
            js::stop_screen_share();
        } else {
            spawn(async move {
                if let Err(e) = js::start_screen_share().await {
                    let msg = e.as_string().unwrap_or_else(|| "Partage d'écran impossible.".into());
                    if !msg.is_empty() {
                        ctx.notify(msg);
                    }
                }
            });
        }
    };

    let toggle_fs = move |_| {
        js::toggle_fullscreen("call-stage");
        fullscreen.set(!fullscreen());
    };
    let call = call_view;

    // Group call, once answered (ringing uses the screen below).
    if active && call.group && call.state != "incoming" {
        return rsx! { GroupStage { call, wide } };
    }

    // Desktop connected stage (covers the main pane only).
    if is_stage {
        let kind = if call.video { "Appel vidéo" } else { "Appel vocal" };
        let peer_tile_class = ui::pick(call.speaking_remote, "call-tile speaking", "call-tile");
        let self_tile_class = ui::pick(call.speaking_local, "call-tile speaking", "call-tile");
        let peer_tint = tile_tint(&call.peer);
        let me_tint = tile_tint(&me_name);

        let peer_tile = rsx! {
            div { class: peer_tile_class, style: "{peer_tint}",
                video {
                    id: "remote-video",
                    class: ui::pick(show_remote_cam, "", "media-hidden"),
                    autoplay: true,
                    playsinline: true,
                }
                if !show_remote_cam {
                    div { class: "call-tile-avatar",
                        ui::Avatar { name: call.peer.clone(), photo: peer_photo.clone(), animate: true }
                    }
                }
                div { class: "call-tile-label",
                    if call.remote_muted { ui::Icon { name: "micoff" } }
                    "{call.peer}"
                }
            }
        };

        let self_tile = rsx! {
            div { class: self_tile_class, style: "{me_tint}",
                video {
                    id: "local-video",
                    class: ui::pick(show_local_cam, "mirror", "media-hidden"),
                    autoplay: true,
                    playsinline: true,
                    muted: true,
                }
                if !show_local_cam {
                    div { class: "call-tile-avatar",
                        ui::Avatar { name: me_name.clone(), photo: me_photo.clone(), animate: true }
                    }
                }
                div { class: "call-tile-label",
                    if call.muted {
                        ui::Icon { name: "micoff" }
                    }
                    "{me_name}"
                }
            }
        };

        return rsx! {
            div { id: "call-stage", class: "call stage", onmounted: move |_| js::sync_call_media(),
                div { class: "call-top",
                    div { class: "call-meta",
                        h2 { "{call.peer}" }
                        span { class: "call-badge", "{kind}" }
                        span { class: "call-timer", id: "call-timer", "data-t": "0:00" }
                    }
                }

                if has_screen {
                    div { class: "call-grid with-screen",
                        div {
                            class: "call-focus",
                            title: "Double-clic pour le plein écran",
                            ondoubleclick: toggle_fs,
                            video {
                                id: "remote-screen",
                                class: ui::pick(focus_remote_screen, "", "media-hidden"),
                                autoplay: true,
                                playsinline: true,
                            }
                            video {
                                id: "local-screen",
                                class: ui::pick(!focus_remote_screen && call.screen_local, "", "media-hidden"),
                                autoplay: true,
                                playsinline: true,
                                muted: true,
                            }
                            div { class: "call-screen-pill",
                                ui::Icon { name: "screen" }
                                if focus_remote_screen {
                                    "Écran de {call.peer}"
                                } else {
                                    "Vous partagez votre écran"
                                }
                            }
                        }
                        div { class: "call-strip",
                            {peer_tile}
                            {self_tile}
                        }
                    }
                } else {
                    video { id: "remote-screen", class: "media-hidden", autoplay: true, playsinline: true }
                    video { id: "local-screen", class: "media-hidden", autoplay: true, playsinline: true, muted: true }
                    div { class: "call-grid two",
                        {peer_tile}
                        {self_tile}
                    }
                }

                div { class: "call-dock",
                    div { class: "call-bar",
                        button {
                            class: ui::pick(call.muted, "round on", "round"),
                            title: ui::pick(call.muted, "Activer le micro", "Couper le micro"),
                            onclick: move |_| js::toggle_mute(),
                            ui::Icon { name: ui::pick(call.muted, "micoff", "mic") }
                        }
                        if call.video {
                            button {
                                class: ui::pick(call.camera_off, "round on", "round"),
                                title: ui::pick(call.camera_off, "Activer la caméra", "Couper la caméra"),
                                onclick: move |_| js::toggle_camera(),
                                ui::Icon { name: ui::pick(call.camera_off, "videooff", "video") }
                            }
                        }
                        if call.can_share {
                            button {
                                class: ui::pick(call.screen_local, "round accent", "round"),
                                title: ui::pick(call.screen_local, "Arrêter le partage", "Partager l'écran"),
                                onclick: toggle_share,
                                ui::Icon { name: ui::pick(call.screen_local, "screenoff", "screen") }
                            }
                        }
                        button {
                            class: "round",
                            title: ui::pick(fullscreen(), "Quitter le plein écran", "Plein écran"),
                            onclick: toggle_fs,
                            ui::Icon { name: ui::pick(fullscreen(), "shrink", "expand") }
                        }
                        button {
                            class: "round red",
                            title: "Raccrocher",
                            onclick: move |_| js::hangup(),
                            ui::Icon { name: "hangup" }
                        }
                    }
                }
            }
        };
    }

    // Ringing / connecting (both layouts) or mobile connected layout.
    let portrait = active && (!connected || (!call.video && !call.screen_remote));
    let mut class = if !active {
        String::from("call hidden")
    } else if portrait {
        String::from("call portrait")
    } else {
        String::from("call mobile-video")
    };
    if wide && active {
        class.push_str(" large");
    }

    let kind = if call.video { "Appel vidéo" } else { "Appel vocal" };
    let group_name = ctx
        .conversations
        .read()
        .iter()
        .find(|c| call.group && c.id == call.conversation)
        .map(|c| c.name.clone())
        .unwrap_or_default();
    let (headline, status) = match call.state.as_str() {
        "incoming" if call.group => (
            format!("{} lance un appel de groupe", call.peer),
            if group_name.is_empty() { kind.to_string() } else { format!("{kind} · {group_name}") },
        ),
        "incoming" => (format!("{} vous appelle…", call.peer), kind.to_string()),
        "calling" => (call.peer.clone(), format!("{kind} · ça sonne…")),
        "connecting" => (call.peer.clone(), "Connexion…".to_string()),
        _ => (call.peer.clone(), String::new()),
    };
    let backdrop = peer_photo.as_ref().map(|id| format!("background-image: url('{}')", api::media_url(id)));
    let face_class = if call.state == "incoming" || call.state == "calling" {
        "call-face ringing"
    } else if call.speaking_remote {
        "call-face speaking"
    } else {
        "call-face"
    };

    let show_mobile_remote_video = active && connected && call.video && !call.screen_remote;
    let show_mobile_remote_screen = active && connected && call.screen_remote;
    let show_mobile_local_video = active && connected && call.video && !call.camera_off;

    rsx! {
        div { class,
            if portrait {
                div {
                    class: "call-backdrop",
                    style: backdrop.clone().unwrap_or_default(),
                    "data-empty": "{backdrop.is_none()}",
                }
            }
            video {
                id: "remote-video",
                class: ui::pick(show_mobile_remote_video, "", "media-hidden"),
                autoplay: true,
                playsinline: true,
            }
            video {
                id: "remote-screen",
                class: ui::pick(show_mobile_remote_screen, "", "media-hidden"),
                autoplay: true,
                playsinline: true,
            }
            video {
                id: "local-video",
                class: ui::pick(show_mobile_local_video, "", "media-hidden"),
                autoplay: true,
                playsinline: true,
                muted: true,
            }
            video { id: "local-screen", class: "media-hidden", autoplay: true, playsinline: true, muted: true }

            if show_mobile_remote_screen {
                div { class: "call-screen-pill",
                    ui::Icon { name: "screen" }
                    "Écran partagé"
                }
            }

            div { class: "who",
                if portrait {
                    div { class: face_class,
                        ui::Avatar { name: call.peer.clone(), photo: peer_photo, animate: true }
                    }
                }
                h2 { "{headline}" }
                if connected {
                    div { class: "call-timer", id: "call-timer", "data-t": "0:00" }
                    if call.remote_muted {
                        div { class: "call-status call-muted", ui::Icon { name: "micoff" } " Micro coupé" }
                    }
                } else {
                    div { class: "call-status", "{status}" }
                }
            }

            div { class: "buttons",
                if call.state == "incoming" {
                    div { class: "answer",
                        button { class: "round red", title: "Refuser", onclick: move |_| js::reject_call(),
                            ui::Icon { name: "hangup" }
                        }
                        span { "Refuser" }
                    }
                    div { class: "answer",
                        button { class: "round green pulse", title: "Répondre", onclick: move |_| js::accept_call(),
                            ui::Icon { name: ui::pick(call.video, "video", "phone") }
                        }
                        span { "Répondre" }
                    }
                } else {
                    button {
                        class: ui::pick(call.muted, "round on", "round"),
                        title: ui::pick(call.muted, "Activer le micro", "Couper le micro"),
                        onclick: move |_| js::toggle_mute(),
                        ui::Icon { name: ui::pick(call.muted, "micoff", "mic") }
                    }
                    button { class: "round red", title: "Raccrocher", onclick: move |_| js::hangup(),
                        ui::Icon { name: "hangup" }
                    }
                    if call.video {
                        button {
                            class: ui::pick(call.camera_off, "round on", "round"),
                            title: ui::pick(call.camera_off, "Activer la caméra", "Couper la caméra"),
                            onclick: move |_| js::toggle_camera(),
                            ui::Icon { name: ui::pick(call.camera_off, "videooff", "video") }
                        }
                    }
                }
            }
        }
    }
}
