//! 0.5.0 package B (docs/contract-0.5.0.md §5): text, stickers and music over a photo or
//! video before it is sent (story composer, chat camera), and the read-only rendering of
//! those layers everywhere the media is shown.
//!
//! Box rule (§5.2): layer positions are fractions of the displayed media rectangle. Every
//! place that shows a media with layers uses the same markup:
//!
//! ```text
//! <any positioned stage, style = ratio_style(width / height)>
//!   div.decor-fit        absolute, inset 0, `container-type: size`
//!     div.decor-box      centred, exactly the media's aspect ratio ("contain" by sizing)
//!       img / video      100% × 100%
//!       Layers           inset 0, `container-type: size`: text and sticker sizes in `cqw`
//! ```
//!
//! [`DecorEditor`] draws its own `.decor-fit > .decor-box` over the stage, so it lines up
//! with the media's box as long as both inherit the same `--ratio` and fill the same stage.
//! Pointer maths live in `js/decor.js`, which reports the results as strings.

use crate::{api, js, music, stickers, ui::Icon, Ctx};
use dioxus::prelude::*;
use futures_util::StreamExt;
use proto::{limits, Layer, LayerContent, Sticker, TextStyle, Track, FONTS, NAME_COLORS};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/js/decor.js")]
extern "C" {
    /// Wires the gestures of the editor surface; returns a handle for `js::off_listener`.
    #[wasm_bindgen(js_name = decorAttach)]
    fn decor_attach(surface_id: &str, callback: &JsValue) -> JsValue;
    #[wasm_bindgen(js_name = decorModal)]
    fn decor_modal(open: bool);
    #[wasm_bindgen(js_name = decorRatio)]
    fn decor_ratio(id: &str) -> f64;
    #[wasm_bindgen(js_name = decorMusic)]
    fn decor_music(on: bool);
}

const SURFACE_ID: &str = "decor-surface";
const INPUT_ID: &str = "decor-input";
const WHITE: &str = "#ffffff";

/// What the editor produces, sent with the media (`NewStory`/`NewMessage` `layers` and `track_id`).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Decor {
    pub layers: Vec<Layer>,
    pub track: Option<Track>,
}

// ---- box helpers (shared with the story viewer, the composers and the media viewer) ----

/// Width / height of the loaded `<img>` or `<video>` with this id, 0 when not known yet.
/// Call it from the media's `onload` / `onloadedmetadata`.
pub fn media_ratio(id: &str) -> f64 {
    let ratio = decor_ratio(id);
    if ratio.is_finite() && ratio > 0.0 {
        ratio
    } else {
        0.0
    }
}

/// Ratio from known pixel dimensions (e.g. `Story::width`/`height`), 0 when unknown.
pub fn ratio_of(width: i64, height: i64) -> f64 {
    if width > 0 && height > 0 {
        width as f64 / height as f64
    } else {
        0.0
    }
}

/// Inline style giving the media ratio to the `.decor-box` inside (empty when unknown:
/// the box then falls back to 9:16).
pub fn ratio_style(ratio: f64) -> String {
    if ratio.is_finite() && ratio > 0.0 {
        format!("--ratio: {ratio:.5}")
    } else {
        String::new()
    }
}

// ---- rendering ----

fn style_name(style: TextStyle) -> &'static str {
    match style {
        TextStyle::Plain => "plain",
        TextStyle::Boxed => "boxed",
        TextStyle::Outline => "outline",
    }
}

fn font_class(base: &str, font: &str) -> String {
    if font.is_empty() {
        base.to_string()
    } else {
        format!("{base} font-{font}")
    }
}

/// Black or white, whichever reads best on `color` (`#rrggbb`), for boxed text.
fn ink(color: &str) -> &'static str {
    let hex = color.trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return WHITE;
    }
    let channel = |i: usize| {
        let v = u8::from_str_radix(&hex[i..i + 2], 16).map(f64::from).unwrap_or(255.0) / 255.0;
        if v <= 0.039_28 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * channel(0) + 0.7152 * channel(2) + 0.0722 * channel(4);
    // Same contrast against black and white at about 0.18.
    if luminance > 0.18 {
        "#111111"
    } else {
        WHITE
    }
}

