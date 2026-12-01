//! Feedback: the form in Réglages for everyone, and the admins' inbox (who sent what,
//! status, notes). Admins grant the role to friends from the friends screen
//! (`friends::AdminButton`).

use crate::{
    api, js,
    ui::{self, Icon, Name, UserAvatar},
    Ctx, Screen,
};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use proto::{limits, AdminChange, FeedbackEntry, FeedbackKind, FeedbackStatus, FeedbackUpdate, NewFeedback, User};

/// Bumped by `ServerEvent::Feedback`: open inboxes and the settings counter reload.
pub static TICK: GlobalSignal<u32> = Signal::global(|| 0);

/// Whether the signed-in user is an admin (subscribes the caller).
pub fn is_admin(ctx: &Ctx) -> bool {
    ctx.session.read().as_ref().is_some_and(|s| s.user.is_admin)
}

/// `ServerEvent::Feedback`: reload, and tell the admin who wrote.
pub fn on_feedback(ctx: Ctx, from: Option<User>) {
    *TICK.write() += 1;
    if let Some(user) = from {
        ctx.notify(format!("Nouveau retour de {}.", user.display_name));
    }
}

/// The signed-in user again: the admin role may have changed while signed out.
pub async fn refresh_me(ctx: Ctx) {
    if let Ok(user) = api::get::<User>(&ctx.token(), "/api/me").await {
        if ctx.session.peek().as_ref().is_some_and(|s| s.user.id == user.id && s.user.is_admin != user.is_admin) {
            crate::friends::on_user_changed(ctx, user);
        }
    }
}

/// Grants or revokes the admin role of a friend.
pub async fn set_admin(ctx: Ctx, user_id: i64, admin: bool) {
    let path = format!("/api/admins/{user_id}");
    match api::put::<_, User>(&ctx.token(), &path, &AdminChange { admin }).await {
        Ok(user) => {
            let name = user.display_name.clone();
            crate::friends::on_user_changed(ctx, user);
            ctx.notify(if admin {
                format!("{name} est maintenant administrateur.")
            } else {
                format!("{name} n'est plus administrateur.")
            });
        }
        Err(e) => ctx.fail(e),
    }
}

/// Short platform label sent with the feedback.
fn platform(ctx: &Ctx, native: bool) -> String {
    let agent = js_sys::Reflect::get(&js_sys::global(), &"navigator".into())
        .and_then(|n| js_sys::Reflect::get(&n, &"userAgent".into()))
        .ok()
        .and_then(|a| a.as_string())
        .unwrap_or_default();
    let system = if agent.contains("Android") {
        "Android"
    } else if agent.contains("Windows") {
        "Windows"
    } else if agent.contains("Linux") {
        "Linux"
    } else if agent.contains("iPhone") || agent.contains("iPad") || agent.contains("Mac") {
        "Apple"
    } else {
        "autre"
    };
    let app = if ctx.desktop {
        "app bureau"
    } else if native {
        "app"
    } else {
        "web"
    };
    format!("{system} ({app})")
}

fn kind_label(kind: FeedbackKind) -> &'static str {
    match kind {
        FeedbackKind::Bug => "Bug",
        FeedbackKind::Idea => "Idée",
        FeedbackKind::Other => "Autre",
    }
}

fn status_label(status: FeedbackStatus) -> &'static str {
    match status {
        FeedbackStatus::Open => "À traiter",
        FeedbackStatus::InProgress => "En cours",
        FeedbackStatus::Done => "Traité",
    }
}

fn status_class(status: FeedbackStatus) -> &'static str {
    match status {
        FeedbackStatus::Open => "open",
        FeedbackStatus::InProgress => "progress",
        FeedbackStatus::Done => "done",
    }
}

