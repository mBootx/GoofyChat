//! One message bubble, its attachments and the long-press menu (contract 0.4.0 §7.6).

use crate::{
    api, js, temp_files,
    ui::{self, Icon},
    Ctx,
};
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use proto::{Conversation, Media, Message, NoteQuote, Quote, React, TempFile, REACTIONS};

/// Adds the reaction, or removes it when it is already the user's.
pub fn toggle_reaction(ctx: Ctx, message: &Message, emoji: String) {
    let me = ctx.my_id();
    let same = message.reactions.iter().any(|r| r.user_id == me && r.emoji == emoji);
    let body = React { emoji: (!same).then_some(emoji) };
    if crate::e2ee::is_event(message.id) {
        crate::e2ee::react(ctx, message.conversation_id, message.id, body.emoji);
        return;
    }
    let path = format!("/api/messages/{}/reaction", message.id);
    spawn_forever(async move {
        if let Err(e) = api::put_unit(&ctx.token(), &path, &body).await {
            ctx.fail(e);
        }
    });
}

/// Delivery state of one of the user's own messages.
pub fn receipt(conversation: &Conversation, me: i64, message: i64) -> String {
    let others = conversation.members.iter().filter(|u| u.id != me);
    let total = others.clone().count();
    let read = others
        .filter(|u| conversation.reads.iter().any(|r| r.user_id == u.id && r.message_id >= message))
        .count();
    match read {
        0 => "✓".into(),
        n if n == total => "✓✓".into(),
        n => format!("✓ Lu par {n}"),
    }
}

/// Reactions grouped by emoji, with their count and whether the user is in them.
fn tally(message: &Message, me: i64) -> Vec<(&'static str, usize, bool)> {
    REACTIONS
        .iter()
        .filter_map(|&emoji| {
            let given = message.reactions.iter().filter(|r| r.emoji == emoji);
            let count = given.clone().count();
            let mine = given.clone().any(|r| r.user_id == me);
            (count > 0).then_some((emoji, count, mine))
        })
        .collect()
}

fn quoted(quote: &Quote) -> String {
    if quote.sticker && !quote.deleted {
        return "Sticker".into();
    }
    ui::summary(&quote.body, quote.mime.as_deref(), quote.deleted)
}

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.'
}

/// Splits a body into plain runs and "@username" runs of members (with their user id),
/// with the server's rule (contract §3.3.1): "@" at the start or after a character that is
/// not `[A-Za-z0-9_.@]`, then 3 to 24 of `[A-Za-z0-9_.]`, trailing dots stripped.
pub fn mention_runs(body: &str, members: &[(String, i64)]) -> Vec<(String, Option<i64>)> {
    let chars: Vec<(usize, char)> = body.char_indices().collect();
    let mut runs = vec![];
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        let (pos, c) = chars[i];
        let boundary = i == 0 || !(name_char(chars[i - 1].1) || chars[i - 1].1 == '@');
        if c == '@' && boundary {
            let mut j = i + 1;
            while j < chars.len() && name_char(chars[j].1) {
                j += 1;
            }
            let end = chars.get(j).map(|c| c.0).unwrap_or(body.len());
            let name = body[pos + 1..end].trim_end_matches('.');
            if (3..=24).contains(&name.len()) {
                if let Some((_, user)) = members.iter().find(|(u, _)| u.eq_ignore_ascii_case(name)) {
                    if start < pos {
                        runs.push((body[start..pos].to_string(), None));
                    }
                    let stop = pos + 1 + name.len();
                    runs.push((body[pos..stop].to_string(), Some(*user)));
                    start = stop;
                    while i < chars.len() && chars[i].0 < stop {
                        i += 1;
                    }
                    continue;
                }
            }
        }
        i += 1;
    }
    if start < body.len() {
        runs.push((body[start..].to_string(), None));
    }
    runs
}

