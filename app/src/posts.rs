//! 0.8.1 posts (docs/contract-0.8.1.md): the friends' feed on Accueil, a post card (photos
//! and videos to swipe, caption, likes, comments), the composer, a post with its comments,
//! and the posts grid of a profile. Captions, files and comments are end-to-end encrypted
//! (`e2ee::open_post`, `publish_post`, `post_comment`); likes are plain counts.

use crate::{
    api,
    e2ee::{self, PostItem, PostView},
    ui::{self, Icon, Name, UserAvatar},
    Ctx, Overlay, Screen,
};
use dioxus::prelude::*;
use futures_util::StreamExt;
use proto::{limits, Post, PostComment, PostLikes, PostPage, User};
use serde::Deserialize;
use std::collections::HashMap;
use wasm_bindgen::prelude::*;

/// Picking, preparing and uploading files (`js/posts.js`). Errors are French strings.
#[wasm_bindgen(module = "/js/posts.js")]
extern "C" {
    /// JSON `{ items: [{ url, video }], error }` for the files just added.
    #[wasm_bindgen(catch, js_name = postPick)]
    async fn pick(input_id: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = postRemove)]
    fn remove_pending(index: u32);
    #[wasm_bindgen(js_name = postClear)]
    fn clear_pending();
    /// JSON array of `{ media, poster, video, width, height, duration_ms }`.
    #[wasm_bindgen(catch, js_name = postUpload)]
    async fn upload(on_progress: &JsValue) -> Result<JsValue, JsValue>;
    /// 0.8.2: muted autoplay while on screen.
    #[wasm_bindgen(js_name = postAutoplay)]
    fn autoplay(id: &str);
}

const FILE_ID: &str = "post-files";

// ---- state ----

/// A post and what it shows once opened (none while its author's key is missing).
#[derive(Clone, PartialEq)]
pub struct Entry {
    pub post: Post,
    pub view: Option<PostView>,
}

/// Every post this device loaded, by id: the feed, profiles and the open post share it.
static STORE: GlobalSignal<HashMap<i64, Entry>> = Signal::global(HashMap::new);

#[derive(Clone, Default, PartialEq)]
struct Feed {
    ids: Vec<i64>,
    next: Option<i64>,
    loaded: bool,
    loading: bool,
}

static FEED: GlobalSignal<Feed> = Signal::global(Feed::default);

/// The comments of the open post, with their text once opened.
#[derive(Clone, Default, PartialEq)]
struct Thread {
    post_id: i64,
    comments: Vec<(PostComment, Option<String>)>,
    loaded: bool,
}

static THREAD: GlobalSignal<Thread> = Signal::global(Thread::default);

/// 0.8.2: the composer's unpublished post (the picked files wait in `js/posts.js`).
#[derive(Clone, Default, PartialEq)]
struct Draft {
    caption: String,
    previews: Vec<Preview>,
}

static DRAFT: GlobalSignal<Draft> = Signal::global(Draft::default);

/// Signed out.
pub fn reset() {
    STORE.write().clear();
    *FEED.write() = Feed::default();
    *THREAD.write() = Thread::default();
    *DRAFT.write() = Draft::default();
    clear_pending();
}

/// Keeps a post (opening it), returns its id.
fn keep(ctx: Ctx, post: Post) -> i64 {
    let id = post.id;
    let view = e2ee::open_post(ctx, &post);
    STORE.write().insert(id, Entry { post, view });
    id
}

fn author_of(id: i64) -> Option<i64> {
    STORE.peek().get(&id).map(|e| e.post.author.id)
}

/// First page of the feed, on (re)connection and when friends change.
pub async fn load(ctx: Ctx) {
    FEED.write().loading = true;
    match api::get::<PostPage>(&ctx.token(), "/api/posts").await {
        Ok(page) => {
            let ids = page.posts.into_iter().map(|p| keep(ctx, p)).collect();
            *FEED.write() = Feed { ids, next: page.next, loaded: true, loading: false };
        }
        Err(f) => {
            {
                let mut feed = FEED.write();
                feed.loading = false;
                feed.loaded = true;
            }
            if f.status == 401 {
                ctx.fail(f);
            }
        }
    }
}

async fn load_more(ctx: Ctx) {
    let Some(before) = FEED.peek().next else { return };
    if FEED.peek().loading {
        return;
    }
    FEED.write().loading = true;
    let result = api::get::<PostPage>(&ctx.token(), &format!("/api/posts?before={before}")).await;
    let mut feed = FEED.write();
    feed.loading = false;
    match result {
        Ok(page) => {
            for post in page.posts {
                let id = keep(ctx, post);
                if !feed.ids.contains(&id) {
                    feed.ids.push(id);
                }
            }
            feed.next = page.next;
        }
        Err(f) => ctx.notify(f.message),
    }
}

/// New audience keys arrived: opens what could not be opened.
pub fn reopen(ctx: Ctx) {
    let locked: Vec<i64> = STORE.peek().iter().filter(|(_, e)| e.view.is_none()).map(|(&id, _)| id).collect();
    for id in locked {
        let post = STORE.peek().get(&id).map(|e| e.post.clone());
        if let Some(view) = post.and_then(|p| e2ee::open_post(ctx, &p)) {
            if let Some(entry) = STORE.write().get_mut(&id) {
                entry.view = Some(view);
            }
        }
    }
    let post_id = THREAD.peek().post_id;
    if let Some(owner) = author_of(post_id) {
        let mut thread = THREAD.write();
        for (comment, text) in thread.comments.iter_mut().filter(|(_, t)| t.is_none()) {
            *text = e2ee::open_comment(ctx, owner, comment);
        }
    }
}

// ---- events (main.rs) ----

pub fn on_post(ctx: Ctx, mut post: Post) {
    // A changed post (edited, pinned) carries its sender's `liked`: keep this user's.
    if let Some(known) = STORE.peek().get(&post.id) {
        post.liked = known.post.liked;
    }
    let id = keep(ctx, post);
    let mut feed = FEED.write();
    if feed.loaded && !feed.ids.contains(&id) {
        feed.ids.push(id);
        feed.ids.sort_unstable_by(|a, b| b.cmp(a));
    }
}

