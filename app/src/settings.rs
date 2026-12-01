//! Blocked people, appearance, sounds, SelfHost-hub links, desktop app, sign out and
//! account deletion (contract 0.4.0 §7.5; profile editing lives in `profile::EditProfile`).

use crate::{
    api, js,
    ui::{self, Icon, Name, UserAvatar},
    Ctx,
};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use proto::DeleteAccount;
use serde::Deserialize;

/// Result of the manual update check (`checkUpdateNow` in bridge.js).
#[derive(Deserialize)]
struct CheckResult {
    status: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    url: String,
}

#[derive(Clone, PartialEq)]
enum Check {
    Idle,
    Checking,
    Latest,
    Found(String),
    /// A new interface is downloaded and can be applied at once (live update).
    UiReady(String),
    Downloading,
    Failed,
}

/// Installed version, "Rechercher une mise à jour" and the changelog, on every platform.
/// The phone and desktop apps check the latest GitHub release; a plain browser always
/// runs the server's current version, so it has no button.
#[component]
fn VersionSettings() -> Element {
    let mut ctx = use_context::<Ctx>();
    let mut installed = use_signal(String::new);
    let mut native = use_signal(|| false);
    let mut state = use_signal(|| Check::Idle);
    use_hook(move || {
        spawn(async move {
            let v = js::app_version().await.as_string().unwrap_or_default();
            native.set(!v.is_empty());
            installed.set(v);
        });
    });
    // The interface is updated live, so its version can differ from the installed shell's.
    let version = crate::changelog::APP_VERSION;
    let shell_differs = !installed().is_empty() && installed() != version;

    let reload = move |_| {
        spawn(async move {
            // On success the page reloads.
            if let Err(e) = js::ui_apply().await {
                let reason = e.as_string().unwrap_or_default();
                ctx.notify(format!("Échec de la mise à jour. {reason}"));
            }
        });
    };

    let check = move |_| {
        if *state.peek() == Check::Checking {
            return;
        }
        state.set(Check::Checking);
        spawn(async move {
            // A new interface may already be downloaded (or download now).
            let ui = js::ui_check_now().await.as_string().unwrap_or_default();
            let ui_ready = ui.strip_prefix("update:").map(str::to_string);
            let raw = js::check_update_now().await.as_string().unwrap_or_default();
            let result = serde_json::from_str::<CheckResult>(&raw).ok();
            let next = match result {
                Some(r) if r.status == "update" => {
                    // Desktop: the banner offers the install (Android shows its own dialog).
                    if !r.url.is_empty() {
                        ctx.update.set(Some(crate::Update { version: r.version.clone(), url: r.url }));
                    }
                    Check::Found(r.version)
                }
                Some(r) if r.status == "latest" => Check::Latest,
                Some(r) if r.status == "downloading" => Check::Downloading,
                _ => Check::Failed,
            };
            // The app check never hides a ready interface, unless it found an app update.
            state.set(match (ui_ready, next) {
                (Some(v), next) if !matches!(next, Check::Found(_)) => Check::UiReady(v),
                (_, next) => next,
            });
        });
    };

    let status = match state() {
        Check::Idle => None,
        Check::Checking => Some(("", "Recherche de mises à jour…".to_string())),
        Check::Latest => Some(("ok", "Goofy Chat est à jour.".to_string())),
        Check::Found(v) if v.is_empty() => Some(("new", "Une nouvelle version est disponible.".to_string())),
        Check::Found(v) => Some(("new", format!("La version {v} est disponible."))),
        Check::UiReady(v) => Some(("new", format!("L'interface {v} est prête."))),
        Check::Downloading => Some(("", "Téléchargement de la mise à jour en cours…".to_string())),
        Check::Failed => Some(("bad", "Vérification impossible. Vérifiez votre connexion et réessayez.".to_string())),
    };

    rsx! {
        h3 { "Version & mises à jour" }
        div { class: "version-card",
            div { class: "version-main",
                ui::Icon { name: "download" }
                div {
                    div { class: "version-name", "Goofy Chat {version}" }
                    div { class: "hint",
                        if native() && shell_differs {
                            "Interface {version} · application {installed}"
                        } else if native() {
                            "Version installée sur cet appareil"
                        } else {
                            "Version web : toujours la plus récente"
                        }
                    }
                }
            }
            if let Some((kind, text)) = status {
                div { class: "version-status {kind}", role: "status", "{text}" }
            }
            div { class: "version-actions",
                if native() {
                    button { class: "primary", disabled: state() == Check::Checking, onclick: check,
                        if state() == Check::Checking { "Recherche…" } else { "Rechercher une mise à jour" }
                    }
                    if matches!(state(), Check::UiReady(_)) {
                        button { class: "primary", onclick: reload, "Recharger maintenant" }
                    }
                }
                button { class: "ghost", onclick: move |_| ctx.open_overlay(crate::Overlay::Changelog), "Voir les nouveautés" }
            }
        }
    }
}