/// A message of the conversation. `data-msg` lets `js/gestures.js` report long presses,
/// double taps and taps on its photo.
#[component]
pub fn Bubble(
    message: Message,
    group: bool,
    /// Receipt of an own message ("✓✓"), else empty.
    status: String,
    /// Usernames (any case) and ids of the members, for mention highlighting.
    members: Vec<(String, i64)>,
    /// The long-press menu is open on it.
    lifted: bool,
    /// Non-zero: show the double-tap heart (a new value replays it).
    heart: u32,
    /// Locked conversation: reactions cannot change.
    locked: bool,
    /// Group chats: the sender's bubble color (`colors::color_of`), empty otherwise.
    #[props(default)]
    color: String,
) -> Element {
    let ctx = use_context::<Ctx>();
    let me = ctx.my_id();
    let m = &message;
    let mine = m.sender.id == me;
    // 0.5.0: a sticker is shown large, without the bubble around it.
    let sticker = m.sticker && !m.deleted && m.media.is_some();
    // 0.5.0: text and stickers over a photo or video.
    let layered = !m.layers.is_empty()
        && !m.deleted
        && m.media.as_ref().is_some_and(|media| media.mime.starts_with("image/") || media.mime.starts_with("video/"));
    let mut class = String::from(if mine { "bubble mine" } else { "bubble" });
    if sticker {
        class.push_str(" sticker-msg");
    }
    if m.mentions.contains(&me) && !m.deleted {
        class.push_str(" mentioned");
    }
    if lifted {
        class.push_str(" lifted");
    }
    let reactions = tally(m, me);
    // 0.8.2: the text of a poll or a shared post is only the fallback for older apps
    // (a shared post keeps the sender's own words, above the last line).
    let text = if m.deleted {
        String::new()
    } else if m.poll.is_some() {
        String::new()
    } else if m.post.is_some() {
        m.body.rsplit_once('\n').map(|(note, _)| note.to_string()).unwrap_or_default()
    } else {
        m.body.clone()
    };
    let runs = if text.contains('@') { mention_runs(&text, &members) } else { vec![(text.clone(), None)] };
    let edited = m.edited_at.is_some() && !m.deleted;
    let pops = (heart > 0).then_some(heart);
    let style = if color.is_empty() || mine || sticker { String::new() } else { super::colors::bubble_style(&color) };
    if !style.is_empty() {
        class.push_str(" member-colored");
    }
    let sticker_src = if sticker {
        m.media.as_ref().map(|media| api::media_url(&media.id)).unwrap_or_default()
    } else {
        String::new()
    };
    rsx! {
        div { class, style, "data-msg": "{m.id}",
            if group && !mine {
                div { class: "who", ui::Name { user: m.sender.clone() } }
            }
            if let Some(quote) = &m.reply {
                div { class: "quote",
                    b { "{quote.sender_name}" }
                    span { "{quoted(quote)}" }
                }
            }
            if let Some(note) = m.note.clone().filter(|_| !m.deleted) {
                NoteQuoteLine { note }
            }
            if m.deleted {
                div { class: "gone", "Message supprimé" }
            }
            if let Some(media) = m.media.clone() {
                if sticker {
                    if sticker_src.is_empty() {
                        div { class: "media-loading", "🔒 Déchiffrement…" }
                    } else {
                        img { class: "sticker-img", src: sticker_src, alt: "Sticker", draggable: "false", decoding: "async" }
                    }
                } else if layered {
                    // Exactly the displayed media rectangle (uncropped), so the layers land
                    // where they were placed (contract §5.2).
                    div { class: "layered",
                        Attachment { media, message: m.id, mine }
                        crate::decor::Layers { layers: m.layers.clone() }
                    }
                } else {
                    Attachment { media, message: m.id, mine }
                }
            }
            if let Some(track) = m.track.clone().filter(|_| !m.deleted) {
                crate::music::TrackCard { track, slot: format!("msg:{}", m.id) }
            }
            if let Some(tf) = m.temp_file.clone().filter(|_| !m.deleted) {
                TempFileCard { file: tf, mine }
            }
            if let Some(shared) = m.post.clone().filter(|_| !m.deleted) {
                crate::posts::SharedPostCard { post_id: shared.post_id }
            }
            if m.poll.is_some() && !m.deleted {
                PollCard { message: m.clone(), locked }
            }
            if !text.is_empty() {
                div { class: "text",
                    for (text, who) in runs {
                        if let Some(user) = who {
                            span { class: if user == me { "mention me" } else { "mention" }, "{text}" }
                        } else {
                            "{text}"
                        }
                    }
                }
            }
            div { class: "time",
                if m.imported && !m.deleted {
                    span { class: "edited", "importé" }
                }
                if edited {
                    span { class: "edited", "modifié" }
                }
                "{ui::time(m.created_at)} {status}"
            }
            if !reactions.is_empty() {
                div { class: "reactions",
                    for (emoji, count, own) in reactions {
                        button { key: "{emoji}", class: if own { "reaction own" } else { "reaction" }, disabled: locked,
                            onclick: {
                                let m = m.clone();
                                move |e: MouseEvent| {
                                    e.stop_propagation();
                                    toggle_reaction(ctx, &m, emoji.to_string());
                                }
                            },
                            "{emoji} {count}"
                        }
                    }
                }
            }
            for n in pops {
                span { key: "{n}", class: "heart-pop", aria_hidden: "true", "❤️" }
            }
        }
    }
}