pub fn on_gone(id: i64) {
    STORE.write().remove(&id);
    FEED.write().ids.retain(|&i| i != id);
}

// 0.8.2: the author hears of likes and comments through notifications (`notices.rs`).
pub fn on_liked(ctx: Ctx, id: i64, likes: i64, user: User, liked: bool) {
    if let Some(entry) = STORE.write().get_mut(&id) {
        entry.post.likes = likes;
        if user.id == ctx.my_id() {
            entry.post.liked = liked;
        }
    }
}

pub fn on_commented(ctx: Ctx, comment: PostComment, comments: i64) {
    let post_id = comment.post_id;
    let mut author = 0;
    if let Some(entry) = STORE.write().get_mut(&post_id) {
        entry.post.comments = comments;
        author = entry.post.author.id;
    }
    if THREAD.peek().post_id == post_id && THREAD.peek().loaded && author != 0 {
        let mut thread = THREAD.write();
        if !thread.comments.iter().any(|(c, _)| c.id == comment.id) {
            let text = e2ee::open_comment(ctx, author, &comment);
            thread.comments.push((comment, text));
        }
    }
}

pub fn on_comment_gone(post_id: i64, id: i64, comments: i64) {
    if let Some(entry) = STORE.write().get_mut(&post_id) {
        entry.post.comments = comments;
    }
    if THREAD.peek().post_id == post_id {
        THREAD.write().comments.retain(|(c, _)| c.id != id);
    }
}

// ---- actions ----

async fn toggle_like(ctx: Ctx, id: i64) {
    let Some(liked) = STORE.peek().get(&id).map(|e| e.post.liked) else { return };
    // At once on screen; the server's answer settles the count.
    if let Some(entry) = STORE.write().get_mut(&id) {
        entry.post.liked = !liked;
        entry.post.likes += if liked { -1 } else { 1 };
    }
    let path = format!("/api/posts/{id}/like");
    let token = ctx.token();
    let result: Result<PostLikes, api::Failure> = if liked {
        match api::delete(&token, &path).await {
            // DELETE answers JSON too, but `api::delete` ignores the body: count again.
            Ok(()) => Ok(PostLikes { likes: -1, liked: false }),
            Err(f) => Err(f),
        }
    } else {
        api::put(&token, &path, &()).await
    };
    match result {
        Ok(likes) => {
            if let Some(entry) = STORE.write().get_mut(&id) {
                entry.post.liked = likes.liked;
                if likes.likes >= 0 {
                    entry.post.likes = likes.likes;
                }
            }
        }
        Err(f) => {
            if let Some(entry) = STORE.write().get_mut(&id) {
                entry.post.liked = liked;
                entry.post.likes += if liked { 1 } else { -1 };
            }
            ctx.notify(f.message);
        }
    }
}

/// 0.8.2: pins the post on the user's profile (the one pinned before is unpinned), or unpins it.
async fn set_pinned(ctx: Ctx, id: i64, pinned: bool) {
    match api::put::<_, Post>(&ctx.token(), &format!("/api/posts/{id}/pin"), &proto::PinPost { pinned }).await {
        Ok(_) => {
            let me = ctx.my_id();
            for entry in STORE.write().values_mut().filter(|e| e.post.author.id == me) {
                entry.post.pinned = pinned && entry.post.id == id;
            }
            ctx.notify(if pinned { "Publication épinglée sur votre profil." } else { "Publication désépinglée." });
        }
        Err(f) => ctx.notify(f.message),
    }
}

/// 0.8.2: fetches a post shared in a conversation (none: gone, or not a friend of its author).
pub async fn fetch(ctx: Ctx, id: i64) -> Option<i64> {
    if STORE.peek().contains_key(&id) {
        return Some(id);
    }
    match api::get::<Post>(&ctx.token(), &format!("/api/posts/{id}")).await {
        Ok(post) => Some(keep(ctx, post)),
        Err(_) => None,
    }
}

/// Who "@username" in a comment can name: the user's friends and the post's author.
fn mention_ids(ctx: Ctx, owner: &User, text: &str) -> Vec<i64> {
    if !text.contains('@') {
        return vec![];
    }
    let mut people: Vec<(String, i64)> = ctx.friends.peek().iter().map(|f| (f.user.username.clone(), f.user.id)).collect();
    people.push((owner.username.clone(), owner.id));
    let me = ctx.my_id();
    let mut ids: Vec<i64> =
        crate::chat::mention_runs(text, &people).into_iter().filter_map(|(_, user)| user).filter(|&u| u != me).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.truncate(limits::POST_COMMENT_MENTIONS);
    ids
}

async fn delete_post(ctx: Ctx, id: i64) {
    match api::delete(&ctx.token(), &format!("/api/posts/{id}")).await {
        Ok(()) => {
            on_gone(id);
            ctx.notify("Publication supprimée.");
        }
        Err(f) => ctx.notify(f.message),
    }
}

// ---- time ----

/// "à l'instant", "il y a 5 min", "il y a 3 h", "hier", then the date.
pub fn ago(ms: i64) -> String {
    let now = js_sys::Date::now() as i64;
    let minutes = (now - ms).max(0) / 60_000;
    match minutes {
        0 => "à l'instant".into(),
        1..=59 => format!("il y a {minutes} min"),
        60..=1439 => format!("il y a {} h", minutes / 60),
        1440..=2879 => "hier".into(),
        _ => ui::long_day(ms),
    }
}

// ---- feed ----

