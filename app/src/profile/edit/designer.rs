//! "Styles prêts": one-tap looks for the whole profile, the user's own saved looks, and
//! the designers for custom particles and a custom avatar frame.

use super::{Draft, ProfileCustom};
use crate::{local_store, ui};
use dioxus::prelude::*;
use proto::{CustomFrame, CustomParticles};

/// A ready-made look: card colors and every effect, applied together. The user's photo,
/// banner, stickers, anthem, status, badges and links are kept.
pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub emoji: &'static str,
    /// Card gradient (3 colors), surface, text, accent.
    pub card: [&'static str; 6],
    pub angle: u16,
    pub name_effect: &'static str,
    pub name_color_2: &'static str,
    pub frame: &'static str,
    pub frame_color: &'static str,
    pub particles: &'static str,
    pub particles_color: &'static str,
    pub card_style: &'static str,
    pub banner_effect: &'static str,
}

const fn preset(
    id: &'static str,
    name: &'static str,
    emoji: &'static str,
    card: [&'static str; 6],
    effects: [&'static str; 8],
) -> Preset {
    let [name_effect, name_color_2, frame, frame_color, particles, particles_color, card_style, banner_effect] = effects;
    Preset {
        id, name, emoji, card, angle: 135, name_effect, name_color_2, frame, frame_color, particles, particles_color,
        card_style, banner_effect,
    }
}

pub const PRESETS: [Preset; 16] = [
    preset("neon-night", "Néon nuit", "🌃", ["#0f0c29", "#302b63", "#24243e", "#1e1b4b", "#f5f3ff", "#a855f7"],
        ["neon", "", "neon-spin", "#a855f7", "stars", "", "glass", "fade"]),
    preset("sakura", "Sakura", "🌸", ["#ffe4ec", "#fbcfe8", "#fdf2f8", "#fff1f5", "#4a1d32", "#ec4899"],
        ["gradient", "#f472b6", "love", "#f472b6", "sakura", "", "default", "fade"]),
    preset("matrix", "Matrix", "🟩", ["#000000", "#031a09", "#000000", "#04150a", "#b7f7c4", "#22c55e"],
        ["glitch", "", "cyber", "#22c55e", "matrix", "", "crt", "scanlines"]),
    preset("sunset", "Coucher de soleil", "🌅", ["#ff7e5f", "#feb47b", "#ffcf71", "#fff3e6", "#3b1d0f", "#e8590c"],
        ["fire", "", "fire", "", "embers", "", "glass", "duotone"]),
    preset("ocean", "Océan", "🌊", ["#0f2027", "#203a43", "#2c5364", "#12303d", "#e0f7ff", "#38bdf8"],
        ["shimmer", "", "ice", "#7dd3fc", "bubbles", "", "glass", "fade"]),
    preset("galaxy", "Galaxie", "🌌", ["#0b0326", "#2a0a4a", "#4c1d95", "#1a0b3a", "#f3e8ff", "#c084fc"],
        ["aurora", "", "galaxy", "", "stars", "#e9d5ff", "glass", "blur"]),
    preset("aurora", "Aurore boréale", "🧭", ["#031b26", "#06353b", "#0b4f4a", "#052e2b", "#e6fffa", "#34d399"],
        ["aurora", "", "aurora", "", "fireflies", "", "glass", "fade"]),
    preset("retro", "Rétro 90s", "📼", ["#ff71ce", "#01cdfe", "#05ffa1", "#fffb96", "#1a1a2e", "#b967ff"],
        ["rainbow", "", "pixel", "#b967ff", "confetti", "", "retro90s", "tilt"]),
    preset("winter", "Hiver", "❄️", ["#e0eafc", "#cfdef3", "#ffffff", "#f8fbff", "#1e293b", "#60a5fa"],
        ["shimmer", "", "ice", "#93c5fd", "snow", "#93c5fd", "glass", "blur"]),
    preset("gold", "Or & noir", "👑", ["#0a0a0a", "#1c1917", "#0a0a0a", "#171412", "#fef3c7", "#eab308"],
        ["gradient", "#fde047", "gold", "", "sparkles", "#fde047", "default", "fade"]),
    preset("cyberpunk", "Cyberpunk", "🤖", ["#090a0f", "#1a1033", "#2b0b3f", "#121423", "#fcee0a", "#00f0ff"],
        ["glitch", "", "cyber", "#00f0ff", "rain", "#00f0ff", "wireframe", "scanlines"]),
    preset("love", "Love", "💘", ["#ffdde1", "#ee9ca7", "#ffc3d0", "#fff1f2", "#4c0519", "#e11d48"],
        ["gradient", "#fb7185", "love", "#e11d48", "hearts", "", "default", "fade"]),
    preset("forest", "Forêt", "🌲", ["#134e5e", "#1f3d2b", "#71b280", "#183d2d", "#f0fdf4", "#86efac"],
        ["wave", "", "aurora", "", "fireflies", "", "glass", "duotone"]),
    preset("chrome", "Chrome", "🪩", ["#1f2937", "#4b5563", "#111827", "#1f2937", "#f9fafb", "#cbd5e1"],
        ["chrome", "", "neon-spin", "#e2e8f0", "sparkles", "#e2e8f0", "glass", "blur"]),
    preset("brutal", "Brutal", "🧱", ["#fffef0", "#fffef0", "#fffef0", "#ffffff", "#111111", "#ff3e00"],
        ["", "", "pixel", "#111111", "", "", "brutalist", "none"]),
    preset("plain", "Sobre", "🤍", ["", "", "", "", "", ""], ["", "", "", "", "", "", "default", "none"]),
];

fn apply(c: &mut ProfileCustom, p: &Preset) {
    let [bg, bg2, bg3, surface, text, accent] = p.card;
    c.card_bg = bg.into();
    c.card_bg_2 = bg2.into();
    c.card_bg_3 = bg3.into();
    c.card_surface = surface.into();
    c.card_text = text.into();
    c.card_accent = accent.into();
    c.card_angle = p.angle;
    c.name_effect = p.name_effect.into();
    c.name_color_2 = p.name_color_2.into();
    c.avatar_frame = p.frame.into();
    c.avatar_frame_color = p.frame_color.into();
    c.particles = p.particles.into();
    c.particles_color = p.particles_color.into();
    c.card_style = p.card_style.into();
    c.banner_effect = p.banner_effect.into();
}

// ---- the user's own looks, kept on this device ----

const MINE_KEY: &str = "goofychat.profile_styles";
const MINE_MAX: usize = 12;

/// Only the look: colors, effects, custom designs (not photos, texts or links).
#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq)]
struct Look {
    name: String,
    card: [String; 6],
    angle: u16,
    name_effect: String,
    name_color_2: String,
    frame: String,
    frame_color: String,
    shape: String,
    particles: String,
    particles_color: String,
    card_style: String,
    banner_effect: String,
    banner_tint: bool,
    custom_particles: Option<CustomParticles>,
    custom_frame: Option<CustomFrame>,
}

impl Look {
    fn of(name: String, c: &ProfileCustom) -> Look {
        Look {
            name,
            card: [
                c.card_bg.clone(), c.card_bg_2.clone(), c.card_bg_3.clone(),
                c.card_surface.clone(), c.card_text.clone(), c.card_accent.clone(),
            ],
            angle: c.card_angle,
            name_effect: c.name_effect.clone(),
            name_color_2: c.name_color_2.clone(),
            frame: c.avatar_frame.clone(),
            frame_color: c.avatar_frame_color.clone(),
            shape: c.avatar_shape.clone(),
            particles: c.particles.clone(),
            particles_color: c.particles_color.clone(),
            card_style: c.card_style.clone(),
            banner_effect: c.banner_effect.clone(),
            banner_tint: c.banner_tint,
            custom_particles: c.custom_particles.clone(),
            custom_frame: c.custom_frame.clone(),
        }
    }

    fn apply(&self, c: &mut ProfileCustom) {
        let [bg, bg2, bg3, surface, text, accent] = self.card.clone();
        c.card_bg = bg;
        c.card_bg_2 = bg2;
        c.card_bg_3 = bg3;
        c.card_surface = surface;
        c.card_text = text;
        c.card_accent = accent;
        c.card_angle = self.angle;
        c.name_effect = self.name_effect.clone();
        c.name_color_2 = self.name_color_2.clone();
        c.avatar_frame = self.frame.clone();
        c.avatar_frame_color = self.frame_color.clone();
        c.avatar_shape = self.shape.clone();
        c.particles = self.particles.clone();
        c.particles_color = self.particles_color.clone();
        c.card_style = self.card_style.clone();
        c.banner_effect = self.banner_effect.clone();
        c.banner_tint = self.banner_tint;
        c.custom_particles = self.custom_particles.clone();
        c.custom_frame = self.custom_frame.clone();
    }
}

fn mine() -> Vec<Look> {
    local_store::ls_get(MINE_KEY).and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default()
}

fn save_mine(list: &[Look]) {
    local_store::ls_set(MINE_KEY, &serde_json::to_string(list).unwrap_or_default());
}

fn swatch(card: &[&str; 6], fallback: &str) -> String {
    if card[0].is_empty() {
        return format!("background: {fallback}");
    }
    format!("background: linear-gradient(135deg, {}, {}, {}); color: {}", card[0], card[1], card[2], card[4])
}

#[component]
pub fn StylesPage() -> Element {
    let mut d = use_context::<Draft>();
    let mut saved = use_signal(mine);
    let mut naming = use_signal(|| None::<String>);
    rsx! {
        section { class: "edit-section",
            h3 { "Looks prêts" }
            p { class: "hint", "Un geste applique les couleurs, le cadre, les particules et les effets. Photo, bannière, stickers, hymne et textes ne changent pas." }
            div { class: "style-grid",
                for p in PRESETS.iter() {
                    button { key: "{p.id}", class: "style-card", style: swatch(&p.card, "var(--surface)"),
                        onclick: move |_| apply(&mut d.custom.write(), p),
                        span { class: "style-emoji", "{p.emoji}" }
                        span { class: "style-name", "{p.name}" }
                    }
                }
            }
        }
        section { class: "edit-section",
            h3 { "Mes styles" }
            p { class: "hint", "Gardez le look actuel (avec vos particules et votre cadre perso) pour le remettre plus tard. Enregistrés sur cet appareil." }
            if !saved.read().is_empty() {
                div { class: "style-grid",
                    for (i, look) in saved().into_iter().enumerate() {
                        {
                            let card: [&str; 6] = [&look.card[0], &look.card[1], &look.card[2], &look.card[3], &look.card[4], &look.card[5]];
                            let style = swatch(&card, "var(--surface)");
                            let chosen = look.clone();
                            rsx! {
                                div { key: "{i}-{look.name}", class: "style-card mine", style,
                                    button { class: "style-apply", onclick: move |_| chosen.apply(&mut d.custom.write()),
                                        span { class: "style-emoji", "⭐" }
                                        span { class: "style-name", "{look.name}" }
                                    }
                                    button { class: "style-delete", title: "Supprimer ce style", aria_label: "Supprimer ce style",
                                        onclick: move |_| {
                                            let mut list = saved();
                                            if i < list.len() {
                                                list.remove(i);
                                            }
                                            save_mine(&list);
                                            saved.set(list);
                                        },
                                        "×"
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(name) = naming() {
                div { class: "edit-row",
                    input { class: "field", placeholder: "Nom du style", maxlength: "24", value: "{name}",
                        oninput: move |e| naming.set(Some(e.value())) }
                    button { class: "ghost",
                        onclick: move |_| {
                            let name = naming().unwrap_or_default().trim().chars().take(24).collect::<String>();
                            let name = if name.is_empty() { format!("Style {}", saved.read().len() + 1) } else { name };
                            let mut list = saved();
                            list.insert(0, Look::of(name, &d.custom.read()));
                            list.truncate(MINE_MAX);
                            save_mine(&list);
                            saved.set(list);
                            naming.set(None);
                        },
                        "Garder"
                    }
                    button { class: "link", onclick: move |_| naming.set(None), "Annuler" }
                }
            } else {
                button { class: "ghost", disabled: saved.read().len() >= MINE_MAX, onclick: move |_| naming.set(Some(String::new())),
                    "＋ Garder le look actuel"
                }
            }
        }
    }
}

// ---- designers ----

/// Up to three color pickers; `optional`: the list may be empty (then "auto").
#[component]
fn Colors(colors: Vec<String>, optional: bool, on_change: EventHandler<Vec<String>>) -> Element {
    rsx! {
        div { class: "edit-row designer-colors",
            for (i, color) in colors.clone().into_iter().enumerate() {
                {
                    let list = colors.clone();
                    let gone = colors.clone();
                    rsx! {
                        span { key: "{i}", class: "designer-color",
                            input { class: "mini-color", r#type: "color", value: "{color}",
                                oninput: move |e| {
                                    let mut next = list.clone();
                                    next[i] = e.value().to_lowercase();
                                    on_change.call(next);
                                } }
                            if colors.len() > 1 || optional {
                                button { class: "designer-x", title: "Retirer", onclick: move |_| {
                                    let mut next = gone.clone();
                                    next.remove(i);
                                    on_change.call(next);
                                }, "×" }
                            }
                        }
                    }
                }
            }
            if colors.len() < 3 {
                button { class: "ghost small", onclick: {
                    let list = colors.clone();
                    move |_| {
                        let mut next = list.clone();
                        next.push(["#ff5fa2", "#ffd166", "#7dd3fc"][next.len() % 3].to_string());
                        on_change.call(next);
                    }
                }, "＋ Couleur" }
            }
            if colors.is_empty() {
                span { class: "hint", "Arc-en-ciel" }
            }
        }
    }
}

#[component]
fn Slider(label: String, value: f32, min: f32, max: f32, step: f32, unit: &'static str, on_change: EventHandler<f32>) -> Element {
    let shown = if step < 1.0 { format!("{value:.1}") } else { format!("{}", value.round()) };
    rsx! {
        div { class: "ring-start",
            span { "{label} : {shown}{unit}" }
            input { r#type: "range", min: "{min}", max: "{max}", step: "{step}", value: "{value}",
                oninput: move |e| if let Ok(v) = e.value().parse::<f32>() { on_change.call(v.clamp(min, max)) } }
        }
    }
}

#[component]
fn Toggle(label: &'static str, on: bool, on_change: EventHandler<bool>) -> Element {
    rsx! {
        button { class: ui::pick(on, "filter-chip on", "filter-chip"), aria_pressed: "{on}",
            onclick: move |_| on_change.call(!on), "{label}" }
    }
}

fn shape_label(id: &str) -> &'static str {
    match id {
        "dot" => "● Point",
        "star" => "★ Étoile",
        "heart" => "♥ Cœur",
        "square" => "■ Carré",
        "ring" => "○ Bulle",
        "line" => "╱ Trait",
        _ => "😀 Emoji",
    }
}

fn direction_label(id: &str) -> &'static str {
    match id {
        "down" => "↓ Tombe",
        "up" => "↑ Monte",
        "left" => "← Gauche",
        "right" => "→ Droite",
        "float" => "≈ Flotte",
        "burst" => "✺ Explose",
        _ => "🌀 Tourbillon",
    }
}

/// Builds the particle effect shown on the profile (particles == "custom").
#[component]
pub fn ParticleDesigner() -> Element {
    let mut d = use_context::<Draft>();
    let p = d.custom.read().custom_particles.clone().unwrap_or_default();
    let mut edit = move |f: Box<dyn FnOnce(&mut CustomParticles)>| {
        let mut w = d.custom.write();
        let mut next = w.custom_particles.clone().unwrap_or_default();
        f(&mut next);
        w.custom_particles = Some(next);
    };
    rsx! {
        div { class: "palette-box designer",
            b { "Vos particules" }
            span { class: "setting-label", "Forme" }
            div { class: "fx-pills",
                for shape in CustomParticles::SHAPES {
                    button { key: "{shape}", class: ui::pick(p.shape == shape, "filter-chip on", "filter-chip"),
                        onclick: move |_| edit(Box::new(move |c| c.shape = shape.to_string())), "{shape_label(shape)}" }
                }
            }
            if p.shape == "emoji" {
                input { class: "field", placeholder: "Un ou deux emoji, ex. 🍕✨", maxlength: "16", value: "{p.emoji}",
                    oninput: move |e| {
                        let v: String = e.value().chars().take(4).collect();
                        if v.len() <= 16 {
                            edit(Box::new(move |c| c.emoji = v));
                        }
                    } }
            }
            span { class: "setting-label", "Mouvement" }
            div { class: "fx-pills",
                for dir in CustomParticles::DIRECTIONS {
                    button { key: "{dir}", class: ui::pick(p.direction == dir, "filter-chip on", "filter-chip"),
                        onclick: move |_| edit(Box::new(move |c| c.direction = dir.to_string())), "{direction_label(dir)}" }
                }
            }
            if p.shape != "emoji" {
                span { class: "setting-label", "Couleurs" }
                Colors { colors: p.colors.clone(), optional: true, on_change: move |v: Vec<String>| edit(Box::new(move |c| c.colors = v)) }
            }
            Slider { label: "Nombre", value: p.count as f32, min: 5.0, max: 80.0, step: 1.0, unit: "",
                on_change: move |v: f32| edit(Box::new(move |c| c.count = v as u8)) }
            Slider { label: "Taille", value: p.size, min: 2.0, max: 28.0, step: 1.0, unit: " px",
                on_change: move |v: f32| edit(Box::new(move |c| c.size = v)) }
            Slider { label: "Vitesse", value: p.speed, min: 0.1, max: 4.0, step: 0.1, unit: "×",
                on_change: move |v: f32| edit(Box::new(move |c| c.speed = v)) }
            div { class: "fx-pills",
                Toggle { label: "Rotation", on: p.spin, on_change: move |v| edit(Box::new(move |c| c.spin = v)) }
                Toggle { label: "Ondule", on: p.wobble, on_change: move |v| edit(Box::new(move |c| c.wobble = v)) }
                Toggle { label: "Scintille", on: p.twinkle, on_change: move |v| edit(Box::new(move |c| c.twinkle = v)) }
                Toggle { label: "Lueur", on: p.glow, on_change: move |v| edit(Box::new(move |c| c.glow = v)) }
            }
        }
    }
}

fn frame_style_label(id: &str) -> &'static str {
    match id {
        "solid" => "Plein",
        "dashed" => "Tirets",
        "dotted" => "Points",
        "double" => "Double",
        "gradient" => "Dégradé",
        _ => "Anneau arc-en-ciel",
    }
}

fn frame_anim_label(id: &str) -> &'static str {
    match id {
        "none" => "Fixe",
        "spin" => "Tourne",
        "pulse" => "Pulse",
        "breathe" => "Respire",
        "blink" => "Clignote",
        "wobble" => "Balance",
        _ => "Couleurs qui changent",
    }
}

/// Builds the avatar frame (avatar_frame == "custom"), seen everywhere the avatar is.
#[component]
pub fn FrameDesigner() -> Element {
    let mut d = use_context::<Draft>();
    let f = d.custom.read().custom_frame.clone().unwrap_or_default();
    let mut edit = move |g: Box<dyn FnOnce(&mut CustomFrame)>| {
        let mut w = d.custom.write();
        let mut next = w.custom_frame.clone().unwrap_or_default();
        g(&mut next);
        w.custom_frame = Some(next);
    };
    rsx! {
        div { class: "palette-box designer",
            b { "Votre cadre" }
            span { class: "setting-label", "Style" }
            div { class: "fx-pills",
                for style in CustomFrame::STYLES {
                    button { key: "{style}", class: ui::pick(f.style == style, "filter-chip on", "filter-chip"),
                        onclick: move |_| edit(Box::new(move |c| c.style = style.to_string())), "{frame_style_label(style)}" }
                }
            }
            span { class: "setting-label", "Animation" }
            div { class: "fx-pills",
                for anim in CustomFrame::ANIMATIONS {
                    button { key: "{anim}", class: ui::pick(f.animation == anim, "filter-chip on", "filter-chip"),
                        onclick: move |_| edit(Box::new(move |c| c.animation = anim.to_string())), "{frame_anim_label(anim)}" }
                }
            }
            span { class: "setting-label", "Couleurs" }
            Colors { colors: f.colors.clone(), optional: false, on_change: move |v: Vec<String>| edit(Box::new(move |c| c.colors = v)) }
            Slider { label: "Épaisseur", value: f.width as f32, min: 2.0, max: 8.0, step: 1.0, unit: " px",
                on_change: move |v: f32| edit(Box::new(move |c| c.width = v as u8)) }
            Slider { label: "Durée d'un cycle", value: f.speed, min: 0.5, max: 10.0, step: 0.5, unit: " s",
                on_change: move |v: f32| edit(Box::new(move |c| c.speed = v)) }
            Slider { label: "Lueur", value: f.glow as f32, min: 0.0, max: 24.0, step: 1.0, unit: " px",
                on_change: move |v: f32| edit(Box::new(move |c| c.glow = v as u8)) }
        }
    }
}