/// 0.8.2: a poll: its answers with their share of the votes; a tap answers (again to take
/// it back; several answers when the poll allows it).
#[component]
fn PollCard(message: Message, locked: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let me = ctx.my_id();
    let Some(poll) = message.poll.clone() else { return rsx! {} };
    let (conversation, target) = (message.conversation_id, message.id);
    let mine: Vec<u32> = poll.votes.iter().find(|v| v.user_id == me).map(|v| v.choices.clone()).unwrap_or_default();
    let voters = poll.votes.len();
    let counts: Vec<usize> =
        (0..poll.options.len() as u32).map(|i| poll.votes.iter().filter(|v| v.choices.contains(&i)).count()).collect();
    let summary = match voters {
        0 => "Aucun vote".to_string(),
        1 => "1 vote".to_string(),
        n => format!("{n} votes"),
    };
    rsx! {
        div { class: "poll",
            div { class: "poll-question", Icon { name: "chart" } " {poll.question}" }
            div { class: "poll-kind hint", if poll.multi { "Plusieurs réponses possibles" } else { "Une seule réponse" } }
            for (i, option) in poll.options.iter().cloned().enumerate() {
                {
                    let index = i as u32;
                    let chosen = mine.contains(&index);
                    let count = counts[i];
                    let pct = if voters == 0 { 0 } else { count * 100 / voters };
                    let multi = poll.multi;
                    let current = mine.clone();
                    rsx! {
                        button { key: "{i}", class: if chosen { "poll-option on" } else { "poll-option" }, disabled: locked,
                            onclick: move |e: MouseEvent| {
                                e.stop_propagation();
                                let mut next = current.clone();
                                if let Some(at) = next.iter().position(|&c| c == index) {
                                    next.remove(at);
                                } else if multi {
                                    next.push(index);
                                } else {
                                    next = vec![index];
                                }
                                crate::e2ee::vote(ctx, conversation, target, next);
                            },
                            span { class: "poll-fill", style: "width: {pct}%" }
                            span { class: "poll-check", if chosen { Icon { name: "check" } } }
                            span { class: "poll-label", "{option}" }
                            span { class: "poll-count", "{count}" }
                        }
                    }
                }
            }
            div { class: "poll-summary hint", "{summary}" }
        }
    }
}