/// The friends' posts on Accueil (mobile tab and desktop home).
#[component]
pub fn PostsFeed() -> Element {
    let ctx = use_context::<Ctx>();
    use_hook(move || {
        if !FEED.peek().loaded && !FEED.peek().loading {
            spawn(load(ctx));
        }
    });
    let feed = FEED.read().clone();
    let me = ctx.session.read().as_ref().map(|s| s.user.clone());
    rsx! {
        section { class: "posts-feed",
            div { class: "posts-head",
                h3 { "Publications" }
                button { class: "primary small", onclick: move |_| ctx.open_overlay(Overlay::PostComposer),
                    Icon { name: "plus" } "Publier"
                }
            }
            if let Some(user) = me {
                button { class: "post-prompt", onclick: move |_| ctx.open_overlay(Overlay::PostComposer),
                    UserAvatar { user, small: true }
                    span { "Quoi de neuf ? Partagez des photos avec vos amis…" }
                    Icon { name: "image" }
                }
            }
            if feed.loaded && feed.ids.is_empty() {
                div { class: "posts-empty",
                    Icon { name: "image" }
                    p { "Aucune publication pour l'instant. Les photos et les nouvelles de vos amis apparaîtront ici." }
                }
            }
            for id in feed.ids.iter().copied() {
                PostCard { key: "{id}", id }
            }
            if !feed.loaded {
                div { class: "hint posts-loading", "Chargement…" }
            } else if feed.next.is_some() {
                button { class: "link posts-more", disabled: feed.loading,
                    onclick: move |_| { spawn(load_more(ctx)); },
                    if feed.loading { "Chargement…" } else { "Voir plus" }
                }
            }
        }
    }
}

/// Height over width of the media box: the first item's, between 4:5 and 1.91:1.
fn box_ratio(items: &[PostItem]) -> f64 {
    let Some(first) = items.first() else { return 1.0 };
    if first.width <= 0 || first.height <= 0 {
        return 1.0;
    }
    (first.height as f64 / first.width as f64).clamp(1.0 / 1.91, 1.25)
}

