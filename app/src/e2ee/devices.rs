//! E2EE step 6 (docs/plan-e2ee.md): QR + 6-word device linking, the "Appareils" list
//! (rename, remove, link a new device), the "Chiffrement" settings (passphrase change,
//! honest metadata summary, safety codes), and the per-friend safety-code sheet.

use super::setup::{strength, Meter};
use crate::{
    api, local_store,
    ui::{self, Icon, Name, UserAvatar},
    Ctx,
};
use crypto::{backup::MIN_PASSPHRASE_CHARS, link::PendingLink};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use futures_util::StreamExt;
use gloo_timers::future::TimeoutFuture;
use proto::{
    e2ee::{DeviceLink, NewDeviceLink, OwnDevice, RenameDevice},
    User,
};
use std::{cell::RefCell, rc::Rc};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/js/qr.js")]
extern "C" {
    #[wasm_bindgen(js_name = qrCanScan)]
    fn qr_can_scan() -> bool;
    #[wasm_bindgen(catch, js_name = qrStart)]
    async fn qr_start(video_id: &str, callback: &JsValue) -> Result<(), JsValue>;
    #[wasm_bindgen(js_name = qrStop)]
    fn qr_stop();
    #[wasm_bindgen(js_name = copyPlainText)]
    async fn copy_plain(text: &str) -> JsValue;
}

const SAFETY_PREFIX: &str = "goofychat-safety:v1:";
const SCAN_VIDEO_ID: &str = "e2ee-qr-video";

/// Bumped when `ServerEvent::DeviceLink` arrives, waking any waiting link screen at once.
static LINK_TICK: GlobalSignal<u32> = Signal::global(|| 0);
/// Bumped when a friend is marked or unmarked verified on this device.
static VERIFIED_TICK: GlobalSignal<u32> = Signal::global(|| 0);

pub fn on_device_link() {
    *LINK_TICK.write() += 1;
}

fn verified_key(me: i64, friend: i64) -> String {
    format!("goofychat.verified.{me}.{friend}")
}

pub fn is_verified(me: i64, friend: i64, master: &str) -> bool {
    let _ = VERIFIED_TICK.read();
    !master.is_empty() && local_store::ls_get(&verified_key(me, friend)).as_deref() == Some(master)
}

fn set_verified(me: i64, friend: i64, master: Option<&str>) {
    let key = verified_key(me, friend);
    match master.filter(|m| !m.is_empty()) {
        Some(m) => local_store::ls_set(&key, m),
        None => local_store::ls_remove(&key),
    }
    *VERIFIED_TICK.write() += 1;
}

fn seen_label(ms: i64) -> String {
    let mins = ((js_sys::Date::now() as i64 - ms) / 60_000).max(0);
    match mins {
        0..=1 => "actif à l'instant".into(),
        m if m < 60 => format!("vu il y a {m} min"),
        m if m < 24 * 60 => format!("vu il y a {} h", m / 60),
        _ => format!("vu le {}", ui::long_day(ms)),
    }
}

/// Crisp vector QR code rendered directly in SVG (no external lib or innerHTML).
#[component]
pub fn QrSvg(text: String) -> Element {
    let Ok((side, path)) = crypto::qr::svg_path(text.as_bytes()) else {
        return rsx! {};
    };
    rsx! {
        svg { class: "e2ee-qr", view_box: "0 0 {side} {side}", shape_rendering: "crispEdges", role: "img", "aria-label": "QR code",
            rect { width: "{side}", height: "{side}", fill: "#ffffff", rx: "2" }
            path { d: "{path}", fill: "#111118" }
        }
    }
}

