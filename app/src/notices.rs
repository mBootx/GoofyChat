//! 0.8.2 notifications (docs/plan-0.8.2.md): likes, comments, replies and mentions around
//! the user's posts, listed at the top of Activité with an unread badge. The server keeps
//! them (no text: comments are sealed) and tells every device of the user.

use crate::{
    api, js,
    ui::{Icon, UserAvatar},
    Ctx, Overlay,
};
use dioxus::prelude::*;
use proto::{Notice, NoticeKind, Notices};

#[derive(Clone, Default, PartialEq)]
struct State {
    notices: Vec<Notice>,
    unread: i64,
    loaded: bool,
}

static STATE: GlobalSignal<State> = Signal::global(State::default);

/// Signed out.
pub fn reset() {
    *STATE.write() = State::default();
}

/// Unread notifications, for the badges.
pub fn unread() -> i64 {
    STATE.read().unread
}

/// On (re)connection, and when the server says some went away.
pub async fn load(ctx: Ctx) {
    match api::get::<Notices>(&ctx.token(), "/api/notices").await {
        Ok(list) => *STATE.write() = State { notices: list.notices, unread: list.unread, loaded: true },
        Err(f) if f.status == 401 => ctx.fail(f),
        // Servers before 0.8.2 have none.
        Err(_) => STATE.write().loaded = true,
    }
}

/// What a notification says after the person's name.
fn says(kind: NoticeKind) -> &'static str {
    match kind {
        NoticeKind::Like => "a aimé votre publication.",
        NoticeKind::Comment => "a commenté votre publication.",
        NoticeKind::Reply => "a répondu à votre commentaire.",
        NoticeKind::Mention => "vous a mentionné dans un commentaire.",
    }
}

pub fn on_notice(ctx: Ctx, notice: Notice, unread: i64) {
    let text = format!("{} {}", notice.actor.display_name, says(notice.kind));
    {
        let mut state = STATE.write();
        state.notices.retain(|n| n.id != notice.id);
        state.notices.insert(0, notice);
        state.notices.truncate(proto::limits::NOTICES);
        state.unread = unread;
    }
    // Shown inside the window when it has the focus, else by the system.
    if js::is_active() {
        ctx.notify(text);
    } else {
        js::notify_desktop("GoofyChat", &text, false);
    }
}

pub fn on_notices(ctx: Ctx, unread: i64) {
    let (known, loaded) = {
        let state = STATE.peek();
        (state.notices.iter().filter(|n| !n.read).count() as i64, state.loaded)
    };
    if unread == 0 {
        let mut state = STATE.write();
        state.unread = 0;
        state.notices.iter_mut().for_each(|n| n.read = true);
    } else if unread != known && loaded {
        // Some were taken back (a like undone, a comment deleted): list them again.
        spawn(load(ctx));
    } else {
        STATE.write().unread = unread;
    }
}

/// Everything shown is read (the user's other devices follow).
fn mark_read(ctx: Ctx) {
    if STATE.peek().unread == 0 {
        return;
    }
    {
        let mut state = STATE.write();
        state.unread = 0;
        state.notices.iter_mut().for_each(|n| n.read = true);
    }
    spawn(async move {
        let _ = api::post_unit(&ctx.token(), "/api/notices/read", &()).await;
    });
}

/// Badge count for the Activité buttons ("9+" above nine).
pub fn badge(count: i64) -> String {
    if count > 9 {
        "9+".into()
    } else {
        count.to_string()
    }
}

/// The notifications section at the top of Activité (mobile tab and desktop pane).
/// Seeing it marks them read.
#[component]
pub fn NoticesSection() -> Element {
    let ctx = use_context::<Ctx>();
    let state = STATE.read().clone();
    let mut all = use_signal(|| false);
    // The ones that were new when seen stay highlighted while the section is shown.
    let mut fresh = use_signal(Vec::<i64>::new);
    // Read once shown; a new one arriving while shown counts as read too.
    use_effect(move || {
        let state = STATE.read();
        if state.unread > 0 {
            let new: Vec<i64> = state.notices.iter().filter(|n| !n.read).map(|n| n.id).collect();
            drop(state);
            fresh.write().extend(new);
            mark_read(ctx);
        }
    });
    if state.notices.is_empty() {
        return rsx! {};
    }
    let shown: Vec<Notice> = state.notices.iter().take(if all() { usize::MAX } else { 5 }).cloned().collect();
    let more = state.notices.len() > shown.len();
    let highlighted = fresh();
    rsx! {
        section { class: "feed-section notices",
            h3 { class: "section-title", "Notifications" }
            div { class: "notice-list",
                for notice in shown {
                    NoticeRow { key: "{notice.id}", new: highlighted.contains(&notice.id), notice }
                }
            }
            if more {
                button { class: "link notices-more", onclick: move |_| all.set(true), "Tout afficher" }
            }
        }
    }
}

#[component]
fn NoticeRow(notice: Notice, new: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let post_id = notice.post_id;
    let icon = match notice.kind {
        NoticeKind::Like => "heart",
        NoticeKind::Mention => "at",
        _ => "chat",
    };
    let class = if notice.read && !new { "notice-row" } else { "notice-row unread" };
    rsx! {
        button { class, onclick: move |_| ctx.open_overlay(Overlay::Post { post_id }),
            div { class: "notice-avatar",
                UserAvatar { user: notice.actor.clone(), small: true }
                span { class: "notice-kind", Icon { name: icon } }
            }
            div { class: "notice-text",
                span {
                    b { "{notice.actor.display_name}" }
                    " {says(notice.kind)}"
                }
                span { class: "notice-time", "{crate::posts::ago(notice.created_at)}" }
            }
        }
    }
}