/// One post: author, media, caption, likes and comments. `detail`: inside the post
/// overlay (no "view comments" link, the caption is never clipped).
#[component]
pub fn PostCard(id: i64, #[props(default)] detail: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let mut index = use_signal(|| 0usize);
    let mut menu = use_signal(|| false);
    let mut confirm = use_signal(|| false);
    let mut likers = use_signal(|| None::<Vec<User>>);
    let mut last_tap = use_signal(|| 0.0f64);
    let mut heart = use_signal(|| 0u32);
    let mut drag = use_signal(|| None::<f64>);
    let mut expanded = use_signal(|| false);
    // 0.8.2: the caption being edited, and the share sheet.
    let mut editing = use_signal(|| None::<String>);
    let mut saving = use_signal(|| false);
    let mut sharing = use_signal(|| false);
    let Some(entry) = STORE.read().get(&id).cloned() else { return rsx! {} };
    let me = ctx.my_id();
    let post = entry.post.clone();
    let author = post.author.clone();
    let author_id = author.id;
    let mine = author_id == me;
    let liked = post.liked;
    let items = entry.view.as_ref().map(|v| v.items.clone()).unwrap_or_default();
    let count = items.len();
    let current = index().min(count.saturating_sub(1));
    let caption = entry.view.as_ref().map(|v| v.caption.clone()).unwrap_or_default();
    let long = !detail && !expanded() && (caption.chars().count() > 220 || caption.lines().count() > 4);
    let shown_caption = if long {
        let mut short: String = caption.lines().take(4).collect::<Vec<_>>().join("\n").chars().take(200).collect();
        short.push('…');
        short
    } else {
        caption.clone()
    };
    let ratio = box_ratio(&items);
    let likes_label = match post.likes {
        0 => String::new(),
        1 => "1 j'aime".to_string(),
        n => format!("{n} j'aime"),
    };
    let comments_label = match post.comments {
        0 => String::new(),
        1 => "Voir le commentaire".to_string(),
        n => format!("Voir les {n} commentaires"),
    };
    let tap = move |_| {
        let now = js_sys::Date::now();
        if now - last_tap() < 320.0 {
            last_tap.set(0.0);
            heart.set(heart() + 1);
            if !STORE.peek().get(&id).is_some_and(|e| e.post.liked) {
                spawn(toggle_like(ctx, id));
            }
        } else {
            last_tap.set(now);
        }
    };
    let pinned = post.pinned;
    let edited = post.edited_at.is_some();
    let can_edit = entry.view.is_some();
    let save_caption = {
        let items = items.clone();
        move |_| {
            let Some(text) = editing.peek().clone() else { return };
            if *saving.peek() {
                return;
            }
            let text = text.trim().to_string();
            if text.chars().count() > limits::POST_CAPTION_CHARS {
                ctx.notify(format!("{} caractères au plus.", limits::POST_CAPTION_CHARS));
                return;
            }
            if text.is_empty() && items.is_empty() {
                ctx.notify("Une publication sans photo a besoin d'un texte.");
                return;
            }
            saving.set(true);
            let items = items.clone();
            spawn(async move {
                match e2ee::edit_post(ctx, id, text, items).await {
                    Ok((post, view)) => {
                        if let Some(entry) = STORE.write().get_mut(&id) {
                            entry.post.sealed = post.sealed;
                            entry.post.edited_at = post.edited_at;
                            entry.view = Some(view);
                        }
                        editing.set(None);
                    }
                    Err(e) => ctx.notify(e),
                }
                saving.set(false);
            });
        }
    };
    let show_likers = move |_| {
        if likers.peek().is_some() {
            likers.set(None);
            return;
        }
        spawn(async move {
            match api::get::<Vec<User>>(&ctx.token(), &format!("/api/posts/{id}/likes")).await {
                Ok(list) => likers.set(Some(list)),
                Err(f) => ctx.notify(f.message),
            }
        });
    };
    rsx! {
        article { class: if detail { "post-card detail" } else { "post-card" },
            div { class: "post-author",
                button { class: "post-who", onclick: move |_| ctx.open(Screen::Profile(author_id)),
                    UserAvatar { user: author.clone(), small: true }
                    div { class: "post-who-text",
                        Name { user: author.clone() }
                        span { class: "hint",
                            "{ago(post.created_at)}"
                            if edited { " · modifiée" }
                        }
                    }
                }
                if pinned {
                    span { class: "post-pinned", title: "Épinglée sur le profil", Icon { name: "pin" } }
                }
                if mine {
                    div { class: "post-menu-wrap",
                        button { class: "icon", title: "Options", onclick: move |_| { menu.set(!menu()); confirm.set(false); },
                            Icon { name: "more" }
                        }
                        if menu() {
                            div { class: "post-menu",
                                if can_edit && !confirm() {
                                    button {
                                        onclick: {
                                            let caption = caption.clone();
                                            move |_| {
                                                menu.set(false);
                                                editing.set(Some(caption.clone()));
                                            }
                                        },
                                        Icon { name: "edit" } "Modifier la légende"
                                    }
                                    button {
                                        onclick: move |_| {
                                            menu.set(false);
                                            spawn(set_pinned(ctx, id, !pinned));
                                        },
                                        Icon { name: "pin" }
                                        if pinned { "Retirer du profil" } else { "Épingler sur le profil" }
                                    }
                                }
                                if confirm() {
                                    button { class: "danger",
                                        onclick: move |_| {
                                            menu.set(false);
                                            if detail {
                                                ctx.close_overlay();
                                            }
                                            spawn(delete_post(ctx, id));
                                        },
                                        Icon { name: "trash" } "Confirmer la suppression"
                                    }
                                } else {
                                    button { onclick: move |_| confirm.set(true), Icon { name: "trash" } "Supprimer" }
                                }
                            }
                        }
                    }
                }
            }
            if entry.view.is_none() {
                div { class: "post-locked",
                    Icon { name: "lock" }
                    span { "Publication chiffrée : elle s'affichera dès que la clé de son auteur arrivera." }
                }
            } else if count > 0 {
                div { class: "post-media", style: "aspect-ratio: {1.0 / ratio}",
                    onclick: tap,
                    onpointerdown: move |e| drag.set(Some(e.client_coordinates().x)),
                    onpointerup: move |e| {
                        if let Some(start) = drag.take() {
                            let dx = e.client_coordinates().x - start;
                            if dx < -40.0 && current + 1 < count {
                                index.set(current + 1);
                            } else if dx > 40.0 && current > 0 {
                                index.set(current - 1);
                            }
                        }
                    },
                    onpointercancel: move |_| drag.set(None),
                    PostMedia { key: "{id}-{current}", item: items[current].clone(), dom_id: format!("post-video-{id}"), autoplay: !detail }
                    if heart() > 0 {
                        span { key: "{heart}", class: "post-heart-burst", Icon { name: "heart" } }
                    }
                    if count > 1 {
                        span { class: "post-count", "{current + 1}/{count}" }
                        if current > 0 {
                            button { class: "post-nav prev", title: "Précédent",
                                onclick: move |e| { e.stop_propagation(); index.set(current - 1); },
                                Icon { name: "back" }
                            }
                        }
                        if current + 1 < count {
                            button { class: "post-nav next", title: "Suivant",
                                onclick: move |e| { e.stop_propagation(); index.set(current + 1); },
                                Icon { name: "chevron" }
                            }
                        }
                    }
                }
                if count > 1 {
                    div { class: "post-dots",
                        for i in 0..count {
                            span { key: "{i}", class: if i == current { "dot on" } else { "dot" } }
                        }
                    }
                }
            }
            div { class: "post-actions",
                button { class: if liked { "icon post-like on" } else { "icon post-like" },
                    title: if liked { "Je n'aime plus" } else { "J'aime" },
                    onclick: move |_| { spawn(toggle_like(ctx, id)); },
                    Icon { name: "heart" }
                }
                button { class: "icon", title: "Commenter",
                    onclick: move |_| ctx.open_overlay(Overlay::Post { post_id: id }),
                    Icon { name: "note" }
                }
                if entry.view.is_some() {
                    button { class: "icon", title: "Envoyer dans une discussion", onclick: move |_| sharing.set(true),
                        Icon { name: "send" }
                    }
                }
                if !likes_label.is_empty() {
                    button { class: "link post-likes", onclick: show_likers, "{likes_label}" }
                }
            }
            if let Some(list) = likers() {
                div { class: "post-likers",
                    for user in list {
                        button { key: "{user.id}", class: "post-liker",
                            onclick: { let uid = user.id; move |_| ctx.open(Screen::Profile(uid)) },
                            UserAvatar { user: user.clone(), small: true }
                            Name { user: user.clone() }
                        }
                    }
                }
            }
            if let Some(text) = editing() {
                div { class: "post-edit",
                    textarea { class: "post-caption-input", rows: "4", value: "{text}", disabled: saving(),
                        maxlength: "{limits::POST_CAPTION_CHARS}",
                        oninput: move |e| editing.set(Some(e.value())),
                    }
                    div { class: "post-edit-actions",
                        button { class: "ghost", disabled: saving(), onclick: move |_| editing.set(None), "Annuler" }
                        button { class: "primary", disabled: saving(), onclick: save_caption,
                            if saving() { "Enregistrement…" } else { "Enregistrer" }
                        }
                    }
                }
            } else if !caption.is_empty() {
                p { class: if entry.view.is_some() && count == 0 { "post-caption big" } else { "post-caption" },
                    b { class: "post-caption-name", "{author.display_name}" }
                    " {shown_caption}"
                    if long {
                        button { class: "link", onclick: move |_| expanded.set(true), " plus" }
                    }
                }
            }
            if !detail && !comments_label.is_empty() {
                button { class: "link post-comments-link", onclick: move |_| ctx.open_overlay(Overlay::Post { post_id: id }),
                    "{comments_label}"
                }
            }
            if sharing() {
                ShareSheet { post_id: id, author: author.clone(), on_close: move |_| sharing.set(false) }
            }
        }
    }
}