/// Shown on a new device (`RestoreKeys` -> "Avec un autre appareil"): displays a QR code
/// and a 6-word code, then completes setup as soon as an existing device approves it.
#[component]
pub fn LinkNewDevice() -> Element {
    let ctx = use_context::<Ctx>();
    let holder: Rc<RefCell<Option<PendingLink>>> = use_hook(|| Rc::new(RefCell::new(None)));
    let mut words = use_signal(String::new);
    let mut qr = use_signal(String::new);
    let mut hash = use_signal(String::new);
    let mut error = use_signal(String::new);
    let mut finishing = use_signal(|| false);
    let mut round = use_signal(|| 0u32);

    // Creates and publishes a fresh 5-minute link request on mount and on "Nouveau code".
    {
        let holder = holder.clone();
        use_effect(move || {
            let _ = round();
            let pending = PendingLink::create(ctx.my_id());
            let w = pending.words().to_string();
            let q = pending.qr_uri().to_string();
            let h = pending.code_hash().to_string();
            let req = pending.request_blob().to_string();
            *holder.borrow_mut() = Some(pending);
            words.set(w);
            qr.set(q);
            hash.set(h.clone());
            error.set(String::new());
            spawn(async move {
                let body = NewDeviceLink { code_hash: h, request: req };
                if let Err(f) = api::post_unit(&ctx.token(), "/api/keys/link", &body).await {
                    error.set(f.message);
                }
            });
        });
    }

    // Checks immediately on `ServerEvent::DeviceLink` and polls every 2.5 s as fallback.
    {
        let holder = holder.clone();
        use_hook(move || {
            let holder = holder.clone();
            spawn(async move {
                loop {
                    TimeoutFuture::new(2500).await;
                    let h = hash.peek().clone();
                    if h.is_empty() || *finishing.peek() {
                        continue;
                    }
                    let Ok(found) = api::get::<DeviceLink>(&ctx.token(), &format!("/api/keys/link/{h}")).await else {
                        continue;
                    };
                    let Some(answer) = found.answer else { continue };
                    let Some(pending) = holder.borrow_mut().take() else { continue };
                    finishing.set(true);
                    if let Err(e) = super::complete_link(ctx, pending, &answer).await {
                        error.set(e);
                        finishing.set(false);
                    }
                    break;
                }
            });
        });
    }
    {
        let holder = holder.clone();
        use_effect(move || {
            let tick = *LINK_TICK.read();
            if tick == 0 || *finishing.peek() {
                return;
            }
            let h = hash.peek().clone();
            if h.is_empty() {
                return;
            }
            let holder = holder.clone();
            spawn(async move {
                let Ok(found) = api::get::<DeviceLink>(&ctx.token(), &format!("/api/keys/link/{h}")).await else {
                    return;
                };
                let Some(answer) = found.answer else { return };
                let Some(pending) = holder.borrow_mut().take() else { return };
                finishing.set(true);
                if let Err(e) = super::complete_link(ctx, pending, &answer).await {
                    error.set(e);
                    finishing.set(false);
                }
            });
        });
    }

    let copy = move |_| {
        let w = words();
        spawn(async move {
            let ok = copy_plain(&w).await.as_bool().unwrap_or(false);
            ctx.notify(if ok { "Code copié." } else { "Copie impossible." });
        });
    };

    rsx! {
        div { class: "e2ee-link-box",
            p { class: "e2ee-explain",
                "Sur votre téléphone ou votre ordinateur déjà connecté, ouvrez "
                b { "Réglages › Appareils › Connecter un nouvel appareil" }
                ", puis scannez ce QR code ou entrez ces 6 mots :"
            }
            if !qr().is_empty() {
                div { class: "e2ee-qr-wrap", QrSvg { text: qr() } }
            }
            div { class: "e2ee-words",
                code { "{words}" }
                button { class: "ghost small", r#type: "button", onclick: copy, "Copier" }
            }
            if finishing() {
                div { class: "hint", span { class: "spinner" } " Association de l'appareil en cours…" }
            } else {
                div { class: "hint", "En attente de confirmation sur l'autre appareil (valable 5 min)…" }
            }
            if !error().is_empty() {
                div { class: "error", "{error}" }
                button { class: "ghost", r#type: "button", onclick: move |_| round.set(round() + 1), "Générer un nouveau code" }
            }
        }
    }
}

/// Sheet opened on an existing device to approve a new device via QR scan or 6 words.
#[component]
fn ApproveDeviceModal(on_close: EventHandler<()>, on_done: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let can_scan = use_hook(qr_can_scan);
    let mut scanning = use_signal(|| false);
    let mut code = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    use_drop(qr_stop);

    let mut approve = move |raw: String| {
        if *busy.peek() || raw.trim().is_empty() {
            return;
        }
        qr_stop();
        scanning.set(false);
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            match super::approve_link(ctx, &raw).await {
                Ok(()) => {
                    ctx.notify("Nouvel appareil connecté !");
                    on_done.call(());
                }
                Err(e) => {
                    error.set(e);
                    busy.set(false);
                }
            }
        });
    };

    let start_scan = move |_| {
        error.set(String::new());
        scanning.set(true);
        let (cb, mut rx) = crate::channel();
        let mut approve = approve;
        spawn(async move {
            if let Err(e) = qr_start(SCAN_VIDEO_ID, &cb).await {
                scanning.set(false);
                error.set(e.as_string().unwrap_or_else(|| "Caméra indisponible.".into()));
                return;
            }
            if let Some(found) = rx.next().await {
                approve(found);
            }
        });
    };

    rsx! {
        div { class: "backdrop changelog-backdrop", onclick: move |_| { qr_stop(); on_close.call(()); },
            div { class: "sheet changelog-sheet", onclick: move |e| e.stop_propagation(),
                div { class: "sheet-head",
                    div { class: "sheet-title",
                        b { "Connecter un nouvel appareil" }
                        span { "Scannez le QR code ou tapez les 6 mots affichés dessus" }
                    }
                    button { class: "icon", title: "Fermer", onclick: move |_| { qr_stop(); on_close.call(()); }, Icon { name: "hangup" } }
                }
                if scanning() {
                    div { class: "e2ee-scan-box",
                        video { id: SCAN_VIDEO_ID, class: "e2ee-scan-video", autoplay: true, muted: true, playsinline: true }
                        button { class: "ghost", onclick: move |_| { qr_stop(); scanning.set(false); }, "Saisir les 6 mots à la place" }
                    }
                } else {
                    if can_scan {
                        button { class: "ghost", disabled: busy(), onclick: start_scan,
                            Icon { name: "camera" } "Scanner le QR code"
                        }
                    }
                    input {
                        class: "field",
                        placeholder: "ex. abricot ballon cabane dauphin echarpe faucon",
                        autocapitalize: "none",
                        spellcheck: "false",
                        value: "{code}",
                        disabled: busy(),
                        oninput: move |e| code.set(e.value()),
                    }
                    if !error().is_empty() {
                        div { class: "error", "{error}" }
                    }
                    button {
                        class: "primary",
                        disabled: busy() || code().trim().is_empty(),
                        onclick: move |_| approve(code()),
                        if busy() { "Connexion de l'appareil…" } else { "Autoriser cet appareil" }
                    }
                }
            }
        }
    }
}

