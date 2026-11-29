//! Pure-Rust granular color palette engine (28 individual UI element tokens, 14 presets,
//! WCAG contrast math, per-element overrides, JSON import/export, and CSS var injection).

use crate::local_store;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use wasm_bindgen::JsCast;

const PALETTE_KEY: &str = "goofychat.palette";
const THEME_KEY: &str = "goofychat.theme";
const CACHE_KEY: &str = "goofychat.theme.cache";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenGroup {
    Surfaces,
    TextAccent,
    Chat,
    StatusCalls,
}

impl TokenGroup {
    pub const ALL: [TokenGroup; 4] = [
        TokenGroup::Surfaces,
        TokenGroup::TextAccent,
        TokenGroup::Chat,
        TokenGroup::StatusCalls,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TokenGroup::Surfaces => "Surfaces & Mise en page",
            TokenGroup::TextAccent => "Texte & Accents",
            TokenGroup::Chat => "Discussion & Bulles",
            TokenGroup::StatusCalls => "Statuts, Badges & Appels",
        }
    }
}

pub struct TokenSpec {
    pub key: &'static str,
    pub css_var: &'static str,
    pub label: &'static str,
    pub group: TokenGroup,
}

pub const TOKENS: &[TokenSpec] = &[
    // Surfaces & Layout
    TokenSpec { key: "bg", css_var: "--bg", label: "Fond général", group: TokenGroup::Surfaces },
    TokenSpec { key: "side_bg", css_var: "--side-bg", label: "Barre latérale", group: TokenGroup::Surfaces },
    TokenSpec { key: "header_bg", css_var: "--header-bg", label: "En-têtes", group: TokenGroup::Surfaces },
    TokenSpec { key: "nav_bg", css_var: "--nav-bg", label: "Barre d'onglets", group: TokenGroup::Surfaces },
    TokenSpec { key: "surface", css_var: "--surface", label: "Cartes & panneaux", group: TokenGroup::Surfaces },
    TokenSpec { key: "surface_2", css_var: "--surface-2", label: "Cartes secondaires", group: TokenGroup::Surfaces },
    TokenSpec { key: "modal_bg", css_var: "--modal-bg", label: "Modales & menus", group: TokenGroup::Surfaces },
    TokenSpec { key: "line", css_var: "--line", label: "Bordures & lignes", group: TokenGroup::Surfaces },
    // Text & Accents
    TokenSpec { key: "text", css_var: "--text", label: "Texte principal", group: TokenGroup::TextAccent },
    TokenSpec { key: "muted", css_var: "--muted", label: "Texte secondaire", group: TokenGroup::TextAccent },
    TokenSpec { key: "accent", css_var: "--accent", label: "Accent principal", group: TokenGroup::TextAccent },
    TokenSpec { key: "accent_2", css_var: "--accent-2", label: "Accent secondaire", group: TokenGroup::TextAccent },
    TokenSpec { key: "on_accent", css_var: "--on-accent", label: "Texte sur accent", group: TokenGroup::TextAccent },
    // Chat & Bubbles
    TokenSpec { key: "chat_bg", css_var: "--chat-bg", label: "Fond du chat", group: TokenGroup::Chat },
    TokenSpec { key: "mine_bg", css_var: "--mine-bg", label: "Ma bulle (début)", group: TokenGroup::Chat },
    TokenSpec { key: "mine_bg_2", css_var: "--mine-bg-2", label: "Ma bulle (fin)", group: TokenGroup::Chat },
    TokenSpec { key: "mine_text", css_var: "--mine-text", label: "Texte de ma bulle", group: TokenGroup::Chat },
    TokenSpec { key: "in_bg", css_var: "--in-bg", label: "Bulle reçue", group: TokenGroup::Chat },
    TokenSpec { key: "in_text", css_var: "--in-text", label: "Texte bulle reçue", group: TokenGroup::Chat },
    TokenSpec { key: "composer_bg", css_var: "--composer-bg", label: "Barre de saisie", group: TokenGroup::Chat },
    TokenSpec { key: "input_bg", css_var: "--input-bg", label: "Champs texte", group: TokenGroup::Chat },
    TokenSpec { key: "reaction_bg", css_var: "--reaction-bg", label: "Réactions", group: TokenGroup::Chat },
    // Status, Badges & Calls
    TokenSpec { key: "ok", css_var: "--ok", label: "En ligne / Succès", group: TokenGroup::StatusCalls },
    TokenSpec { key: "danger", css_var: "--danger", label: "Erreur / Danger", group: TokenGroup::StatusCalls },
    TokenSpec { key: "badge_bg", css_var: "--badge-bg", label: "Pastille non-lu", group: TokenGroup::StatusCalls },
    TokenSpec { key: "badge_text", css_var: "--badge-text", label: "Texte pastille", group: TokenGroup::StatusCalls },
    TokenSpec { key: "toast_bg", css_var: "--toast-bg", label: "Fond notification", group: TokenGroup::StatusCalls },
    TokenSpec { key: "toast_fg", css_var: "--toast-fg", label: "Texte notification", group: TokenGroup::StatusCalls },
    TokenSpec { key: "call_bg", css_var: "--call-bg", label: "Fond des appels", group: TokenGroup::StatusCalls },
];

