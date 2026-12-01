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

/// Signed out.
pub fn reset() {
    STORE.write().clear();
    *FEED.write() = Feed::default();
    *THREAD.write() = Thread::default();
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

pub fn on_post(ctx: Ctx, post: Post) {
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

pub fn on_liked(ctx: Ctx, id: i64, likes: i64, user: User, liked: bool) {
    let me = ctx.my_id();
    let mut author = 0;
    if let Some(entry) = STORE.write().get_mut(&id) {
        entry.post.likes = likes;
        if user.id == me {
            entry.post.liked = liked;
        }
        author = entry.post.author.id;
    }
    if liked && author == me && user.id != me {
        ctx.notify(format!("{} a aimé votre publication.", user.display_name));
    }
}

pub fn on_commented(ctx: Ctx, comment: PostComment, comments: i64) {
    let me = ctx.my_id();
    let post_id = comment.post_id;
    let mut author = 0;
    if let Some(entry) = STORE.write().get_mut(&post_id) {
        entry.post.comments = comments;
        author = entry.post.author.id;
    }
    let from = comment.author.clone();
    if THREAD.peek().post_id == post_id && THREAD.peek().loaded && author != 0 {
        let mut thread = THREAD.write();
        if !thread.comments.iter().any(|(c, _)| c.id == comment.id) {
            let text = e2ee::open_comment(ctx, author, &comment);
            thread.comments.push((comment, text));
        }
    }
    if author == me && from.id != me {
        ctx.notify(format!("{} a commenté votre publication.", from.display_name));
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
fn ago(ms: i64) -> String {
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
                        span { class: "hint", "{ago(post.created_at)}" }
                    }
                }
                if mine {
                    div { class: "post-menu-wrap",
                        button { class: "icon", title: "Options", onclick: move |_| { menu.set(!menu()); confirm.set(false); },
                            Icon { name: "more" }
                        }
                        if menu() {
                            div { class: "post-menu",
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
                    PostMedia { key: "{id}-{current}", item: items[current].clone(), dom_id: format!("post-video-{id}") }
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
            if !caption.is_empty() {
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
        }
    }
}

/// One photo or video of a post. Videos load (decrypt) only when shown.
#[component]
fn PostMedia(item: PostItem, dom_id: String) -> Element {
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
                preload: "metadata", onclick: move |e| e.stop_propagation() }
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
            ctx.notify(f.message);
        }
    }
}

/// `Overlay::Post`: the post, its comments and a field to comment.
#[component]
pub fn PostDetail(post_id: i64) -> Element {
    let ctx = use_context::<Ctx>();
    let mut draft = use_signal(String::new);
    let mut sending = use_signal(|| false);
    use_hook(move || {
        spawn(load_comments(ctx, post_id));
    });
    use_drop(move || {
        if THREAD.peek().post_id == post_id {
            *THREAD.write() = Thread::default();
        }
    });
    let known = STORE.read().get(&post_id).map(|e| e.post.author.id);
    let thread = THREAD.read().clone();
    let me = ctx.my_id();
    let Some(owner) = known else {
        return rsx! {
            div { class: "post-detail",
                header {
                    button { class: "icon", title: "Fermer", onclick: move |_| ctx.close_overlay(), Icon { name: "back" } }
                    h2 { "Publication" }
                }
                div { class: "empty", "Cette publication n'est plus disponible." }
            }
        };
    };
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
        spawn(async move {
            match e2ee::post_comment(ctx, post_id, owner, body.clone()).await {
                Ok(comment) => {
                    draft.set(String::new());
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
                        CommentRow { key: "{comment.id}", comment: comment.clone(), text, can_delete: comment.author.id == me || owner == me }
                    }
                }
            }
            form { class: "post-comment-form",
                onsubmit: move |e| { e.prevent_default(); send(()); },
                input { r#type: "text", placeholder: "Ajouter un commentaire…", value: "{draft}",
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
fn CommentRow(comment: PostComment, text: Option<String>, can_delete: bool) -> Element {
    let ctx = use_context::<Ctx>();
    let mut confirm = use_signal(|| false);
    let author = comment.author.clone();
    let author_id = author.id;
    let (post_id, id) = (comment.post_id, comment.id);
    rsx! {
        div { class: "post-comment",
            button { class: "post-comment-avatar", onclick: move |_| ctx.open(Screen::Profile(author_id)),
                UserAvatar { user: author.clone(), small: true }
            }
            div { class: "post-comment-body",
                div { class: "post-comment-head",
                    Name { user: author.clone() }
                    span { class: "hint", "{ago(comment.created_at)}" }
                }
                match text {
                    Some(text) => rsx! { p { "{text}" } },
                    None => rsx! { p { class: "hint", Icon { name: "lock" } " Commentaire chiffré" } },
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

#[derive(Clone, PartialEq, Deserialize)]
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
    let mut previews = use_signal(Vec::<Preview>::new);
    let mut caption = use_signal(String::new);
    let mut progress = use_signal(|| None::<f64>);
    use_drop(clear_pending);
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
    let shown: Vec<Entry> = fresh.into_iter().chain(ids().iter().filter_map(|id| store.get(id).cloned())).collect();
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
        }
    }
}