/// 0.8.2: the line a call leaves, centered like a system line. A missed call stands out.
#[component]
pub fn CallLine(message: Message) -> Element {
    let ctx = use_context::<Ctx>();
    let Some(log) = message.call.clone() else { return rsx! {} };
    let missed = log.duration_ms == 0;
    let mine = message.sender.id == ctx.my_id();
    let mut text = crate::e2ee::call_log_text(&log).trim_start_matches("📞 ").to_string();
    if missed && !log.group {
        text = if mine { "Appel sans réponse".into() } else { format!("Appel manqué de {}", message.sender.display_name) };
        if log.video {
            text = text.replacen("Appel", "Appel vidéo", 1);
        }
    }
    let class = if missed { "system-line call-line missed" } else { "system-line call-line" };
    let icon = if log.video { "video" } else { "phone" };
    let line = format!("{text} · {}", ui::time(message.created_at));
    rsx! {
        div { class, role: "note",
            Icon { name: icon }
            "{line}"
        }
    }
}

/// Display name of a friend or of a member of a known conversation.
fn person_name(ctx: Ctx, id: i64) -> String {
    if let Some(friend) = ctx.friend(id) {
        return friend.user.display_name;
    }
    ctx.conversations
        .peek()
        .iter()
        .flat_map(|c| c.members.iter())
        .find(|u| u.id == id)
        .map(|u| u.display_name.clone())
        .unwrap_or_default()
}

/// 0.5.0: the note a message answers, above its text.
#[component]
fn NoteQuoteLine(note: NoteQuote) -> Element {
    let ctx = use_context::<Ctx>();
    // 0.7.0: a reaction is the emoji alone; the sibling `.text` is enlarged by CSS.
    let reaction = note.reaction;
    let label = if note.user_id == ctx.my_id() {
        if reaction { "A réagi à ta note" } else { "A répondu à ta note" }.to_string()
    } else {
        match person_name(ctx, note.user_id) {
            name if name.is_empty() => {
                if reaction { "Réaction à une note".to_string() } else { "Réponse à une note".to_string() }
            }
            name if reaction => format!("Réaction à la note de {name}"),
            name => format!("Réponse à la note de {name}"),
        }
    };
    let extra = match (&note.track, note.sticker, note.video) {
        (Some(track), _, _) => Some(format!("♪ {track}")),
        (None, true, _) => Some("Sticker".to_string()),
        (None, false, true) => Some("Vidéo".to_string()),
        _ => None,
    };
    let text = note.text.trim().to_string();
    rsx! {
        div { class: if reaction { "note-quote reaction" } else { "note-quote" },
            span { class: "nq-label", Icon { name: "note" } "{label}" }
            if !text.is_empty() || extra.is_some() {
                div { class: "nq-bubble",
                    if !text.is_empty() {
                        span { class: "nq-text", "{text}" }
                    }
                    if let Some(extra) = extra {
                        span { class: "nq-extra", "{extra}" }
                    }
                }
            }
        }
    }
}

#[component]
fn Attachment(media: Media, message: i64, mine: bool) -> Element {
    let url = api::media_url(&media.id);
    // Encrypted file still being downloaded and decrypted.
    if url.is_empty() {
        return rsx! { div { class: "media-loading", "🔒 Déchiffrement…" } };
    }
    // Voice messages are recorded in a WebM container, always declared audio/*.
    match media.mime.split('/').next().unwrap_or("") {
        // A tap opens the viewer (reported by gestures.js once it is not a double tap).
        "image" => rsx! { img { src: "{url}", alt: "{media.name}", draggable: "false", "data-view": "1" } },
        "video" => rsx! { video { src: "{url}#t=0.1", controls: true, preload: "metadata", playsinline: true } },
        _ => rsx! { VoiceNote { media, message, mine } },
    }
}

