//! 0.7.0: the "Ajouter des membres" sheet of a group (contract 0.7.0 §4).

use crate::{
    api,
    ui::{Icon, Name, UserAvatar},
    Ctx,
};
use dioxus::prelude::*;
use proto::{limits, AddMembers as AddBody, Conversation, Message, User};

/// Friends of the caller who are not in the group yet, to pick and add.
#[component]
pub fn AddMembers(conversation: Conversation, on_close: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let id = conversation.id;
    let mut query = use_signal(String::new);
    let mut chosen = use_signal(Vec::<i64>::new);
    let mut busy = use_signal(|| false);

    let blocked: Vec<i64> = ctx.blocked.read().iter().map(|u| u.id).collect();
    let needle = query().trim().to_lowercase();
    let mut candidates: Vec<User> = ctx
        .friends
        .read()
        .iter()
        .map(|f| f.user.clone())
        .filter(|u| !conversation.members.iter().any(|m| m.id == u.id) && !blocked.contains(&u.id))
        .collect();
    let nobody = candidates.is_empty();
    candidates.retain(|u| {
        needle.is_empty()
            || u.display_name.to_lowercase().contains(&needle)
            || u.username.to_lowercase().contains(&needle)
    });
    candidates.sort_by_key(|u| u.display_name.to_lowercase());
    let room = limits::GROUP_MEMBERS.saturating_sub(conversation.members.len());
    let count = chosen.read().len();

    let submit = move |_| {
        if busy() || chosen.peek().is_empty() {
            return;
        }
        busy.set(true);
        let user_ids = chosen.peek().clone();
        spawn(async move {
            let path = format!("/api/conversations/{id}/members");
            match api::post::<_, Message>(&ctx.token(), &path, &AddBody { user_ids }).await {
                Ok(line) => {
                    ctx.push_message(line);
                    ctx.refresh().await;
                    on_close.call(());
                }
                Err(e) => {
                    busy.set(false);
                    ctx.fail(e);
                }
            }
        });
    };

    rsx! {
        div { class: "backdrop", onclick: move |_| on_close.call(()),
            div { class: "sheet add-members", onclick: move |e| e.stop_propagation(),
                h3 { class: "am-title", "Ajouter des membres" }
                if !nobody {
                    input { class: "field", r#type: "search", placeholder: "Rechercher un ami", autocomplete: "off",
                        value: "{query}", oninput: move |e| query.set(e.value()) }
                }
                div { class: "am-list",
                    if nobody {
                        div { class: "am-note", "Tous vos amis sont déjà dans ce groupe." }
                    } else if candidates.is_empty() {
                        div { class: "am-note", "Aucun ami ne correspond." }
                    }
                    for u in candidates {
                        {
                            let uid = u.id;
                            let on = chosen.read().contains(&uid);
                            let disabled = !on && count >= room;
                            rsx! {
                                button { key: "{uid}", class: if on { "row am-row on" } else { "row am-row" },
                                    role: "checkbox", aria_checked: "{on}", disabled: disabled,
                                    onclick: move |_| {
                                        let mut list = chosen.write();
                                        if let Some(at) = list.iter().position(|&x| x == uid) {
                                            list.remove(at);
                                        } else if list.len() < room {
                                            list.push(uid);
                                        }
                                    },
                                    UserAvatar { user: u.clone(), small: true }
                                    div { class: "main",
                                        div { class: "title", Name { user: u.clone() } }
                                        div { class: "sub", "@{u.username}" }
                                    }
                                    span { class: "am-check",
                                        if on { Icon { name: "check" } }
                                    }
                                }
                            }
                        }
                    }
                }
                if room <= count {
                    div { class: "am-note", "Un groupe compte au plus {limits::GROUP_MEMBERS} membres." }
                }
                button { class: "primary", disabled: count == 0 || busy(), onclick: submit,
                    "Ajouter ({count})"
                }
            }
        }
    }
}
