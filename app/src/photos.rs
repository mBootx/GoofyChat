//! "Envoyer depuis mes photos": the attach menu of the composer and a picker for the
//! photos and videos SelfHost-hub backed up to FileBrowser.

use crate::{api, chat, js, links::LinkNeeded, local_store, music, stickers, ui::Icon, Ctx, Overlay};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use gloo_timers::future::TimeoutFuture;
use proto::{ImportPhoto, Media, Message, NewMessage, OnThisDay, Photo, Sticker, YearPhotos};
use serde::Deserialize;
use wasm_bindgen::JsValue;

/// At most this many photos per send.
const MAX: usize = 10;

/// The layer the composer opened above the conversation.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Panel {
    Attach,
    Photos,
    Music,
    /// 0.5.0: the sticker picker; a pick sends the sticker at once.
    Stickers,
    /// 0.8.2: a new poll (group conversations).
    Poll,
}

/// Whichever composer layer is open. `panel` and `replying` belong to the conversation.
#[component]
pub fn ComposerPanel(id: i64, panel: Signal<Option<Panel>>, replying: Signal<Option<Message>>) -> Element {
    let ctx = use_context::<Ctx>();
    let reply_to = replying.read().as_ref().map(|m| m.id);
    match panel() {
        None => rsx! {},
        Some(Panel::Attach) => rsx! { AttachMenu { id, panel } },
        Some(Panel::Photos) => rsx! { PhotoPicker { id, panel, replying } },
        Some(Panel::Music) => rsx! {
            music::MusicSheet { id, reply_to,
                on_close: move |sent: bool| {
                    panel.set(None);
                    if sent {
                        replying.set(None);
                    }
                },
            }
        },
        Some(Panel::Stickers) => rsx! {
            stickers::StickerPicker {
                on_pick: move |sticker: Sticker| {
                    panel.set(None);
                    let quoted = replying.peek().clone();
                    replying.set(None);
                    // Keeps going if the conversation is left meanwhile.
                    spawn_forever(async move {
                        let message = NewMessage { sticker_id: Some(sticker.id), reply_to: quoted.as_ref().map(|m| m.id), ..Default::default() };
                        if !chat::post_message(ctx, id, message).await {
                            if let Ok(mut r) = replying.try_write() {
                                if r.is_none() {
                                    *r = quoted;
                                }
                            }
                        }
                    });
                },
                on_close: move |_| panel.set(None),
            }
        },
        Some(Panel::Poll) => rsx! { chat::polls::PollComposer { id, on_close: move |_| panel.set(None) } },
    }
}

