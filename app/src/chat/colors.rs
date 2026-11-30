//! Group chats: each member's bubbles get their own color, so a glance tells who wrote.
//! The default comes from the member's place in the group (all different up to
//! `PALETTE.len()` members); the user can pick another one per member and group. Choices
//! are kept on this device (localStorage), like the theme.

use crate::{local_store, ui::Icon};
use dioxus::prelude::*;
use proto::Conversation;
use std::{cell::RefCell, collections::HashMap};

/// Readable as a light tint on the incoming bubble, in light and dark themes.
pub const PALETTE: [&str; 12] = [
    "#3b82f6", "#ec4899", "#22c55e", "#f59e0b", "#8b5cf6", "#06b6d4",
    "#ef4444", "#14b8a6", "#f97316", "#a855f7", "#84cc16", "#e11d48",
];

/// Bumped on every change, read while rendering so bubbles follow.
static VERSION: GlobalSignal<u32> = Signal::global(|| 0);

thread_local! {
    /// Chosen colors: conversation id → (user id → color), loaded once per conversation.
    static CHOSEN: RefCell<HashMap<i64, HashMap<i64, String>>> = RefCell::new(HashMap::new());
}

fn key(conversation: i64) -> String {
    format!("goofychat.groupcolors.{conversation}")
}

fn chosen(conversation: i64) -> HashMap<i64, String> {
    let _ = VERSION.read();
    CHOSEN.with(|c| {
        c.borrow_mut()
            .entry(conversation)
            .or_insert_with(|| {
                local_store::ls_get(&key(conversation))
                    .and_then(|json| serde_json::from_str(&json).ok())
                    .unwrap_or_default()
            })
            .clone()
    })
}

fn valid(color: &str) -> bool {
    color.len() == 7 && color.starts_with('#') && color[1..].chars().all(|c| c.is_ascii_hexdigit())
}

/// The default color of a member: by order of user id, so every device agrees.
fn default_color(conversation: &Conversation, user: i64) -> &'static str {
    let mut ids: Vec<i64> = conversation.members.iter().map(|u| u.id).collect();
    ids.sort_unstable();
    let index = ids.iter().position(|&id| id == user).unwrap_or(user.unsigned_abs() as usize);
    PALETTE[index % PALETTE.len()]
}

/// The bubble color of a member of a group (reactive: re-renders when changed).
pub fn color_of(conversation: &Conversation, user: i64) -> String {
    chosen(conversation.id)
        .get(&user)
        .filter(|c| valid(c))
        .cloned()
        .unwrap_or_else(|| default_color(conversation, user).to_string())
}

/// Style of an incoming bubble of `color`: a tint of the theme's bubble, the name in color.
pub fn bubble_style(color: &str) -> String {
    format!("--member: {color};")
}

fn set(conversation: i64, user: i64, color: Option<String>) {
    let mut map = chosen(conversation);
    match color.filter(|c| valid(c)) {
        Some(color) => map.insert(user, color),
        None => map.remove(&user),
    };
    local_store::ls_set(&key(conversation), &serde_json::to_string(&map).unwrap_or_default());
    CHOSEN.with(|c| c.borrow_mut().insert(conversation, map));
    *VERSION.write() += 1;
}

/// Swatches to change a member's color, in the group's member sheet.
#[component]
pub fn MemberColor(conversation: Conversation, user: i64) -> Element {
    let mut open = use_signal(|| false);
    let id = conversation.id;
    let current = color_of(&conversation, user);
    let custom = chosen(id).contains_key(&user);
    rsx! {
        button { class: "member-color", title: "Couleur des bulles", aria_label: "Couleur des bulles",
            style: "--member: {current}", onclick: move |_| open.toggle() }
        if open() {
            div { class: "member-colors",
                for color in PALETTE {
                    button { key: "{color}", class: if current == color { "swatch on" } else { "swatch" },
                        style: "--member: {color}", aria_label: "Couleur {color}",
                        onclick: move |_| { set(id, user, Some(color.to_string())); open.set(false); } }
                }
                label { class: "swatch custom", title: "Autre couleur",
                    Icon { name: "edit" }
                    input { r#type: "color", value: "{current}",
                        oninput: move |e| set(id, user, Some(e.value().to_lowercase())) }
                }
                if custom {
                    button { class: "link", onclick: move |_| { set(id, user, None); open.set(false); }, "Par défaut" }
                }
            }
        }
    }
}