/// 0.8.2: sends a post into one of the user's conversations, with an optional word. Only
/// the author's friends can open it there.
#[component]
fn ShareSheet(post_id: i64, author: User, on_close: EventHandler<()>) -> Element {
    let ctx = use_context::<Ctx>();
    let me = ctx.my_id();
    let mut query = use_signal(String::new);
    let mut note = use_signal(String::new);
    let mut busy = use_signal(|| None::<i64>);
    let needle = query().trim().to_lowercase();
    let conversations: Vec<(i64, String, Option<User>)> = ctx
        .conversations
        .read()
        .iter()
        .filter(|c| !c.locked)
        .map(|c| (c.id, crate::screens::title(c, me), crate::screens::peer(c, me)))
        .filter(|(_, title, _)| needle.is_empty() || title.to_lowercase().contains(&needle))
        .collect();
    let send_to = use_callback(move |conversation: i64| {
        if busy.peek().is_some() {
            return;
        }
        busy.set(Some(conversation));
        let author = author.clone();
        let text = note.peek().clone();
        spawn(async move {
            match e2ee::share_post(ctx, conversation, post_id, &author, text).await {
                Ok(()) => {
                    ctx.notify("Publication envoyée.");
                    on_close.call(());
                }
                Err(e) => {
                    busy.set(None);
                    ctx.notify(e);
                }
            }
        });
    });
    rsx! {
        div { class: "backdrop", onclick: move |_| on_close.call(()),
            div { class: "sheet share-sheet", onclick: move |e| e.stop_propagation(),
                h3 { class: "am-title", "Envoyer dans une discussion" }
                input { class: "field", r#type: "search", placeholder: "Rechercher", autocomplete: "off",
                    value: "{query}", oninput: move |e| query.set(e.value()) }
                div { class: "am-list",
                    if conversations.is_empty() {
                        div { class: "am-note", "Aucune discussion." }
                    }
                    for (cid, title, peer) in conversations {
                        button { key: "{cid}", class: "row am-row", disabled: busy().is_some(),
                            onclick: move |_| send_to.call(cid),
                            if let Some(user) = peer {
                                UserAvatar { user, small: true }
                            } else {
                                ui::Avatar { name: title.clone() }
                            }
                            div { class: "main", div { class: "title", "{title}" } }
                            span { class: "am-check",
                                if busy() == Some(cid) { span { class: "spinner" } } else { Icon { name: "send" } }
                            }
                        }
                    }
                }
                input { class: "field", r#type: "text", placeholder: "Ajouter un message (facultatif)",
                    maxlength: "500", value: "{note}", oninput: move |e| note.set(e.value()) }
                p { class: "hint", "Seuls les amis de son auteur pourront la voir." }
            }
        }
    }
}

/// 0.8.2: a post shared in a conversation, inside its bubble.
#[component]
pub fn SharedPostCard(post_id: i64) -> Element {
    let ctx = use_context::<Ctx>();
    let mut state = use_signal(|| if STORE.peek().contains_key(&post_id) { Some(true) } else { None });
    use_hook(move || {
        if state.peek().is_none() {
            spawn(async move {
                state.set(Some(fetch(ctx, post_id).await.is_some()));
            });
        }
    });
    let entry = STORE.read().get(&post_id).cloned();
    match (state(), entry) {
        (None, _) => rsx! { div { class: "shared-post loading", span { class: "spinner" } } },
        (Some(_), Some(entry)) => {
            let first = entry.view.as_ref().and_then(|v| v.items.first().cloned());
            let still = first.as_ref().map(|i| {
                let id = if i.video { i.poster.clone().unwrap_or_default() } else { i.media.clone() };
                if id.is_empty() { String::new() } else { api::media_url(&id) }
            });
            let caption: String = entry.view.as_ref().map(|v| v.caption.chars().take(140).collect()).unwrap_or_default();
            rsx! {
                button { class: "shared-post", onclick: move |_| ctx.open_overlay(Overlay::Post { post_id }),
                    div { class: "shared-post-head",
                        UserAvatar { user: entry.post.author.clone(), small: true }
                        Name { user: entry.post.author.clone() }
                    }
                    if let Some(url) = still.filter(|u| !u.is_empty()) {
                        img { class: "shared-post-media", src: "{url}", alt: "", draggable: "false" }
                    }
                    if entry.view.is_none() {
                        p { class: "hint", Icon { name: "lock" } " Publication chiffrée" }
                    } else if !caption.is_empty() {
                        p { class: "shared-post-caption", "{caption}" }
                    }
                }
            }
        }
        (Some(_), None) => rsx! {
            div { class: "shared-post gone", Icon { name: "lock" } span { "Publication non disponible" } }
        },
    }
}

/// One photo or video of a post. Videos load (decrypt) only when shown.
#[component]
fn PostMedia(item: PostItem, dom_id: String, #[props(default)] autoplay: bool) -> Element {
    let url = api::media_url(&item.media);
    let poster = item.poster.as_deref().map(api::media_url).filter(|u| !u.is_empty());
    if url.is_empty() {
        return rsx! {
            div { class: "post-media-loading",
                if let Some(poster) = poster {
                    img { src: "{poster}", alt: "", draggable: "false" }
                }
                span { class: "spinner" }
            }
        };
    }
    if item.video {
        rsx! {
            video { id: "{dom_id}", class: "post-video", src: "{url}", poster, controls: true, playsinline: true,
                preload: "metadata", muted: autoplay, onclick: move |e| e.stop_propagation(),
                // 0.8.2: feed videos play muted while on screen.
                onmounted: {
                    let dom_id = dom_id.clone();
                    move |_| if autoplay { self::autoplay(&dom_id) }
                },
            }
        }
    } else {
        rsx! { img { class: "post-photo", src: "{url}", alt: "", draggable: "false" } }
    }
}

// ---- one post with its comments ----