/// Start with Windows. Only inside the desktop app.
#[component]
fn DesktopSettings() -> Element {
    let ctx = use_context::<Ctx>();
    let mut autostart = use_signal(|| false);
    use_hook(move || {
        spawn(async move {
            autostart.set(js::get_autostart().await.as_bool().unwrap_or(false));
        });
    });

    let toggle = move |_| {
        let wanted = !autostart();
        spawn(async move {
            match js::set_autostart(wanted).await {
                Ok(_) => autostart.set(wanted),
                Err(e) => ctx.notify(e.as_string().unwrap_or_else(|| "Réglage impossible.".into())),
            }
        });
    };

    rsx! {
        h3 { "Application" }
        button { class: "switch-row", role: "switch", aria_checked: "{autostart}", onclick: toggle,
            div {
                div { "Lancer au démarrage de Windows" }
                div { class: "hint", "Goofy Chat démarre dans la zone de notification pour recevoir vos messages." }
            }
            span { class: if autostart() { "switch on" } else { "switch" } }
        }
        div { class: "hint", "Fermer la fenêtre garde Goofy Chat actif dans la zone de notification. Pour quitter, utilisez l'icône près de l'horloge." }
    }
}

#[component]
pub fn Settings() -> Element {
    let ctx = use_context::<Ctx>();
    let user = ctx.session.read().as_ref().map(|s| s.user.clone());
    let mut password = use_signal(String::new);
    let mut confirm_delete = use_signal(|| false);
    let blocked = ctx.blocked.read().clone();
    let Some(user) = user else { return rsx! {} };

    let logout = move |_| {
        spawn_forever(async move {
            let _ = api::post_empty(&ctx.token(), "/api/logout").await;
            ctx.sign_out();
        });
    };

    let delete_account = move |_| {
        if password().is_empty() {
            ctx.notify("Saisissez votre mot de passe.");
            return;
        }
        if !confirm_delete() {
            confirm_delete.set(true);
            return;
        }
        let body = DeleteAccount { password: password() };
        spawn_forever(async move {
            match api::post_unit(&ctx.token(), "/api/account/delete", &body).await {
                Ok(()) => {
                    ctx.sign_out();
                    ctx.notify("Compte supprimé.");
                }
                Err(e) => ctx.fail(e),
            }
        });
    };

    rsx! {
        div { class: "screen",
            header {
                button { class: "icon", title: "Retour", onclick: move |_| ctx.back(), Icon { name: "back" } }
                h2 { "Réglages" small { "@{user.username}" } }
            }
            div { class: "list pad",
                h3 { "Personnes bloquées" }
                if blocked.is_empty() {
                    div { class: "hint", "Personne." }
                }
                for u in blocked {
                    div { key: "{u.id}", class: "person",
                        UserAvatar { user: u.clone(), small: true }
                        span { Name { user: u.clone() } }
                        button { class: "link",
                            onclick: move |_| {
                                spawn_forever(async move {
                                    if let Err(e) = api::delete(&ctx.token(), &format!("/api/blocks/{}", u.id)).await {
                                        ctx.fail(e);
                                    }
                                    ctx.load_blocked().await;
                                });
                            },
                            "Débloquer"
                        }
                    }
                }

                crate::theme::Appearance {}
                crate::theme::SoundSettings {}

                crate::e2ee::DevicesSettings {}
                crate::e2ee::EncryptionSettings {}

                crate::links::LinkedAccounts {}

                if ctx.desktop {
                    DesktopSettings {}
                }

                crate::feedback::FeedbackSettings {}

                VersionSettings {}

                h3 { "Compte" }
                button { class: "link", onclick: logout, "Se déconnecter" }
                div { class: "hint", "Supprimer le compte efface définitivement vos messages, vos fichiers et vos discussions privées." }
                input { class: "field", r#type: "password", placeholder: "Mot de passe", value: "{password}",
                    oninput: move |e| { password.set(e.value()); confirm_delete.set(false); } }
                button { class: "primary danger", onclick: delete_account,
                    if confirm_delete() { "Confirmer la suppression" } else { "Supprimer mon compte" }
                }
            }
        }
    }
}