/// Audio player of a message: a waveform for voice messages, a slim track for
/// other audio files. `js/voice.js` draws it and plays it.
#[component]
fn VoiceNote(media: Media, message: i64, mine: bool) -> Element {
    let id = format!("vm-{message}");
    let voice = media.name.starts_with("message-vocal") || media.mime.contains("webm") || media.mime.contains("ogg");
    let kind = if voice { "voice" } else { "file" };
    let unmount = id.clone();
    use_drop(move || js::voice_unmount(&unmount));
    let (mount, toggle, speed) = (id.clone(), id.clone(), id.clone());
    rsx! {
        div { id: "{id}", class: crate::ui::pick(mine, "vm mine", "vm"),
            "data-media": "{media.id}", "data-url": "{api::media_url(&media.id)}", "data-kind": kind,
            "data-state": "idle",
            onmounted: move |_| js::voice_mount(&mount),
            button { class: "vm-play", title: "Lire", aria_label: "Lire le message vocal",
                onclick: move |_| js::voice_toggle(&toggle),
                span { class: "vm-icon-play", Icon { name: "play" } }
                span { class: "vm-icon-pause", Icon { name: "pause" } }
            }
            div { class: "vm-body",
                if !voice {
                    div { class: "vm-name", "{media.name}" }
                }
                canvas { class: "vm-wave" }
                span { class: "vm-time", "data-t": "0:00" }
            }
            if voice {
                button { class: "vm-speed", title: "Vitesse", "data-s": "1×", onclick: move |_| js::voice_speed(&speed) }
            }
        }
    }
}

/// Icons of the menu that `ui::Icon` does not have.
fn menu_icon(name: &str) -> Element {
    let path = match name {
        "reply" => "M9 14L4 9l5-5M4 9h10a6 6 0 0 1 6 6v5",
        "copy" => "M9 9h11v11H9zM5 15H4V4h11v1",
        _ => "",
    };
    rsx! { svg { view_box: "0 0 24 24", path { d: path } } }
}

/// What the long-press menu asks the conversation to do.
#[derive(Clone, PartialEq, Debug)]
pub enum MenuAction {
    Reply(Message),
    /// Reply prefilled with "@username ".
    Mention(Message),
    Edit(Message),
}

