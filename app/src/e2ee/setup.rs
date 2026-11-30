//! The recovery passphrase screens shown after sign-in until this device has its keys
//! (docs/plan-e2ee.md, "Devices, linking, recovery"), and the banner for a changed key.

use super::{Status, CHANGED, STATUS};
use crate::{ui::Icon, Ctx};
use crypto::backup::MIN_PASSPHRASE_CHARS;
use dioxus::prelude::*;

/// Rough strength of a passphrase, for the meter: 0 too short, 1 fair, 2 good, 3 strong.
pub(super) fn strength(phrase: &str) -> u8 {
    let phrase = phrase.trim();
    let chars = phrase.chars().count();
    if chars < MIN_PASSPHRASE_CHARS {
        return 0;
    }
    let words = phrase.split_whitespace().count();
    let kinds = [
        phrase.chars().any(|c| c.is_lowercase()),
        phrase.chars().any(|c| c.is_uppercase()),
        phrase.chars().any(|c| c.is_ascii_digit()),
        phrase.chars().any(|c| !c.is_alphanumeric() && !c.is_whitespace()),
    ]
    .iter()
    .filter(|k| **k)
    .count();
    if chars >= 28 || (words >= 5 && chars >= 22) {
        3
    } else if chars >= 18 || words >= 4 || kinds >= 3 {
        2
    } else {
        1
    }
}

#[component]
pub(super) fn Meter(phrase: String) -> Element {
    let level = strength(&phrase);
    let label = match level {
        0 => format!("Trop courte ({MIN_PASSPHRASE_CHARS} caractères min.)"),
        1 => "Correcte : plus longue, c'est mieux".into(),
        2 => "Bonne".into(),
        _ => "Solide".into(),
    };
    rsx! {
        div { class: "e2ee-meter", "data-level": "{level}",
            div { class: "e2ee-meter-bar", span {} span {} span {} }
            small { "{label}" }
        }
    }
}

/// Instead of the app until this device can read and send encrypted messages.
#[component]
pub fn Setup() -> Element {
    let ctx = use_context::<Ctx>();
    let status = STATUS.read().clone();
    match status {
        Status::Create => rsx! { CreateKeys {} },
        Status::Restore { has_backup } => rsx! { RestoreKeys { has_backup } },
        Status::Failed(message) => rsx! {
            div { class: "screen auth e2ee-setup",
                div { class: "logo", Icon { name: "lock" } }
                h1 { "Chiffrement" }
                p { "{message}" }
                button { class: "primary", onclick: move |_| { spawn(super::start(ctx)); }, "Réessayer" }
                button { class: "link", onclick: move |_| ctx.sign_out(), "Se déconnecter" }
            }
        },
        _ => rsx! {
            div { class: "screen auth e2ee-setup",
                div { class: "logo", Icon { name: "lock" } }
                p { "Ouverture de vos clés de chiffrement…" }
            }
        },
    }
}

