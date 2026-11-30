//! 0.7.0: system lines, the pinned bar and jumping to a message (contract 0.7.0 §4).

use crate::{
    api,
    ui::{self, Icon},
    Ctx, Screen,
};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use gloo_timers::future::TimeoutFuture;
use proto::{Message, PinMessage, Pinned, SystemEvent};
use web_sys::{ScrollBehavior, ScrollIntoViewOptions, ScrollLogicalPosition};

/// Older pages loaded at most while looking for a message.
const MAX_PAGES: usize = 10;

/// Pins `message` in the conversation, or unpins with none. The server answers with
/// events, which refresh the conversation list.
pub fn set_pin(ctx: Ctx, conversation: i64, message: Option<i64>) {
    // Encrypted messages (and unpinning once E2EE is ready) go through an event.
    let event = crate::e2ee::ready()
        || match message {
            Some(id) => crate::e2ee::is_event(id),
            None => crate::e2ee::event_pinned(conversation),
        };
    if event {
        crate::e2ee::pin(ctx, conversation, message);
        return;
    }
    spawn_forever(async move {
        let path = format!("/api/conversations/{conversation}/pin");
        if let Err(e) = api::put_unit(&ctx.token(), &path, &PinMessage { message_id: message }).await {
            ctx.fail(e);
        }
    });
}

/// A line written by the server: small, grey, centred. The "pinned" ones jump to their
/// message when tapped.
#[component]
pub fn SystemLine(message: Message, on_jump: EventHandler<i64>) -> Element {
    let ctx = use_context::<Ctx>();
    let text = ui::system_text(&message, ctx.my_id()).unwrap_or_default();
    let target = match &message.system {
        Some(SystemEvent::Pinned { message_id }) => Some(*message_id),
        _ => None,
    };
    rsx! {
        if let Some(target) = target {
            button { class: "system-line tappable", onclick: move |_| on_jump.call(target),
                Icon { name: "pin" }
                span { "{text}" }
            }
        } else {
            div { class: "system-line", role: "note", "{text}" }
        }
    }
}

/// Under the chat header: who pinned what; a tap jumps to it, the "×" unpins.
#[component]
pub fn PinnedBar(pinned: Pinned, locked: bool, on_jump: EventHandler<i64>) -> Element {
    let ctx = use_context::<Ctx>();
    let summary = ui::message_summary_as(&pinned.message, ctx.my_id());
    let target = pinned.message.id;
    let conversation = pinned.message.conversation_id;
    rsx! {
        div { class: "pinned-bar",
            button { class: "pinned-main", title: "Aller au message épinglé", onclick: move |_| on_jump.call(target),
                Icon { name: "pin" }
                span { class: "pinned-text",
                    b { "{pinned.message.sender.display_name}" }
                    span { "{summary}" }
                }
            }
            if !locked {
                button { class: "icon pinned-close", title: "Désépingler", aria_label: "Désépingler",
                    onclick: move |_| set_pin(ctx, conversation, None),
                    Icon { name: "hangup" }
                }
            }
        }
    }
}

/// Motion is reduced by the OS or by the app setting (which wins over the OS).
fn reduced_motion() -> bool {
    let Some(win) = web_sys::window() else { return false };
    let setting = win
        .document()
        .and_then(|d| d.document_element())
        .and_then(|root| root.get_attribute("data-motion"));
    match setting.as_deref() {
        Some("reduced") => true,
        Some("full") => false,
        _ => win.match_media("(prefers-reduced-motion: reduce)").ok().flatten().is_some_and(|m| m.matches()),
    }
}

/// Centres the bubble of `message` and flashes it; false when it is not loaded.
async fn reveal(message: i64) -> bool {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return false };
    let selector = format!("#messages [data-msg=\"{message}\"]");
    let Ok(Some(element)) = doc.query_selector(&selector) else { return false };
    let options = ScrollIntoViewOptions::new();
    options.set_behavior(if reduced_motion() { ScrollBehavior::Auto } else { ScrollBehavior::Smooth });
    options.set_block(ScrollLogicalPosition::Center);
    element.scroll_into_view_with_scroll_into_view_options(&options);
    // Restart the highlight when it is still running from an earlier jump.
    let classes = element.class_list();
    let _ = classes.remove_1("flash");
    TimeoutFuture::new(30).await;
    let _ = classes.add_1("flash");
    wasm_bindgen_futures::spawn_local(async move {
        TimeoutFuture::new(1800).await;
        let _ = classes.remove_1("flash");
    });
    true
}

/// Scrolls to a message of the open conversation, loading older pages until it shows up
/// (at most [`MAX_PAGES`]).
pub async fn jump_to(ctx: Ctx, conversation: i64, target: i64, exhausted: Signal<bool>) {
    for _ in 0..=MAX_PAGES {
        if *ctx.screen.peek() != Screen::Chat(conversation) {
            return;
        }
        if reveal(target).await {
            return;
        }
        let oldest = ctx.messages.peek().first().map(|m| m.id);
        // Loaded and still missing: it is gone (or never was in this conversation).
        // Nothing older to load: same.
        if oldest.map_or(true, |first| first <= target) || *exhausted.peek() {
            break;
        }
        if !super::load_older(ctx, conversation, exhausted).await {
            break;
        }
        // Let the new bubbles render before looking for the target.
        TimeoutFuture::new(60).await;
    }
    ctx.notify("Message trop ancien.");
}