async fn load_comments(ctx: Ctx, post_id: i64) {
    *THREAD.write() = Thread { post_id, comments: vec![], loaded: false };
    match api::get::<Vec<PostComment>>(&ctx.token(), &format!("/api/posts/{post_id}/comments")).await {
        Ok(list) => {
            let owner = author_of(post_id).unwrap_or_default();
            let comments = list
                .into_iter()
                .map(|c| {
                    let text = e2ee::open_comment(ctx, owner, &c);
                    (c, text)
                })
                .collect();
            if THREAD.peek().post_id == post_id {
                *THREAD.write() = Thread { post_id, comments, loaded: true };
            }
        }
        Err(f) => {
            THREAD.write().loaded = true;
            // A post that is gone says so itself.
            if f.status != 404 {
                ctx.notify(f.message);
            }
        }
    }
}

/// `Overlay::Post`: the post, its comments and a field to comment.
#[component]
pub fn PostDetail(post_id: i64) -> Element {
    let ctx = use_context::<Ctx>();
    let mut draft = use_signal(String::new);
    let mut sending = use_signal(|| false);
    // 0.8.2: the comment being answered (id, author).
    let mut replying = use_signal(|| None::<(i64, User)>);
    use_hook(move || {
        spawn(async move {
            // Opened from a notification or a shared post: it may not be loaded yet.
            fetch(ctx, post_id).await;
            load_comments(ctx, post_id).await;
        });
    });
    use_drop(move || {
        if THREAD.peek().post_id == post_id {
            *THREAD.write() = Thread::default();
        }
    });
    let known = STORE.read().get(&post_id).map(|e| e.post.author.clone());
    let thread = THREAD.read().clone();
    let me = ctx.my_id();
    let Some(owner_user) = known else {
        return rsx! {
            div { class: "post-detail",
                header {
                    button { class: "icon", title: "Fermer", onclick: move |_| ctx.close_overlay(), Icon { name: "back" } }
                    h2 { "Publication" }
                }
                if thread.loaded {
                    div { class: "empty", "Cette publication n'est plus disponible." }
                } else {
                    div { class: "hint", "Chargement…" }
                }
            }
        };
    };
    let owner = owner_user.id;
    let reply_label = replying().map(|(_, user)| user.display_name);
    let mut send = move |_| {
        let body = draft.peek().trim().to_string();
        if body.is_empty() || *sending.peek() {
            return;
        }
        if body.chars().count() > limits::POST_COMMENT_CHARS {
            ctx.notify(format!("{} caractères au plus.", limits::POST_COMMENT_CHARS));
            return;
        }
        sending.set(true);
        let reply_to = replying.peek().as_ref().map(|(id, _)| *id);
        let mentions = mention_ids(ctx, &owner_user, &body);
        spawn(async move {
            match e2ee::post_comment(ctx, post_id, owner, body.clone(), reply_to, mentions).await {
                Ok(comment) => {
                    draft.set(String::new());
                    replying.set(None);
                    let mut thread = THREAD.write();
                    if thread.post_id == post_id && !thread.comments.iter().any(|(c, _)| c.id == comment.id) {
                        thread.comments.push((comment, Some(body)));
                    }
                }
                Err(e) => ctx.notify(e),
            }
            sending.set(false);
        });
    };
    rsx! {
        div { class: "post-detail",
            header {
                button { class: "icon", title: "Fermer", onclick: move |_| ctx.close_overlay(), Icon { name: "back" } }
                h2 { "Publication" }
            }
            div { class: "post-detail-scroll",
                PostCard { id: post_id, detail: true }
                section { class: "post-thread",
                    h3 { class: "section-title", "Commentaires" }
                    if thread.loaded && thread.comments.is_empty() {
                        div { class: "hint", "Aucun commentaire. Soyez le premier !" }
                    } else if !thread.loaded {
                        div { class: "hint", "Chargement…" }
                    }
                    for (comment, text) in thread.comments.iter().cloned() {
                        CommentRow {
                            key: "{comment.id}",
                            answers: comment.reply_to.and_then(|r| thread.comments.iter().find(|(c, _)| c.id == r)).map(|(c, _)| c.author.display_name.clone()),
                            comment: comment.clone(),
                            text,
                            can_delete: comment.author.id == me || owner == me,
                            on_reply: move |(id, user): (i64, User)| {
                                // "@username " to start with, so they are notified by name too.
                                let tag = format!("@{} ", user.username);
                                if user.id != me && !draft.peek().contains(&tag) {
                                    draft.set(format!("{tag}{}", draft.peek()));
                                }
                                replying.set(Some((id, user)));
                                crate::js::focus_input("post-comment-input");
                            },
                        }
                    }
                }
            }
            if let Some(name) = reply_label {
                div { class: "post-replying",
                    span { "Réponse à " b { "{name}" } }
                    button { class: "icon", title: "Annuler la réponse", onclick: move |_| replying.set(None), Icon { name: "hangup" } }
                }
            }
            form { class: "post-comment-form",
                onsubmit: move |e| { e.prevent_default(); send(()); },
                input { id: "post-comment-input", r#type: "text", placeholder: "Ajouter un commentaire… (@ pour mentionner)", value: "{draft}",
                    maxlength: "{limits::POST_COMMENT_CHARS}",
                    oninput: move |e| draft.set(e.value()),
                }
                button { class: "icon send", r#type: "submit", title: "Envoyer", disabled: sending() || draft().trim().is_empty(),
                    Icon { name: "send" }
                }
            }
        }
    }
}