/// One layer. `index` makes it editable (`data-layer` / `data-v` for `js/decor.js`).
#[component]
fn LayerNode(layer: Layer, #[props(default)] index: Option<usize>, #[props(default)] hidden: bool) -> Element {
    let place = format!(
        "left: {:.3}%; top: {:.3}%; --s: {:.4}; --r: {:.2}deg",
        layer.x * 100.0,
        layer.y * 100.0,
        layer.scale,
        layer.rotation
    );
    let data_layer = index.map(|i| i.to_string());
    let data_v = index.map(|_| format!("{} {} {} {}", layer.x, layer.y, layer.scale, layer.rotation));
    let hide = if hidden { " layer-hidden" } else { "" };
    match layer.content {
        LayerContent::Text { text, color, font, style } => {
            let class = format!("layer text {}{hide}", style_name(style));
            let style_attr = format!("{place}; --c: {color}; --ink: {}", ink(&color));
            rsx! {
                div { class, style: style_attr, "data-layer": data_layer, "data-v": data_v,
                    span { class: font_class("layer-line", &font),
                        span { class: "layer-ink", "{text}" }
                    }
                }
            }
        }
        LayerContent::Sticker { media_id } => {
            let class = format!("layer sticker{hide}");
            let src = api::media_url(&media_id);
            rsx! {
                div { class, style: place, "data-layer": data_layer, "data-v": data_v,
                    if !src.is_empty() {
                        img { src, alt: "Sticker", draggable: "false", decoding: "async" }
                    }
                }
            }
        }
    }
}

/// Read-only layers. Absolutely fills its nearest positioned ancestor (`inset: 0`), which the
/// caller makes exactly the displayed media box (see contract §5.2).
#[component]
pub fn Layers(layers: Vec<Layer>) -> Element {
    if layers.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "layers",
            for (i, layer) in layers.into_iter().enumerate() {
                LayerNode { key: "{i}", layer }
            }
        }
    }
}

// ---- editor ----

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    None,
    Stickers,
    Music,
    /// The small menu of the music chip: play/pause, change, remove.
    MusicMenu,
}

/// The text being typed: a new layer (`index` none) or an existing one.
#[derive(Clone, PartialEq, Debug)]
struct Draft {
    index: Option<usize>,
    text: String,
    color: String,
    font: String,
    style: TextStyle,
}

/// The last colour, font and style used, for the next text.
#[derive(Clone, PartialEq, Debug)]
struct Pen {
    color: String,
    font: String,
    style: TextStyle,
}

fn palette() -> impl Iterator<Item = &'static str> {
    [WHITE, "#000000"].into_iter().chain(NAME_COLORS)
}

fn centred(content: LayerContent) -> Layer {
    Layer { x: 0.5, y: 0.5, scale: 1.0, rotation: 0.0, content }
}

fn too_many(ctx: Ctx) {
    ctx.notify(format!("{} éléments au plus par photo ou vidéo.", limits::LAYERS));
}

fn new_text(ctx: Ctx, decor: Signal<Decor>, mut draft: Signal<Option<Draft>>, pen: Signal<Pen>) {
    if decor.peek().layers.len() >= limits::LAYERS {
        too_many(ctx);
        return;
    }
    let pen = pen.peek().clone();
    draft.set(Some(Draft { index: None, text: String::new(), color: pen.color, font: pen.font, style: pen.style }));
}

fn edit_text(decor: Signal<Decor>, mut draft: Signal<Option<Draft>>, index: usize) {
    let found = decor.peek().layers.get(index).and_then(|l| match &l.content {
        LayerContent::Text { text, color, font, style } => {
            Some(Draft { index: Some(index), text: text.clone(), color: color.clone(), font: font.clone(), style: *style })
        }
        LayerContent::Sticker { .. } => None,
    });
    if found.is_some() {
        draft.set(found);
    }
}

/// "OK": adds or updates the text layer (an emptied text removes it).
fn commit(ctx: Ctx, mut decor: Signal<Decor>, mut draft: Signal<Option<Draft>>, mut pen: Signal<Pen>) {
    let Some(d) = draft.peek().clone() else { return };
    draft.set(None);
    pen.set(Pen { color: d.color.clone(), font: d.font.clone(), style: d.style });
    let text: String = d.text.trim().chars().take(limits::LAYER_TEXT_CHARS).collect();
    let empty = text.is_empty();
    let content = LayerContent::Text { text, color: d.color, font: d.font, style: d.style };
    let count = decor.peek().layers.len();
    match d.index {
        Some(i) if i < count => {
            let mut all = decor.write();
            if empty {
                all.layers.remove(i);
            } else {
                all.layers[i].content = content;
            }
        }
        Some(_) => {}
        None if empty => {}
        None if count >= limits::LAYERS => too_many(ctx),
        None => decor.write().layers.push(centred(content)),
    }
}