pub struct PalettePreset {
    pub id: &'static str,
    pub name: &'static str,
    pub force_dark: bool,
    pub accent: &'static str,
    pub accent_2: &'static str,
    pub on_accent: &'static str,
    /// [bg, surface, text, muted, line, incoming, surface_2, side_bg, call_bg]
    pub light: [&'static str; 9],
    pub dark: [&'static str; 9],
}

pub const PRESETS: &[PalettePreset] = &[
    PalettePreset {
        id: "violet", name: "Violet", force_dark: false,
        accent: "#6c4cf1", accent_2: "#a24cf1", on_accent: "#ffffff",
        light: ["#f5f5fa", "#ffffff", "#17171f", "#6f7080", "#e6e6ef", "#ffffff", "#eeeef7", "#f0eff8", "#10101a"],
        dark:  ["#0f0f16", "#191923", "#f0f0f7", "#9a9bad", "#272734", "#22222f", "#14141d", "#13131c", "#08080e"],
    },
    PalettePreset {
        id: "ocean", name: "Océan", force_dark: false,
        accent: "#0b84d8", accent_2: "#13b7c4", on_accent: "#ffffff",
        light: ["#f0f6fb", "#ffffff", "#0f1c26", "#5f7482", "#dbe8f1", "#ffffff", "#e5f0f8", "#e9f3fa", "#071521"],
        dark:  ["#07131c", "#0e1e2a", "#e8f3fa", "#8aa3b4", "#1b3040", "#142838", "#0b1822", "#0a1620", "#040c12"],
    },
    PalettePreset {
        id: "forest", name: "Forêt", force_dark: false,
        accent: "#2f9e5b", accent_2: "#7fb83a", on_accent: "#ffffff",
        light: ["#f2f7f1", "#ffffff", "#142017", "#627265", "#dfe9de", "#ffffff", "#e7f1e5", "#ecf4ea", "#09170d"],
        dark:  ["#0a120c", "#121e16", "#e7f2e9", "#8fa794", "#1f3324", "#1a2b1f", "#0e1811", "#0d1610", "#050a06"],
    },
    PalettePreset {
        id: "sunset", name: "Coucher de soleil", force_dark: false,
        accent: "#ef5a3c", accent_2: "#f5a524", on_accent: "#ffffff",
        light: ["#fdf4ef", "#ffffff", "#24140e", "#806a60", "#f1dfd5", "#ffffff", "#faeae1", "#fbf0e9", "#1d0d08"],
        dark:  ["#160c09", "#22140f", "#fbeee8", "#b39a8e", "#3a251c", "#2e1c15", "#1c100c", "#1a0f0b", "#0d0604"],
    },
    PalettePreset {
        id: "candy", name: "Rose bonbon", force_dark: false,
        accent: "#ec4899", accent_2: "#b05cf6", on_accent: "#ffffff",
        light: ["#fdf2f8", "#ffffff", "#2a1020", "#8a6178", "#f6dbe9", "#ffffff", "#fae6f1", "#fbeaf4", "#1c0813"],
        dark:  ["#16090f", "#22101b", "#fbeaf3", "#b8909f", "#3a1c2e", "#2e1626", "#1b0c15", "#190b13", "#0c0409"],
    },
    PalettePreset {
        id: "neon", name: "Néon", force_dark: false,
        accent: "#19e3ff", accent_2: "#c03cff", on_accent: "#06060c",
        light: ["#eef4fb", "#ffffff", "#0b0b16", "#5b6283", "#dae2f0", "#ffffff", "#e3ecf8", "#e8effa", "#070712"],
        dark:  ["#06060c", "#0e0e1a", "#e9f7ff", "#8c93b8", "#1f2244", "#151931", "#0a0a14", "#090913", "#030308"],
    },
    PalettePreset {
        id: "midnight", name: "Minuit", force_dark: true,
        accent: "#7c6cff", accent_2: "#3f8cff", on_accent: "#ffffff",
        light: ["#000000", "#0a0a0a", "#f2f2f2", "#8a8a8a", "#1c1c1c", "#161616", "#0f0f0f", "#060606", "#000000"],
        dark:  ["#000000", "#0a0a0a", "#f2f2f2", "#8a8a8a", "#1c1c1c", "#161616", "#0f0f0f", "#060606", "#000000"],
    },
    PalettePreset {
        id: "paper", name: "Papier", force_dark: false,
        accent: "#b0601c", accent_2: "#d4903f", on_accent: "#ffffff",
        light: ["#f3eee4", "#fbf8f1", "#2b2620", "#7d7264", "#e4dbcb", "#fffdf8", "#ece5d7", "#efe9dc", "#1d1812"],
        dark:  ["#1a1714", "#23201b", "#efe7da", "#a89a87", "#352f27", "#2c2822", "#1e1b17", "#1c1915", "#0e0c09"],
    },
    PalettePreset {
        id: "lava", name: "Lave", force_dark: false,
        accent: "#e11d48", accent_2: "#f97316", on_accent: "#ffffff",
        light: ["#fbf3f3", "#ffffff", "#220c0f", "#7d5f63", "#f0dcdd", "#ffffff", "#f7e7e8", "#f9ecec", "#190709"],
        dark:  ["#120708", "#1d0d10", "#fbe9eb", "#b28d92", "#371a1f", "#2a1418", "#170a0c", "#15080a", "#090304"],
    },
    PalettePreset {
        id: "mint", name: "Menthe", force_dark: false,
        accent: "#0fb39a", accent_2: "#4ade80", on_accent: "#04211b",
        light: ["#effaf7", "#ffffff", "#0c201c", "#5c7771", "#d8eee8", "#ffffff", "#e3f5f0", "#e8f7f3", "#061814"],
        dark:  ["#061411", "#0c1f1b", "#e5f7f2", "#88aaa2", "#183531", "#132b27", "#091916", "#081714", "#030b09"],
    },
    // 4 new 0.6.0 presets
    PalettePreset {
        id: "amoled", name: "AMOLED Pur", force_dark: true,
        accent: "#a855f7", accent_2: "#ec4899", on_accent: "#ffffff",
        light: ["#000000", "#08080c", "#f5f5fa", "#88889a", "#171722", "#12121a", "#0c0c12", "#040407", "#000000"],
        dark:  ["#000000", "#08080c", "#f5f5fa", "#88889a", "#171722", "#12121a", "#0c0c12", "#040407", "#000000"],
    },
    PalettePreset {
        id: "catppuccin", name: "Catppuccin", force_dark: false,
        accent: "#cba6f7", accent_2: "#f5c2e7", on_accent: "#11111b",
        light: ["#eff1f5", "#ffffff", "#4c4f69", "#6c6f85", "#ccd0da", "#e6e9ef", "#e6e9ef", "#e6e9ef", "#1e1e2e"],
        dark:  ["#1e1e2e", "#242437", "#cdd6f4", "#a6adc8", "#313244", "#2a2b3d", "#181825", "#181825", "#11111b"],
    },
    PalettePreset {
        id: "cyberpunk", name: "Cyberpunk", force_dark: true,
        accent: "#fcee0a", accent_2: "#00f0ff", on_accent: "#090a0f",
        light: ["#0b0c14", "#121423", "#f8f9fa", "#8e96b8", "#242947", "#1a1e36", "#101220", "#0d0f1a", "#05060b"],
        dark:  ["#0b0c14", "#121423", "#f8f9fa", "#8e96b8", "#242947", "#1a1e36", "#101220", "#0d0f1a", "#05060b"],
    },
    PalettePreset {
        id: "terminal", name: "Terminal", force_dark: true,
        accent: "#22c55e", accent_2: "#10b981", on_accent: "#041208",
        light: ["#060b07", "#0c150e", "#c9f7d5", "#6aa87a", "#193320", "#102114", "#09110b", "#070e08", "#030704"],
        dark:  ["#060b07", "#0c150e", "#c9f7d5", "#6aa87a", "#193320", "#102114", "#09110b", "#070e08", "#030704"],
    },
];

pub type PaletteOverrides = BTreeMap<String, String>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct StoredLook {
    #[serde(default = "default_preset")]
    preset: String,
    #[serde(default = "default_mode")]
    mode: String,
    #[serde(default)]
    accent: String,
    #[serde(rename = "mineColor", default)]
    mine_color: String,
    #[serde(rename = "inColor", default)]
    in_color: String,
}

fn default_preset() -> String {
    "violet".into()
}
fn default_mode() -> String {
    "auto".into()
}

pub fn load_overrides() -> PaletteOverrides {
    local_store::ls_get(PALETTE_KEY)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_overrides(overrides: &PaletteOverrides) {
    if let Ok(json) = serde_json::to_string(overrides) {
        local_store::ls_set(PALETTE_KEY, &json);
    }
}

pub fn valid_hex(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn parse_hex(hex: &str) -> Option<(u8, u8, u8)> {
    if !valid_hex(hex) {
        return None;
    }
    let r = u8::from_str_radix(&hex[1..3], 16).ok()?;
    let g = u8::from_str_radix(&hex[3..5], 16).ok()?;
    let b = u8::from_str_radix(&hex[5..7], 16).ok()?;
    Some((r, g, b))
}

pub fn rgb_hex(r: f64, g: f64, b: f64) -> String {
    let clamp = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    format!("#{:02x}{:02x}{:02x}", clamp(r), clamp(g), clamp(b))
}

pub fn luminance(hex: &str) -> f64 {
    let Some((r, g, b)) = parse_hex(hex) else {
        return 0.0;
    };
    let lin = |c: u8| {
        let v = c as f64 / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

pub fn readable_on(bg: &str) -> &'static str {
    if luminance(bg) > 0.5 {
        "#0b0b12"
    } else {
        "#ffffff"
    }
}

fn to_hsl(hex: &str) -> (f64, f64, f64) {
    let (r, g, b) = parse_hex(hex).unwrap_or((108, 76, 241));
    let (r, g, b) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < f64::EPSILON {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let mut h = if (max - r).abs() < f64::EPSILON {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (max - g).abs() < f64::EPSILON {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h *= 60.0;
    (h, s, l)
}

fn from_hsl(h: f64, s: f64, l: f64) -> String {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    rgb_hex((r + m) * 255.0, (g + m) * 255.0, (b + m) * 255.0)
}

pub fn preset_by_id(id: &str) -> &'static PalettePreset {
    PRESETS.iter().find(|p| p.id == id).unwrap_or(&PRESETS[0])
}

pub fn system_prefers_dark() -> bool {
    web_sys::window()
        .and_then(|w| w.match_media("(prefers-color-scheme: dark)").ok().flatten())
        .map(|m| m.matches())
        .unwrap_or(false)
}

pub fn resolve_defaults(
    preset_id: &str,
    dark: bool,
    accent_override: &str,
    mine_override: &str,
    in_override: &str,
) -> BTreeMap<&'static str, String> {
    let p = preset_by_id(preset_id);
    let cols = if dark || p.force_dark { p.dark } else { p.light };
    let [bg, surface, text, muted, line, incoming, surface_2, side_bg, call_bg] = cols;

    let mut accent = p.accent.to_string();
    let mut accent_2 = p.accent_2.to_string();
    let mut on_accent = p.on_accent.to_string();
    if valid_hex(accent_override) {
        accent = accent_override.to_ascii_lowercase();
        let (h, s, l) = to_hsl(&accent);
        accent_2 = from_hsl(h + 38.0, (s * 1.05 + 0.05).min(1.0), (l + 0.06).min(0.72));
        on_accent = readable_on(&accent).to_string();
    }

    let mine_bg = if valid_hex(mine_override) {
        mine_override.to_ascii_lowercase()
    } else {
        accent.clone()
    };
    let mine_bg_2 = if valid_hex(mine_override) {
        mine_override.to_ascii_lowercase()
    } else {
        accent_2.clone()
    };
    let mine_text = if valid_hex(mine_override) {
        readable_on(&mine_bg).to_string()
    } else {
        on_accent.clone()
    };
    let in_bg = if valid_hex(in_override) {
        in_override.to_ascii_lowercase()
    } else {
        incoming.to_string()
    };
    let in_text = if valid_hex(in_override) {
        readable_on(&in_bg).to_string()
    } else {
        text.to_string()
    };

    let mut map = BTreeMap::new();
    map.insert("bg", bg.to_string());
    map.insert("side_bg", side_bg.to_string());
    map.insert("header_bg", surface.to_string());
    map.insert("nav_bg", surface.to_string());
    map.insert("surface", surface.to_string());
    map.insert("surface_2", surface_2.to_string());
    map.insert("modal_bg", surface.to_string());
    map.insert("line", line.to_string());
    map.insert("text", text.to_string());
    map.insert("muted", muted.to_string());
    map.insert("accent", accent.clone());
    map.insert("accent_2", accent_2);
    map.insert("on_accent", on_accent.clone());
    map.insert("chat_bg", bg.to_string());
    map.insert("mine_bg", mine_bg);
    map.insert("mine_bg_2", mine_bg_2);
    map.insert("mine_text", mine_text);
    map.insert("in_bg", in_bg);
    map.insert("in_text", in_text);
    map.insert("composer_bg", surface.to_string());
    map.insert("input_bg", bg.to_string());
    map.insert("reaction_bg", surface.to_string());
    map.insert("ok", "#2fb36b".to_string());
    map.insert("danger", "#e5484d".to_string());
    map.insert("badge_bg", accent);
    map.insert("badge_text", on_accent);
    map.insert("toast_bg", if dark { "#f2f2f7".into() } else { "#1d1d26".into() });
    map.insert("toast_fg", if dark { "#121218".into() } else { "#ffffff".into() });
    map.insert("call_bg", call_bg.to_string());
    map
}

pub fn resolved_palette(
    preset_id: &str,
    dark: bool,
    accent_override: &str,
    mine_override: &str,
    in_override: &str,
    overrides: &PaletteOverrides,
) -> BTreeMap<&'static str, String> {
    let mut map = resolve_defaults(preset_id, dark, accent_override, mine_override, in_override);
    for spec in TOKENS {
        if let Some(custom) = overrides.get(spec.key) {
            if valid_hex(custom) {
                map.insert(spec.key, custom.to_ascii_lowercase());
            }
        }
    }
    map
}

/// Applies the full 28-token palette + derived bubble variables onto `<html>`, and updates
/// `goofychat.theme.cache` so the pre-paint inline script in `index.html` stays exact.
pub fn apply_palette(
    preset_id: &str,
    dark: bool,
    accent_override: &str,
    mine_override: &str,
    in_override: &str,
    overrides: &PaletteOverrides,
) {
    let Some(win) = web_sys::window() else { return };
    let Some(doc) = win.document() else { return };
    let Some(root) = doc.document_element() else { return };
    let Ok(html) = root.clone().dyn_into::<web_sys::HtmlElement>() else { return };
    let style = html.style();

    let resolved = resolved_palette(
        preset_id,
        dark,
        accent_override,
        mine_override,
        in_override,
        overrides,
    );
    for spec in TOKENS {
        if let Some(val) = resolved.get(spec.key) {
            let _ = style.set_property(spec.css_var, val);
        }
    }

    // Derived variables for existing CSS rules in `look.css` and `style.css`.
    let mine_1 = resolved.get("mine_bg").cloned().unwrap_or_else(|| "#6c4cf1".into());
    let mine_2 = resolved.get("mine_bg_2").cloned().unwrap_or_else(|| mine_1.clone());
    let in_bg = resolved.get("in_bg").cloned().unwrap_or_else(|| "#ffffff".into());
    let bubble_mine = if mine_1 == mine_2 {
        mine_1.clone()
    } else {
        format!("linear-gradient(135deg, {mine_1}, {mine_2})")
    };
    let _ = style.set_property("--in", &in_bg);
    let _ = style.set_property("--bubble-mine", &bubble_mine);
    let _ = style.set_property("--mine-solid", &mine_1);
    let _ = style.set_property("--mine-tail", &mine_2);
    let _ = style.set_property(
        "--in-flat",
        &if valid_hex(in_override) || overrides.contains_key("in_bg") {
            in_bg
        } else {
            "color-mix(in srgb, var(--line) 70%, var(--in))".into()
        },
    );

    if let Some(bg) = resolved.get("bg") {
        if let Ok(Some(meta)) = doc.query_selector("meta[name=\"theme-color\"]") {
            let _ = meta.set_attribute("content", bg);
        }
    }

    // Keep `index.html` pre-paint cache up-to-date with our full variable set.
    let css_text = style.css_text();
    let mut attrs = serde_json::Map::new();
    for attr in ["data-theme", "data-bubble", "data-wall", "data-compact", "data-font", "data-motion"] {
        if let Some(v) = root.get_attribute(attr) {
            attrs.insert(attr.into(), serde_json::Value::String(v));
        }
    }
    let cache = serde_json::json!({ "css": css_text, "attrs": attrs });
    local_store::ls_set(CACHE_KEY, &cache.to_string());
}

/// Reads stored `goofychat.theme` + `goofychat.palette` and applies everything on startup.
pub fn apply_current() {
    let stored: StoredLook = local_store::ls_get(THEME_KEY)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(StoredLook {
            preset: "violet".into(),
            mode: "auto".into(),
            accent: String::new(),
            mine_color: String::new(),
            in_color: String::new(),
        });
    let p = preset_by_id(&stored.preset);
    let dark = p.force_dark || stored.mode == "dark" || (stored.mode != "light" && system_prefers_dark());
    let overrides = load_overrides();
    apply_palette(
        &stored.preset,
        dark,
        &stored.accent,
        &stored.mine_color,
        &stored.in_color,
        &overrides,
    );
}

pub fn export_json(overrides: &PaletteOverrides) -> String {
    serde_json::to_string_pretty(overrides).unwrap_or_else(|_| "{}".into())
}

pub fn import_json(raw: &str) -> Result<PaletteOverrides, String> {
    let parsed: BTreeMap<String, String> =
        serde_json::from_str(raw.trim()).map_err(|_| "JSON de palette invalide.".to_string())?;
    let mut out = PaletteOverrides::new();
    for (k, v) in parsed {
        if TOKENS.iter().any(|t| t.key == k) {
            let hex = v.trim().to_ascii_lowercase();
            if !valid_hex(&hex) {
                return Err(format!("Couleur invalide pour « {k} » : {v}"));
            }
            out.insert(k, hex);
        }
    }
    Ok(out)
}