/// Réglages entry: "Envoyer un avis" for everyone, the inbox for admins.
#[component]
pub fn FeedbackSettings() -> Element {
    let ctx = use_context::<Ctx>();
    let admin = is_admin(&ctx);
    let mut open_count = use_signal(|| None::<usize>);
    use_effect(move || {
        let _ = TICK.read();
        if !is_admin(&ctx) {
            return;
        }
        spawn(async move {
            if let Ok(list) = api::get::<Vec<FeedbackEntry>>(&ctx.token(), "/api/feedback").await {
                open_count.set(Some(list.iter().filter(|f| f.status == FeedbackStatus::Open).count()));
            }
        });
    });
    rsx! {
        h3 { "Avis & suggestions" }
        button { class: "menu-row", onclick: move |_| ctx.open(Screen::Feedback),
            Icon { name: "note" }
            div { class: "menu-row-main",
                div { "Envoyer un avis" }
                div { class: "hint", "Un bug, une idée, une remarque : l'équipe le lira." }
            }
            Icon { name: "chevron" }
        }
        if admin {
            button { class: "menu-row", onclick: move |_| ctx.open(Screen::FeedbackInbox),
                Icon { name: "archive" }
                div { class: "menu-row-main",
                    div { "Avis reçus" }
                    div { class: "hint", "Réservé aux administrateurs." }
                }
                if let Some(n) = open_count().filter(|n| *n > 0) {
                    span { class: "count-badge", "{n}" }
                }
                Icon { name: "chevron" }
            }
        }
    }
}