fn set_place(layer: &mut Layer, x: f64, y: f64, scale: f64, rotation: f64) {
    if x.is_finite() && y.is_finite() {
        layer.x = x.clamp(0.0, 1.0);
        layer.y = y.clamp(0.0, 1.0);
    }
    if scale.is_finite() {
        layer.scale = scale.clamp(0.2, 6.0);
    }
    if rotation.is_finite() {
        layer.rotation = rotation;
    }
}

/// A message from `js/decor.js`.
fn on_event(
    ctx: Ctx,
    mut decor: Signal<Decor>,
    mut tool: Signal<Tool>,
    mut draft: Signal<Option<Draft>>,
    pen: Signal<Pen>,
    event: &str,
) {
    let mut parts = event.split(':');
    let kind = parts.next().unwrap_or_default();
    let numbers: Vec<f64> = parts.filter_map(|p| p.parse::<f64>().ok()).collect();
    let index = numbers.first().filter(|i| **i >= 0.0).map(|i| *i as usize);
    match kind {
        "move" => {
            if let &[i, x, y, scale, rotation] = numbers.as_slice() {
                let i = i as usize;
                if i < decor.peek().layers.len() {
                    set_place(&mut decor.write().layers[i], x, y, scale, rotation);
                }
            }
        }
        "tap" => {
            if let Some(i) = index {
                if draft.peek().is_none() {
                    edit_text(decor, draft, i);
                }
            }
        }
        "del" => {
            if let Some(i) = index {
                if i < decor.peek().layers.len() {
                    decor.write().layers.remove(i);
                }
            }
        }
        "blank" => {
            if draft.peek().is_none() && *tool.peek() == Tool::None {
                new_text(ctx, decor, draft, pen);
            }
        }
        "escape" => {
            if draft.peek().is_some() {
                draft.set(None);
            }
            if *tool.peek() != Tool::None {
                tool.set(Tool::None);
            }
        }
        _ => {}
    }
}