/// "Appareils" section in `Settings`: lists devices, renames, removes, and links new ones.
#[component]
pub fn DevicesSettings() -> Element {
    let ctx = use_context::<Ctx>();
    let mut devices = use_signal(Vec::<OwnDevice>::new);
    let mut loading = use_signal(|| true);
    let mut editing = use_signal(|| None::<(String, String)>);
    let mut confirm_remove = use_signal(|| None::<String>);
    let mut linking = use_signal(|| false);

    let reload = move || {
        spawn(async move {
            if let Ok(list) = api::get::<Vec<OwnDevice>>(&ctx.token(), "/api/keys/devices").await {
                devices.set(list);
            }
            loading.set(false);
        });
    };
    use_hook(reload);

    let save_name = move |id: String, name: String| {
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() {
            ctx.notify("Donnez un nom à l'appareil.");
            return;
        }
        spawn_forever(async move {
            let path = format!("/api/keys/devices/{id}");
            match api::put_unit(&ctx.token(), &path, &RenameDevice { name: trimmed.clone() }).await {
                Ok(()) => {
                    if let Ok(mut list) = devices.try_write() {
                        if let Some(d) = list.iter_mut().find(|d| d.keys.device_id == id) {
                            d.name = trimmed;
                        }
                    }
                    if let Ok(mut ed) = editing.try_write() {
                        *ed = None;
                    }
                }
                Err(f) => ctx.fail(f),
            }
        });
    };

    let remove = move |id: String| {
        spawn_forever(async move {
            match api::delete(&ctx.token(), &format!("/api/keys/devices/{id}")).await {
                Ok(()) => {
                    if let Ok(mut list) = devices.try_write() {
                        list.retain(|d| d.keys.device_id != id);
                    }
                    if let Ok(mut c) = confirm_remove.try_write() {
                        *c = None;
                    }
                    ctx.notify("Appareil retiré.");
                }
                Err(f) => ctx.fail(f),
            }
        });
    };

    let list = devices.read().clone();
    let edit_state = editing.read().clone();

    rsx! {
        h3 { "Appareils" }
        div { class: "version-card e2ee-card",
            div { class: "hint", "Chaque appareil possède ses propres clés de chiffrement. Retirez ceux que vous n'utilisez plus." }
            if loading() && list.is_empty() {
                div { class: "hint", "Chargement…" }
            }
            for d in list {
                {
                    let id = d.keys.device_id.clone();
                    let label = if d.name.is_empty() { "Appareil".to_string() } else { d.name.clone() };
                    let short_id: String = id.chars().take(8).collect();
                    let is_ed = edit_state.as_ref().is_some_and(|(eid, _)| eid == &id);
                    let draft = edit_state.as_ref().filter(|(eid, _)| eid == &id).map(|(_, v)| v.clone()).unwrap_or_default();
                    let confirming = confirm_remove.read().as_deref() == Some(id.as_str());
                    rsx! {
                        div { key: "{id}", class: "e2ee-device-row",
                            if is_ed {
                                div { class: "e2ee-device-edit",
                                    input {
                                        class: "field",
                                        maxlength: "40",
                                        value: "{draft}",
                                        oninput: {
                                            let id = id.clone();
                                            move |e| editing.set(Some((id.clone(), e.value())))
                                        },
                                    }
                                    button {
                                        class: "primary small",
                                        onclick: {
                                            let id = id.clone();
                                            let draft = draft.clone();
                                            move |_| save_name(id.clone(), draft.clone())
                                        },
                                        "OK"
                                    }
                                    button { class: "ghost small", onclick: move |_| editing.set(None), "Annuler" }
                                }
                            } else {
                                div { class: "e2ee-device-meta",
                                    div { class: "e2ee-device-title",
                                        b { "{label}" }
                                        if d.current {
                                            span { class: "e2ee-pill ok", "Cet appareil" }
                                        }
                                    }
                                    small { "#{short_id} · {seen_label(d.last_seen)}" }
                                }
                                div { class: "e2ee-device-actions",
                                    button {
                                        class: "link",
                                        onclick: {
                                            let id = id.clone();
                                            let label = label.clone();
                                            move |_| editing.set(Some((id.clone(), label.clone())))
                                        },
                                        "Renommer"
                                    }
                                    if !d.current {
                                        button {
                                            class: "link danger-text",
                                            onclick: {
                                                let id = id.clone();
                                                move |_| {
                                                    if confirming {
                                                        remove(id.clone());
                                                    } else {
                                                        confirm_remove.set(Some(id.clone()));
                                                    }
                                                }
                                            },
                                            if confirming { "Confirmer" } else { "Retirer" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if super::ready() {
                div { class: "version-actions",
                    button { class: "primary", onclick: move |_| linking.set(true),
                        Icon { name: "plus" } "Connecter un nouvel appareil"
                    }
                }
            }
        }
        if linking() {
            ApproveDeviceModal {
                on_close: move |_| linking.set(false),
                on_done: move |_| {
                    linking.set(false);
                    reload();
                },
            }
        }
    }
}

/// "Chiffrement" section in `Settings`: honest privacy summary, passphrase change, and
/// safety-code verification for friends.
#[component]
pub fn EncryptionSettings() -> Element {
    let ctx = use_context::<Ctx>();
    let fingerprint = super::own_fingerprint().unwrap_or_default();
    let mut changing = use_signal(|| false);
    let mut phrase = use_signal(String::new);
    let mut again = use_signal(String::new);
    let mut noted = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut inspecting = use_signal(|| None::<User>);

    let friends: Vec<User> = ctx.friends.read().iter().map(|f| f.user.clone()).collect();
    let me = ctx.my_id();
    let migrating = super::MIGRATING.read().clone();
    let cutoff = *super::CUTOFF_AT.read();
    let cutoff_days = if cutoff > 0 {
        ((cutoff as f64 - js_sys::Date::now()) / 86_400_000.0).ceil() as i64
    } else {
        0
    };

    let submit_phrase = move |_| {
        if busy() {
            return;
        }
        if strength(&phrase()) == 0 {
            error.set(format!("Choisissez au moins {MIN_PASSPHRASE_CHARS} caractères."));
            return;
        }
        if phrase().trim() != again().trim() {
            error.set("Les deux phrases ne sont pas identiques.".into());
            return;
        }
        if !noted() {
            error.set("Cochez la case après avoir noté votre nouvelle phrase.".into());
            return;
        }
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            match super::change_passphrase(ctx, phrase()).await {
                Ok(()) => {
                    phrase.set(String::new());
                    again.set(String::new());
                    noted.set(false);
                    changing.set(false);
                    ctx.notify("Phrase de récupération mise à jour.");
                }
                Err(e) => error.set(e),
            }
            busy.set(false);
        });
    };

    rsx! {
        h3 { "Chiffrement de bout en bout" }
        div { class: "version-card e2ee-card",
            div { class: "version-main",
                Icon { name: "lock" }
                div {
                    div { class: "version-name", "Chiffrement actif" }
                    if !fingerprint.is_empty() {
                        div { class: "hint", "Empreinte de votre clé : {fingerprint}" }
                    }
                }
            }
            div { class: "hint",
                "Vos messages, photos, vocaux, stories, notes, stickers et votre profil privé sont chiffrés avant de quitter votre appareil : le serveur n'en lit jamais le contenu ni l'auteur d'un message. "
                "Limites : l'opérateur du serveur voit toujours les comptes, la liste d'amis, les membres d'un groupe, qui est en ligne, l'heure et l'adresse IP des envois, ainsi que la musique écoutée via goofysound."
            }
            if let Some(step) = migrating {
                div { class: "version-status new", role: "status", "🔄 {step}" }
            } else if cutoff_days > 0 {
                div { class: "hint",
                    "Migration : vos anciens messages et médias sont re-chiffrés automatiquement à l'ouverture de l'app. Tout contenu en clair non migré restant sur le serveur sera effacé automatiquement dans {cutoff_days} j."
                }
            }
            if changing() {
                div { class: "e2ee-phrase-form",
                    input {
                        class: "field",
                        r#type: "password",
                        placeholder: "Nouvelle phrase de récupération",
                        autocomplete: "new-password",
                        autocapitalize: "none",
                        spellcheck: "false",
                        value: "{phrase}",
                        disabled: busy(),
                        oninput: move |e| phrase.set(e.value()),
                    }
                    Meter { phrase: phrase() }
                    input {
                        class: "field",
                        r#type: "password",
                        placeholder: "Confirmez la nouvelle phrase",
                        autocomplete: "new-password",
                        autocapitalize: "none",
                        spellcheck: "false",
                        value: "{again}",
                        disabled: busy(),
                        oninput: move |e| again.set(e.value()),
                    }
                    label { class: "e2ee-check",
                        input { r#type: "checkbox", checked: noted(), disabled: busy(), onchange: move |e| noted.set(e.checked()) }
                        span { "Je l'ai notée en lieu sûr" }
                    }
                    if !error().is_empty() {
                        div { class: "error", "{error}" }
                    }
                    div { class: "version-actions",
                        button { class: "primary", disabled: busy(), onclick: submit_phrase,
                            if busy() { "Chiffrement… (quelques secondes)" } else { "Enregistrer la phrase" }
                        }
                        button { class: "ghost", disabled: busy(), onclick: move |_| { changing.set(false); error.set(String::new()); }, "Annuler" }
                    }
                }
            } else {
                div { class: "version-actions",
                    button { class: "ghost", onclick: move |_| changing.set(true), "Changer la phrase de récupération" }
                }
            }

            if !friends.is_empty() {
                div { class: "palette-group-title", "Codes de sécurité avec vos amis" }
                for friend in friends {
                    {
                        let pinned = super::pinned_master_of(friend.id).unwrap_or_default();
                        let ok = is_verified(me, friend.id, &pinned);
                        let target = friend.clone();
                        rsx! {
                            button { key: "{friend.id}", class: "person e2ee-friend-row",
                                onclick: move |_| inspecting.set(Some(target.clone())),
                                UserAvatar { user: friend.clone(), small: true }
                                span { Name { user: friend.clone() } }
                                if ok {
                                    span { class: "e2ee-pill ok", "Vérifié ✓" }
                                } else {
                                    span { class: "e2ee-pill", "Voir le code" }
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(user) = inspecting() {
            SafetyCodeModal { user, on_close: move |_| inspecting.set(None) }
        }
    }
}

/// Modal comparing the 20-digit safety code (and QR code) between the user and `user`.
#[component]
pub fn SafetyCodeModal(user: User, on_close: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let me = ctx.my_id();
    let uid = user.id;
    let can_scan = use_hook(qr_can_scan);
    let mut code = use_signal(String::new);
    let mut master = use_signal(String::new);
    let mut error = use_signal(String::new);
    let mut scanning = use_signal(|| false);
    let mut scan_msg = use_signal(String::new);
    use_drop(qr_stop);

    use_hook(move || {
        spawn(async move {
            match super::safety_code(ctx, uid).await {
                Ok((digits, their_master)) => {
                    code.set(digits);
                    master.set(their_master);
                }
                Err(e) => error.set(e),
            }
        });
    });

    let digits = code();
    let their_master = master();
    let verified = is_verified(me, uid, &their_master);
    let qr_payload = format!("{SAFETY_PREFIX}{digits}");
    let groups: Vec<String> = digits.split_whitespace().map(str::to_string).collect();

    let scan_peer = move |_| {
        scan_msg.set(String::new());
        scanning.set(true);
        let (cb, mut rx) = crate::channel();
        let expected = format!("{SAFETY_PREFIX}{}", code.peek());
        let m = master.peek().clone();
        spawn(async move {
            if let Err(e) = qr_start(SCAN_VIDEO_ID, &cb).await {
                scanning.set(false);
                scan_msg.set(e.as_string().unwrap_or_else(|| "Caméra indisponible.".into()));
                return;
            }
            if let Some(found) = rx.next().await {
                scanning.set(false);
                if found.trim() == expected {
                    set_verified(me, uid, Some(&m));
                    scan_msg.set("Les clés correspondent : ami vérifié ✓".into());
                } else {
                    scan_msg.set("Attention : ce QR code ne correspond pas au code affiché !".into());
                }
            }
        });
    };

    rsx! {
        div { class: "backdrop changelog-backdrop", onclick: move |_| { qr_stop(); on_close.call(()); },
            div { class: "sheet changelog-sheet", onclick: move |e| e.stop_propagation(),
                div { class: "sheet-head",
                    div { class: "sheet-title",
                        b { "Code de sécurité" }
                        span { "Avec {user.display_name}" }
                    }
                    button { class: "icon", title: "Fermer", onclick: move |_| { qr_stop(); on_close.call(()); }, Icon { name: "hangup" } }
                }
                p { class: "hint",
                    "Comparez ces 20 chiffres en personne ou par appel vocal avec {user.display_name}. S'ils sont identiques des deux côtés, personne ne s'interpose."
                }
                if !error().is_empty() {
                    div { class: "error", "{error}" }
                } else if digits.is_empty() {
                    div { class: "hint", "Chargement des clés…" }
                } else {
                    if scanning() {
                        div { class: "e2ee-scan-box",
                            video { id: SCAN_VIDEO_ID, class: "e2ee-scan-video", autoplay: true, muted: true, playsinline: true }
                            button { class: "ghost", onclick: move |_| { qr_stop(); scanning.set(false); }, "Retour au code" }
                        }
                    } else {
                        div { class: "e2ee-qr-wrap", QrSvg { text: qr_payload } }
                    }
                    div { class: "e2ee-safety-grid",
                        for g in groups {
                            span { "{g}" }
                        }
                    }
                    if !scan_msg().is_empty() {
                        div { class: "hint", "{scan_msg}" }
                    }
                    div { class: "version-actions",
                        button {
                            class: if verified { "ghost" } else { "primary" },
                            onclick: move |_| {
                                if verified {
                                    set_verified(me, uid, None);
                                } else {
                                    set_verified(me, uid, Some(&their_master));
                                }
                            },
                            if verified { "Vérifié ✓ (retirer)" } else { "Marquer comme vérifié" }
                        }
                        if can_scan && !scanning() {
                            button { class: "ghost", onclick: scan_peer, Icon { name: "camera" } "Scanner son QR" }
                        }
                    }
                }
            }
        }
    }
}