/// First device of the account: choose the recovery passphrase.
#[component]
fn CreateKeys() -> Element {
    let ctx = use_context::<Ctx>();
    let mut phrase = use_signal(String::new);
    let mut again = use_signal(String::new);
    let mut noted = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);

    let submit = move |event: FormEvent| {
        event.prevent_default();
        if busy() {
            return;
        }
        if strength(&phrase()) == 0 {
            error.set(format!("Choisissez au moins {MIN_PASSPHRASE_CHARS} caractères."));
            return;
        }
        if phrase().trim() != again().trim() {
            error.set("Les deux phrases ne sont pas identiques.".into());
            return;
        }
        if !noted() {
            error.set("Notez votre phrase avant de continuer.".into());
            return;
        }
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            if let Err(e) = super::create(ctx, phrase()).await {
                error.set(e);
                busy.set(false);
            }
        });
    };

    rsx! {
        form { class: "screen auth e2ee-setup", onsubmit: submit,
            div { class: "logo", Icon { name: "lock" } }
            h1 { "Vos messages, rien qu'à vous" }
            p { "Goofy Chat chiffre maintenant tout de bout en bout : le serveur garde vos messages, photos et vidéos, mais ne peut plus les lire." }
            p { class: "e2ee-explain",
                "Choisissez une "
                b { "phrase de récupération" }
                ". Elle vous sera demandée sur un nouvel appareil pour retrouver vos messages. Personne ne peut la retrouver pour vous : notez-la en lieu sûr."
            }
            input { class: "field", r#type: "password", placeholder: "Phrase de récupération", autocomplete: "new-password",
                autocapitalize: "none", spellcheck: "false", value: "{phrase}", disabled: busy(),
                oninput: move |e| phrase.set(e.value()) }
            Meter { phrase: phrase() }
            input { class: "field", r#type: "password", placeholder: "Encore une fois", autocomplete: "new-password",
                autocapitalize: "none", spellcheck: "false", value: "{again}", disabled: busy(),
                oninput: move |e| again.set(e.value()) }
            label { class: "e2ee-check",
                input { r#type: "checkbox", checked: noted(), disabled: busy(), onchange: move |e| noted.set(e.checked()) }
                span { "Je l'ai notée en lieu sûr" }
            }
            if !error().is_empty() {
                div { class: "error", "{error}" }
            }
            button { class: "primary", r#type: "submit", disabled: busy(),
                if busy() { "Création des clés… (quelques secondes)" } else { "Activer le chiffrement" }
            }
            button { class: "link", r#type: "button", disabled: busy(), onclick: move |_| ctx.sign_out(), "Se déconnecter" }
        }
    }
}

/// The account already has keys: link from an existing device (QR / 6 words), unlock
/// with the recovery passphrase, or start over.
#[component]
fn RestoreKeys(has_backup: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let mut phrase = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut lost = use_signal(|| false);
    let mut use_link = use_signal(|| !has_backup);
    let mut password = use_signal(String::new);
    let mut fresh = use_signal(String::new);
    let mut confirm = use_signal(|| false);

    let unlock = move |event: FormEvent| {
        event.prevent_default();
        if busy() || phrase().trim().is_empty() {
            return;
        }
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            if let Err(e) = super::restore(ctx, phrase()).await {
                error.set(e);
                busy.set(false);
            }
        });
    };
    let start_over = move |event: FormEvent| {
        event.prevent_default();
        if busy() {
            return;
        }
        if password().is_empty() {
            error.set("Entrez le mot de passe du compte.".into());
            return;
        }
        if strength(&fresh()) == 0 {
            error.set(format!("Choisissez au moins {MIN_PASSPHRASE_CHARS} caractères."));
            return;
        }
        if !confirm() {
            error.set("Cochez la case pour confirmer.".into());
            return;
        }
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            if let Err(e) = super::start_over(ctx, password(), fresh()).await {
                error.set(e);
                busy.set(false);
            }
        });
    };

    if lost() {
        return rsx! {
            form { class: "screen auth e2ee-setup", onsubmit: start_over,
                div { class: "logo", Icon { name: "lock" } }
                h1 { "Repartir de zéro" }
                if has_backup {
                    p { "Sans votre phrase de récupération, vos anciens messages chiffrés ne pourront plus être lus, sur aucun appareil. Vos amis verront que votre clé a changé." }
                } else {
                    p { "Les clés de ce compte n'ont pas de sauvegarde. Créez-en de nouvelles : les anciens messages chiffrés ne pourront plus être lus." }
                }
                input { class: "field", r#type: "password", placeholder: "Mot de passe du compte", autocomplete: "current-password",
                    value: "{password}", disabled: busy(), oninput: move |e| password.set(e.value()) }
                input { class: "field", r#type: "password", placeholder: "Nouvelle phrase de récupération", autocomplete: "new-password",
                    autocapitalize: "none", spellcheck: "false", value: "{fresh}", disabled: busy(),
                    oninput: move |e| fresh.set(e.value()) }
                Meter { phrase: fresh() }
                label { class: "e2ee-check",
                    input { r#type: "checkbox", checked: confirm(), disabled: busy(), onchange: move |e| confirm.set(e.checked()) }
                    span { "Je comprends que les anciens messages chiffrés seront perdus" }
                }
                if !error().is_empty() {
                    div { class: "error", "{error}" }
                }
                button { class: "primary danger", r#type: "submit", disabled: busy(),
                    if busy() { "Création des clés…" } else { "Créer de nouvelles clés" }
                }
                button { class: "link", r#type: "button", disabled: busy(),
                    onclick: move |_| { lost.set(false); error.set(String::new()); },
                    if has_backup { "Retour (phrase ou autre appareil)" } else { "J'ai un autre appareil connecté" } }
                button { class: "link", r#type: "button", disabled: busy(), onclick: move |_| ctx.sign_out(), "Se déconnecter" }
            }
        };
    }
    rsx! {
        form { class: "screen auth e2ee-setup", onsubmit: unlock,
            div { class: "logo", Icon { name: "lock" } }
            h1 { "Nouvel appareil" }
            if has_backup {
                div { class: "segments e2ee-tabs",
                    button {
                        class: if !use_link() { "segment on" } else { "segment" },
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| { use_link.set(false); error.set(String::new()); },
                        "Phrase de récupération"
                    }
                    button {
                        class: if use_link() { "segment on" } else { "segment" },
                        r#type: "button",
                        disabled: busy(),
                        onclick: move |_| { use_link.set(true); error.set(String::new()); },
                        "Autre appareil (QR)"
                    }
                }
            }
            if use_link() {
                super::devices::LinkNewDevice {}
            } else {
                p { "Entrez votre phrase de récupération pour retrouver vos messages chiffrés sur cet appareil." }
                input { class: "field", r#type: "password", placeholder: "Phrase de récupération", autocomplete: "off",
                    autocapitalize: "none", spellcheck: "false", value: "{phrase}", disabled: busy(),
                    oninput: move |e| phrase.set(e.value()) }
                if !error().is_empty() {
                    div { class: "error", "{error}" }
                }
                button { class: "primary", r#type: "submit", disabled: busy(),
                    if busy() { "Déverrouillage… (quelques secondes)" } else { "Déverrouiller" }
                }
            }
            button { class: "link", r#type: "button", disabled: busy(),
                onclick: move |_| { lost.set(true); error.set(String::new()); },
                "Je n'ai ni phrase ni autre appareil" }
            button { class: "link", r#type: "button", disabled: busy(), onclick: move |_| ctx.sign_out(), "Se déconnecter" }
        }
    }
}

/// Above a conversation whose members include someone whose master key changed: nothing
/// is sent to them until the user accepts it.
#[component]
pub fn KeyChangeBanner(members: Vec<proto::User>) -> Element {
    let ctx = use_context::<Ctx>();
    let changed: Vec<proto::User> = {
        let set = CHANGED.read();
        members.into_iter().filter(|u| set.contains(&u.id)).collect()
    };
    rsx! {
        for user in changed {
            div { key: "{user.id}", class: "status e2ee-changed",
                Icon { name: "lock" }
                span { "La clé de chiffrement de {user.display_name} a changé (nouvel appareil ou réinstallation). Vos messages ne lui sont plus envoyés." }
                button { class: "link",
                    onclick: move |_| { let id = user.id; spawn(async move { super::accept_change(ctx, id).await; }); },
                    "Faire confiance" }
            }
        }
    }
}