/// The clip button: the camera, a file of the device, or a backed-up photo.
#[component]
fn AttachMenu(id: i64, panel: Signal<Option<Panel>>) -> Element {
    let ctx = use_context::<Ctx>();
    let mut camera = use_signal(|| false);
    use_hook(move || {
        spawn(async move {
            let found = crate::camera::camera_available().await.as_bool().unwrap_or(false);
            camera.set(found);
        })
    });
    // 0.8.2: polls are for groups (encrypted conversations only).
    let group = crate::e2ee::ready() && ctx.conversations.read().iter().any(|c| c.id == id && c.is_group);
    rsx! {
        div { class: "backdrop", onclick: move |_| panel.set(None),
            div { class: "sheet attach-sheet", onclick: move |e| e.stop_propagation(),
                div { class: "sheet-head",
                    div { class: "sheet-title", b { "Joindre" } }
                    button { class: "icon", title: "Fermer", onclick: move |_| panel.set(None), Icon { name: "hangup" } }
                }
                if camera() {
                    button { class: "attach-option",
                        onclick: move |_| {
                            panel.set(None);
                            ctx.open_overlay(Overlay::Camera { conversation_id: id });
                        },
                        div { class: "attach-icon camera", Icon { name: "camera" } }
                        div { class: "attach-text",
                            b { "Caméra" }
                            span { "Touchez pour une photo, maintenez pour une vidéo" }
                        }
                        Icon { name: "chevron" }
                    }
                }
                button { class: "attach-option",
                    onclick: move |_| {
                        panel.set(None);
                        // Still inside the click, so the browser opens the picker.
                        js::pick_file("file");
                    },
                    div { class: "attach-icon", Icon { name: "clip" } }
                    div { class: "attach-text",
                        b { "Fichier de l'appareil" }
                        span { "Photo, vidéo ou son de cet appareil" }
                    }
                    Icon { name: "chevron" }
                }
                button { class: "attach-option",
                    onclick: move |_| {
                        panel.set(None);
                        js::pick_file("temp-file");
                    },
                    div { class: "attach-icon", Icon { name: "download" } }
                    div { class: "attach-text",
                        b { "Gros fichier (jusqu'à 5 Go · 24 h)" }
                        span { "Tout type de fichier, supprimé automatiquement après 24 h" }
                    }
                    Icon { name: "chevron" }
                }
                button { class: "attach-option", onclick: move |_| panel.set(Some(Panel::Photos)),
                    div { class: "attach-icon photos", Icon { name: "image" } }
                    div { class: "attach-text",
                        b { "Mes photos SelfHost-hub" }
                        span { "Les photos et vidéos sauvegardées depuis votre téléphone" }
                    }
                    Icon { name: "chevron" }
                }
                if group {
                    button { class: "attach-option", onclick: move |_| panel.set(Some(Panel::Poll)),
                        div { class: "attach-icon poll", Icon { name: "chart" } }
                        div { class: "attach-text",
                            b { "Sondage" }
                            span { "Une question, jusqu'à 10 réponses, chiffré de bout en bout" }
                        }
                        Icon { name: "chevron" }
                    }
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct Page {
    photos: Vec<Photo>,
    #[serde(default)]
    next: Option<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Quick {
    All,
    Today,
    Week,
    Month,
    Year,
}

const QUICK: [(Quick, &str); 5] = [
    (Quick::All, "Toutes"),
    (Quick::Today, "Aujourd'hui"),
    (Quick::Week, "Cette semaine"),
    (Quick::Month, "Ce mois-ci"),
    (Quick::Year, "Cette année"),
];

const MONTHS: [&str; 12] = [
    "Janvier", "Février", "Mars", "Avril", "Mai", "Juin", "Juillet", "Août", "Septembre", "Octobre", "Novembre", "Décembre",
];

fn date(ms: f64) -> js_sys::Date {
    js_sys::Date::new(&JsValue::from_f64(ms))
}

/// "2026-11-26", local time.
fn iso(d: &js_sys::Date) -> String {
    format!("{:04}-{:02}-{:02}", d.get_full_year(), d.get_month() + 1, d.get_date())
}

/// from/to of a quick filter.
fn range(quick: Quick) -> (String, String) {
    let now = date(js_sys::Date::now());
    let today = iso(&now);
    let from = match quick {
        Quick::All => return (String::new(), String::new()),
        Quick::Today => today.clone(),
        Quick::Week => {
            // Weeks start on Monday.
            let back = (now.get_day() + 6) % 7;
            iso(&date(now.get_time() - back as f64 * 86_400_000.0))
        }
        Quick::Month => format!("{:04}-{:02}-01", now.get_full_year(), now.get_month() + 1),
        Quick::Year => format!("{:04}-01-01", now.get_full_year()),
    };
    (from, today)
}

fn month_label(ms: i64) -> String {
    let d = date(ms as f64);
    format!("{} {}", MONTHS[d.get_month() as usize % 12], d.get_full_year())
}

fn thumb_url(photo: &Photo) -> String {
    let encode = |v: &str| String::from(js_sys::encode_uri_component(v));
    format!("{}/api/photos/thumb?path={}&k={}", api::SERVER, encode(&photo.path), encode(&photo.key))
}

/// Full-screen grid of the backed-up photos, newest first.
#[component]
fn PhotoPicker(id: i64, panel: Signal<Option<Panel>>, replying: Signal<Option<Message>>) -> Element {
    let ctx = use_context::<Ctx>();
    let mut photos = use_signal(Vec::<Photo>::new);
    let mut next = use_signal(|| None::<String>);
    let mut loaded = use_signal(|| false);
    let mut loading = use_signal(|| false);
    let mut locked = use_signal(String::new);
    let mut error = use_signal(String::new);
    let mut from = use_signal(String::new);
    let mut to = use_signal(String::new);
    let mut quick = use_signal(|| Some(Quick::All));
    let mut selected = use_signal(Vec::<Photo>::new);
    let mut progress = use_signal(|| None::<(usize, usize)>);
    let mut generation = use_signal(|| 0u32);

    // First page (reset) or the next one.
    let mut load = move |reset: bool| {
        if !reset && (*loading.peek() || next.peek().is_none()) {
            return;
        }
        let n = if reset { *generation.peek() + 1 } else { *generation.peek() };
        generation.set(n);
        let cursor = if reset { None } else { next.peek().clone() };
        if reset {
            photos.set(vec![]);
            next.set(None);
            loaded.set(false);
            error.set(String::new());
        }
        let mut query = vec![];
        if !from.peek().is_empty() {
            query.push(format!("from={}", from.peek()));
        }
        if !to.peek().is_empty() {
            query.push(format!("to={}", to.peek()));
        }
        if let Some(cursor) = cursor {
            query.push(format!("cursor={}", String::from(js_sys::encode_uri_component(&cursor))));
        }
        let path = if query.is_empty() { "/api/photos".to_string() } else { format!("/api/photos?{}", query.join("&")) };
        loading.set(true);
        spawn(async move {
            let result = api::get::<Page>(&ctx.token(), &path).await;
            // A newer filter replaced this list.
            if *generation.peek() != n {
                return;
            }
            loading.set(false);
            match result {
                Ok(page) => {
                    photos.write().extend(page.photos);
                    next.set(page.next);
                    loaded.set(true);
                }
                Err(f) if f.status == 403 => locked.set(f.message),
                Err(f) if f.status == 401 => ctx.fail(f),
                Err(f) => error.set(f.message),
            }
        });
    };
    use_hook(move || load(true));

    let mut choose_quick = move |q: Quick| {
        let (f, t) = range(q);
        from.set(f);
        to.set(t);
        quick.set(Some(q));
        load(true);
    };

    let mut toggle = move |photo: Photo| {
        if progress.peek().is_some() {
            return;
        }
        let mut list = selected.write();
        if let Some(i) = list.iter().position(|p| p.path == photo.path) {
            list.remove(i);
        } else if list.len() >= MAX {
            ctx.notify(format!("{MAX} photos au maximum par envoi."));
        } else {
            list.push(photo);
        }
    };

    let send = move |_| {
        let list = selected.peek().clone();
        if list.is_empty() || progress.peek().is_some() {
            return;
        }
        let total = list.len();
        let reply_to = replying.peek().as_ref().map(|m| m.id);
        replying.set(None);
        progress.set(Some((0, total)));
        // Keeps going if the picker or the conversation is closed.
        spawn_forever(async move {
            let mut failed = 0;
            for (i, photo) in list.into_iter().enumerate() {
                let body = ImportPhoto { path: photo.path.clone() };
                match api::post::<_, Media>(&ctx.token(), "/api/photos/import", &body).await {
                    Ok(media) => {
                        crate::e2ee::remember_plain(&media);
                        let message = NewMessage {
                            body: String::new(),
                            media_id: Some(media.id),
                            reply_to: if i == 0 { reply_to } else { None },
                            track_id: None,
                            ..Default::default()
                        };
                        if !chat::post_message(ctx, id, message).await {
                            failed += 1;
                        }
                    }
                    Err(f) if f.status == 401 => {
                        ctx.fail(f);
                        return;
                    }
                    Err(f) => {
                        failed += 1;
                        ctx.notify(format!("{} : {}", photo.name, f.message));
                    }
                }
                if let Ok(mut p) = progress.try_write() {
                    *p = Some((i + 1, total));
                }
            }
            if failed > 0 {
                ctx.notify(if failed == 1 { "Un envoi a échoué.".to_string() } else { format!("{failed} envois ont échoué.") });
            }
            if let Ok(mut p) = panel.try_write() {
                if *p == Some(Panel::Photos) {
                    *p = None;
                }
            }
        });
    };

    let scrolled = move |e: ScrollEvent| {
        let bottom = e.scroll_top() + e.client_height() as f64;
        if bottom > e.scroll_height() as f64 - 800.0 {
            load(false);
        }
    };

    // Month sections, in the order of the list.
    let groups = {
        let mut groups: Vec<(String, Vec<Photo>)> = vec![];
        for photo in photos.read().iter() {
            let label = month_label(photo.taken);
            match groups.last_mut() {
                Some((last, items)) if *last == label => items.push(photo.clone()),
                _ => groups.push((label, vec![photo.clone()])),
            }
        }
        groups
    };
    let chosen: Vec<String> = selected.read().iter().map(|p| p.path.clone()).collect();
    let count = chosen.len();
    let sending = progress();
    let filtered = !from().is_empty() || !to().is_empty();

    rsx! {
        div { class: "backdrop photo-backdrop", onclick: move |_| panel.set(None),
            div { class: "photo-picker", onclick: move |e| e.stop_propagation(),
                header { class: "photo-head",
                    button { class: "icon", title: "Fermer", onclick: move |_| panel.set(None), Icon { name: "back" } }
                    h2 { "Mes photos" small { "SelfHost-hub" } }
                    if count > 0 && sending.is_none() {
                        button { class: "link", onclick: move |_| selected.set(vec![]), "Désélectionner" }
                    }
                }
                if !locked().is_empty() {
                    LinkNeeded { message: locked(), service: "Photos" }
                } else {
                    div { class: "photo-filters",
                        div { class: "photo-chips",
                            for (q, label) in QUICK {
                                button { key: "{label}", class: if quick() == Some(q) { "filter-chip on" } else { "filter-chip" },
                                    onclick: move |_| choose_quick(q), "{label}" }
                            }
                        }
                        div { class: "photo-dates",
                            Icon { name: "calendar" }
                            label { "Du"
                                input { r#type: "date", value: "{from}", max: "{to}",
                                    onchange: move |e| { from.set(e.value()); quick.set(None); load(true); } }
                            }
                            label { "au"
                                input { r#type: "date", value: "{to}", min: "{from}",
                                    onchange: move |e| { to.set(e.value()); quick.set(None); load(true); } }
                            }
                        }
                    }
                    div { class: "photo-scroll", onscroll: scrolled,
                        if !error().is_empty() {
                            div { class: "sheet-note error-note", "{error}"
                                button { class: "link", onclick: move |_| load(true), "Réessayer" }
                            }
                        }
                        if loaded() && groups.is_empty() {
                            div { class: "sheet-note",
                                div { class: "note-art", Icon { name: "image" } }
                                if filtered { "Aucune photo sur cette période." } else { "Aucune photo sauvegardée pour l'instant." }
                            }
                        }
                        for (label, items) in groups {
                            section { key: "{label}", class: "photo-month",
                                h4 { "{label}" }
                                div { class: "photo-grid",
                                    for photo in items {
                                        PhotoTile { key: "{photo.path}",
                                            order: chosen.iter().position(|p| *p == photo.path).map(|i| i + 1),
                                            photo: photo.clone(), on_toggle: move |p| toggle(p) }
                                    }
                                }
                            }
                        }
                        if loading() {
                            div { class: "photo-loading", span { class: "spinner" } "Chargement…" }
                        } else if next().is_some() {
                            button { class: "ghost more", onclick: move |_| load(false), "Afficher plus" }
                        }
                    }
                    div { class: if count > 0 || sending.is_some() { "photo-bar shown" } else { "photo-bar" },
                        if let Some((done, total)) = sending {
                            div { class: "photo-progress",
                                span { {format!("Envoi {}/{total}…", (done + 1).min(total))} }
                                div { class: "bar", div { style: {format!("width: {}%", done as f64 / total.max(1) as f64 * 100.0)} } }
                            }
                        } else {
                            span { class: "photo-count", b { "{count}" } " / {MAX} sélectionnée" if count > 1 { "s" } }
                            button { class: "primary", disabled: count == 0, onclick: send, "Envoyer ({count})" }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn PhotoTile(photo: Photo, order: Option<usize>, on_toggle: EventHandler<Photo>) -> Element {
    let mut broken = use_signal(|| false);
    let url = thumb_url(&photo);
    let class = if order.is_some() { "photo-tile on" } else { "photo-tile" };
    let picked = photo.clone();
    rsx! {
        button { class, title: "{photo.name}", aria_pressed: "{order.is_some()}", onclick: move |_| on_toggle.call(picked.clone()),
            if broken() {
                div { class: "photo-missing", Icon { name: crate::ui::pick(photo.is_video, "video", "image") } }
            } else {
                img { src: "{url}", alt: "", loading: "lazy", decoding: "async", draggable: "false",
                    onerror: move |_| broken.set(true) }
            }
            if photo.is_video {
                span { class: "video-badge", Icon { name: "play" } "Vidéo" }
            }
            span { class: "photo-check",
                if let Some(n) = order { "{n}" }
            }
        }
    }
}

// ---- 0.7.0: "Ce jour-là" ----

/// The photos taken on today's day and month in past years, shared by the home card and
/// its full-screen viewer.
#[derive(Clone, Default, PartialEq)]
struct DayState {
    /// Whose photos these are (a new session must not show them).
    user: i64,
    /// Local date (`YYYY-MM-DD`) of the last answer, empty before the first one.
    date: String,
    years: Vec<YearPhotos>,
    loading: bool,
}

static DAY: GlobalSignal<DayState> = Signal::global(DayState::default);

/// `localStorage` key holding the date (`YYYY-MM-DD`) the card was hidden for.
const HIDDEN_KEY: &str = "day.hidden";

fn today() -> String {
    iso(&date(js_sys::Date::now()))
}

fn is_hidden() -> bool {
    local_store::ls_get(HIDDEN_KEY).is_some_and(|d| d == today())
}

/// "Il y a 1 an" / "Il y a 3 ans"
fn years_ago_label(years: i32) -> String {
    if years == 1 { "Il y a 1 an".into() } else { format!("Il y a {years} ans") }
}

/// Asks the server once per local date and session. Failures other than "Photos not
/// linked" leave the state alone so the next check tries again.
async fn load_day(ctx: Ctx) {
    let today = today();
    let me = ctx.my_id();
    {
        let state = DAY.peek();
        if state.loading || (state.user == me && state.date == today) {
            return;
        }
    }
    {
        let mut state = DAY.write();
        if state.user != me {
            *state = DayState { user: me, ..DayState::default() };
        }
        state.loading = true;
    }
    // Minutes east of UTC.
    let tz = -(date(js_sys::Date::now()).get_timezone_offset() as i64);
    let path = format!("/api/photos/on-this-day?date={today}&tz={tz}");
    let result = api::get::<OnThisDay>(&ctx.token(), &path).await;
    let mut state = DAY.write();
    state.loading = false;
    match result {
        Ok(found) => {
            state.date = today;
            state.years = found.years;
        }
        Err(f) if f.status == 403 => {
            state.date = today;
            state.years.clear();
        }
        Err(f) if f.status == 401 => {
            drop(state);
            ctx.fail(f);
        }
        Err(_) => {}
    }
}

/// The card of the home screen: one strip of thumbnails per past year. Nothing is shown
/// while loading, on error, when empty, or once hidden for the day.
#[component]
pub fn OnThisDayCard() -> Element {
    let ctx = use_context::<Ctx>();
    let mut hidden = use_signal(is_hidden);
    use_hook(move || {
        spawn(async move {
            loop {
                load_day(ctx).await;
                hidden.set(is_hidden());
                // Also notices a date change while the app stays open.
                TimeoutFuture::new(10 * 60 * 1000).await;
            }
        });
    });
    let state = DAY.read();
    if hidden() || state.user != ctx.my_id() || state.years.is_empty() {
        return rsx! {};
    }
    let mut offset = 0;
    let rows: Vec<(YearPhotos, usize)> = state
        .years
        .iter()
        .map(|year| {
            let first = offset;
            offset += year.photos.len();
            (year.clone(), first)
        })
        .collect();
    rsx! {
        section { class: "day-card", aria_label: "Ce jour-là",
            header { class: "day-head",
                h3 { "Ce jour-là" }
                button { class: "icon", title: "Masquer jusqu'à demain", aria_label: "Masquer jusqu'à demain",
                    onclick: move |_| {
                        local_store::ls_set(HIDDEN_KEY, &today());
                        hidden.set(true);
                    },
                    Icon { name: "hangup" }
                }
            }
            for (year, first) in rows {
                div { key: "{year.year}", class: "day-year",
                    div { class: "day-year-head",
                        b { {years_ago_label(year.years_ago)} }
                        span { "{year.year}" }
                    }
                    div { class: "day-strip",
                        for (i, photo) in year.photos.iter().cloned().enumerate() {
                            DayThumb { key: "{photo.path}", photo,
                                on_open: move |_| ctx.open_overlay(Overlay::DayPhotos { start: first + i }) }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn DayThumb(photo: Photo, on_open: EventHandler<()>) -> Element {
    let mut broken = use_signal(|| false);
    let url = thumb_url(&photo);
    rsx! {
        button { class: "day-thumb", title: "{photo.name}", onclick: move |_| on_open.call(()),
            if broken() {
                div { class: "photo-missing", Icon { name: crate::ui::pick(photo.is_video, "video", "image") } }
            } else {
                img { src: "{url}", alt: "", loading: "lazy", decoding: "async", draggable: "false",
                    onerror: move |_| broken.set(true) }
            }
            if photo.is_video {
                span { class: "video-badge", Icon { name: "play" } "Vidéo" }
            }
        }
    }
}

/// `Overlay::DayPhotos { start }`: the photos of the card full screen, arrows or swipe to
/// move, Escape / back to close.
#[component]
pub fn DayViewer(start: usize) -> Element {
    let ctx = use_context::<Ctx>();
    let mut current = use_signal(|| start);
    let mut pointer = use_signal(|| None::<f64>);
    use_hook(|| js::focus_input("day-viewer"));
    let flat: Vec<(Photo, i32)> = {
        let state = DAY.read();
        if state.user == ctx.my_id() {
            state.years.iter().flat_map(|y| y.photos.iter().map(move |p| (p.clone(), y.years_ago))).collect()
        } else {
            vec![]
        }
    };
    let total = flat.len();
    let index = current().min(total.saturating_sub(1));
    let mut go = move |delta: i64| {
        let target = (*current.peek()).min(total.saturating_sub(1)) as i64 + delta;
        if target >= 0 && target < total as i64 {
            current.set(target as usize);
        }
    };
    let shown = flat.get(index).cloned();
    rsx! {
        div { class: "media-viewer", id: "day-viewer", tabindex: "0",
            onkeydown: move |e| match e.key() {
                Key::ArrowLeft => go(-1),
                Key::ArrowRight => go(1),
                _ => {}
            },
            onpointerdown: move |e| pointer.set(Some(e.client_coordinates().x)),
            onpointerup: move |e| {
                if let Some(x) = pointer() {
                    let dx = e.client_coordinates().x - x;
                    if dx > 60.0 {
                        go(-1);
                    } else if dx < -60.0 {
                        go(1);
                    }
                }
                pointer.set(None);
            },
            div { class: "media-top",
                button { class: "icon", title: "Fermer", onclick: move |_| ctx.close_overlay(), Icon { name: "back" } }
                div { class: "media-info",
                    if let Some((photo, ago)) = &shown {
                        b { {years_ago_label(*ago)} }
                        span { {crate::ui::long_day(photo.taken)} }
                    }
                }
                if total > 0 {
                    span { class: "media-count", "{index + 1} / {total}" }
                }
            }
            div { class: "media-stage day-stage",
                if let Some((photo, _)) = shown.clone() {
                    DayLarge { key: "{photo.path}", photo }
                }
            }
            if index > 0 {
                button { class: "media-nav prev", title: "Précédente", onclick: move |e| { e.stop_propagation(); go(-1) },
                    Icon { name: "back" } }
            }
            if index + 1 < total {
                button { class: "media-nav next", title: "Suivante", onclick: move |e| { e.stop_propagation(); go(1) },
                    Icon { name: "chevron" } }
            }
        }
    }
}

/// The large preview of one photo (a video shows its poster frame).
#[component]
fn DayLarge(photo: Photo) -> Element {
    let mut loaded = use_signal(|| false);
    let mut failed = use_signal(|| false);
    let url = format!("{}&size=large", thumb_url(&photo));
    rsx! {
        if failed() {
            div { class: "hint", "Aperçu indisponible." }
        } else {
            if !loaded() {
                span { class: "spinner day-wait" }
            }
            img { src: "{url}", alt: "{photo.name}", draggable: "false",
                onload: move |_| loaded.set(true), onerror: move |_| failed.set(true) }
        }
        if photo.is_video {
            span { class: "video-badge day-big-badge", Icon { name: "play" } "Vidéo" }
        }
    }
}