/// Editing tools over a preview: Texte, Stickers, Musique; drag, pinch/wheel to resize,
/// two-finger/shift-wheel to rotate, drag onto the bin to delete. Same box rule as [`Layers`].
///
/// Place it inside the stage that holds the media's `.decor-fit` (both inherit `--ratio`
/// from a common ancestor); a `<video data-decor-media>` there is muted while a song is set.
#[component]
pub fn DecorEditor(decor: Signal<Decor>) -> Element {
    let ctx = use_context::<Ctx>();
    let mut decor = decor;
    let mut tool = use_signal(|| Tool::None);
    let draft = use_signal(|| None::<Draft>);
    let pen = use_signal(|| Pen { color: WHITE.to_string(), font: String::new(), style: TextStyle::Plain });
    let mut bound = use_signal(|| None::<JsValue>);

    let callback = use_hook(move || {
        let (callback, mut events) = crate::channel();
        spawn(async move {
            while let Some(event) = events.next().await {
                on_event(ctx, decor, tool, draft, pen, &event);
            }
        });
        callback
    });
    use_drop(move || {
        if let Some(handle) = bound.peek().as_ref() {
            js::off_listener(handle);
        }
        decor_modal(false);
        decor_music(false);
        music::stop("decor:");
    });

    // Escape and gestures belong to the open sheet or text entry.
    use_effect(move || decor_modal(draft.read().is_some() || *tool.read() != Tool::None));
    // Preview videos go muted while a song is set.
    let has_track = use_memo(move || decor.read().track.is_some());
    use_effect(move || decor_music(has_track()));

    let current = decor.read().clone();
    let slot = current.track.as_ref().map(|t| format!("decor:{}", t.id)).unwrap_or_default();
    let state = music::use_slot(slot.clone());
    // The song preview loops while editing.
    use_effect(move || {
        let ended = state.read().as_ref().is_some_and(|p| p.ended);
        if ended {
            if let Some(track) = decor.peek().track.clone() {
                music::play(&format!("decor:{}", track.id), &track);
            }
        }
    });
    let playing = current.track.is_some() && state().is_some_and(|p| p.playing || p.loading);

    let editing = draft.read().as_ref().and_then(|d| d.index);
    let typing = draft.read().is_some();
    let menu = tool() == Tool::MusicMenu;

    let add_text = move |_| new_text(ctx, decor, draft, pen);
    let add_sticker = move |_| {
        if decor.peek().layers.len() >= limits::LAYERS {
            too_many(ctx);
        } else {
            tool.set(Tool::Stickers);
        }
    };
    let pick_music = move |_| {
        let has = decor.peek().track.is_some();
        tool.set(if has { Tool::MusicMenu } else { Tool::Music });
    };
    let toggle_song = {
        let slot = slot.clone();
        move |_| {
            if let Some(track) = decor.peek().track.clone() {
                music::toggle(&slot, &track, state.peek().as_ref());
            }
            tool.set(Tool::None);
        }
    };
    let remove_song = move |_| {
        music::stop("decor:");
        decor.write().track = None;
        tool.set(Tool::None);
    };

    rsx! {
        div { class: "decor-editor",
            div { id: SURFACE_ID, class: "decor-surface",
                onmounted: move |_| {
                    if let Some(old) = bound.peek().as_ref() {
                        js::off_listener(old);
                    }
                    bound.set(Some(decor_attach(SURFACE_ID, &callback)));
                },
                div { class: "decor-fit",
                    div { class: "decor-box",
                        div { class: "layers editing",
                            for (i, layer) in current.layers.iter().cloned().enumerate() {
                                LayerNode { key: "{i}", layer, index: Some(i), hidden: editing == Some(i) }
                            }
                        }
                        div { class: "decor-guide v" }
                        div { class: "decor-guide h" }
                    }
                }
            }
            if !typing {
                div { class: "decor-tools",
                    button { class: "decor-tool", title: "Texte", aria_label: "Ajouter du texte", onclick: add_text,
                        span { class: "decor-aa", "Aa" }
                        span { class: "decor-tool-label", "Texte" }
                    }
                    button { class: "decor-tool", title: "Stickers", aria_label: "Ajouter un sticker", onclick: add_sticker,
                        Icon { name: "sticker" }
                        span { class: "decor-tool-label", "Stickers" }
                    }
                    button { class: if current.track.is_some() { "decor-tool on" } else { "decor-tool" },
                        title: "Musique", aria_label: "Ajouter de la musique", onclick: pick_music,
                        Icon { name: "music" }
                        span { class: "decor-tool-label", "Musique" }
                    }
                }
                if let Some(track) = current.track.clone() {
                    button { class: "decor-chip", title: "Changer ou retirer la musique",
                        onclick: move |_| tool.set(Tool::MusicMenu),
                        music::Cover { track: track.clone(), size: 64 }
                        span { class: "decor-chip-text",
                            b { "{track.title}" }
                            if !track.artist.is_empty() {
                                span { " · {track.artist}" }
                            }
                        }
                        music::Eq { paused: !playing }
                    }
                }
            }
            if menu {
                div { class: "decor-menu-backdrop", onclick: move |_| tool.set(Tool::None) }
                div { class: "decor-menu", role: "menu",
                    button { role: "menuitem", onclick: toggle_song,
                        Icon { name: crate::ui::pick(playing, "pause", "play") }
                        if playing { "Mettre en pause" } else { "Écouter" }
                    }
                    button { role: "menuitem", onclick: move |_| tool.set(Tool::Music),
                        Icon { name: "music" }
                        "Changer de morceau"
                    }
                    button { class: "danger", role: "menuitem", onclick: remove_song,
                        Icon { name: "trash" }
                        "Retirer la musique"
                    }
                }
            }
            div { class: "decor-bin", "data-bin": "1", aria_hidden: "true", Icon { name: "trash" } }
            if typing {
                TextEntry { draft,
                    on_done: move |_| commit(ctx, decor, draft, pen),
                    on_cancel: move |_| { let mut d = draft; d.set(None); },
                }
            }
            match tool() {
                Tool::Stickers => rsx! {
                    div { class: "decor-host",
                        stickers::StickerPicker {
                            on_pick: move |sticker: Sticker| {
                                tool.set(Tool::None);
                                if decor.peek().layers.len() >= limits::LAYERS {
                                    too_many(ctx);
                                } else {
                                    decor.write().layers.push(centred(LayerContent::Sticker { media_id: sticker.media.id }));
                                }
                            },
                            on_close: move |_| tool.set(Tool::None),
                        }
                    }
                },
                Tool::Music => rsx! {
                    div { class: "decor-host",
                        music::TrackPicker {
                            on_pick: move |track: Track| {
                                tool.set(Tool::None);
                                music::play(&format!("decor:{}", track.id), &track);
                                decor.write().track = Some(track);
                            },
                            on_close: move |_| tool.set(Tool::None),
                        }
                    }
                },
                _ => rsx! {},
            }
        }
    }
}

