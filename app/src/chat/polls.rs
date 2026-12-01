//! 0.8.2 polls in group conversations (docs/plan-0.8.2.md): the composer sheet. The poll
//! is an encrypted message (`Body.poll`), the votes encrypted reactions; the bubble is
//! `bubble::PollCard`.

use crate::{e2ee::clean_poll, ui::Icon, Ctx};
use dioxus::prelude::*;
use proto::limits::{POLL_OPTIONS, POLL_OPTION_CHARS, POLL_QUESTION_CHARS};

#[component]
pub fn PollComposer(id: i64, on_close: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let mut question = use_signal(String::new);
    let mut options = use_signal(|| vec![String::new(), String::new()]);
    let mut multi = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let count = options().len();
    let send = move |_| {
        if *busy.peek() {
            return;
        }
        let poll = match clean_poll(&question.peek(), &options.peek(), *multi.peek()) {
            Ok(poll) => poll,
            Err(e) => {
                ctx.notify(e);
                return;
            }
        };
        busy.set(true);
        spawn(async move {
            match crate::e2ee::send_poll(ctx, id, poll).await {
                Ok(()) => on_close.call(()),
                Err(e) => {
                    busy.set(false);
                    ctx.notify(e);
                }
            }
        });
    };
    rsx! {
        div { class: "backdrop", onclick: move |_| on_close.call(()),
            div { class: "sheet poll-sheet", onclick: move |e| e.stop_propagation(),
                div { class: "sheet-head",
                    div { class: "sheet-title", b { "Nouveau sondage" } }
                    button { class: "icon", title: "Fermer", onclick: move |_| on_close.call(()), Icon { name: "hangup" } }
                }
                input { class: "field", r#type: "text", placeholder: "Question", maxlength: "{POLL_QUESTION_CHARS}",
                    value: "{question}", oninput: move |e| question.set(e.value()) }
                div { class: "poll-inputs",
                    for (i, option) in options().into_iter().enumerate() {
                        div { key: "{i}", class: "poll-input",
                            input { class: "field", r#type: "text", placeholder: "Réponse {i + 1}", maxlength: "{POLL_OPTION_CHARS}",
                                value: "{option}", oninput: move |e| options.write()[i] = e.value() }
                            if count > 2 {
                                button { class: "icon", title: "Retirer", onclick: move |_| { options.write().remove(i); },
                                    Icon { name: "hangup" }
                                }
                            }
                        }
                    }
                }
                if count < POLL_OPTIONS {
                    button { class: "link", onclick: move |_| options.write().push(String::new()), Icon { name: "plus" } " Ajouter une réponse" }
                }
                label { class: "toggle-row",
                    input { r#type: "checkbox", checked: multi(), onchange: move |e| multi.set(e.checked()) }
                    span { "Plusieurs réponses possibles" }
                }
                button { class: "primary", disabled: busy(), onclick: send,
                    if busy() { "Envoi…" } else { "Envoyer le sondage" }
                }
            }
        }
    }
}