#[component]
fn CommentRow(
    comment: PostComment,
    text: Option<String>,
    can_delete: bool,
    /// 0.8.2: who the comment answers (when that comment is still listed).
    answers: Option<String>,
    on_reply: EventHandler<(i64, User)>,
) -> Element {
    let ctx = use_context::<Ctx>();
    let mut confirm = use_signal(|| false);
    let author = comment.author.clone();
    let author_id = author.id;
    let (post_id, id) = (comment.post_id, comment.id);
    let reply_to_author = author.clone();
    rsx! {
        div { class: if comment.reply_to.is_some() { "post-comment reply" } else { "post-comment" },
            button { class: "post-comment-avatar", onclick: move |_| ctx.open(Screen::Profile(author_id)),
                UserAvatar { user: author.clone(), small: true }
            }
            div { class: "post-comment-body",
                div { class: "post-comment-head",
                    Name { user: author.clone() }
                    span { class: "hint", "{ago(comment.created_at)}" }
                }
                if let Some(name) = answers {
                    div { class: "post-comment-answers", Icon { name: "reply" } " {name}" }
                }
                match text {
                    Some(text) => rsx! { p { "{text}" } },
                    None => rsx! { p { class: "hint", Icon { name: "lock" } " Commentaire chiffré" } },
                }
                button { class: "link post-comment-reply", onclick: move |_| on_reply.call((id, reply_to_author.clone())),
                    "Répondre"
                }
            }
            if can_delete {
                button { class: if confirm() { "link danger" } else { "icon post-comment-delete" },
                    title: "Supprimer",
                    onclick: move |_| {
                        if !confirm() {
                            confirm.set(true);
                            return;
                        }
                        spawn(async move {
                            match api::delete(&ctx.token(), &format!("/api/posts/{post_id}/comments/{id}")).await {
                                Ok(()) => THREAD.write().comments.retain(|(c, _)| c.id != id),
                                Err(f) => ctx.notify(f.message),
                            }
                        });
                    },
                    if confirm() { "Supprimer ?" } else { Icon { name: "trash" } }
                }
            }
        }
    }
}

// ---- composer ----

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Preview {
    url: String,
    video: bool,
}

#[derive(Deserialize)]
struct Picked {
    items: Vec<Preview>,
    #[serde(default)]
    error: String,
}

/// `Overlay::PostComposer`: photos and videos (up to 10), a caption, publish.
#[component]
pub fn PostComposer() -> Element {
    let ctx = use_context::<Ctx>();
    // 0.8.2: a draft left earlier comes back; closing keeps it until published or discarded.
    let mut previews = use_signal(|| DRAFT.peek().previews.clone());
    let mut caption = use_signal(|| DRAFT.peek().caption.clone());
    let mut progress = use_signal(|| None::<f64>);
    let mut published = use_signal(|| false);
    use_drop(move || {
        if *published.peek() {
            return;
        }
        let draft = Draft { caption: caption.peek().clone(), previews: previews.peek().clone() };
        let kept = !draft.caption.trim().is_empty() || !draft.previews.is_empty();
        *DRAFT.write() = if kept { draft } else { Draft::default() };
    });
    let has_draft = !previews().is_empty() || !caption().trim().is_empty();
    let discard = move |_| {
        clear_pending();
        previews.set(vec![]);
        caption.set(String::new());
        *DRAFT.write() = Draft::default();
    };
    let busy = progress().is_some();
    let pct = (progress().unwrap_or(0.0) * 100.0).round().clamp(0.0, 100.0);
    let chars = caption().chars().count();
    let can_publish = !busy && (!previews().is_empty() || !caption().trim().is_empty()) && chars <= limits::POST_CAPTION_CHARS;
    let full = previews().len() >= limits::POST_ITEMS;

    let picked = move |_| {
        spawn(async move {
            match pick(FILE_ID).await {
                Ok(json) => {
                    if let Ok(picked) = serde_json::from_str::<Picked>(&json.as_string().unwrap_or_default()) {
                        previews.write().extend(picked.items);
                        if !picked.error.is_empty() {
                            ctx.notify(picked.error);
                        }
                    }
                }
                Err(e) => ctx.notify(e.as_string().unwrap_or_else(|| "Fichier illisible.".into())),
            }
        });
    };
    let publish = move |_| {
        if progress.peek().is_some() {
            return;
        }
        let text = caption.peek().trim().to_string();
        let has_files = !previews.peek().is_empty();
        progress.set(Some(0.0));
        let (callback, mut fractions) = crate::channel();
        spawn(async move {
            while let Some(f) = fractions.next().await {
                if progress.peek().is_some() {
                    if let Ok(f) = f.parse::<f64>() {
                        progress.set(Some(f * 0.9));
                    }
                }
            }
        });
        spawn(async move {
            let result = async {
                let items: Vec<PostItem> = if has_files {
                    let raw = upload(&callback).await.map_err(|e| e.as_string().unwrap_or_else(|| "Échec de l'envoi.".into()))?;
                    serde_json::from_str(&raw.as_string().unwrap_or_default()).map_err(|_| "Échec de l'envoi.".to_string())?
                } else {
                    vec![]
                };
                e2ee::publish_post(ctx, text, items).await
            }
            .await;
            match result {
                Ok((post, view)) => {
                    let id = post.id;
                    STORE.write().insert(id, Entry { post, view: Some(view) });
                    let mut feed = FEED.write();
                    if !feed.ids.contains(&id) {
                        feed.ids.insert(0, id);
                    }
                    drop(feed);
                    clear_pending();
                    published.set(true);
                    *DRAFT.write() = Draft::default();
                    ctx.notify("Publication partagée avec vos amis.");
                    ctx.close_overlay();
                }
                Err(e) => {
                    progress.set(None);
                    ctx.notify(e);
                }
            }
        });
    };
    rsx! {
        div { class: "post-composer",
            header {
                button { class: "icon", title: "Fermer", disabled: busy, onclick: move |_| ctx.close_overlay(), Icon { name: "hangup" } }
                h2 { "Nouvelle publication" }
                button { class: "primary", disabled: !can_publish, onclick: publish,
                    if busy { "Publication… {pct}%" } else { "Publier" }
                }
            }
            div { class: "post-composer-body",
                if busy {
                    div { class: "bar post-progress", div { style: "width: {pct}%" } }
                }
                div { class: "post-picks",
                    for (i, preview) in previews().into_iter().enumerate() {
                        div { key: "{preview.url}", class: "post-pick",
                            if preview.video {
                                video { src: "{preview.url}#t=0.1", muted: true, playsinline: true, preload: "metadata" }
                                span { class: "photo-play", Icon { name: "play" } }
                            } else {
                                img { src: "{preview.url}", alt: "" }
                            }
                            if !busy {
                                button { class: "post-pick-remove", title: "Retirer",
                                    onclick: move |_| {
                                        remove_pending(i as u32);
                                        previews.write().remove(i);
                                    },
                                    Icon { name: "hangup" }
                                }
                            }
                        }
                    }
                    if !full && !busy {
                        button { class: "post-pick add", onclick: move |_| crate::js::pick_file(FILE_ID),
                            Icon { name: "image" }
                            span { if previews().is_empty() { "Photos et vidéos" } else { "Ajouter" } }
                        }
                    }
                }
                textarea { class: "post-caption-input", placeholder: "Écrivez une légende…", disabled: busy,
                    value: "{caption}", rows: "5",
                    oninput: move |e| caption.set(e.value()),
                }
                div { class: if chars > limits::POST_CAPTION_CHARS { "hint post-counter over" } else { "hint post-counter" },
                    "{chars}/{limits::POST_CAPTION_CHARS}"
                }
                p { class: "hint", Icon { name: "lock" } " Visible par vous et vos amis, chiffrée de bout en bout." }
                if has_draft && !busy {
                    p { class: "hint post-draft-note",
                        "Fermer garde ce brouillon. "
                        button { class: "link danger", onclick: discard, "Abandonner le brouillon" }
                    }
                }
            }
            input { id: FILE_ID, class: "hidden", r#type: "file", accept: "image/*,video/*", multiple: true,
                onchange: picked }
        }
    }
}