/// Full-screen text entry over the dimmed preview: the text, its font, style and colour.
/// A tap beside the text (or "OK") commits it.
#[component]
fn TextEntry(draft: Signal<Option<Draft>>, on_done: EventHandler<()>, on_cancel: EventHandler<()>) -> Element {
    let mut draft = draft;
    use_hook(|| js::focus_input(INPUT_ID));
    let Some(d) = draft() else {
        return rsx! {};
    };
    let count = d.text.chars().count();
    let kind = style_name(d.style);
    let colors = format!("--c: {}; --ink: {}", d.color, ink(&d.color));
    let (next, label) = match d.style {
        TextStyle::Plain => (TextStyle::Boxed, "Style : simple"),
        TextStyle::Boxed => (TextStyle::Outline, "Style : encadré"),
        TextStyle::Outline => (TextStyle::Plain, "Style : contour"),
    };
    let lines = d.text.split('\n').count().max(1);
    let input_class = font_class(&format!("decor-input {kind}"), &d.font);
    let system = d.font.is_empty();

    rsx! {
        div { class: "decor-text", onpointerdown: move |_| on_done.call(()),
            div { class: "decor-text-top", onpointerdown: move |e| e.stop_propagation(),
                button { class: "decor-text-cancel", onclick: move |_| on_cancel.call(()), "Annuler" }
                button { class: "decor-style {kind}", title: label, aria_label: label, style: "{colors}",
                    onclick: move |_| {
                        if let Some(d) = &mut *draft.write() {
                            d.style = next;
                        }
                    },
                    span { "A" }
                }
                button { class: "decor-done", onclick: move |_| on_done.call(()), "OK" }
            }
            div { class: "decor-fonts", onpointerdown: move |e| e.stop_propagation(),
                button { class: if system { "decor-font on" } else { "decor-font" },
                    onclick: move |_| {
                        if let Some(d) = &mut *draft.write() {
                            d.font = String::new();
                        }
                    },
                    span { "Classique" }
                }
                for f in FONTS {
                    button { key: "{f.id}", class: if d.font == f.id { "decor-font on" } else { "decor-font" },
                        onclick: move |_| {
                            if let Some(d) = &mut *draft.write() {
                                d.font = f.id.to_string();
                            }
                        },
                        span { class: "font-{f.id}", "{f.name}" }
                    }
                }
            }
            div { class: "decor-colors", onpointerdown: move |e| e.stop_propagation(),
                for c in palette() {
                    button { key: "{c}", class: if d.color == c { "decor-swatch on" } else { "decor-swatch" },
                        style: "--sw: {c}", title: "{c}", aria_label: "Couleur {c}",
                        onclick: move |_| {
                            if let Some(d) = &mut *draft.write() {
                                d.color = c.to_string();
                            }
                        },
                    }
                }
            }
            div { class: "decor-input-wrap",
                textarea { id: INPUT_ID, class: input_class, style: "{colors}", rows: "{lines}",
                    maxlength: "{limits::LAYER_TEXT_CHARS}", placeholder: "Écris quelque chose…",
                    autocomplete: "off", spellcheck: "true", value: "{d.text}",
                    onpointerdown: move |e| e.stop_propagation(),
                    oninput: move |e| {
                        let text: String = e.value().chars().take(limits::LAYER_TEXT_CHARS).collect();
                        if let Some(d) = &mut *draft.write() {
                            d.text = text;
                        }
                    },
                }
                if count > limits::LAYER_TEXT_CHARS - 40 {
                    span { class: "decor-count", "{count} / {limits::LAYER_TEXT_CHARS}" }
                }
            }
        }
    }
}