/// Menu opened by a long press (or right click) at the press point: reactions, reply,
/// mention, copy, edit and delete.
#[component]
pub fn MessageMenu(
    message: Message,
    x: f64,
    y: f64,
    locked: bool,
    /// This is the conversation's pinned message.
    pinned: bool,
    on_close: EventHandler<()>,
    on_action: EventHandler<MenuAction>,
) -> Element {
    let ctx = use_context::<Ctx>();
    let me = ctx.my_id();
    let mut confirm_delete = use_signal(|| false);
    let m = message.clone();
    let mine = m.sender.id == me;
    let editable = mine
        && !m.deleted
        && m.track.is_none()
        && !m.body.is_empty()
        && !locked
        && m.poll.is_none()
        && m.post.is_none()
        && m.call.is_none();
    let copy_text = m.body.clone();
    let delete_path = format!("/api/messages/{}", m.id);
    // 0.5.0: someone else's sticker that is not in the library yet.
    let savable = m
        .media
        .as_ref()
        .filter(|_| m.sticker && !m.deleted)
        .map(|media| media.id.clone())
        .filter(|id| !crate::stickers::owned(ctx, id));
    rsx! {
        div { class: "msg-menu-backdrop", onclick: move |_| on_close.call(()),
            oncontextmenu: move |e| { e.prevent_default(); on_close.call(()); } }
        div { id: "msg-menu", class: "msg-menu", role: "menu",
            style: "left: {x}px; top: {y}px",
            onmounted: move |_| super::place_menu("msg-menu", x, y),
            if !locked && !m.deleted {
                div { class: "msg-menu-emojis",
                    for emoji in REACTIONS {
                        {
                            let own = m.reactions.iter().any(|r| r.user_id == me && r.emoji == emoji);
                            let target = m.clone();
                            rsx! {
                                button { key: "{emoji}", class: if own { "own" } else { "" }, aria_label: "Réagir {emoji}",
                                    onclick: move |_| { toggle_reaction(ctx, &target, emoji.to_string()); on_close.call(()); },
                                    "{emoji}"
                                }
                            }
                        }
                    }
                }
            }
            if !locked && !m.deleted {
                button { class: "msg-menu-item", role: "menuitem",
                    onclick: { let m = m.clone(); move |_| on_action.call(MenuAction::Reply(m.clone())) },
                    {menu_icon("reply")} "Répondre"
                }
                if !mine {
                    button { class: "msg-menu-item", role: "menuitem",
                        onclick: { let m = m.clone(); move |_| on_action.call(MenuAction::Mention(m.clone())) },
                        Icon { name: "at" } "Mentionner"
                    }
                }
            }
            if !locked && !m.deleted && m.system.is_none() {
                button { class: "msg-menu-item", role: "menuitem",
                    onclick: {
                        let (conversation, id) = (m.conversation_id, m.id);
                        move |_| {
                            super::pins::set_pin(ctx, conversation, (!pinned).then_some(id));
                            on_close.call(());
                        }
                    },
                    Icon { name: "pin" }
                    if pinned { "Désépingler" } else { "Épingler" }
                }
            }
            if !copy_text.is_empty() && !m.deleted {
                button { class: "msg-menu-item", role: "menuitem",
                    onclick: move |_| {
                        let text = copy_text.clone();
                        on_close.call(());
                        spawn_forever(async move {
                            let ok = super::copy_text(&text).await.ok().and_then(|v| v.as_bool()).unwrap_or(false);
                            ctx.notify(if ok { "Copié." } else { "Copie impossible." });
                        });
                    },
                    {menu_icon("copy")} "Copier"
                }
            }
            if let Some(media_id) = savable {
                button { class: "msg-menu-item", role: "menuitem",
                    onclick: move |_| {
                        let media_id = media_id.clone();
                        on_close.call(());
                        spawn_forever(async move {
                            if crate::stickers::add(ctx, media_id).await.is_some() {
                                ctx.notify("Ajouté à tes stickers");
                            }
                        });
                    },
                    Icon { name: "sticker" } "Ajouter à mes stickers"
                }
            }
            if editable {
                button { class: "msg-menu-item", role: "menuitem",
                    onclick: { let m = m.clone(); move |_| on_action.call(MenuAction::Edit(m.clone())) },
                    Icon { name: "edit" } "Modifier"
                }
            }
            if mine && !m.deleted && !m.imported {
                button { class: "msg-menu-item danger", role: "menuitem",
                    onclick: move |_| {
                        if !confirm_delete() {
                            confirm_delete.set(true);
                            return;
                        }
                        on_close.call(());
                        let path = delete_path.clone();
                        let (conversation, id) = (m.conversation_id, m.id);
                        spawn_forever(async move {
                            if crate::e2ee::is_event(id) {
                                if let Err(e) = crate::e2ee::delete(ctx, conversation, id).await {
                                    ctx.notify(e);
                                }
                            } else if let Err(e) = api::delete(&ctx.token(), &path).await {
                                ctx.fail(e);
                            }
                        });
                    },
                    Icon { name: "trash" }
                    if confirm_delete() { "Confirmer la suppression" } else { "Supprimer pour tout le monde" }
                }
            }
        }
    }
}

#[component]
fn TempFileCard(file: TempFile, mine: bool) -> Element {
    let expired = file.expired || file.expires_at <= (crate::local_store::now_ms() as i64);
    let size_txt = temp_files::format_size(file.size);
    let ttl_txt = if expired {
        "Expiré (24 h)".to_string()
    } else {
        temp_files::format_remaining(file.expires_at)
    };
    let cls = if expired { "temp-file-card expired" } else { "temp-file-card" };
    let url = temp_files::temp_file_url(&file.id);
    let _ = mine;
    rsx! {
        div { class: "{cls}",
            div { class: "temp-file-meta",
                b { "{file.name}" }
                small { "{size_txt} · {ttl_txt}" }
            }
            if !expired {
                a {
                    class: "temp-file-dl",
                    href: "{url}",
                    download: "{file.name}",
                    title: "Télécharger",
                    Icon { name: "download" }
                }
            }
        }
    }
}