/// The form: kind, message, send.
#[component]
pub fn FeedbackScreen() -> Element {
    let ctx = use_context::<Ctx>();
    let mut kind = use_signal(|| FeedbackKind::Idea);
    let mut body = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut sent = use_signal(|| false);
    let mut native = use_signal(|| false);
    use_hook(move || {
        spawn(async move {
            native.set(js::app_version().await.as_string().is_some_and(|v| !v.is_empty()));
        });
        if ctx.desktop {
            js::focus_input("feedback-body");
        }
    });
    let username = ctx.session.read().as_ref().map(|s| s.user.username.clone()).unwrap_or_default();
    let count = body().trim().chars().count();
    let too_long = count > limits::FEEDBACK_CHARS;
    let prompt = match kind() {
        FeedbackKind::Bug => "Que s'est-il passé ? Qu'attendiez-vous ?",
        FeedbackKind::Idea => "Quelle est votre idée ?",
        FeedbackKind::Other => "Votre message",
    };

    let submit = move |event: FormEvent| {
        event.prevent_default();
        let text = body().trim().to_string();
        if text.is_empty() || busy() || text.chars().count() > limits::FEEDBACK_CHARS {
            return;
        }
        busy.set(true);
        let input = NewFeedback {
            kind: kind(),
            body: text,
            app_version: crate::changelog::APP_VERSION.to_string(),
            platform: platform(&ctx, native()),
        };
        spawn(async move {
            match api::post_unit(&ctx.token(), "/api/feedback", &input).await {
                Ok(()) => {
                    body.set(String::new());
                    sent.set(true);
                }
                Err(e) => ctx.fail(e),
            }
            busy.set(false);
        });
    };

    rsx! {
        div { class: "screen feedback",
            header {
                button { class: "icon", title: "Retour", onclick: move |_| ctx.back(), Icon { name: "back" } }
                h2 { "Envoyer un avis" }
            }
            div { class: "list feedback-body",
                if sent() {
                    div { class: "feedback-sent", role: "status",
                        Icon { name: "check" }
                        div {
                            div { class: "feedback-sent-title", "Merci, c'est envoyé !" }
                            div { class: "hint", "Les administrateurs vont le lire." }
                        }
                    }
                    div { class: "feedback-actions",
                        button { class: "ghost", onclick: move |_| sent.set(false), "Envoyer un autre avis" }
                        button { class: "primary", onclick: move |_| ctx.back(), "Terminé" }
                    }
                } else {
                    form { class: "feedback-form", onsubmit: submit,
                        div { class: "feedback-kinds", role: "radiogroup", aria_label: "Type d'avis",
                            for k in [FeedbackKind::Bug, FeedbackKind::Idea, FeedbackKind::Other] {
                                button { key: "{kind_label(k)}", r#type: "button", role: "radio",
                                    aria_checked: "{kind() == k}",
                                    class: if kind() == k { "kind-chip on" } else { "kind-chip" },
                                    onclick: move |_| kind.set(k),
                                    "{kind_label(k)}"
                                }
                            }
                        }
                        label { r#for: "feedback-body", class: "feedback-label", "{prompt}" }
                        textarea { id: "feedback-body", class: "field feedback-text", rows: "7",
                            maxlength: "{limits::FEEDBACK_CHARS}", value: "{body}",
                            oninput: move |e| body.set(e.value()) }
                        div { class: if too_long { "feedback-count bad" } else { "feedback-count" },
                            "{count} / {limits::FEEDBACK_CHARS}"
                        }
                        p { class: "hint",
                            "Les administrateurs verront votre identifiant @{username}, votre version de Goofy Chat et votre type d'appareil. Contrairement à vos messages, cet avis n'est pas chiffré de bout en bout."
                        }
                        button { class: "primary", r#type: "submit", disabled: busy() || count == 0 || too_long,
                            if busy() { "Envoi…" } else { "Envoyer" }
                        }
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    Open,
    InProgress,
    Done,
    All,
}

impl Filter {
    fn keeps(self, status: FeedbackStatus) -> bool {
        match self {
            Filter::Open => status == FeedbackStatus::Open,
            Filter::InProgress => status == FeedbackStatus::InProgress,
            Filter::Done => status == FeedbackStatus::Done,
            Filter::All => true,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Filter::Open => "À traiter",
            Filter::InProgress => "En cours",
            Filter::Done => "Traités",
            Filter::All => "Tous",
        }
    }
}

/// Admins: every feedback, newest first, with its author and status.
#[component]
pub fn FeedbackInbox() -> Element {
    let ctx = use_context::<Ctx>();
    let mut entries = use_signal(|| None::<Vec<FeedbackEntry>>);
    let mut filter = use_signal(|| Filter::Open);
    use_effect(move || {
        let _ = TICK.read();
        if !is_admin(&ctx) {
            return;
        }
        spawn(async move {
            match api::get::<Vec<FeedbackEntry>>(&ctx.token(), "/api/feedback").await {
                Ok(list) => entries.set(Some(list)),
                Err(e) => {
                    entries.set(Some(vec![]));
                    ctx.fail(e);
                }
            }
        });
    });

    if !is_admin(&ctx) {
        return rsx! {
            div { class: "screen",
                header {
                    button { class: "icon", title: "Retour", onclick: move |_| ctx.back(), Icon { name: "back" } }
                    h2 { "Avis reçus" }
                }
                div { class: "empty", "Réservé aux administrateurs." }
            }
        };
    }

    let all = entries.read().clone();
    let count = |f: Filter| all.as_ref().map_or(0, |l| l.iter().filter(|e| f.keeps(e.status)).count());
    let shown: Vec<FeedbackEntry> =
        all.as_ref().map(|l| l.iter().filter(|e| filter().keeps(e.status)).cloned().collect()).unwrap_or_default();

    // Replaces one entry after a change (or drops it when `None`).
    let mut apply = move |id: i64, updated: Option<FeedbackEntry>| {
        if let Some(list) = entries.write().as_mut() {
            match updated {
                Some(entry) => {
                    if let Some(slot) = list.iter_mut().find(|e| e.id == id) {
                        *slot = entry;
                    }
                }
                None => list.retain(|e| e.id != id),
            }
        }
    };

    rsx! {
        div { class: "screen feedback",
            header {
                button { class: "icon", title: "Retour", onclick: move |_| ctx.back(), Icon { name: "back" } }
                h2 { "Avis reçus" small { "{count(Filter::Open)} à traiter" } }
            }
            div { class: "list feedback-body",
                div { class: "feedback-filters", role: "tablist",
                    for f in [Filter::Open, Filter::InProgress, Filter::Done, Filter::All] {
                        button { key: "{f.label()}", role: "tab", aria_selected: "{filter() == f}",
                            class: if filter() == f { "kind-chip on" } else { "kind-chip" },
                            onclick: move |_| filter.set(f),
                            "{f.label()} · {count(f)}"
                        }
                    }
                }
                if all.is_none() {
                    div { class: "empty small", "Chargement…" }
                } else if shown.is_empty() {
                    div { class: "empty small",
                        if filter() == Filter::Open { "Rien à traiter. 🎉" } else { "Aucun avis ici." }
                    }
                }
                for entry in shown {
                    FeedbackCard { key: "{entry.id}", entry: entry.clone(),
                        on_change: move |(id, updated)| apply(id, updated) }
                }
            }
        }
    }
}

#[component]
fn FeedbackCard(entry: FeedbackEntry, on_change: EventHandler<(i64, Option<FeedbackEntry>)>) -> Element {
    let ctx = use_context::<Ctx>();
    let id = entry.id;
    let mut note = use_signal(|| entry.note.clone());
    let mut confirm_delete = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let saved_note = entry.note.clone();

    let mut update = move |change: FeedbackUpdate| {
        if busy() {
            return;
        }
        busy.set(true);
        spawn_forever(async move {
            let path = format!("/api/feedback/{id}");
            match api::put::<_, FeedbackEntry>(&ctx.token(), &path, &change).await {
                Ok(updated) => on_change.call((id, Some(updated))),
                Err(e) => ctx.fail(e),
            }
            busy.set(false);
        });
    };

    let remove = move |_| {
        if !confirm_delete() {
            confirm_delete.set(true);
            return;
        }
        spawn_forever(async move {
            match api::delete(&ctx.token(), &format!("/api/feedback/{id}")).await {
                Ok(()) => {
                    on_change.call((id, None));
                    ctx.notify("Avis supprimé.");
                }
                Err(e) => ctx.fail(e),
            }
        });
    };

    let when = format!("{} à {}", ui::day(entry.created_at), ui::time(entry.created_at));
    let details: Vec<&str> =
        [entry.app_version.as_str(), entry.platform.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
    let details = details.join(" · ");
    let handled = entry.handled_at.map(|at| {
        let by = entry.handled_by.as_ref().map(|u| u.display_name.clone()).unwrap_or_else(|| "un ancien admin".into());
        format!("{} par {by} le {}", status_label(entry.status), ui::day(at))
    });
    let note_changed = note().trim() != saved_note.trim();

    rsx! {
        article { class: "feedback-card {status_class(entry.status)}",
            div { class: "feedback-head",
                match entry.author.clone() {
                    Some(author) => rsx! {
                        div { class: "feedback-author", role: "button", tabindex: "0",
                            title: "Voir le profil",
                            onclick: { let uid = author.id; move |_| ctx.open(Screen::Profile(uid)) },
                            UserAvatar { user: author.clone(), small: true }
                            div {
                                div { class: "title", Name { user: author.clone() } }
                                div { class: "sub", "@{author.username}" }
                            }
                        }
                    },
                    None => rsx! {
                        div { class: "feedback-author",
                            div {
                                div { class: "title", "Compte supprimé" }
                                div { class: "sub", "@{entry.author_username}" }
                            }
                        }
                    },
                }
                span { class: "feedback-kind {status_class(entry.status)}", "{kind_label(entry.kind)}" }
            }
            p { class: "feedback-text-view", "{entry.body}" }
            div { class: "feedback-meta",
                span { "{when}" }
                if !details.is_empty() {
                    span { "{details}" }
                }
            }
            div { class: "feedback-status", role: "radiogroup", aria_label: "Statut",
                for s in [FeedbackStatus::Open, FeedbackStatus::InProgress, FeedbackStatus::Done] {
                    button { key: "{status_label(s)}", role: "radio", aria_checked: "{entry.status == s}",
                        class: if entry.status == s { "small-btn accent" } else { "small-btn" },
                        disabled: busy(),
                        onclick: move |_| {
                            if entry.status != s {
                                update(FeedbackUpdate { status: Some(s), note: None });
                            }
                        },
                        "{status_label(s)}"
                    }
                }
            }
            if let Some(handled) = handled {
                div { class: "hint", "{handled}" }
            }
            div { class: "feedback-note",
                input { class: "field", placeholder: "Note pour les admins", value: "{note}",
                    maxlength: "{limits::FEEDBACK_NOTE_CHARS}",
                    oninput: move |e| note.set(e.value()) }
                if note_changed {
                    button { class: "small-btn accent", disabled: busy(),
                        onclick: move |_| update(FeedbackUpdate { status: None, note: Some(note()) }),
                        "Enregistrer" }
                }
            }
            div { class: "feedback-foot",
                button { class: if confirm_delete() { "small-btn danger" } else { "small-btn" }, onclick: remove,
                    Icon { name: "trash" }
                    if confirm_delete() { "Confirmer la suppression" } else { "Supprimer" }
                }
            }
        }
    }
}
