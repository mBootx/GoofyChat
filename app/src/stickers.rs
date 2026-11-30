//! 0.5.0 package C (docs/contract-0.5.0.md §6): the sticker library, the sticker maker
//! (import an image, keep it whole or cut it out) and the sticker picker.
//! Canvas work (lasso, contour, trim, encoding, upload) lives in `js/stickers.js`.

use crate::{
    api, js,
    ui::{self, Icon},
    Ctx, Overlay,
};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use futures_util::StreamExt;
use proto::{limits, Sticker};
use std::cell::Cell;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/js/stickers.js")]
extern "C" {
    /// Creates the maker's state; `root_id` also accepts dropped images. Reports
    /// "loading", "loaded", "drawing", "closed", "open", "short", "err:<message>".
    #[wasm_bindgen(js_name = stickerOpen)]
    fn sticker_open(id: &str, root_id: &str, side: f64, callback: &JsValue);
    #[wasm_bindgen(js_name = stickerClose)]
    fn sticker_close(id: &str);
    #[wasm_bindgen(js_name = stickerLoadInput)]
    fn sticker_load_input(id: &str, input_id: &str);
    #[wasm_bindgen(js_name = stickerStage)]
    fn sticker_stage(id: &str, canvas_id: &str);
    #[wasm_bindgen(js_name = stickerPreview)]
    fn sticker_preview(id: &str, canvas_id: &str);
    #[wasm_bindgen(js_name = stickerSetMode)]
    fn sticker_set_mode(id: &str, cut: bool);
    #[wasm_bindgen(js_name = stickerSetOutline)]
    fn sticker_set_outline(id: &str, on: bool);
    #[wasm_bindgen(js_name = stickerRestart)]
    fn sticker_restart(id: &str);
    /// Builds, encodes and uploads the sticker; resolves to the media id.
    #[wasm_bindgen(catch, js_name = stickerExport)]
    async fn sticker_export(id: &str, side: f64, bytes: f64, on_progress: &JsValue) -> Result<JsValue, JsValue>;
}

/// Loads the sticker library (encrypted account data + any legacy stickers) into `ctx.stickers`.
pub async fn load(ctx: Ctx) {
    match crate::e2ee::load_stickers(ctx).await {
        Ok(list) => {
            let mut stickers = ctx.stickers;
            stickers.set(list);
        }
        Err(e) => ctx.fail(e),
    }
}

/// Adds a sticker to `ctx.stickers` unless it is already there.
fn remember(ctx: Ctx, sticker: Sticker) {
    let mut stickers = ctx.stickers;
    let mut list = stickers.write();
    if !list.iter().any(|s| s.id == sticker.id || s.media.id == sticker.media.id) {
        list.push(sticker);
    }
}

/// Adds this media (an upload of the maker, or a sticker seen in a conversation) to the
/// encrypted sticker library. Reports failures itself.
pub async fn add(ctx: Ctx, media_id: String) -> Option<Sticker> {
    if ctx.stickers.peek().len() >= limits::STICKERS {
        ctx.notify(format!("Ta bibliothèque est pleine ({} stickers).", limits::STICKERS));
        return None;
    }
    match crate::e2ee::add_sticker(ctx, &media_id).await {
        Ok(sticker) => {
            remember(ctx, sticker.clone());
            Some(sticker)
        }
        Err(e) => {
            ctx.notify(e);
            None
        }
    }
}

/// Whether this media is already one of the caller's stickers (subscribes the caller).
pub fn owned(ctx: Ctx, media_id: &str) -> bool {
    ctx.stickers.read().iter().any(|s| s.media.id == media_id)
}

/// Element ids of one maker; leaked once per maker so every closure can copy them.
#[derive(Clone, Copy, PartialEq)]
struct Ids {
    key: &'static str,
    root: &'static str,
    input: &'static str,
    stage: &'static str,
    preview: &'static str,
}