// ---- profiles ----

/// A user's posts as a grid on their profile (themselves and friends).
#[component]
pub fn ProfilePosts(user_id: i64) -> Element {
    let ctx = use_context::<Ctx>();
    let mut ids = use_signal(Vec::<i64>::new);
    let mut next = use_signal(|| None::<i64>);
    let mut loaded = use_signal(|| false);
    let mut loading = use_signal(|| false);
    let mut fetch = move |before: Option<i64>| {
        loading.set(true);
        spawn(async move {
            let path = match before {
                Some(b) => format!("/api/users/{user_id}/posts?before={b}"),
                None => format!("/api/users/{user_id}/posts"),
            };
            match api::get::<PostPage>(&ctx.token(), &path).await {
                Ok(page) => {
                    // 0.8.2: the pinned post may be older than this page: kept to show first.
                    if let Some(pinned) = page.pinned {
                        keep(ctx, pinned);
                    }
                    let new: Vec<i64> = page.posts.into_iter().map(|p| keep(ctx, p)).collect();
                    if before.is_none() {
                        ids.set(new);
                    } else {
                        ids.write().extend(new);
                    }
                    next.set(page.next);
                }
                Err(f) => ctx.notify(f.message),
            }
            loaded.set(true);
            loading.set(false);
        });
    };
    use_hook(move || fetch(None));
    // Posts deleted meanwhile drop out; newer ones of this author (published or received
    // since) come first.
    let store = STORE.read();
    let newest = ids().first().copied().unwrap_or(0);
    let mut fresh: Vec<Entry> =
        store.values().filter(|e| loaded() && e.post.author.id == user_id && e.post.id > newest).cloned().collect();
    fresh.sort_unstable_by(|a, b| b.post.id.cmp(&a.post.id));
    let pinned: Option<Entry> = store.values().find(|e| loaded() && e.post.author.id == user_id && e.post.pinned).cloned();
    let mut seen = std::collections::HashSet::new();
    let shown: Vec<Entry> = pinned
        .into_iter()
        .chain(fresh)
        .chain(ids().iter().filter_map(|id| store.get(id).cloned()))
        .filter(|e| seen.insert(e.post.id))
        .collect();
    drop(store);
    rsx! {
        section { class: "profile-posts",
            h3 { class: "section-title", Icon { name: "image" } "Publications" }
            if loaded() && shown.is_empty() {
                div { class: "hint", "Aucune publication." }
            }
            div { class: "photo-grid",
                for entry in shown {
                    PostTile { key: "{entry.post.id}", entry }
                }
            }
            if !loaded() {
                div { class: "hint", "Chargement…" }
            } else if let Some(before) = next() {
                button { class: "link", disabled: loading(), onclick: move |_| fetch(Some(before)),
                    if loading() { "Chargement…" } else { "Voir plus" }
                }
            }
        }
    }
}

/// A square of the profile grid: the first photo (or video poster), or the caption.
#[component]
fn PostTile(entry: Entry) -> Element {
    let ctx = use_context::<Ctx>();
    let id = entry.post.id;
    let first = entry.view.as_ref().and_then(|v| v.items.first().cloned());
    let many = entry.view.as_ref().is_some_and(|v| v.items.len() > 1);
    let caption = entry.view.as_ref().map(|v| v.caption.chars().take(80).collect::<String>()).unwrap_or_default();
    let still = first.as_ref().map(|i| {
        let id = if i.video { i.poster.clone().unwrap_or_default() } else { i.media.clone() };
        if id.is_empty() { String::new() } else { api::media_url(&id) }
    });
    rsx! {
        button { class: "photo-cell post-tile", onclick: move |_| ctx.open_overlay(Overlay::Post { post_id: id }),
            match (entry.view.is_some(), still) {
                (false, _) => rsx! { span { class: "post-tile-text", Icon { name: "lock" } } },
                (true, Some(url)) if !url.is_empty() => rsx! { img { src: "{url}", alt: "", loading: "lazy", draggable: "false" } },
                (true, Some(_)) => rsx! { span { class: "spinner" } },
                (true, None) => rsx! { span { class: "post-tile-text", "{caption}" } },
            }
            if first.as_ref().is_some_and(|i| i.video) {
                span { class: "photo-play", Icon { name: "play" } }
            }
            if many {
                span { class: "post-tile-many", Icon { name: "grid" } }
            }
            if entry.post.pinned {
                span { class: "post-tile-pin", title: "Épinglée", Icon { name: "pin" } }
            }
        }
    }
}