thread_local! {
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

fn new_ids() -> Ids {
    let n = NEXT.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    Ids {
        key: leak(format!("sm{n}")),
        root: leak(format!("sm{n}-root")),
        input: leak(format!("sm{n}-file")),
        stage: leak(format!("sm{n}-stage")),
        preview: leak(format!("sm{n}-preview")),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    /// No image yet.
    Pick,
    /// Decoding the chosen image.
    Loading,
    Edit,
    /// Encoding and uploading (progress 0..1).
    Saving(f64),
}

/// The maker itself: pick an image, then "Image entière" or "Découper" (freehand lasso),
/// optional white contour, then "Créer le sticker". Fills its parent (a flex column).
/// Used inside the picker sheet and in the `StickerMaker` overlay, never as an overlay
/// of its own.
#[component]
fn Maker(on_done: EventHandler<Sticker>, on_cancel: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let ids = use_hook(new_ids);
    let mut step = use_signal(|| Step::Pick);
    let mut has_image = use_signal(|| false);
    let mut cut = use_signal(|| false);
    let mut outline = use_signal(|| false);
    let mut closed = use_signal(|| false);
    let mut drawing = use_signal(|| false);
    let mut hint = use_signal(String::new);

    let events = use_hook(move || {
        let (callback, mut rx) = crate::channel();
        spawn(async move {
            while let Some(event) = rx.next().await {
                match event.as_str() {
                    "loading" => step.set(Step::Loading),
                    "loaded" => {
                        has_image.set(true);
                        closed.set(false);
                        drawing.set(false);
                        hint.set(String::new());
                        step.set(Step::Edit);
                    }
                    "drawing" => {
                        drawing.set(true);
                        closed.set(false);
                        hint.set(String::new());
                    }
                    "closed" => {
                        drawing.set(false);
                        closed.set(true);
                        hint.set(String::new());
                    }
                    "open" => {
                        drawing.set(false);
                        closed.set(false);
                    }
                    "short" => {
                        drawing.set(false);
                        closed.set(false);
                        hint.set("Trace un contour plus grand autour du sujet.".into());
                    }
                    other => {
                        if let Some(reason) = other.strip_prefix("err:") {
                            ctx.notify(reason.to_string());
                            if *step.peek() == Step::Loading {
                                step.set(if *has_image.peek() { Step::Edit } else { Step::Pick });
                            }
                        }
                    }
                }
            }
        });
        callback
    });
    use_drop(move || sticker_close(ids.key));

    let choose = move |_| {
        if !matches!(*step.peek(), Step::Saving(_)) {
            js::pick_file(ids.input);
        }
    };
    let mut set_cut = move |on: bool| {
        if matches!(*step.peek(), Step::Saving(_)) || *cut.peek() == on {
            return;
        }
        cut.set(on);
        hint.set(String::new());
        if !on {
            closed.set(false);
            drawing.set(false);
        }
        sticker_set_mode(ids.key, on);
    };
    let toggle_outline = move |_| {
        if matches!(*step.peek(), Step::Saving(_)) {
            return;
        }
        let on = !*outline.peek();
        outline.set(on);
        sticker_set_outline(ids.key, on);
    };
    let restart = move |_| {
        if matches!(*step.peek(), Step::Saving(_)) {
            return;
        }
        hint.set(String::new());
        sticker_restart(ids.key);
    };

    let save = move |_| {
        if matches!(*step.peek(), Step::Saving(_)) {
            return;
        }
        if *cut.peek() && !*closed.peek() {
            hint.set("Entoure d'abord ce que tu veux garder.".into());
            return;
        }
        if ctx.stickers.peek().len() >= limits::STICKERS {
            ctx.notify(format!("Ta bibliothèque est pleine ({} stickers).", limits::STICKERS));
            return;
        }
        step.set(Step::Saving(0.0));
        let (progress, mut ticks) = crate::channel();
        spawn(async move {
            while let Some(value) = ticks.next().await {
                if let Ok(f) = value.parse::<f64>() {
                    // A late tick must not bring back the progress once finished.
                    if matches!(*step.peek(), Step::Saving(_)) {
                        step.set(Step::Saving(f));
                    }
                }
            }
        });
        // Keeps going if the maker is closed during the upload.
        spawn_forever(async move {
            let side = limits::STICKER_SIDE as f64;
            let bytes = limits::STICKER_BYTES as f64;
            let created = match sticker_export(ids.key, side, bytes, &progress).await {
                Ok(value) => match value.as_string().filter(|s| !s.is_empty()) {
                    Some(media_id) => add(ctx, media_id).await,
                    None => {
                        ctx.notify("Échec de l'envoi.");
                        None
                    }
                },
                Err(e) => {
                    ctx.notify(e.as_string().unwrap_or_else(|| "Échec de l'envoi.".into()));
                    None
                }
            };
            let alive = step.try_write().map(|mut s| *s = Step::Edit).is_ok();
            if let Some(sticker) = created {
                ctx.notify("Sticker créé");
                if alive {
                    on_done.call(sticker);
                }
            }
        });
    };

    let wide = *ctx.wide.read() || ctx.desktop;
    let current = step();
    let saving = match current {
        Step::Saving(p) => Some(p),
        _ => None,
    };
    let is_cut = cut();
    let is_whole = !is_cut;
    let is_closed = closed();
    let outline_on = outline();
    let show_preview = !is_cut || is_closed;
    let hint_text = hint();

    rsx! {
        div { id: ids.root, class: "sm",
            onmounted: move |_| sticker_open(ids.key, ids.root, limits::STICKER_SIDE as f64, &events),
            input { id: ids.input, class: "hidden", r#type: "file", accept: "image/*",
                onchange: move |_| sticker_load_input(ids.key, ids.input) }
            match current {
                Step::Pick | Step::Loading => rsx! {
                    div { class: "sm-pick",
                        button { class: "sm-drop", disabled: current == Step::Loading, onclick: choose,
                            div { class: "sm-drop-art",
                                if current == Step::Loading {
                                    span { class: "spinner" }
                                } else {
                                    Icon { name: "sticker" }
                                }
                            }
                            if current == Step::Loading {
                                b { "Ouverture de l'image…" }
                            } else {
                                b { "Choisis une image" }
                                span { "Garde-la entière ou découpe ce que tu veux, au doigt ou à la souris." }
                                if wide {
                                    small { "ou dépose-la ici" }
                                }
                            }
                        }
                    }
                    if current == Step::Pick {
                        div { class: "sm-actions",
                            button { class: "ghost", onclick: move |_| on_cancel.call(()), "Annuler" }
                        }
                    }
                },
                _ => rsx! {
                    div { class: "segments sm-modes", role: "tablist",
                        button { class: if is_cut { "segment" } else { "segment on" }, role: "tab", aria_selected: "{is_whole}",
                            disabled: saving.is_some(), onclick: move |_| set_cut(false),
                            Icon { name: "image" } "Image entière" }
                        button { class: if is_cut { "segment on" } else { "segment" }, role: "tab", aria_selected: "{is_cut}",
                            disabled: saving.is_some(), onclick: move |_| set_cut(true),
                            Icon { name: "scissors" } "Découper" }
                    }
                    div { class: if is_cut { "sm-stage cut" } else { "sm-stage" },
                        canvas { id: ids.stage, class: "sm-canvas",
                            aria_label: if is_cut { "Image : entoure au doigt ou à la souris ce que tu veux garder" } else { "Image" },
                            onmounted: move |_| sticker_stage(ids.key, ids.stage) }
                        if is_cut && !is_closed && !drawing() {
                            div { class: if hint_text.is_empty() { "sm-hint" } else { "sm-hint warn" },
                                Icon { name: "scissors" }
                                if hint_text.is_empty() { "Entoure ce que tu veux garder" } else { "{hint_text}" }
                            }
                        }
                        div { class: if show_preview { "sm-preview shown" } else { "sm-preview" }, aria_hidden: "true",
                            small { "Aperçu" }
                            canvas { id: ids.preview, onmounted: move |_| sticker_preview(ids.key, ids.preview) }
                        }
                    }
                    div { class: "sm-tools",
                        if is_cut {
                            button { class: "sm-tool", disabled: !is_closed || saving.is_some(), onclick: restart,
                                Icon { name: "undo" } "Recommencer" }
                        }
                        button { class: if outline_on { "sm-tool on" } else { "sm-tool" }, role: "switch",
                            aria_checked: "{outline_on}", disabled: saving.is_some(), onclick: toggle_outline,
                            span { class: if outline_on { "switch on" } else { "switch" } }
                            "Contour blanc"
                        }
                        span { class: "grow" }
                        button { class: "sm-tool plain", disabled: saving.is_some(), onclick: choose,
                            Icon { name: "image" } "Changer" }
                    }
                    div { class: "sm-actions",
                        button { class: "ghost", disabled: saving.is_some(), onclick: move |_| on_cancel.call(()), "Annuler" }
                        button { class: "primary", disabled: saving.is_some() || (is_cut && !is_closed), onclick: save,
                            if let Some(p) = saving {
                                span { class: "spinner" }
                                {format!("Envoi… {} %", (p * 100.0).round() as i64)}
                            } else {
                                Icon { name: "check" }
                                "Créer le sticker"
                            }
                        }
                    }
                },
            }
        }
    }
}

/// Grid of the caller's stickers plus "Créer un sticker" (the maker opens inside the
/// picker, never as an overlay, since the picker is used inside overlays).
#[component]
pub fn StickerPicker(on_pick: EventHandler<Sticker>, on_close: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let mut making = use_signal(|| false);
    let mut fresh = use_signal(|| None::<i64>);
    use_hook(move || {
        if ctx.stickers.peek().is_empty() {
            spawn(load(ctx));
        }
    });

    // Newest first.
    let list: Vec<Sticker> = ctx.stickers.read().iter().rev().cloned().collect();
    let count = list.len();
    let full = count >= limits::STICKERS;
    let create = move |_| {
        if full {
            ctx.notify(format!("Ta bibliothèque est pleine ({} stickers).", limits::STICKERS));
        } else {
            making.set(true);
        }
    };
    let just_made = fresh();

    rsx! {
        div { class: "backdrop sticker-backdrop", onclick: move |_| on_close.call(()),
            div { class: if making() { "sheet sticker-sheet making" } else { "sheet sticker-sheet" },
                role: "dialog", aria_label: "Stickers",
                onclick: move |e| e.stop_propagation(),
                if making() {
                    div { class: "sheet-head",
                        button { class: "icon", title: "Retour aux stickers", onclick: move |_| making.set(false), Icon { name: "back" } }
                        div { class: "sheet-title",
                            b { "Nouveau sticker" }
                            span { "Image entière ou découpée" }
                        }
                        button { class: "icon", title: "Fermer", onclick: move |_| on_close.call(()), Icon { name: "hangup" } }
                    }
                    Maker {
                        on_done: move |sticker: Sticker| {
                            fresh.set(Some(sticker.id));
                            making.set(false);
                        },
                        on_cancel: move |_| making.set(false),
                    }
                } else {
                    div { class: "sheet-head",
                        div { class: "sheet-badge", Icon { name: "sticker" } }
                        div { class: "sheet-title",
                            b { "Stickers" }
                            span {
                                if count == 0 { "Ta collection" } else { "{count} / {limits::STICKERS}" }
                            }
                        }
                        button { class: "icon", title: "Fermer", onclick: move |_| on_close.call(()), Icon { name: "hangup" } }
                    }
                    if list.is_empty() {
                        div { class: "sticker-empty",
                            div { class: "sticker-empty-art", Icon { name: "sticker" } }
                            b { "Pas encore de stickers" }
                            p { "Transforme tes images en stickers : garde l'image entière ou découpe juste le sujet." }
                            button { class: "primary", onclick: create, Icon { name: "plus" } "Créer un sticker" }
                        }
                    } else {
                        div { class: "sticker-scroll",
                            div { class: "sticker-grid",
                                button { class: "sticker-cell sticker-new", title: "Créer un sticker", onclick: create,
                                    Icon { name: "plus" }
                                    span { "Créer" }
                                }
                                for sticker in list {
                                    {
                                        let class = if just_made == Some(sticker.id) { "sticker-cell fresh" } else { "sticker-cell" };
                                        let src = api::media_url(&sticker.media.id);
                                        let picked = sticker.clone();
                                        rsx! {
                                            button { key: "{sticker.id}", class, title: "Choisir ce sticker", aria_label: "Sticker",
                                                onclick: move |_| on_pick.call(picked.clone()),
                                                if !src.is_empty() {
                                                    img { src, alt: "", loading: "lazy", decoding: "async", draggable: "false" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Deletes stickers (encrypted batch + legacy rows), keeping `ctx.stickers` in step.
async fn delete_all(ctx: Ctx, ids: Vec<i64>) -> usize {
    let (encrypted, legacy): (Vec<i64>, Vec<i64>) = ids.into_iter().partition(|&id| crate::e2ee::is_event(id));
    let mut done = 0;
    if !encrypted.is_empty() {
        match crate::e2ee::remove_stickers(ctx, &encrypted).await {
            Ok(removed) => {
                let mut stickers = ctx.stickers;
                stickers.write().retain(|s| !encrypted.contains(&s.id));
                done += removed;
            }
            Err(e) => {
                ctx.notify(e);
                return done;
            }
        }
    }
    for id in legacy {
        match api::delete(&ctx.token(), &format!("/api/stickers/{id}")).await {
            Ok(()) => {
                let mut stickers = ctx.stickers;
                stickers.write().retain(|s| s.id != id);
                done += 1;
            }
            Err(e) => {
                ctx.fail(e);
                break;
            }
        }
    }
    if done > 0 {
        ctx.notify(if done == 1 { "Sticker supprimé".to_string() } else { format!("{done} stickers supprimés") });
    }
    done
}

/// `Screen::Stickers`: manage the library (create, delete).
#[component]
pub fn StickerLibrary() -> Element {
    let ctx = use_context::<Ctx>();
    let mut loaded = use_signal(|| false);
    let mut selecting = use_signal(|| false);
    let mut selected = use_signal(Vec::<i64>::new);
    let mut confirm_many = use_signal(|| false);
    let mut detail = use_signal(|| None::<Sticker>);
    let mut confirm_one = use_signal(|| false);
    let mut busy = use_signal(|| false);
    use_hook(move || {
        spawn(async move {
            load(ctx).await;
            loaded.set(true);
        })
    });

    let list: Vec<Sticker> = ctx.stickers.read().iter().rev().cloned().collect();
    let count = list.len();
    let full = count >= limits::STICKERS;
    let chosen: Vec<i64> = selected.read().iter().copied().filter(|id| list.iter().any(|s| s.id == *id)).collect();
    let picked = chosen.len();
    let selecting_now = selecting();

    let create = move |_| {
        if full {
            ctx.notify(format!("Ta bibliothèque est pleine ({} stickers).", limits::STICKERS));
        } else {
            ctx.open_overlay(Overlay::StickerMaker);
        }
    };
    let mut toggle = move |id: i64| {
        let mut list = selected.write();
        if let Some(i) = list.iter().position(|x| *x == id) {
            list.remove(i);
        } else {
            list.push(id);
        }
        confirm_many.set(false);
    };
    let delete_selected = move |_| {
        if busy() {
            return;
        }
        if !confirm_many() {
            confirm_many.set(true);
            return;
        }
        let ids: Vec<i64> = {
            let library = ctx.stickers.peek();
            selected.peek().iter().copied().filter(|id| library.iter().any(|s| s.id == *id)).collect()
        };
        if ids.is_empty() {
            return;
        }
        busy.set(true);
        spawn_forever(async move {
            delete_all(ctx, ids).await;
            if let Ok(mut b) = busy.try_write() {
                *b = false;
            }
            if let Ok(mut s) = selected.try_write() {
                s.clear();
            }
            if let Ok(mut s) = selecting.try_write() {
                *s = false;
            }
            if let Ok(mut c) = confirm_many.try_write() {
                *c = false;
            }
        });
    };
    let delete_one = move |_| {
        if busy() {
            return;
        }
        let Some(sticker) = detail.peek().clone() else { return };
        if !confirm_one() {
            confirm_one.set(true);
            return;
        }
        busy.set(true);
        spawn_forever(async move {
            let done = delete_all(ctx, vec![sticker.id]).await;
            if let Ok(mut b) = busy.try_write() {
                *b = false;
            }
            if done > 0 {
                if let Ok(mut d) = detail.try_write() {
                    *d = None;
                }
            }
        });
    };

    rsx! {
        div { class: "screen sticker-library",
            header {
                button { class: "icon", title: "Retour", onclick: move |_| ctx.back(), Icon { name: "back" } }
                h2 { "Mes stickers"
                    small {
                        if selecting_now {
                            if picked == 0 { "Touche les stickers à supprimer" } else { "{picked} sélectionné" if picked > 1 { "s" } }
                        } else {
                            "{count} / {limits::STICKERS}"
                        }
                    }
                }
                if count > 0 {
                    button { class: "link", disabled: busy(),
                        onclick: move |_| {
                            let on = !selecting();
                            selecting.set(on);
                            selected.set(vec![]);
                            confirm_many.set(false);
                        },
                        if selecting_now { "Annuler" } else { "Sélectionner" }
                    }
                }
                if !selecting_now {
                    button { class: "icon", title: "Créer un sticker", onclick: create, Icon { name: "plus" } }
                }
            }
            div { class: "sticker-scroll",
                if list.is_empty() {
                    if loaded() {
                        div { class: "sticker-empty",
                            div { class: "sticker-empty-art", Icon { name: "sticker" } }
                            b { "Ta collection est vide" }
                            p { "Crée des stickers à partir de tes images, ou garde ceux que tes amis t'envoient (appui long sur un sticker, puis « Ajouter à mes stickers »)." }
                            button { class: "primary", onclick: create, Icon { name: "plus" } "Créer un sticker" }
                        }
                    } else {
                        div { class: "sticker-loading", span { class: "spinner" } "Chargement…" }
                    }
                } else {
                    div { class: if selecting_now { "sticker-grid selecting" } else { "sticker-grid" },
                        if !selecting_now {
                            button { class: "sticker-cell sticker-new", title: "Créer un sticker", onclick: create,
                                Icon { name: "plus" }
                                span { "Créer" }
                            }
                        }
                        for sticker in list {
                            {
                                let id = sticker.id;
                                let on = chosen.contains(&id);
                                let class = if selecting_now && on { "sticker-cell on" } else { "sticker-cell" };
                                let src = api::media_url(&sticker.media.id);
                                let tapped = sticker.clone();
                                let pressed = sticker.clone();
                                let title = if selecting_now { "Sélectionner" } else { "Voir le sticker" };
                                let state = match (selecting_now, on) {
                                    (true, true) => "true",
                                    (true, false) => "false",
                                    _ => "",
                                };
                                rsx! {
                                    button { key: "{id}", class, title, aria_pressed: state,
                                        onclick: move |_| {
                                            if *selecting.peek() {
                                                toggle(id);
                                            } else {
                                                confirm_one.set(false);
                                                detail.set(Some(tapped.clone()));
                                            }
                                        },
                                        // Right click, or a long press on touch screens.
                                        oncontextmenu: move |e: MouseEvent| {
                                            e.prevent_default();
                                            if !*selecting.peek() {
                                                confirm_one.set(false);
                                                detail.set(Some(pressed.clone()));
                                            }
                                        },
                                        if !src.is_empty() {
                                            img { src, alt: "", loading: "lazy", decoding: "async", draggable: "false" }
                                        }
                                        if selecting_now {
                                            span { class: "sticker-check",
                                                if on { Icon { name: "check" } }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div { class: if selecting_now && picked > 0 { "sticker-bar shown" } else { "sticker-bar" },
                span { class: "sticker-count", b { "{picked}" } " sticker" if picked > 1 { "s" } }
                button { class: "primary danger", disabled: busy() || picked == 0, onclick: delete_selected,
                    Icon { name: "trash" }
                    if confirm_many() { "Confirmer la suppression" } else { "Supprimer" }
                }
            }
            if let Some(sticker) = detail() {
                div { class: "backdrop sticker-backdrop", onclick: move |_| detail.set(None),
                    div { class: "sheet sticker-detail", role: "dialog", aria_label: "Sticker",
                        onclick: move |e| e.stop_propagation(),
                        div { class: "sheet-head",
                            div { class: "sheet-title",
                                b { "Sticker" }
                                span { "Créé le {ui::long_day(sticker.created_at)}" }
                            }
                            button { class: "icon", title: "Fermer", onclick: move |_| detail.set(None), Icon { name: "hangup" } }
                        }
                        div { class: "sticker-detail-art",
                            img { src: api::media_url(&sticker.media.id), alt: "Sticker", draggable: "false" }
                        }
                        button { class: "action danger", disabled: busy(), onclick: delete_one,
                            Icon { name: "trash" }
                            if confirm_one() { "Confirmer la suppression" } else { "Supprimer le sticker" }
                        }
                    }
                }
            }
        }
    }
}

/// `Overlay::StickerMaker`: the maker, full screen (a centred panel on wide screens).
#[component]
pub fn StickerMaker() -> Element {
    let ctx = use_context::<Ctx>();
    rsx! {
        div { class: "sm-screen", onclick: move |_| ctx.close_overlay(),
            div { class: "sm-panel", role: "dialog", aria_label: "Nouveau sticker",
                onclick: move |e| e.stop_propagation(),
                header {
                    button { class: "icon", title: "Fermer", onclick: move |_| ctx.close_overlay(), Icon { name: "hangup" } }
                    h2 { "Nouveau sticker" small { "Image entière ou découpée" } }
                }
                div { class: "sm-body",
                    Maker {
                        on_done: move |_: Sticker| ctx.close_overlay(),
                        on_cancel: move |_| ctx.close_overlay(),
                    }
                }
            }
        }
    }
}
