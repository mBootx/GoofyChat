//! HTTP-level tests of access control and the main flows.

use crate::{api, state};
use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn app() -> Router {
    app_with_invite("").await
}

async fn app_with_invite(invite_code: &str) -> Router {
    api::router(app_state(invite_code, "").await)
}

async fn app_state(invite_code: &str, fake: &str) -> state::AppState {
    app_state_with(invite_code, fake, "").await
}

async fn app_state_with(invite_code: &str, fake: &str, worker_token: &str) -> state::AppState {
    let data_dir = std::env::temp_dir().join(format!("chat-test-{}", crate::auth::random_hex(8)));
    let config = state::Config {
        worker_token: worker_token.into(),
        worker_bind: "127.0.0.1:0".into(),
        data_dir,
        max_upload: 1000,
        user_quota: 1500,
        total_quota: 1_000_000,
        temp_quota: 5_000_000,
        turn_host: "turn.test".into(),
        turn_secret: "secret".into(),
        invite_code: invite_code.into(),
        navidrome_url: fake.into(),
        filebrowser_url: fake.into(),
        photos_folder: state::DEFAULT_PHOTOS_FOLDER.into(),
    };
    state::AppState::new(config).await.unwrap()
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, Vec<u8>) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    (status, to_bytes(response.into_body(), 1 << 20).await.unwrap().to_vec())
}

async fn call(app: &Router, method: &str, uri: &str, token: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(if body.is_null() { String::new() } else { body.to_string() }))
        .unwrap();
    let (status, bytes) = send(app, request).await;
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn account(app: &Router, name: &str) -> (String, i64) {
    let body = json!({"username": name, "display_name": name, "password": "motdepasse"});
    let (status, v) = call(app, "POST", "/api/register", "", body).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    (v["token"].as_str().unwrap().into(), v["user"]["id"].as_i64().unwrap())
}

async fn upload(app: &Router, token: &str, mime: &str, data: &[u8]) -> (StatusCode, Value) {
    let mut body = format!(
        "--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a\"\r\nContent-Type: {mime}\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(data);
    body.extend_from_slice(b"\r\n--B--\r\n");
    let request = Request::builder()
        .method("POST")
        .uri("/api/media")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "multipart/form-data; boundary=B")
        .body(Body::from(body))
        .unwrap();
    let (status, bytes) = send(app, request).await;
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn accounts() {
    let app = app().await;
    let (token, _) = account(&app, "alice").await;
    let dup = json!({"username": "ALICE", "display_name": "x", "password": "motdepasse"});
    assert_eq!(call(&app, "POST", "/api/register", "", dup).await.0, StatusCode::CONFLICT);
    let bad = json!({"username": "alice", "password": "mauvais-mdp"});
    assert_eq!(call(&app, "POST", "/api/login", "", bad).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&app, "GET", "/api/me", &token, Value::Null).await.0, StatusCode::OK);
    call(&app, "POST", "/api/logout", &token, Value::Null).await;
    assert_eq!(call(&app, "GET", "/api/me", &token, Value::Null).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn messaging_is_limited_to_members() {
    let app = app().await;
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, _) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;

    let new = json!({"member_ids": [bob_id], "name": null});
    let (_, first) = call(&app, "POST", "/api/conversations", &alice, new.clone()).await;
    let (_, again) = call(&app, "POST", "/api/conversations", &alice, new).await;
    assert_eq!(first["id"], again["id"], "a direct conversation is reused");
    let url = format!("/api/conversations/{}/messages", first["id"]);

    let hello = json!({"body": "salut", "media_id": null});
    assert_eq!(call(&app, "POST", &url, &alice, hello.clone()).await.0, StatusCode::OK);
    let (_, list) = call(&app, "GET", "/api/conversations", &bob, Value::Null).await;
    assert_eq!(list[0]["unread"], 1);
    assert_eq!(list[0]["last_message"]["body"], "salut");

    assert_eq!(call(&app, "GET", &url, &eve, Value::Null).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "POST", &url, &eve, hello).await.0, StatusCode::NOT_FOUND);

    let (_, media) = upload(&app, &alice, "image/png", b"data").await;
    let stolen = json!({"body": "", "media_id": media["id"]});
    assert_eq!(call(&app, "POST", &url, &bob, stolen).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn uploads_are_restricted() {
    let app = app().await;
    let (alice, _) = account(&app, "alice").await;
    assert_eq!(upload(&app, &alice, "text/html", b"<p>").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(upload(&app, &alice, "image/svg+xml", b"<svg>").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(upload(&app, &alice, "image/png", &[0; 1001]).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    let (status, media) = upload(&app, &alice, "audio/webm;codecs=opus", &[7; 900]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(upload(&app, &alice, "image/png", &[0; 900]).await.0, StatusCode::PAYLOAD_TOO_LARGE);

    let request = Request::builder()
        .uri(format!("/api/media/{}", media["id"].as_str().unwrap()))
        .header("range", "bytes=0-9")
        .body(Body::empty())
        .unwrap();
    let (status, bytes) = send(&app, request).await;
    assert_eq!((status, bytes.len()), (StatusCode::PARTIAL_CONTENT, 10));
}

/// `from` asks `to_name` (`to`) to be friends and they accept.
async fn befriend(app: &Router, from: &str, from_id: i64, to: &str, to_name: &str) {
    let (status, v) = call(app, "POST", "/api/friends/requests", from, json!({"username": to_name})).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    if v["status"] == "sent" {
        let url = format!("/api/friends/requests/{from_id}/accept");
        let (status, v) = call(app, "POST", &url, to, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{v}");
    }
}

async fn direct(app: &Router, token: &str, other: i64) -> (StatusCode, Value) {
    let new = json!({"member_ids": [other], "name": null});
    call(app, "POST", "/api/conversations", token, new).await
}

async fn say(app: &Router, token: &str, conversation: &Value, body: Value) -> (StatusCode, Value) {
    let url = format!("/api/conversations/{conversation}/messages");
    call(app, "POST", &url, token, body).await
}

async fn history(app: &Router, token: &str, conversation: &Value) -> Value {
    let url = format!("/api/conversations/{conversation}/messages");
    call(app, "GET", &url, token, Value::Null).await.1
}

async fn file_status(app: &Router, id: &Value) -> StatusCode {
    let uri = format!("/api/media/{}", id.as_str().unwrap());
    send(app, Request::builder().uri(uri).body(Body::empty()).unwrap()).await.0
}

#[tokio::test]
async fn replies_reactions_deletion_and_reads() {
    let app = app().await;
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, eve_id) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    befriend(&app, &alice, alice_id, &eve, "eve").await;
    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();
    let other = direct(&app, &alice, eve_id).await.1["id"].clone();

    let (_, media) = upload(&app, &alice, "image/png", b"data").await;
    let (_, first) = say(&app, &alice, &chat, json!({"body": "photo", "media_id": media["id"]})).await;
    let answer = json!({"body": "jolie", "media_id": null, "reply_to": first["id"]});
    let (status, reply) = say(&app, &bob, &chat, answer.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reply["reply"]["body"], "photo");
    assert_eq!(say(&app, &alice, &other, answer).await.0, StatusCode::BAD_REQUEST, "no cross quoting");

    let react = format!("/api/messages/{}/reaction", first["id"]);
    let heart = json!({"emoji": "❤️"});
    assert_eq!(call(&app, "PUT", &react, &eve, heart.clone()).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "PUT", &react, &bob, json!({"emoji": "x"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "PUT", &react, &bob, heart).await.0, StatusCode::NO_CONTENT);
    assert_eq!(history(&app, &alice, &chat).await[0]["reactions"][0]["user_id"], bob_id);

    let read = format!("/api/conversations/{chat}/read");
    assert_eq!(call(&app, "POST", &read, &bob, Value::Null).await.0, StatusCode::NO_CONTENT);
    let (_, list) = call(&app, "GET", "/api/conversations", &alice, Value::Null).await;
    let found = list.as_array().unwrap().iter().find(|c| c["id"] == chat).unwrap();
    let mark = found["reads"].as_array().unwrap().iter().find(|r| r["user_id"] == bob_id).unwrap();
    assert_eq!(mark["message_id"], reply["id"]);
    assert_ne!(alice_id, bob_id);

    let url = format!("/api/messages/{}", first["id"]);
    assert_eq!(call(&app, "DELETE", &url, &bob, Value::Null).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "DELETE", &url, &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    let list = history(&app, &bob, &chat).await;
    assert_eq!(list[0]["deleted"], true);
    assert_eq!(list[0]["body"], "");
    assert_eq!(list[1]["reply"]["deleted"], true);
    assert_eq!(list[1]["reply"]["body"], "");
    assert_eq!(file_status(&app, &media["id"]).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn blocking() {
    let app = app().await;
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();
    let hello = json!({"body": "salut", "media_id": null});
    let url = format!("/api/blocks/{bob_id}");
    assert_eq!(call(&app, "PUT", &url, &alice, Value::Null).await.0, StatusCode::NO_CONTENT);

    let (status, refused) = say(&app, &bob, &chat, hello.clone()).await;
    assert_eq!((status, refused["error"].as_str()), (StatusCode::FORBIDDEN, Some("Vous ne pouvez pas écrire à cette personne.")));
    assert_eq!(say(&app, &alice, &chat, hello.clone()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(direct(&app, &bob, alice_id).await.0, StatusCode::FORBIDDEN);
    let (_, found) = call(&app, "GET", "/api/users?q=ali", &bob, Value::Null).await;
    assert_eq!(found, json!([]));
    let (_, list) = call(&app, "GET", "/api/blocks", &alice, Value::Null).await;
    assert_eq!(list[0]["id"], bob_id);
    let (_, friends) = call(&app, "GET", "/api/friends", &bob, Value::Null).await;
    assert_eq!(friends, json!([]), "blocking ends the friendship");
    assert_eq!(history(&app, &bob, &chat).await.as_array().unwrap().len(), 0, "still readable");

    // Unblocking restores nothing: the conversation stays locked until they are friends again.
    assert_eq!(call(&app, "DELETE", &url, &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    let (status, refused) = say(&app, &bob, &chat, hello.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(refused["error"].as_str().unwrap().starts_with("Vous n'êtes plus amis."));
    befriend(&app, &bob, bob_id, &alice, "alice").await;
    assert_eq!(say(&app, &bob, &chat, hello).await.0, StatusCode::OK);
}

#[tokio::test]
async fn leaving_and_deleting_an_account() {
    let app = app().await;
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, eve_id) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    befriend(&app, &alice, alice_id, &eve, "eve").await;
    let new = json!({"member_ids": [bob_id, eve_id], "name": "groupe"});
    let group = call(&app, "POST", "/api/conversations", &alice, new).await.1["id"].clone();
    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();

    let leave = |id: &Value| format!("/api/conversations/{id}/leave");
    assert_eq!(call(&app, "POST", &leave(&chat), &bob, Value::Null).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "POST", &leave(&group), &eve, Value::Null).await.0, StatusCode::NO_CONTENT);
    let url = format!("/api/conversations/{group}/messages");
    assert_eq!(call(&app, "GET", &url, &eve, Value::Null).await.0, StatusCode::NOT_FOUND);

    let (_, mine) = upload(&app, &alice, "image/png", b"mine").await;
    let (_, theirs) = upload(&app, &bob, "image/png", b"theirs").await;
    say(&app, &alice, &group, json!({"body": "", "media_id": mine["id"]})).await;
    say(&app, &bob, &chat, json!({"body": "", "media_id": theirs["id"]})).await;
    say(&app, &bob, &group, json!({"body": "reste", "media_id": null})).await;

    let wrong = json!({"password": "mauvais-mdp"});
    let right = json!({"password": "motdepasse"});
    let url = "/api/account/delete";
    assert_eq!(call(&app, "POST", url, &alice, wrong).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "POST", url, &alice, right).await.0, StatusCode::NO_CONTENT);
    assert_eq!(call(&app, "GET", "/api/me", &alice, Value::Null).await.0, StatusCode::UNAUTHORIZED);

    let (_, list) = call(&app, "GET", "/api/conversations", &bob, Value::Null).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "the one-to-one conversation is gone");
    assert_eq!(list[0]["id"], group);
    let messages = history(&app, &bob, &group).await;
    // Eve's "left" line stays, Alice's message is gone with her.
    assert_eq!(messages.as_array().unwrap().len(), 2);
    assert_eq!(messages[0]["system"]["kind"], "left");
    assert!(messages.as_array().unwrap().iter().all(|m| m["sender"]["id"] != alice_id));
    assert_eq!(file_status(&app, &mine["id"]).await, StatusCode::NOT_FOUND);
    assert_eq!(file_status(&app, &theirs["id"]).await, StatusCode::NOT_FOUND);
}

fn encode(image: image::RgbaImage, format: image::ImageFormat) -> Vec<u8> {
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(image).write_to(&mut std::io::Cursor::new(&mut out), format).unwrap();
    out
}

fn png(w: u32, h: u32) -> Vec<u8> {
    encode(image::RgbaImage::from_pixel(w, h, image::Rgba([40, 90, 200, 255])), image::ImageFormat::Png)
}

/// Two frames: red, then blue.
fn animated_gif() -> Vec<u8> {
    use image::{codecs::gif::GifEncoder, Frame, Rgba, RgbaImage};
    let mut out = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut out);
        let red = Frame::new(RgbaImage::from_pixel(40, 20, Rgba([255, 0, 0, 255])));
        let blue = Frame::new(RgbaImage::from_pixel(40, 20, Rgba([0, 0, 255, 255])));
        encoder.encode_frames(vec![red, blue]).unwrap();
    }
    out
}

#[tokio::test]
async fn profile_photo() {
    let app = app().await;
    let (alice, _) = account(&app, "alice").await;
    let (bob, _) = account(&app, "bob").await;
    let (_, photo) = upload(&app, &alice, "image/png", &png(8, 8)).await;
    let (_, sound) = upload(&app, &alice, "audio/ogg", b"la").await;
    let (_, broken) = upload(&app, &alice, "image/png", b"face").await;
    let (_, heic) = upload(&app, &alice, "image/heic", b"heic").await;
    let profile = |id: &Value| json!({"display_name": "Alice", "avatar_id": id});

    assert_eq!(call(&app, "PUT", "/api/me", &bob, profile(&photo["id"])).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "PUT", "/api/me", &alice, profile(&sound["id"])).await.0, StatusCode::BAD_REQUEST);
    let (status, refused) = call(&app, "PUT", "/api/me", &alice, profile(&broken["id"])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "not decodable");
    assert_eq!(refused["error"], "Choisissez une image JPEG, PNG, WebP ou GIF de 8 Mo au plus.");
    assert_eq!(call(&app, "PUT", "/api/me", &alice, profile(&heic["id"])).await.0, StatusCode::BAD_REQUEST);
    let (status, user) = call(&app, "PUT", "/api/me", &alice, profile(&photo["id"])).await;
    assert_eq!((status, &user["avatar"], &user["avatar_still"]), (StatusCode::OK, &photo["id"], &Value::Null));

    let remove = json!({"display_name": "Alice", "remove_avatar": true});
    assert_eq!(call(&app, "PUT", "/api/me", &alice, remove).await.1["avatar"], Value::Null);
    assert_eq!(file_status(&app, &photo["id"]).await, StatusCode::NOT_FOUND);
}

/// Subscribes a fake WebSocket receiver for a user so tests can assert server events.
fn listen(state: &state::AppState, user: i64) -> tokio::sync::mpsc::Receiver<proto::ServerEvent> {
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    state.sockets.lock().unwrap().entry(user).or_default().push(tx);
    rx
}

fn drain(rx: &mut tokio::sync::mpsc::Receiver<proto::ServerEvent>) -> Vec<proto::ServerEvent> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

#[tokio::test]
async fn animated_avatar_gets_a_still() {
    let mut state = app_state("", "").await;
    std::sync::Arc::make_mut(&mut state.config).user_quota = 100_000;
    let app = api::router(state.clone());
    let (alice, _) = account(&app, "alice").await;
    let gif = animated_gif();
    assert!(gif.len() < 1000, "fits the test upload limit");
    // Declared as PNG on purpose: the server goes by the content.
    let (status, media) = upload(&app, &alice, "image/png", &gif).await;
    assert_eq!(status, StatusCode::OK, "{media}");
    let (status, user) = call(&app, "PUT", "/api/me", &alice, json!({"display_name": "A", "avatar_id": media["id"]})).await;
    assert_eq!(status, StatusCode::OK, "{user}");
    assert_eq!(user["avatar"], media["id"]);
    let still = user["avatar_still"].clone();
    assert!(still.is_string());

    let request = Request::builder().uri(format!("/api/media/{}", still.as_str().unwrap())).body(Body::empty()).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.headers()["content-type"], "image/png");
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap().to_rgba8();
    assert_eq!(image.dimensions(), (256, 256));
    assert_eq!(image.get_pixel(128, 128).0, [255, 0, 0, 255], "the first frame");
    let (_, avatar) = get_raw(&app, &format!("/api/media/{}", media["id"].as_str().unwrap())).await;
    assert_eq!(avatar, gif, "the animation itself is kept as is");
    let (mime,): (String,) = sqlx::query_as("SELECT mime FROM media WHERE id = ?")
        .bind(media["id"].as_str().unwrap())
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(mime, "image/gif");

    // A still photo replaces it: the old still goes.
    let (status, photo) = upload(&app, &alice, "image/png", &png(4, 4)).await;
    assert_eq!(status, StatusCode::OK, "{photo}");
    let (status, user) = call(&app, "PUT", "/api/me", &alice, json!({"display_name": "A", "avatar_id": photo["id"]})).await;
    assert_eq!(status, StatusCode::OK, "{user}");
    assert_eq!(user["avatar_still"], Value::Null);
    assert_eq!(file_status(&app, &still).await, StatusCode::NOT_FOUND);
    assert_eq!(file_status(&app, &media["id"]).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn profile_fields_and_banner() {
    let state = app_state("", "").await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, _) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    let mut bob_events = listen(&state, bob_id);
    let put = |body: Value| call(&app, "PUT", "/api/me", &alice, body);

    let long = "é".repeat(proto::limits::BIO_CHARS + 1);
    assert_eq!(put(json!({"display_name": "A", "bio": long})).await.1["error"], "Bio : 300 caractères et 8 lignes au plus.");
    assert_eq!(put(json!({"display_name": "A", "bio": "1\n2\n3\n4\n5\n6\n7\n8\n9"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put(json!({"display_name": "A", "name_font": "comic"})).await.1["error"], "Police inconnue.");
    assert_eq!(put(json!({"display_name": "A", "name_color": "red"})).await.1["error"], "Couleur inconnue.");
    assert_eq!(put(json!({"display_name": "A", "name_color": "#12345"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put(json!({"display_name": ""})).await.0, StatusCode::BAD_REQUEST);

    let bio = format!("  {}\r\nligne 2  ", "x".repeat(150));
    let (status, user) = put(json!({"display_name": "Alice", "bio": bio, "name_font": "bebas", "name_color": "#A1B2C3"})).await;
    assert_eq!(status, StatusCode::OK, "{user}");
    assert_eq!((user["name_font"].as_str(), user["name_color"].as_str()), (Some("bebas"), Some("#a1b2c3")));
    // Fields left out keep their value.
    let (_, user) = put(json!({"display_name": "Alice B"})).await;
    assert_eq!(user["name_font"], "bebas");

    let changed = drain(&mut bob_events);
    assert!(changed.iter().any(|e| matches!(e, proto::ServerEvent::UserChanged { user } if user.id == alice_id)));

    let (_, banner) = upload(&app, &alice, "image/png", &png(30, 10)).await;
    let (_, gif) = upload(&app, &alice, "image/gif", &animated_gif()).await;
    let (_, theirs) = upload(&app, &bob, "image/png", &png(3, 1)).await;
    let refused = put(json!({"display_name": "Alice", "banner_id": gif["id"]})).await;
    assert_eq!(refused.1["error"], "Choisissez une bannière JPEG, PNG ou WebP de 8 Mo au plus.");
    assert_eq!(put(json!({"display_name": "Alice", "banner_id": theirs["id"]})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put(json!({"display_name": "Alice", "banner_id": banner["id"]})).await.0, StatusCode::OK);

    let url = format!("/api/users/{alice_id}");
    let (status, profile) = call(&app, "GET", &url, &bob, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{profile}");
    assert_eq!(profile["bio"], format!("{}\nligne 2", "x".repeat(150)));
    assert_eq!(profile["banner"], banner["id"]);
    assert_eq!(profile["relation"], "friend");
    assert!(profile["friends_since"].as_i64().unwrap() > 0 && profile["joined_at"].as_i64().unwrap() > 0);
    assert_eq!(profile["online"], false);
    assert_eq!(profile["direct_id"], Value::Null);
    assert_eq!(call(&app, "GET", &url, &eve, Value::Null).await.0, StatusCode::NOT_FOUND, "a stranger");
    assert_eq!(call(&app, "GET", &url, &alice, Value::Null).await.1["relation"], "me");
    call(&app, "POST", "/api/friends/requests", &eve, json!({"username": "alice"})).await;
    let (status, profile) = call(&app, "GET", &url, &eve, Value::Null).await;
    assert_eq!((status, profile["relation"].as_str()), (StatusCode::OK, Some("outgoing")), "a pending request shows it");
    assert_eq!(call(&app, "GET", &format!("/api/users/{}", 9999), &bob, Value::Null).await.0, StatusCode::NOT_FOUND);

    assert_eq!(put(json!({"display_name": "Alice", "remove_banner": true})).await.1["display_name"], "Alice");
    assert_eq!(file_status(&app, &banner["id"]).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn directory_lists_friends_only() {
    let app = app().await;
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (carole, _) = account(&app, "carole").await;
    account(&app, "dan").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    befriend(&app, &alice, alice_id, &carole, "carole").await;
    let (_, all) = call(&app, "GET", "/api/users", &alice, Value::Null).await;
    let names: Vec<&str> = all.as_array().unwrap().iter().map(|u| u["username"].as_str().unwrap()).collect();
    assert_eq!(names, ["bob", "carole"], "not dan, a stranger");
    let (_, found) = call(&app, "GET", "/api/users?q=aro", &alice, Value::Null).await;
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["username"], "carole");

    call(&app, "PUT", &format!("/api/blocks/{bob_id}"), &alice, Value::Null).await;
    let (_, all) = call(&app, "GET", "/api/users", &bob, Value::Null).await;
    assert_eq!(all, json!([]), "a block ends the friendship");
}

#[tokio::test]
async fn invite_code() {
    let app = app_with_invite("sesame").await;
    let mut body = json!({"username": "alice", "display_name": "a", "password": "motdepasse"});
    assert_eq!(call(&app, "POST", "/api/register", "", body.clone()).await.0, StatusCode::FORBIDDEN);
    body["invite"] = json!("sesame");
    assert_eq!(call(&app, "POST", "/api/register", "", body).await.0, StatusCode::OK);
}

#[tokio::test]
async fn old_databases_are_migrated() {
    let db = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    // Pre-0.4.0 tables (lacking new columns and 0.4.0 tables).
    sqlx::raw_sql(
        "CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT NOT NULL, display_name TEXT NOT NULL,
             password_hash TEXT NOT NULL, created_at INTEGER NOT NULL);
         CREATE TABLE conversations (id INTEGER PRIMARY KEY, name TEXT NOT NULL DEFAULT '',
             is_group INTEGER NOT NULL DEFAULT 0, direct_key TEXT UNIQUE, created_at INTEGER NOT NULL);
         CREATE TABLE members (conversation_id INTEGER NOT NULL, user_id INTEGER NOT NULL,
             last_read INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (conversation_id, user_id));
         CREATE TABLE messages (id INTEGER PRIMARY KEY, conversation_id INTEGER NOT NULL,
             sender_id INTEGER NOT NULL, body TEXT NOT NULL DEFAULT '', media_id TEXT, created_at INTEGER NOT NULL);
         CREATE TABLE blocks (user_id INTEGER NOT NULL, blocked_id INTEGER NOT NULL,
             created_at INTEGER NOT NULL, PRIMARY KEY (user_id, blocked_id));
         CREATE TABLE stories (id INTEGER PRIMARY KEY AUTOINCREMENT, author_id INTEGER NOT NULL,
             media_id TEXT, poster_id TEXT, source_id INTEGER, is_video INTEGER NOT NULL, state TEXT NOT NULL,
             compressed INTEGER NOT NULL DEFAULT 0, width INTEGER NOT NULL DEFAULT 0,
             height INTEGER NOT NULL DEFAULT 0, duration_ms INTEGER NOT NULL DEFAULT 0,
             created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);
         INSERT INTO stories (author_id, media_id, is_video, state, created_at, expires_at)
             VALUES (1, NULL, 0, 'archived', 100, 200);
         INSERT INTO users VALUES (1, 'alice', 'Alice', 'h', 100), (2, 'bob', 'Bob', 'h', 100),
             (3, 'carole', 'Carole', 'h', 100), (4, 'dan', 'Dan', 'h', 100);
         INSERT INTO conversations VALUES (10, '', 0, '1:2', 500), (11, '', 0, '1:3', 600), (12, 'G', 1, NULL, 700);
         INSERT INTO members VALUES (10, 1, 0), (10, 2, 0), (11, 1, 0), (11, 3, 0), (12, 1, 0), (12, 4, 0);
         INSERT INTO blocks VALUES (1, 3, 650);",
    )
    .execute(&db)
    .await
    .unwrap();
    sqlx::raw_sql(include_str!("../schema.sql")).execute(&db).await.unwrap();
    state::migrate(&db).await.unwrap();
    state::migrate(&db).await.unwrap();
    sqlx::query("SELECT avatar, bio, banner, avatar_still, name_font, name_color FROM users")
        .fetch_all(&db)
        .await
        .unwrap();
    let fonts: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT profile_font, profile_font_media FROM users").fetch_all(&db).await.unwrap();
    assert!(fonts.iter().all(|f| f == &(String::new(), None)), "old users have the default profile font");
    sqlx::query("SELECT reply_to, deleted, edited_at FROM messages")
        .fetch_all(&db)
        .await
        .unwrap();
    // 0.5.0 columns and tables.
    sqlx::query("SELECT sticker, layers, note_quote FROM messages").fetch_all(&db).await.unwrap();
    // 0.7.0 columns: system lines and pinned messages.
    sqlx::query("SELECT system FROM messages").fetch_all(&db).await.unwrap();
    let pins: Vec<(Option<i64>, Option<i64>, Option<i64>)> =
        sqlx::query_as("SELECT pinned_message_id, pinned_by, pinned_at FROM conversations")
            .fetch_all(&db)
            .await
            .unwrap();
    assert!(pins.iter().all(|p| p == &(None, None, None)), "old conversations have nothing pinned");
    let story: (String, Option<String>, Option<i64>) =
        sqlx::query_as("SELECT layers, track_id, track_duration FROM stories").fetch_one(&db).await.unwrap();
    assert_eq!(story, (String::new(), None, None), "old stories have no layers and no song");
    for table in ["stickers", "notes", "layer_media"] {
        sqlx::query(&format!("SELECT COUNT(*) FROM {table}")).fetch_one(&db).await.unwrap();
    }
    let pairs: Vec<(i64, i64, i64)> =
        sqlx::query_as("SELECT user_a, user_b, created_at FROM friendships ORDER BY user_a, user_b")
            .fetch_all(&db)
            .await
            .unwrap();
    assert_eq!(pairs, [(1, 2, 500)], "only unblocked 1:1 pair becomes friends, not blocked or group-only");
    // Deleting the friendship and re-running migrate must not recreate it.
    sqlx::query("DELETE FROM friendships").execute(&db).await.unwrap();
    state::migrate(&db).await.unwrap();
    let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM friendships").fetch_one(&db).await.unwrap();
    assert_eq!(count.0, 0);
}

/// A fake goofysound (Subsonic) and FileBrowser Quantum on one port.
/// Accounts: Navidrome `alice` / `pw`, FileBrowser `alice` / `pw`.
async fn fake_services() -> String {
    use axum::{extract::Query, http::HeaderMap, response::IntoResponse, routing::{get, post}};
    use md5::{Digest, Md5};
    use std::collections::HashMap;
    type Q = Query<HashMap<String, String>>;

    fn sub(Query(q): Q) -> Result<(), Value> {
        let salt = q.get("s").cloned().unwrap_or_default();
        let token: String = Md5::digest(format!("pw{salt}")).iter().map(|b| format!("{b:02x}")).collect();
        if q.get("u").map(String::as_str) == Some("alice") && q.get("t") == Some(&token) {
            Ok(())
        } else {
            Err(json!({"subsonic-response": {"status": "failed", "error": {"code": 40, "message": "Wrong"}}}))
        }
    }
    fn ok(extra: Value) -> axum::Json<Value> {
        let mut body = json!({"status": "ok", "version": "1.16.1"});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        axum::Json(json!({ "subsonic-response": body }))
    }
    let song = json!({"id": "s1", "title": "Song", "artist": "Artist", "album": "Album", "coverArt": "al-1", "duration": 213});
    let fb_auth = |h: &HeaderMap| h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer a.b.c");

    let (s1, s2, s3, s4) = (song.clone(), song.clone(), song.clone(), song.clone());
    let router = axum::Router::new()
        .route("/rest/getRandomSongs.view", get(move |q: Q| async move {
            sub(q).map(|_| ok(json!({"randomSongs": {"song": [s4]}}))).unwrap_or_else(axum::Json)
        }))
        .route("/rest/ping.view", get(|q: Q| async move { sub(q).map(|_| ok(json!({}))).unwrap_or_else(axum::Json) }))
        .route("/rest/search3.view", get(move |q: Q| async move {
            sub(q).map(|_| ok(json!({"searchResult3": {"song": [s1]}}))).unwrap_or_else(axum::Json)
        }))
        .route("/rest/getSong.view", get(move |q: Q| async move {
            let id = q.0.get("id").cloned();
            match sub(q) {
                Err(e) => axum::Json(e),
                Ok(_) if id.as_deref() == Some("s1") => ok(json!({"song": s2})),
                Ok(_) => axum::Json(json!({"subsonic-response": {"status": "failed", "error": {"code": 70}}})),
            }
        }))
        .route("/rest/getNowPlaying.view", get(move |q: Q| async move {
            let mut entry = s3.clone();
            entry["username"] = json!("alice");
            entry["minutesAgo"] = json!(0);
            entry["playerName"] = json!("SelfHost-hub");
            sub(q).map(|_| ok(json!({"nowPlaying": {"entry": [entry]}}))).unwrap_or_else(axum::Json)
        }))
        .route("/rest/stream.view", get(|q: Q| async move {
            match sub(q) {
                Ok(_) => ([("content-type", "audio/mpeg")], b"MP3DATA".to_vec()).into_response(),
                Err(e) => axum::Json(e).into_response(),
            }
        }))
        .route("/rest/getCoverArt.view", get(|q: Q| async move {
            match sub(q) {
                Ok(_) => ([("content-type", "image/png")], b"PNG".to_vec()).into_response(),
                Err(e) => axum::Json(e).into_response(),
            }
        }))
        .route("/api/auth/login", post(|Query(q): Q, h: HeaderMap| async move {
            let user = q.get("username").map(String::as_str) == Some("alice");
            if user && h.get("x-password").and_then(|v| v.to_str().ok()) == Some("pw") {
                ([("set-cookie", "filebrowser_quantum_jwt=a.b.c; Path=/")], "").into_response()
            } else {
                StatusCode::UNAUTHORIZED.into_response()
            }
        }))
        .route("/api/users", get(move |h: HeaderMap| async move {
            if !fb_auth(&h) {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            axum::Json(json!({"username": "alice", "scopes": [{"name": "default"}]})).into_response()
        }))
        .route("/api/resources", get(move |Query(q): Q, h: HeaderMap| async move {
            if !fb_auth(&h) || q.get("source").map(String::as_str) != Some("default") {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            let body = match q.get("path").map(String::as_str).unwrap_or("") {
                "/backups/photos/alice" => json!({"folders": [
                    {"name": "2026"}, {"name": "2025"}, {"name": "2024"}, {"name": "Corbeille"},
                ], "files": []}),
                "/backups/photos/alice/2026" => json!({"folders": [{"name": "09"}], "files": []}),
                "/backups/photos/alice/2025" | "/backups/photos/alice/2024" => {
                    json!({"folders": [{"name": "09"}], "files": []})
                }
                // 15 September 2025: a photo and a late video; 16 September: a photo.
                "/backups/photos/alice/2025/09" => json!({"folders": [], "files": [
                    {"name": "IMG_2.jpg", "size": 8, "modified": "2025-09-15T10:00:00Z"},
                    {"name": "VID_3.mp4", "size": 9, "modified": "2025-09-15T23:30:00Z"},
                    {"name": "IMG_4.jpg", "size": 8, "modified": "2025-09-16T10:00:00Z"},
                    {"name": "notes.txt", "size": 3, "modified": "2025-09-15T10:00:00Z"},
                ]}),
                "/backups/photos/alice/2024/09" => json!({"folders": [], "files": [
                    {"name": "IMG_5.jpg", "size": 8, "modified": "2024-09-14T10:00:00Z"},
                ]}),
                "/backups/photos/alice/2026/09" => json!({"folders": [], "files": [
                    {"name": "IMG_1.jpg", "size": 8, "type": "image/jpeg", "modified": "2026-09-15T10:00:00Z"},
                    {"name": "notes.txt", "size": 3, "type": "text/plain"},
                ]}),
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            axum::Json(body).into_response()
        }))
        .route("/api/resources/preview", get(move |Query(q): Q, h: HeaderMap| async move {
            if !fb_auth(&h) {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            let body = if q.get("size").map(String::as_str) == Some("large") { &b"LARGE"[..] } else { &b"THUMB"[..] };
            ([("content-type", "image/jpeg")], body.to_vec()).into_response()
        }))
        .route("/api/resources/download", get(move |Query(q): Q, h: HeaderMap| async move {
            if !fb_auth(&h) {
                return StatusCode::UNAUTHORIZED.into_response();
            }
            if q.get("file").map(String::as_str) != Some("/backups/photos/alice/2026/09/IMG_1.jpg") {
                return StatusCode::NOT_FOUND.into_response();
            }
            ([("content-type", "image/jpeg")], b"JPEGDATA".to_vec()).into_response()
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

async fn get_raw(app: &Router, uri: &str) -> (StatusCode, Vec<u8>) {
    send(app, Request::builder().uri(uri).body(Body::empty()).unwrap()).await
}

#[tokio::test]
async fn goofysound_links_music_and_activity() {
    let state = app_state("", &fake_services().await).await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, _) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;

    let link = "/api/links/navidrome";
    let wrong = json!({"username": "alice", "password": "nope"});
    assert_eq!(call(&app, "POST", link, &alice, wrong).await.0, StatusCode::BAD_REQUEST);
    let right = json!({"username": "alice", "password": "pw"});
    let (status, links) = call(&app, "POST", link, &alice, right.clone()).await;
    assert_eq!((status, &links["navidrome"]), (StatusCode::OK, &json!("alice")));
    assert_eq!(call(&app, "POST", link, &bob, right).await.0, StatusCode::CONFLICT, "one owner per account");
    let row: (String, String) = sqlx::query_as("SELECT salt, token FROM navidrome_links").fetch_one(&state.db).await.unwrap();
    assert!(!row.1.contains("pw") && row.1.len() == 32, "only a token is stored");

    assert_eq!(call(&app, "GET", "/api/music/search?q=song", &bob, Value::Null).await.0, StatusCode::FORBIDDEN);
    let (status, found) = call(&app, "GET", "/api/music/search?q=song", &alice, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found[0]["title"], "Song");
    let key = found[0]["key"].as_str().unwrap().to_string();
    assert_eq!(call(&app, "GET", "/api/music/random?size=5", &bob, Value::Null).await.0, StatusCode::FORBIDDEN);
    let (status, random) = call(&app, "GET", "/api/music/random", &alice, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&random[0]["title"], &random[0]["key"]), (&json!("Song"), &found[0]["key"]));

    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();
    let (status, sent) = say(&app, &alice, &chat, json!({"body": "", "media_id": null, "track_id": "s1"})).await;
    assert_eq!((status, &sent["track"]["artist"]), (StatusCode::OK, &json!("Artist")));
    let missing = json!({"body": "", "media_id": null, "track_id": "zz"});
    assert_eq!(say(&app, &alice, &chat, missing).await.0, StatusCode::NOT_FOUND);
    assert_eq!(history(&app, &bob, &chat).await[0]["track"]["key"], json!(key));

    let (status, bytes) = get_raw(&app, &format!("/api/music/s1/stream?k={key}")).await;
    assert_eq!((status, bytes.as_slice()), (StatusCode::OK, &b"MP3DATA"[..]));
    let forged = "0".repeat(64);
    assert_eq!(get_raw(&app, &format!("/api/music/s1/stream?k={forged}")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(get_raw(&app, &format!("/api/music/s2/stream?k={key}")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(get_raw(&app, &format!("/api/music/s1/cover?k={key}")).await.0, StatusCode::OK);

    crate::music::poll_activity(&state).await;
    let (_, seen) = call(&app, "GET", "/api/activity", &bob, Value::Null).await;
    assert_eq!(seen[0]["user_id"], alice_id);
    assert_eq!(seen[0]["track"]["title"], "Song");
    let (_, hidden) = call(&app, "GET", "/api/activity", &eve, Value::Null).await;
    assert_eq!(hidden, json!([]), "only people sharing a conversation see it");

    assert_eq!(call(&app, "DELETE", link, &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    let (_, seen) = call(&app, "GET", "/api/activity", &bob, Value::Null).await;
    assert_eq!(seen, json!([]));
    // Nobody linked any more: shared songs stop playing.
    assert_eq!(get_raw(&app, &format!("/api/music/s1/stream?k={key}")).await.0, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn photos_link_list_thumb_and_import() {
    let state = app_state("", &fake_services().await).await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;

    assert_eq!(call(&app, "GET", "/api/photos", &alice, Value::Null).await.0, StatusCode::FORBIDDEN);
    let link = "/api/links/photos";
    let wrong = json!({"username": "alice", "password": "nope"});
    assert_eq!(call(&app, "POST", link, &alice, wrong).await.0, StatusCode::BAD_REQUEST);
    let right = json!({"username": "alice", "password": "pw"});
    assert_eq!(call(&app, "POST", link, &alice, right).await.1["photos"], "alice");
    let (sealed,): (String,) = sqlx::query_as("SELECT password FROM photo_links").fetch_one(&state.db).await.unwrap();
    assert_ne!(sealed, "pw", "the password is encrypted");

    let (status, page) = call(&app, "GET", "/api/photos?from=2026-01-01&to=2026-12-31", &alice, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let photos = page["photos"].as_array().unwrap();
    assert_eq!(photos.len(), 1, "only photos and videos");
    let path = photos[0]["path"].as_str().unwrap().to_string();
    assert_eq!(path, "/backups/photos/alice/2026/09/IMG_1.jpg");
    let (_, empty) = call(&app, "GET", "/api/photos?from=2027-01-01", &alice, Value::Null).await;
    assert_eq!(empty["photos"], json!([]));

    // Forget the session: the stored, encrypted password logs in again.
    crate::links::forget_photos(&state, 1);
    let key = photos[0]["key"].as_str().unwrap();
    let thumb = format!("/api/photos/thumb?path={}&k={key}", path.replace('/', "%2F"));
    assert_eq!(get_raw(&app, &thumb).await, (StatusCode::OK, b"THUMB".to_vec()));
    assert_eq!(get_raw(&app, &format!("{thumb}&size=large")).await, (StatusCode::OK, b"LARGE".to_vec()));
    assert_eq!(get_raw(&app, &format!("{thumb}&size=huge")).await, (StatusCode::OK, b"THUMB".to_vec()));
    let other = format!("/api/photos/thumb?path=%2Fbackups%2Fphotos%2Fbob%2Fa.jpg&k={key}");
    assert_eq!(get_raw(&app, &other).await.0, StatusCode::FORBIDDEN);

    let escape = json!({"path": "/backups/photos/alice/../bob/2026/09/IMG_1.jpg"});
    assert_eq!(call(&app, "POST", "/api/photos/import", &alice, escape).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "POST", "/api/photos/import", &bob, json!({"path": path})).await.0, StatusCode::FORBIDDEN);
    let (status, media) = call(&app, "POST", "/api/photos/import", &alice, json!({"path": path})).await;
    assert_eq!((status, &media["size"]), (StatusCode::OK, &json!(8)));
    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();
    assert_eq!(say(&app, &alice, &chat, json!({"body": "", "media_id": media["id"]})).await.0, StatusCode::OK);
    let (_, bytes) = get_raw(&app, &format!("/api/media/{}", media["id"].as_str().unwrap())).await;
    assert_eq!(bytes, b"JPEGDATA");

    let right = json!({"password": "motdepasse"});
    assert_eq!(call(&app, "POST", "/api/account/delete", &alice, right).await.0, StatusCode::NO_CONTENT);
    let (count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM photo_links").fetch_one(&state.db).await.unwrap();
    assert_eq!(count, 0, "links go with the account");
    let _ = bob;
}

#[tokio::test]
async fn photos_on_this_day() {
    let state = app_state("", &fake_services().await).await;
    let app = api::router(state.clone());
    let (alice, _) = account(&app, "alice").await;
    let day = |date: &str, tz: i32| format!("/api/photos/on-this-day?date={date}&tz={tz}");

    assert_eq!(call(&app, "GET", &day("2026-09-15", 0), &alice, Value::Null).await.0, StatusCode::FORBIDDEN, "not linked");
    let right = json!({"username": "alice", "password": "pw"});
    assert_eq!(call(&app, "POST", "/api/links/photos", &alice, right).await.0, StatusCode::OK);

    // 15 September 2025 is one year ago: the photo and the 23:30 UTC video, newest first.
    let (status, found) = call(&app, "GET", &day("2026-09-15", 0), &alice, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["date"], "2026-09-15");
    let years = found["years"].as_array().unwrap();
    assert_eq!(years.len(), 1, "2024 has nothing on that day, 2026 is not a past year");
    assert_eq!((&years[0]["year"], &years[0]["years_ago"]), (&json!(2025), &json!(1)));
    let names: Vec<&str> = years[0]["photos"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["VID_3.mp4", "IMG_2.jpg"]);
    assert_eq!(years[0]["photos"][0]["is_video"], true);
    let key = years[0]["photos"][1]["key"].as_str().unwrap();
    let path = years[0]["photos"][1]["path"].as_str().unwrap().replace('/', "%2F");
    assert_eq!(get_raw(&app, &format!("/api/photos/thumb?path={path}&k={key}")).await.0, StatusCode::OK);

    // Two hours east of UTC the late video is on the 16th, and the 16th's photo joins it.
    let (_, east) = call(&app, "GET", &day("2026-09-15", 120), &alice, Value::Null).await;
    let names: Vec<&str> = east["years"][0]["photos"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["IMG_2.jpg"]);
    let (_, next) = call(&app, "GET", &day("2026-09-16", 120), &alice, Value::Null).await;
    let names: Vec<&str> = next["years"][0]["photos"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["IMG_4.jpg", "VID_3.mp4"]);
    // 2024's photo is the 14th.
    let (_, old) = call(&app, "GET", &day("2025-09-14", 0), &alice, Value::Null).await;
    assert_eq!((&old["years"][0]["year"], &old["years"].as_array().unwrap().len()), (&json!(2024), &1));
    let (_, none) = call(&app, "GET", &day("2026-03-01", 0), &alice, Value::Null).await;
    assert_eq!(none["years"], json!([]));

    // Defaults to today; bad input is refused; answers are cached per user, date and zone.
    let (status, today) = call(&app, "GET", "/api/photos/on-this-day", &alice, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(today["date"].as_str().unwrap().len(), 10);
    for bad in ["date=2026-02-30", "date=nope", "date=2026-09-15&tz=2000", "date=%C3%A9%C3%A9%C3%A9%C3%A9"] {
        let uri = format!("/api/photos/on-this-day?{bad}");
        assert_eq!(call(&app, "GET", &uri, &alice, Value::Null).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(state.on_this_day.lock().unwrap().len(), 6);
    crate::links::forget_photos(&state, 1);
    assert!(state.on_this_day.lock().unwrap().is_empty(), "unlinking forgets the cache");
}

#[tokio::test]
async fn registration_is_rate_limited() {
    let app = app().await;
    for i in 0..5 {
        account(&app, &format!("user{i}")).await;
    }
    let body = json!({"username": "user9", "display_name": "x", "password": "motdepasse"});
    assert_eq!(call(&app, "POST", "/api/register", "", body).await.0, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn friends_flow_groups_and_locked_chats() {
    let state = app_state("", "").await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, eve_id) = account(&app, "eve").await;

    // Strangers cannot start direct chats or add non-friends to groups.
    assert_eq!(direct(&app, &alice, bob_id).await.0, StatusCode::FORBIDDEN);
    let group = json!({"member_ids": [bob_id, eve_id], "name": "Club"});
    assert_eq!(call(&app, "POST", "/api/conversations", &alice, group.clone()).await.0, StatusCode::FORBIDDEN);

    // Validation & self-request & unknown user.
    assert_eq!(call(&app, "POST", "/api/friends/requests", &alice, json!({"username": "a"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "POST", "/api/friends/requests", &alice, json!({"username": "@ALICE"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "POST", "/api/friends/requests", &alice, json!({"username": "nobody"})).await.0, StatusCode::NOT_FOUND);

    // Send, idempotency, cancel, resend, decline.
    let (status, out) = call(&app, "POST", "/api/friends/requests", &alice, json!({"username": " @Bob "})).await;
    assert_eq!((status, out["status"].as_str()), (StatusCode::OK, Some("sent")));
    let (status, out) = call(&app, "POST", "/api/friends/requests", &alice, json!({"username": "bob"})).await;
    assert_eq!((status, out["status"].as_str()), (StatusCode::OK, Some("sent")));
    let (_, reqs) = call(&app, "GET", "/api/friends/requests", &bob, Value::Null).await;
    assert_eq!(reqs["incoming"].as_array().unwrap().len(), 1);
    assert_eq!(call(&app, "DELETE", &format!("/api/friends/requests/{bob_id}"), &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    let (_, reqs) = call(&app, "GET", "/api/friends/requests", &bob, Value::Null).await;
    assert_eq!(reqs["incoming"].as_array().unwrap().len(), 0);

    call(&app, "POST", "/api/friends/requests", &alice, json!({"username": "bob"})).await;
    assert_eq!(call(&app, "POST", &format!("/api/friends/requests/{alice_id}/decline"), &bob, Value::Null).await.0, StatusCode::NO_CONTENT);

    // Mutual requests auto-accept into friendship.
    call(&app, "POST", "/api/friends/requests", &alice, json!({"username": "bob"})).await;
    let (status, out) = call(&app, "POST", "/api/friends/requests", &bob, json!({"username": "alice"})).await;
    assert_eq!((status, out["status"].as_str()), (StatusCode::OK, Some("friends")));
    assert_eq!(call(&app, "POST", "/api/friends/requests", &alice, json!({"username": "bob"})).await.0, StatusCode::CONFLICT);

    // Direct chat works once friends; group requires all members to be friends.
    let (status, conv) = direct(&app, &alice, bob_id).await;
    assert_eq!(status, StatusCode::OK);
    let chat = conv["id"].clone();
    assert_eq!(call(&app, "POST", "/api/conversations", &alice, group.clone()).await.0, StatusCode::FORBIDDEN);
    befriend(&app, &alice, alice_id, &eve, "eve").await;
    assert_eq!(call(&app, "POST", "/api/conversations", &alice, group).await.0, StatusCode::OK);

    // Removing a friend locks the 1:1 chat for send, edit, react — history stays readable.
    let (_, msg) = say(&app, &alice, &chat, json!({"body": "coucou", "media_id": null})).await;
    assert_eq!(call(&app, "DELETE", &format!("/api/friends/{bob_id}"), &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    let (_, list) = call(&app, "GET", "/api/conversations", &alice, Value::Null).await;
    let direct_conv = list.as_array().unwrap().iter().find(|c| c["id"] == chat).unwrap();
    assert_eq!(direct_conv["locked"], true);
    assert_eq!(say(&app, &alice, &chat, json!({"body": "encore", "media_id": null})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "PUT", &format!("/api/messages/{}", msg["id"]), &alice, json!({"body": "modif"})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "PUT", &format!("/api/messages/{}/reaction", msg["id"]), &bob, json!({"emoji": "❤️"})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(history(&app, &bob, &chat).await.as_array().unwrap().len(), 1);

    // Blocked pair looks like a missing username on friend request.
    call(&app, "PUT", &format!("/api/blocks/{bob_id}"), &alice, Value::Null).await;
    let (status, err) = call(&app, "POST", "/api/friends/requests", &bob, json!({"username": "alice"})).await;
    assert_eq!((status, err["error"].as_str()), (StatusCode::NOT_FOUND, Some("Aucun membre avec cet identifiant.")));
}

#[tokio::test]
async fn edit_mentions_and_shared_media() {
    let app = app().await;
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, _) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();

    let (_, msg) = say(&app, &alice, &chat, json!({"body": "salut @bob et @alice", "media_id": null})).await;
    assert_eq!(msg["mentions"], json!([bob_id]), "self-mention excluded");
    assert_eq!(msg["edited_at"], Value::Null);

    // Only sender can edit; empty text without media refused.
    let edit_url = format!("/api/messages/{}", msg["id"]);
    assert_eq!(call(&app, "PUT", &edit_url, &bob, json!({"body": "nope"})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "PUT", &edit_url, &alice, json!({"body": "   "})).await.0, StatusCode::BAD_REQUEST);

    // Edit updates text, sets edited_at, recomputes mentions.
    let (status, edited) = call(&app, "PUT", &edit_url, &alice, json!({"body": "sans mention"})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(edited["body"], "sans mention");
    assert!(edited["edited_at"].as_i64().is_some());
    assert_eq!(edited["mentions"], json!([]));

    // Shared media endpoint returns images/videos newest first, ignores audio/deleted, 404 to strangers.
    let (_, pic1) = upload(&app, &alice, "image/png", &png(4, 4)).await;
    let (_, audio) = upload(&app, &alice, "audio/ogg", b"ogg").await;
    let (_, pic2) = upload(&app, &bob, "image/png", &png(4, 4)).await;
    let (_, m1) = say(&app, &alice, &chat, json!({"body": "", "media_id": pic1["id"]})).await;
    say(&app, &alice, &chat, json!({"body": "", "media_id": audio["id"]})).await;
    let (_, m2) = say(&app, &bob, &chat, json!({"body": "", "media_id": pic2["id"]})).await;

    let (status, page) = call(&app, "GET", &format!("/api/users/{bob_id}/media"), &alice, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<i64> = page["items"].as_array().unwrap().iter().map(|i| i["message_id"].as_i64().unwrap()).collect();
    assert_eq!(ids, [m2["id"].as_i64().unwrap(), m1["id"].as_i64().unwrap()]);
    assert_eq!(call(&app, "GET", &format!("/api/users/{bob_id}/media"), &eve, Value::Null).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn presence_grace_and_events() {
    let mut state = app_state("", "").await;
    state.offline_grace = std::time::Duration::from_millis(30);
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (_bob, bob_id) = account(&app, "bob").await;
    befriend(&app, &alice, alice_id, &_bob, "bob").await;
    let mut bob_events = listen(&state, bob_id);

    crate::presence::activate(&state, alice_id).await;
    assert!(crate::presence::is_online(&state, alice_id));
    assert!(drain(&mut bob_events).iter().any(|e| matches!(e, proto::ServerEvent::Presence { user_id, online: true } if *user_id == alice_id)));

    crate::presence::deactivate(&state, alice_id);
    assert!(crate::presence::is_online(&state, alice_id), "grace window holds");
    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    assert!(!crate::presence::is_online(&state, alice_id));
    assert!(drain(&mut bob_events).iter().any(|e| matches!(e, proto::ServerEvent::Presence { user_id, online: false } if *user_id == alice_id)));
}

#[tokio::test]
async fn stories_lifecycle_and_worker_api() {
    // Without worker token: photo stories work, video stories return 503.
    let no_worker = app_state("", "").await;
    let app_nw = api::router(no_worker);
    let (alice_nw, _) = account(&app_nw, "alice").await;
    let (_, vid_nw) = upload(&app_nw, &alice_nw, "video/mp4", b"fake-mp4").await;
    assert_eq!(
        call(&app_nw, "POST", "/api/stories", &alice_nw, json!({"media_id": vid_nw["id"]})).await.0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    // With worker token: full lifecycle across public + internal routers.
    let state = app_state_with("", "", "wsecret").await;
    let app = api::router(state.clone());
    let worker = api::internal_router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, _bob_id) = account(&app, "bob").await;
    let (eve, _) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;

    // Internal API rejects missing/wrong bearer token.
    assert_eq!(call(&worker, "POST", "/internal/jobs/claim", "wrong", Value::Null).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&worker, "POST", "/internal/jobs/claim", "wsecret", Value::Null).await.0, StatusCode::NO_CONTENT);

    // Photo story goes live immediately.
    let (_, pic) = upload(&app, &alice, "image/png", &png(20, 30)).await;
    let (status, photo_story) = call(&app, "POST", "/api/stories", &alice, json!({"media_id": pic["id"]})).await;
    assert_eq!(status, StatusCode::OK, "{photo_story}");
    assert_eq!(photo_story["state"], "live");
    assert_eq!((&photo_story["width"], &photo_story["height"]), (&json!(20), &json!(30)));
    let photo_id = photo_story["id"].as_i64().unwrap();
    let photo_live_key = photo_story["key"].as_str().unwrap().to_string();

    // Friend sees it, stranger does not; mark seen works for friend only.
    let (_, bob_reels) = call(&app, "GET", "/api/stories", &bob, Value::Null).await;
    assert_eq!(bob_reels.as_array().unwrap().len(), 1);
    assert_eq!(bob_reels[0]["unseen"], true);
    let (_, eve_reels) = call(&app, "GET", "/api/stories", &eve, Value::Null).await;
    assert_eq!(eve_reels, json!([]));
    assert_eq!(call(&app, "POST", &format!("/api/stories/{photo_id}/seen"), &eve, Value::Null).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "POST", &format!("/api/stories/{photo_id}/seen"), &bob, Value::Null).await.0, StatusCode::NO_CONTENT);
    let (_, bob_reels) = call(&app, "GET", "/api/stories", &bob, Value::Null).await;
    assert_eq!(bob_reels[0]["unseen"], false);

    // Live media served with live key, rejected with bad key.
    assert_eq!(get_raw(&app, &format!("/api/stories/{photo_id}/media?k={photo_live_key}")).await.0, StatusCode::OK);
    assert_eq!(get_raw(&app, &format!("/api/stories/{photo_id}/media?k=bad")).await.0, StatusCode::FORBIDDEN);

    // Expire photo story with a forged clock -> moves to archive + queues archive job.
    let after_24h = photo_story["expires_at"].as_i64().unwrap() + 1;
    crate::stories::expire(&state, after_24h).await.unwrap();
    // Live key now returns 403; archive returns archive key that works.
    assert_eq!(get_raw(&app, &format!("/api/stories/{photo_id}/media?k={photo_live_key}")).await.0, StatusCode::FORBIDDEN);
    let (_, arch) = call(&app, "GET", "/api/stories/archive", &alice, Value::Null).await;
    assert_eq!(arch["stories"].as_array().unwrap().len(), 1);
    let arch_key = arch["stories"][0]["key"].as_str().unwrap().to_string();
    assert_eq!(get_raw(&app, &format!("/api/stories/{photo_id}/media?k={arch_key}")).await.0, StatusCode::OK);

    // Queue a video story (prepare job) while the archive job is already queued:
    // prepare MUST be claimed before archive, and archive=false skips archive jobs.
    let (_, vid) = upload(&app, &alice, "video/mp4", b"raw-video-bytes").await;
    let (status, vid_story) = call(&app, "POST", "/api/stories", &alice, json!({"media_id": vid["id"]})).await;
    assert_eq!((status, vid_story["state"].as_str()), (StatusCode::OK, Some("processing")));
    let vid_id = vid_story["id"].as_i64().unwrap();

    let (status, job) = call(&worker, "POST", "/internal/jobs/claim?archive=false", "wsecret", Value::Null).await;
    assert_eq!((status, job["kind"].as_str()), (StatusCode::OK, Some("prepare")), "prepare claimed first");
    let job_id = job["id"].as_i64().unwrap();

    // Outside archive hours (archive=false), no more jobs should be claimed while archive waits.
    assert_eq!(call(&worker, "POST", "/internal/jobs/claim?archive=false", "wsecret", Value::Null).await.0, StatusCode::NO_CONTENT);

    // Worker fetches input, uploads main + poster, reports done -> video goes live!
    let req = Request::builder()
        .uri(format!("/internal/jobs/{job_id}/input"))
        .header("authorization", "Bearer wsecret")
        .body(Body::empty())
        .unwrap();
    let (status, bytes) = send(&worker, req).await;
    assert_eq!((status, bytes.as_slice()), (StatusCode::OK, &b"raw-video-bytes"[..]));

    for (slot, mime, payload) in [("main", "video/mp4", &b"MP4OUT"[..]), ("poster", "image/jpeg", &b"JPGOUT"[..])] {
        let req = Request::builder()
            .method("PUT")
            .uri(format!("/internal/jobs/{job_id}/output/{slot}"))
            .header("authorization", "Bearer wsecret")
            .header("content-type", mime)
            .body(Body::from(payload.to_vec()))
            .unwrap();
        assert_eq!(send(&worker, req).await.0, StatusCode::NO_CONTENT);
    }
    assert_eq!(
        call(&worker, "POST", &format!("/internal/jobs/{job_id}/done"), "wsecret", json!({"width": 720, "height": 1280, "duration_ms": 5200})).await.0,
        StatusCode::NO_CONTENT
    );

    let (_, bob_reels) = call(&app, "GET", "/api/stories", &bob, Value::Null).await;
    assert_eq!(bob_reels[0]["stories"][0]["id"], vid_id);
    assert_eq!(bob_reels[0]["stories"][0]["state"], "live");
    assert_eq!(bob_reels[0]["stories"][0]["has_poster"], true);
    let vid_key = bob_reels[0]["stories"][0]["key"].as_str().unwrap();
    assert_eq!(get_raw(&app, &format!("/api/stories/{vid_id}/media?k={vid_key}")).await, (StatusCode::OK, b"MP4OUT".to_vec()));
    assert_eq!(get_raw(&app, &format!("/api/stories/{vid_id}/poster?k={vid_key}")).await, (StatusCode::OK, b"JPGOUT".to_vec()));

    // Inside archive hours (archive=true), the waiting archive job is claimed.
    let (status, ajob) = call(&worker, "POST", "/internal/jobs/claim?archive=true", "wsecret", Value::Null).await;
    assert_eq!((status, ajob["kind"].as_str()), (StatusCode::OK, Some("archive")));

    // Reshare from archive goes live again, then delete removes both original and reshare.
    let (status, reshared) = call(&app, "POST", &format!("/api/stories/{photo_id}/reshare"), &alice, Value::Null).await;
    assert_eq!((status, reshared["state"].as_str(), reshared["reshared_from"].as_i64()), (StatusCode::OK, Some("live"), Some(photo_id)));
    assert_eq!(call(&app, "DELETE", &format!("/api/stories/{photo_id}"), &bob, Value::Null).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "DELETE", &format!("/api/stories/{photo_id}"), &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    let (_, arch) = call(&app, "GET", "/api/stories/archive", &alice, Value::Null).await;
    assert_eq!(arch["stories"], json!([]));
}

// ---- 0.5.0: stickers, layers, notes ----

/// A test state whose upload limits fit real (small) images and many uploads.
async fn roomy_state(fake: &str) -> state::AppState {
    let mut state = app_state("", fake).await;
    let config = std::sync::Arc::make_mut(&mut state.config);
    config.max_upload = 200_000;
    config.user_quota = 100_000_000;
    config.total_quota = 1_000_000_000;
    state
}

fn webp(w: u32, h: u32) -> Vec<u8> {
    encode(image::RgbaImage::from_pixel(w, h, image::Rgba([250, 20, 90, 128])), image::ImageFormat::WebP)
}

async fn add_sticker(app: &Router, token: &str, media_id: &Value) -> (StatusCode, Value) {
    call(app, "POST", "/api/stickers", token, json!({"media_id": media_id})).await
}

async fn put_note(app: &Router, token: &str, body: Value) -> (StatusCode, Value) {
    call(app, "PUT", "/api/notes", token, body).await
}

async fn notes_of(app: &Router, token: &str) -> Vec<Value> {
    call(app, "GET", "/api/notes", token, Value::Null).await.1.as_array().unwrap().clone()
}

fn text_layer(text: &str) -> Value {
    json!({"x": 0.5, "y": 0.2, "scale": 1.0, "rotation": 0.0, "kind": "text", "text": text,
           "color": "#ffffff", "font": "bebas", "style": "boxed"})
}

fn sticker_layer(media_id: &Value) -> Value {
    json!({"x": 0.3, "y": 0.7, "scale": 1.5, "rotation": -12.0, "kind": "sticker", "media_id": media_id})
}

async fn row_count(state: &state::AppState, sql: &str, bind: i64) -> i64 {
    sqlx::query_as::<_, (i64,)>(sql).bind(bind).fetch_one(&state.db).await.unwrap().0
}

/// Makes a media row old enough for the hourly cleanup, then runs it.
async fn age_and_clean(state: &state::AppState, id: &Value) {
    sqlx::query("UPDATE media SET created_at = 0 WHERE id = ?")
        .bind(id.as_str().unwrap())
        .execute(&state.db)
        .await
        .unwrap();
    crate::media::cleanup(state).await.unwrap();
}

#[tokio::test]
async fn sticker_library_and_sticker_messages() {
    let state = roomy_state("").await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, _) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();
    let mut alice_events = listen(&state, alice_id);
    let mut bob_events = listen(&state, bob_id);

    // Add an uploaded PNG; adding it again returns the same sticker.
    let (_, pic) = upload(&app, &alice, "image/png", &png(64, 48)).await;
    let (status, sticker) = add_sticker(&app, &alice, &pic["id"]).await;
    assert_eq!(status, StatusCode::OK, "{sticker}");
    assert_eq!((&sticker["media"]["id"], &sticker["media"]["mime"]), (&pic["id"], &json!("image/png")));
    assert!(drain(&mut alice_events).iter().any(|e| matches!(e, proto::ServerEvent::Stickers)));
    let (status, again) = add_sticker(&app, &alice, &pic["id"]).await;
    assert_eq!((status, &again["id"]), (StatusCode::OK, &sticker["id"]));
    assert!(drain(&mut alice_events).is_empty(), "nothing changed");

    // Checked by the content: GIF, undecodable, too wide, too heavy are refused.
    let (_, gif) = upload(&app, &alice, "image/png", &animated_gif()).await;
    assert_eq!(add_sticker(&app, &alice, &gif["id"]).await.0, StatusCode::BAD_REQUEST);
    let (_, broken) = upload(&app, &alice, "image/png", b"face").await;
    assert_eq!(add_sticker(&app, &alice, &broken["id"]).await.0, StatusCode::BAD_REQUEST);
    let (_, wide) = upload(&app, &alice, "image/png", &png(513, 10)).await;
    let (status, refused) = add_sticker(&app, &alice, &wide["id"]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(refused["error"], "Un sticker est une image PNG ou WebP de 512 × 512 pixels et 1 Mo au plus.");
    let (_, heavy) = upload(&app, &alice, "image/png", &png(8, 8)).await;
    sqlx::query("UPDATE media SET size = ? WHERE id = ?")
        .bind(proto::limits::STICKER_BYTES + 1)
        .bind(heavy["id"].as_str().unwrap())
        .execute(&state.db)
        .await
        .unwrap();
    assert_eq!(add_sticker(&app, &alice, &heavy["id"]).await.0, StatusCode::BAD_REQUEST);
    let (_, sound) = upload(&app, &alice, "audio/ogg", b"ogg").await;
    assert_eq!(add_sticker(&app, &alice, &sound["id"]).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(add_sticker(&app, &alice, &json!("nope")).await.0, StatusCode::BAD_REQUEST);

    // WebP (with transparency) is fine, and a wrong declared type is corrected.
    let (_, translucent) = upload(&app, &alice, "image/png", &webp(32, 32)).await;
    let (status, second) = add_sticker(&app, &alice, &translucent["id"]).await;
    assert_eq!((status, &second["media"]["mime"]), (StatusCode::OK, &json!("image/webp")), "{second}");

    // Somebody else's upload that is shown nowhere cannot be taken.
    assert_eq!(add_sticker(&app, &bob, &pic["id"]).await.0, StatusCode::BAD_REQUEST);

    let (_, list) = call(&app, "GET", "/api/stickers", &alice, Value::Null).await;
    let ids: Vec<&Value> = list.as_array().unwrap().iter().map(|s| &s["id"]).collect();
    assert_eq!(ids, [&sticker["id"], &second["id"]], "oldest first");
    assert_eq!(call(&app, "GET", "/api/stickers", &bob, Value::Null).await.1, json!([]));

    // Sending a sticker: alone, from one's own library.
    let send = json!({"body": "", "sticker_id": sticker["id"]});
    let (status, sent) = say(&app, &alice, &chat, send.clone()).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!((&sent["sticker"], &sent["media"]["id"]), (&json!(true), &pic["id"]));
    assert_eq!(history(&app, &bob, &chat).await[0]["sticker"], true);
    assert_eq!(say(&app, &bob, &chat, send).await.0, StatusCode::BAD_REQUEST, "not bob's sticker");
    let with_text = json!({"body": "salut", "sticker_id": sticker["id"]});
    assert_eq!(say(&app, &alice, &chat, with_text).await.0, StatusCode::BAD_REQUEST);
    let with_media = json!({"body": "", "media_id": pic["id"], "sticker_id": sticker["id"]});
    assert_eq!(say(&app, &alice, &chat, with_media).await.0, StatusCode::BAD_REQUEST);
    let with_layers = json!({"body": "", "sticker_id": sticker["id"], "layers": [text_layer("x")]});
    assert_eq!(say(&app, &alice, &chat, with_layers).await.0, StatusCode::BAD_REQUEST);
    let reply = json!({"body": "", "sticker_id": second["id"], "reply_to": sent["id"]});
    let (status, answer) = say(&app, &alice, &chat, reply).await;
    assert_eq!((status, &answer["reply"]["id"]), (StatusCode::OK, &sent["id"]));
    assert_eq!(answer["reply"]["sticker"], true, "a reply to a sticker says so");
    let edit = format!("/api/messages/{}", sent["id"]);
    assert_eq!(call(&app, "PUT", &edit, &alice, json!({"body": "texte"})).await.0, StatusCode::BAD_REQUEST);
    // Stickers are not shared photos.
    let (_, shared) = call(&app, "GET", &format!("/api/users/{bob_id}/media"), &alice, Value::Null).await;
    assert_eq!(shared["items"], json!([]));

    // A member saves the sticker of a message; a stranger cannot.
    drain(&mut bob_events);
    let (status, saved) = add_sticker(&app, &bob, &pic["id"]).await;
    assert_eq!((status, &saved["media"]["id"]), (StatusCode::OK, &pic["id"]));
    assert!(drain(&mut bob_events).iter().any(|e| matches!(e, proto::ServerEvent::Stickers)));
    assert_eq!(add_sticker(&app, &eve, &pic["id"]).await.0, StatusCode::BAD_REQUEST);

    // Deleting: own stickers only; the image stays while anything still uses it.
    let mine = format!("/api/stickers/{}", sticker["id"]);
    assert_eq!(call(&app, "DELETE", &mine, &bob, Value::Null).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "DELETE", &mine, &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    assert!(drain(&mut alice_events).iter().any(|e| matches!(e, proto::ServerEvent::Stickers)));
    assert_eq!(call(&app, "DELETE", &mine, &alice, Value::Null).await.0, StatusCode::NOT_FOUND);
    assert_eq!(file_status(&app, &pic["id"]).await, StatusCode::OK, "bob's library and the message");
    assert_eq!(call(&app, "DELETE", &edit, &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    let deleted = &history(&app, &bob, &chat).await[0];
    assert_eq!((&deleted["deleted"], &deleted["sticker"], &deleted["media"]), (&json!(true), &json!(false), &Value::Null));
    age_and_clean(&state, &pic["id"]).await;
    assert_eq!(file_status(&app, &pic["id"]).await, StatusCode::OK, "still in bob's library");
    let theirs = format!("/api/stickers/{}", saved["id"]);
    assert_eq!(call(&app, "DELETE", &theirs, &bob, Value::Null).await.0, StatusCode::NO_CONTENT);
    assert_eq!(file_status(&app, &pic["id"]).await, StatusCode::NOT_FOUND, "used by nothing any more");

    // At most 200 stickers.
    for i in 0..proto::limits::STICKERS - 1 {
        let id = format!("fake{i}");
        sqlx::query("INSERT INTO media (id, owner_id, mime, name, size, created_at) VALUES (?, ?, 'image/png', 's', 1, 0)")
            .bind(&id)
            .bind(alice_id)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO stickers (owner_id, media_id, created_at) VALUES (?, ?, 0)")
            .bind(alice_id)
            .bind(&id)
            .execute(&state.db)
            .await
            .unwrap();
    }
    let (_, one_more) = upload(&app, &alice, "image/png", &png(10, 10)).await;
    let (status, refused) = add_sticker(&app, &alice, &one_more["id"]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(refused["error"].as_str().unwrap().contains("200 stickers"));
}

#[tokio::test]
async fn layers_over_chat_media() {
    let state = roomy_state("").await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, _) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();

    let (_, photo) = upload(&app, &alice, "image/png", &png(40, 30)).await;
    let (_, art) = upload(&app, &alice, "image/png", &png(16, 16)).await;
    let (_, sticker) = add_sticker(&app, &alice, &art["id"]).await;
    let layers = json!([text_layer("Coucou\ntoi"), sticker_layer(&art["id"])]);
    let (status, sent) = say(&app, &alice, &chat, json!({"body": "", "media_id": photo["id"], "layers": layers})).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent["layers"], layers);
    assert_eq!(sent["sticker"], false);
    assert_eq!(history(&app, &bob, &chat).await[0]["layers"][1]["kind"], "sticker");
    let linked = "SELECT COUNT(*) FROM layer_media WHERE message_id = ?";
    assert_eq!(row_count(&state, linked, sent["id"].as_i64().unwrap()).await, 1);

    // Refused: no media, not a photo or video, bad values, unknown or non-sticker images.
    let only = json!({"body": "x", "layers": [text_layer("x")]});
    assert_eq!(say(&app, &alice, &chat, only).await.0, StatusCode::BAD_REQUEST);
    let (_, sound) = upload(&app, &alice, "audio/ogg", b"ogg").await;
    let on_sound = json!({"body": "", "media_id": sound["id"], "layers": [text_layer("x")]});
    assert_eq!(say(&app, &alice, &chat, on_sound).await.0, StatusCode::BAD_REQUEST);
    let mut outside = text_layer("x");
    outside["x"] = json!(1.5);
    let (_, photo2) = upload(&app, &alice, "image/png", &png(4, 4)).await;
    let on = |layers: Value| json!({"body": "", "media_id": photo2["id"], "layers": layers});
    assert_eq!(say(&app, &alice, &chat, on(json!([outside]))).await.0, StatusCode::BAD_REQUEST);
    let mut colourless = text_layer("x");
    colourless["color"] = json!("blue");
    assert_eq!(say(&app, &alice, &chat, on(json!([colourless]))).await.0, StatusCode::BAD_REQUEST);
    let many: Vec<Value> = (0..=proto::limits::LAYERS).map(|_| text_layer("x")).collect();
    assert_eq!(say(&app, &alice, &chat, on(json!(many))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(say(&app, &alice, &chat, on(json!([sticker_layer(&json!("nope"))]))).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(say(&app, &alice, &chat, on(json!([sticker_layer(&sound["id"])]))).await.0, StatusCode::BAD_REQUEST);
    // A video takes layers too.
    let (_, clip) = upload(&app, &alice, "video/mp4", b"mp4").await;
    let on_video = json!({"body": "", "media_id": clip["id"], "layers": [sticker_layer(&art["id"])]});
    assert_eq!(say(&app, &alice, &chat, on_video).await.0, StatusCode::OK);

    // A member can save a sticker seen on a layer; a stranger cannot.
    let (status, saved) = add_sticker(&app, &bob, &art["id"]).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(add_sticker(&app, &eve, &art["id"]).await.0, StatusCode::BAD_REQUEST);

    // Edits keep the layers.
    let url = format!("/api/messages/{}", sent["id"]);
    let (status, edited) = call(&app, "PUT", &url, &alice, json!({"body": "légende"})).await;
    assert_eq!((status, &edited["layers"]), (StatusCode::OK, &layers));

    // Unreadable stored JSON reads as nothing.
    sqlx::query("UPDATE messages SET layers = 'oops', note_quote = '{' WHERE id = ?")
        .bind(sent["id"].as_i64().unwrap())
        .execute(&state.db)
        .await
        .unwrap();
    let shown = history(&app, &bob, &chat).await;
    let found = shown.as_array().unwrap().iter().find(|m| m["id"] == sent["id"]).unwrap();
    assert_eq!((&found["layers"], &found["note"]), (&json!([]), &Value::Null));
    sqlx::query("UPDATE messages SET layers = ?, note_quote = NULL WHERE id = ?")
        .bind(layers.to_string())
        .bind(sent["id"].as_i64().unwrap())
        .execute(&state.db)
        .await
        .unwrap();

    // The image of a layer stays while a layer uses it, even out of every library.
    for (token, id) in [(&alice, &sticker["id"]), (&bob, &saved["id"])] {
        let url = format!("/api/stickers/{id}");
        assert_eq!(call(&app, "DELETE", &url, token, Value::Null).await.0, StatusCode::NO_CONTENT);
    }
    assert!(crate::media::in_use(&state, art["id"].as_str().unwrap()).await.unwrap());
    age_and_clean(&state, &art["id"]).await;
    assert_eq!(file_status(&app, &art["id"]).await, StatusCode::OK);
    // Deleting the messages frees it.
    let shown = history(&app, &alice, &chat).await;
    for m in shown.as_array().unwrap().iter().filter(|m| m["layers"] != json!([])) {
        let url = format!("/api/messages/{}", m["id"]);
        assert_eq!(call(&app, "DELETE", &url, &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    }
    assert_eq!(row_count(&state, linked, sent["id"].as_i64().unwrap()).await, 0);
    assert_eq!(history(&app, &bob, &chat).await[0]["layers"], json!([]));
    age_and_clean(&state, &art["id"]).await;
    assert_eq!(file_status(&app, &art["id"]).await, StatusCode::NOT_FOUND);
    assert_eq!(file_status(&app, &photo["id"]).await, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn notes_replies_and_expiry() {
    let state = roomy_state("").await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, eve_id) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    let mut bob_events = listen(&state, bob_id);
    let mut eve_events = listen(&state, eve_id);

    assert_eq!(notes_of(&app, &alice).await, Vec::<Value>::new());
    let (status, entry) = put_note(&app, &alice, json!({"text": "  Salut\r\ntout le monde  "})).await;
    assert_eq!(status, StatusCode::OK, "{entry}");
    assert_eq!((&entry["user"]["id"], &entry["note"]["text"]), (&json!(alice_id), &json!("Salut\ntout le monde")));
    let note = &entry["note"];
    let lifetime = note["expires_at"].as_i64().unwrap() - note["created_at"].as_i64().unwrap();
    assert_eq!(lifetime, proto::limits::NOTE_LIFETIME_MS);
    assert!(drain(&mut bob_events)
        .iter()
        .any(|e| matches!(e, proto::ServerEvent::Note { entry } if entry.user.id == alice_id && entry.note.text.starts_with("Salut"))));
    assert!(drain(&mut eve_events).is_empty(), "not a friend");
    assert_eq!(notes_of(&app, &bob).await[0]["user"]["id"], alice_id);
    assert_eq!(notes_of(&app, &eve).await, Vec::<Value>::new());

    // One's own note comes first, then friends' newest first.
    put_note(&app, &bob, json!({"text": "Moi"})).await;
    let order: Vec<Value> = notes_of(&app, &bob).await.iter().map(|e| e["user"]["id"].clone()).collect();
    assert_eq!(order, [json!(bob_id), json!(alice_id)]);
    let order: Vec<Value> = notes_of(&app, &alice).await.iter().map(|e| e["user"]["id"].clone()).collect();
    assert_eq!(order, [json!(alice_id), json!(bob_id)]);

    // Text rules.
    let (status, refused) = put_note(&app, &alice, json!({"text": "é".repeat(101)})).await;
    assert_eq!((status, refused["error"].as_str()), (StatusCode::BAD_REQUEST, Some("Une note fait 100 caractères et 3 lignes au plus.")));
    assert_eq!(put_note(&app, &alice, json!({"text": "é".repeat(100)})).await.0, StatusCode::OK);
    assert_eq!(put_note(&app, &alice, json!({"text": "a\nb\nc\nd"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put_note(&app, &alice, json!({"text": "   "})).await.1["error"], "Note vide.");

    // Attachments: at most one; own sticker; own video, small enough.
    let (_, art) = upload(&app, &alice, "image/png", &png(16, 16)).await;
    let (_, sticker) = add_sticker(&app, &alice, &art["id"]).await;
    let (_, clip) = upload(&app, &alice, "video/webm", b"webm-video").await;
    let (_, photo) = upload(&app, &alice, "image/png", &png(4, 4)).await;
    let (_, bobs_clip) = upload(&app, &bob, "video/mp4", b"mp4").await;
    let two = json!({"text": "", "sticker_id": sticker["id"], "video_media_id": clip["id"]});
    assert_eq!(put_note(&app, &alice, two).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put_note(&app, &bob, json!({"text": "", "sticker_id": sticker["id"]})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put_note(&app, &alice, json!({"text": "", "video_media_id": photo["id"]})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(put_note(&app, &alice, json!({"text": "", "video_media_id": bobs_clip["id"]})).await.0, StatusCode::BAD_REQUEST);
    let (_, huge) = upload(&app, &alice, "video/mp4", b"huge").await;
    sqlx::query("UPDATE media SET size = ? WHERE id = ?")
        .bind(proto::limits::NOTE_VIDEO_BYTES + 1)
        .bind(huge["id"].as_str().unwrap())
        .execute(&state.db)
        .await
        .unwrap();
    assert_eq!(put_note(&app, &alice, json!({"text": "", "video_media_id": huge["id"]})).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    // The fake size would eat the quota of the uploads below.
    sqlx::query("UPDATE media SET size = 4 WHERE id = ?").bind(huge["id"].as_str().unwrap()).execute(&state.db).await.unwrap();

    let (status, entry) = put_note(&app, &alice, json!({"text": "", "sticker_id": sticker["id"]})).await;
    assert_eq!(status, StatusCode::OK, "{entry}");
    assert_eq!((&entry["note"]["sticker"]["id"], &entry["note"]["video"]), (&art["id"], &Value::Null));
    // Friends may save the sticker of a live note; strangers may not.
    assert_eq!(add_sticker(&app, &bob, &art["id"]).await.0, StatusCode::OK);
    assert_eq!(add_sticker(&app, &eve, &art["id"]).await.0, StatusCode::BAD_REQUEST);

    // A video replaces the sticker; a text-only note then drops the video file.
    let (status, entry) = put_note(&app, &alice, json!({"text": "Regarde", "video_media_id": clip["id"]})).await;
    assert_eq!(status, StatusCode::OK, "{entry}");
    assert_eq!((&entry["note"]["video"]["id"], &entry["note"]["sticker"]), (&clip["id"], &Value::Null));
    assert_eq!(file_status(&app, &art["id"]).await, StatusCode::OK, "still a sticker");
    let (status, entry) = put_note(&app, &alice, json!({"text": "Fini"})).await;
    assert_eq!((status, &entry["note"]["video"]), (StatusCode::OK, &Value::Null));
    assert_eq!(file_status(&app, &clip["id"]).await, StatusCode::NOT_FOUND);

    // Replying to a friend's note, in their one-to-one conversation.
    let chat = direct(&app, &bob, alice_id).await.1["id"].clone();
    let (status, sent) = say(&app, &bob, &chat, json!({"body": "Trop bien", "note_user_id": alice_id})).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let quote =
        json!({"user_id": alice_id, "text": "Fini", "track": null, "sticker": false, "video": false, "reaction": false});
    assert_eq!(sent["note"], quote);
    assert_eq!(history(&app, &alice, &chat).await[0]["note"], quote);
    let url = format!("/api/messages/{}", sent["id"]);
    assert_eq!(call(&app, "PUT", &url, &bob, json!({"body": "Génial"})).await.1["note"], quote, "kept by edits");
    let group = call(&app, "POST", "/api/conversations", &alice, json!({"member_ids": [bob_id], "name": "G"})).await.1["id"].clone();
    let in_group = json!({"body": "ok", "note_user_id": alice_id});
    assert_eq!(say(&app, &bob, &group, in_group).await.0, StatusCode::BAD_REQUEST);
    let own = json!({"body": "moi", "note_user_id": alice_id});
    assert_eq!(say(&app, &alice, &chat, own).await.0, StatusCode::BAD_REQUEST);
    let no_note = json!({"body": "eve ?", "note_user_id": eve_id});
    assert_eq!(say(&app, &bob, &chat, no_note).await.0, StatusCode::BAD_REQUEST);
    let with_sticker = json!({"body": "", "sticker_id": sticker["id"], "note_user_id": bob_id});
    let (status, sticker_reply) = say(&app, &alice, &chat, with_sticker).await;
    assert_eq!((status, &sticker_reply["note"]["text"]), (StatusCode::OK, &json!("Moi")));

    // A reaction to a note: one emoji of the set, alone, in the direct conversation.
    let heart = json!({"body": "❤️", "note_user_id": alice_id, "note_reaction": true});
    let (status, reaction) = say(&app, &bob, &chat, heart.clone()).await;
    assert_eq!(status, StatusCode::OK, "{reaction}");
    assert_eq!((&reaction["body"], &reaction["note"]["reaction"]), (&json!("❤️"), &json!(true)));
    assert_eq!(reaction["note"]["text"], "Fini");
    assert_eq!(history(&app, &alice, &chat).await.as_array().unwrap().last().unwrap()["note"]["reaction"], true);
    assert_eq!(sent["note"]["reaction"], false, "a plain reply stays a reply");
    let url = format!("/api/messages/{}", reaction["id"]);
    assert_eq!(call(&app, "PUT", &url, &bob, json!({"body": "texte"})).await.0, StatusCode::BAD_REQUEST);
    for bad in [
        json!({"body": "Super", "note_user_id": alice_id, "note_reaction": true}),
        json!({"body": "", "note_user_id": alice_id, "note_reaction": true}),
        json!({"body": "❤️", "note_reaction": true}),
        json!({"body": "❤️", "note_user_id": alice_id, "note_reaction": true, "reply_to": sent["id"]}),
        json!({"body": "❤️", "note_user_id": alice_id, "note_reaction": true, "track_id": "s1"}),
        json!({"body": "❤️", "note_user_id": alice_id, "note_reaction": true, "media_id": clip["id"]}),
        json!({"body": "", "note_user_id": alice_id, "note_reaction": true, "sticker_id": sticker["id"]}),
        json!({"body": "❤️", "note_user_id": alice_id, "note_reaction": true, "temp_file_id": "x"}),
        json!({"body": "❤️", "note_user_id": alice_id, "note_reaction": true, "layers": [text_layer("x")]}),
    ] {
        assert_eq!(say(&app, &bob, &group, bad.clone()).await.0, StatusCode::BAD_REQUEST, "{bad}");
        assert_eq!(say(&app, &bob, &chat, bad.clone()).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }
    assert_eq!(say(&app, &bob, &group, heart).await.0, StatusCode::BAD_REQUEST, "not in a group");

    // Deleting tells friends; a gone note cannot be answered.
    drain(&mut bob_events);
    assert_eq!(call(&app, "DELETE", "/api/notes", &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    assert!(drain(&mut bob_events)
        .iter()
        .any(|e| matches!(e, proto::ServerEvent::NoteGone { user_id } if *user_id == alice_id)));
    assert_eq!(call(&app, "DELETE", "/api/notes", &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    let late = json!({"body": "trop tard", "note_user_id": alice_id});
    assert_eq!(say(&app, &bob, &chat, late).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(notes_of(&app, &bob).await.len(), 1, "only bob's");

    // Expiry: the expire loop deletes the row, without an event.
    let (_, clip2) = upload(&app, &alice, "video/mp4", b"short").await;
    let (_, entry) = put_note(&app, &alice, json!({"text": "Vite", "video_media_id": clip2["id"]})).await;
    drain(&mut bob_events);
    crate::stories::expire(&state, entry["note"]["expires_at"].as_i64().unwrap()).await.unwrap();
    assert_eq!(row_count(&state, "SELECT COUNT(*) FROM notes WHERE user_id >= ?", 0).await, 0);
    assert!(drain(&mut bob_events).is_empty());
    assert_eq!(notes_of(&app, &bob).await, Vec::<Value>::new());
    assert_eq!(file_status(&app, &clip2["id"]).await, StatusCode::NOT_FOUND);

    // Blocking hides notes both ways.
    put_note(&app, &alice, json!({"text": "Revenu"})).await;
    assert_eq!(notes_of(&app, &bob).await.len(), 1);
    call(&app, "PUT", &format!("/api/blocks/{alice_id}"), &bob, Value::Null).await;
    assert_eq!(notes_of(&app, &bob).await, Vec::<Value>::new());

    // At most 30 notes a day.
    let (dan, _) = account(&app, "dan").await;
    for i in 0..30 {
        assert_eq!(put_note(&app, &dan, json!({"text": format!("n{i}")})).await.0, StatusCode::OK);
    }
    assert_eq!(put_note(&app, &dan, json!({"text": "encore"})).await.0, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn songs_and_layers_on_media_stories_and_notes() {
    let state = roomy_state(&fake_services().await).await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, _) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    let link = json!({"username": "alice", "password": "pw"});
    assert_eq!(call(&app, "POST", "/api/links/navidrome", &alice, link).await.0, StatusCode::OK);
    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();

    // A photo with a song: both kept; its caption stays editable.
    let (_, pic) = upload(&app, &alice, "image/png", &png(12, 12)).await;
    let (status, sent) = say(&app, &alice, &chat, json!({"body": "Vacances", "media_id": pic["id"], "track_id": "s1"})).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!((&sent["media"]["id"], &sent["track"]["title"]), (&pic["id"], &json!("Song")));
    let url = format!("/api/messages/{}", sent["id"]);
    let (status, edited) = call(&app, "PUT", &url, &alice, json!({"body": "Vacances !"})).await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!((&edited["track"]["title"], &edited["media"]["id"]), (&json!("Song"), &pic["id"]));
    let (_, song) = say(&app, &alice, &chat, json!({"body": "", "track_id": "s1"})).await;
    let url = format!("/api/messages/{}", song["id"]);
    assert_eq!(call(&app, "PUT", &url, &alice, json!({"body": "x"})).await.0, StatusCode::BAD_REQUEST);

    // A story with layers and a song.
    let (_, art) = upload(&app, &alice, "image/png", &png(16, 16)).await;
    assert_eq!(add_sticker(&app, &alice, &art["id"]).await.0, StatusCode::OK);
    let (_, photo) = upload(&app, &alice, "image/png", &png(20, 30)).await;
    let layers = json!([text_layer("Coucou"), sticker_layer(&art["id"])]);
    let mut outside = text_layer("x");
    outside["scale"] = json!(7.0);
    let bad_layers = json!({"media_id": photo["id"], "layers": [outside]});
    assert_eq!(call(&app, "POST", "/api/stories", &alice, bad_layers).await.0, StatusCode::BAD_REQUEST);
    let bad_sticker = json!({"media_id": photo["id"], "layers": [sticker_layer(&json!("nope"))]});
    assert_eq!(call(&app, "POST", "/api/stories", &alice, bad_sticker).await.0, StatusCode::BAD_REQUEST);
    let unknown = json!({"media_id": photo["id"], "track_id": "zz"});
    assert_eq!(call(&app, "POST", "/api/stories", &alice, unknown).await.0, StatusCode::NOT_FOUND);
    let (_, bobs) = upload(&app, &bob, "image/png", &png(20, 30)).await;
    let unlinked = json!({"media_id": bobs["id"], "track_id": "s1"});
    assert_eq!(call(&app, "POST", "/api/stories", &bob, unlinked).await.0, StatusCode::FORBIDDEN);
    let new = json!({"media_id": photo["id"], "layers": layers, "track_id": "s1"});
    let (status, story) = call(&app, "POST", "/api/stories", &alice, new).await;
    assert_eq!(status, StatusCode::OK, "{story}");
    assert_eq!((&story["layers"], &story["track"]["title"]), (&layers, &json!("Song")));
    assert_eq!(story["track"]["key"], json!(crate::music::track_key(&state, "s1")));
    let (_, reels) = call(&app, "GET", "/api/stories", &bob, Value::Null).await;
    let seen = &reels[0]["stories"][0];
    assert_eq!((&seen["layers"], &seen["track"]["artist"]), (&layers, &json!("Artist")));
    let story_id = story["id"].as_i64().unwrap();
    assert_eq!(row_count(&state, "SELECT COUNT(*) FROM layer_media WHERE story_id = ?", story_id).await, 1);

    // Friends may save a sticker of a live story; strangers may not.
    let (status, saved) = add_sticker(&app, &bob, &art["id"]).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(add_sticker(&app, &eve, &art["id"]).await.0, StatusCode::BAD_REQUEST);

    // A reshare from the archive brings the layers and the song along.
    crate::stories::expire(&state, story["expires_at"].as_i64().unwrap() + 1).await.unwrap();
    let (status, reshared) = call(&app, "POST", &format!("/api/stories/{story_id}/reshare"), &alice, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{reshared}");
    assert_eq!((&reshared["layers"], &reshared["track"]["id"]), (&layers, &json!("s1")));
    let reshare_id = reshared["id"].as_i64().unwrap();
    assert_eq!(row_count(&state, "SELECT COUNT(*) FROM layer_media WHERE story_id = ?", reshare_id).await, 1);
    let (_, arch) = call(&app, "GET", "/api/stories/archive", &alice, Value::Null).await;
    assert_eq!(arch["stories"][0]["track"]["title"], "Song");

    // A note with a song, and a reply quoting it.
    let (status, entry) = put_note(&app, &alice, json!({"text": "", "track_id": "s1"})).await;
    assert_eq!(status, StatusCode::OK, "{entry}");
    assert_eq!((&entry["note"]["track"]["title"], &entry["note"]["text"]), (&json!("Song"), &json!("")));
    assert_eq!(put_note(&app, &alice, json!({"text": "", "track_id": "zz"})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(put_note(&app, &bob, json!({"text": "", "track_id": "s1"})).await.0, StatusCode::FORBIDDEN);
    let (status, reply) = say(&app, &bob, &chat, json!({"body": "J'adore", "note_user_id": alice_id})).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["note"]["track"], "Song — Artist");
    assert_eq!(notes_of(&app, &bob).await[0]["note"]["track"]["key"], json!(crate::music::track_key(&state, "s1")));
}

async fn upload_to(app: &Router, path: &str, token: &str, filename: &str, mime: &str, data: &[u8]) -> (StatusCode, Value) {
    let mut body = format!(
        "--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {mime}\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(data);
    body.extend_from_slice(b"\r\n--B--\r\n");
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "multipart/form-data; boundary=B")
        .body(Body::from(body))
        .unwrap();
    let (status, bytes) = send(app, request).await;
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn temp_files_chunked_upload_expiry_and_quota_isolation() {
    let state = app_state("", "").await; // user_quota = 1500 bytes, temp_quota = 5_000_000 bytes
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();

    // 3000-byte temp file exceeds alice's 1500-byte user_quota, proving temp files do NOT use user media quota.
    let payload: Vec<u8> = (0..3000).map(|i| (i % 251) as u8).collect();
    let (status, init) = call(
        &app,
        "POST",
        "/api/temp-files/init",
        &alice,
        json!({"name": "big-archive.zip", "mime": "application/zip", "size": payload.len()}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{init}");
    let tf_id = init["id"].as_str().unwrap().to_string();

    // Bad offset rejected; valid 2 chunks accepted.
    let bad_chunk = Request::builder()
        .method("POST")
        .uri(format!("/api/temp-files/{tf_id}/chunk?offset=10"))
        .header("authorization", format!("Bearer {alice}"))
        .body(Body::from(payload[..1000].to_vec()))
        .unwrap();
    assert_eq!(send(&app, bad_chunk).await.0, StatusCode::BAD_REQUEST);

    for (offset, slice) in [(0, &payload[..1500]), (1500, &payload[1500..])] {
        let req = Request::builder()
            .method("POST")
            .uri(format!("/api/temp-files/{tf_id}/chunk?offset={offset}"))
            .header("authorization", format!("Bearer {alice}"))
            .body(Body::from(slice.to_vec()))
            .unwrap();
        let (st, res) = send(&app, req).await;
        assert_eq!(st, StatusCode::OK, "{}", String::from_utf8_lossy(&res));
    }

    let (status, finished) = call(&app, "POST", &format!("/api/temp-files/{tf_id}/finish"), &alice, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{finished}");
    assert_eq!(finished["size"], 3000);
    assert_eq!(finished["expired"], false);

    // Normal media quota is still untouched (1500 bytes remaining).
    assert_eq!(crate::media::remaining(&state, alice_id).await.unwrap(), 1500);

    // Attach to a message and download.
    let (status, sent) = say(&app, &alice, &chat, json!({"body": "", "temp_file_id": tf_id})).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent["temp_file"]["name"], "big-archive.zip");
    let dl = Request::builder().uri(format!("/api/temp-files/{tf_id}")).body(Body::empty()).unwrap();
    let (dl_status, dl_bytes) = send(&app, dl).await;
    assert_eq!(dl_status, StatusCode::OK);
    assert_eq!(dl_bytes, payload);

    // Simulate 24h expiry and run cleanup: file is deleted, download 404s, history preserves filename + expired=true.
    sqlx::query("UPDATE temp_files SET expires_at = 1 WHERE id = ?")
        .bind(&tf_id)
        .execute(&state.db)
        .await
        .unwrap();
    crate::temp_files::cleanup(&state).await.unwrap();
    let dl_after = Request::builder().uri(format!("/api/temp-files/{tf_id}")).body(Body::empty()).unwrap();
    assert_eq!(send(&app, dl_after).await.0, StatusCode::NOT_FOUND);
    assert!(!state.config.data_dir.join("temp_files").join(&tf_id).exists());
    let hist = history(&app, &bob, &chat).await;
    assert_eq!(hist[0]["temp_file"]["name"], "big-archive.zip");
    assert_eq!(hist[0]["temp_file"]["size"], 3000);
    assert_eq!(hist[0]["temp_file"]["expired"], true);
}

#[tokio::test]
async fn custom_font_profile_customization_and_guestbook() {
    let state = roomy_state(&fake_services().await).await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, _bob_id) = account(&app, "bob").await;
    let (eve, _) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;

    // Custom .ttf font upload: invalid rejected, valid TTF accepted & protected by media::in_use.
    assert_eq!(upload_to(&app, "/api/me/font", &alice, "bad.ttf", "font/ttf", b"nope").await.0, StatusCode::BAD_REQUEST);
    let ttf_bytes = b"\x00\x01\x00\x00dummy-ttf-data";
    let (st, font_media) = upload_to(&app, "/api/me/font", &alice, "cool.ttf", "font/ttf", ttf_bytes).await;
    assert_eq!(st, StatusCode::OK, "{font_media}");
    let font_id = font_media["id"].as_str().unwrap().to_string();

    // Custom anthem .mp3 upload & sticker for scrapbook.
    assert_eq!(upload_to(&app, "/api/me/anthem-audio", &alice, "bad.mp3", "audio/mpeg", b"notmp3").await.0, StatusCode::BAD_REQUEST);
    let (st, anthem_media) = upload_to(&app, "/api/me/anthem-audio", &alice, "song.mp3", "audio/mpeg", b"ID3\x03\x00test").await;
    assert_eq!(st, StatusCode::OK, "{anthem_media}");
    let anthem_id = anthem_media["id"].as_str().unwrap().to_string();
    let (_, sticker_media) = upload(&app, &alice, "image/png", &png(16, 16)).await;
    assert_eq!(add_sticker(&app, &alice, &sticker_media["id"]).await.0, StatusCode::OK);

    // Reject javascript: link or invalid hex in ProfileCustom.
    let bad_custom = json!({
        "display_name": "Alice",
        "custom": { "links": [{ "label": "X", "url": "javascript:alert(1)" }] }
    });
    assert_eq!(call(&app, "PUT", "/api/me", &alice, bad_custom).await.0, StatusCode::BAD_REQUEST);

    // Full 10-feature ProfileCustom round-trip.
    let good_profile = json!({
        "display_name": "Alice",
        "bio": "**Hello** *world* https://example.com",
        "name_color": "#6c4cf1",
        "name_font_media": font_id,
        "custom": {
            "card_bg": "#111122",
            "card_bg_2": "#221133",
            "card_bg_3": "#112233",
            "card_angle": 120,
            "card_surface": "#1c1c2e",
            "card_text": "#f5f5fa",
            "card_accent": "#ec4899",
            "banner_tint": true,
            "name_effect": "neon",
            "name_color_2": "#ec4899",
            "avatar_frame": "neon-spin",
            "avatar_frame_color": "#00f0ff",
            "avatar_shape": "hexagon",
            "particles": "sakura",
            "particles_color": "#f9a8d4",
            "card_style": "glass",
            "banner_effect": "scanlines",
            "anthem": { "kind": "audio", "media_id": anthem_id, "title": "My Jam", "artist": "Alice", "start": 0 },
            "anthem_autoplay": true,
            "stickers": [{ "media_id": sticker_media["id"], "x": 0.5, "y": 0.5, "scale": 1.2, "rotation": -10.0 }],
            "status_emoji": "🌸",
            "status_text": "Coding in Rust",
            "pronouns": "elle",
            "badges": [{ "icon": "⚡", "label": "Rustacean", "color": "#f59e0b" }],
            "links": [{ "label": "GitHub", "url": "https://github.com/alice" }],
            "guestbook_enabled": true
        }
    });
    let (st, updated_user) = call(&app, "PUT", "/api/me", &alice, good_profile).await;
    assert_eq!(st, StatusCode::OK, "{updated_user}");
    assert_eq!(updated_user["name_font_media"], json!(font_id));
    assert_eq!(updated_user["name_effect"], "neon");
    assert_eq!(updated_user["avatar_frame"], "neon-spin");
    assert_eq!(updated_user["avatar_shape"], "hexagon");
    assert_eq!(updated_user["status_emoji"], "🌸");

    assert!(crate::media::in_use(&state, &font_id).await.unwrap());
    assert!(crate::media::in_use(&state, &anthem_id).await.unwrap());

    let (st, prof) = call(&app, "GET", &format!("/api/users/{alice_id}"), &bob, Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{prof}");
    assert_eq!(prof["custom"]["card_style"], "glass");
    assert_eq!(prof["custom"]["particles"], "sakura");
    assert_eq!(prof["custom"]["badges"][0]["label"], "Rustacean");
    assert_eq!(prof["custom"]["links"][0]["url"], "https://github.com/alice");

    // Guestbook: friend signs, stranger rejected, unauthorized delete rejected, owner deletes.
    let gb_url = format!("/api/users/{alice_id}/guestbook");
    let (st, entry) = call(&app, "POST", &gb_url, &bob, json!({"body": "Super profil !"})).await;
    assert_eq!(st, StatusCode::OK, "{entry}");
    assert_eq!(call(&app, "POST", &gb_url, &eve, json!({"body": "Coucou"})).await.0, StatusCode::NOT_FOUND);
    let entry_id = entry["id"].as_i64().unwrap();
    let (_, list) = call(&app, "GET", &gb_url, &bob, Value::Null).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(call(&app, "DELETE", &format!("{gb_url}/{entry_id}"), &eve, Value::Null).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "DELETE", &format!("{gb_url}/{entry_id}"), &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
}

async fn media_exists(state: &state::AppState, id: &str) -> bool {
    sqlx::query("SELECT 1 FROM media WHERE id = ?").bind(id).fetch_optional(&state.db).await.unwrap().is_some()
}

#[tokio::test]
async fn profile_card_font_bundled_uploaded_and_cleanup() {
    let state = roomy_state(&fake_services().await).await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, _) = account(&app, "bob").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    let put = |body: Value| {
        let app = app.clone();
        let alice = alice.clone();
        async move { call(&app, "PUT", "/api/me", &alice, body).await }
    };

    // Bundled profile font: set, seen by friends, unknown ids refused, cleared with "".
    let (st, me) = put(json!({"display_name": "Alice", "profile_font": "lora"})).await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["profile_font"], "lora");
    let (_, prof) = call(&app, "GET", &format!("/api/users/{alice_id}"), &bob, Value::Null).await;
    assert_eq!(prof["user"]["profile_font"], "lora");
    assert_eq!(put(json!({"display_name": "Alice", "profile_font": "comic-sans"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(
        put(json!({"display_name": "Alice", "profile_font": "profile"})).await.0,
        StatusCode::BAD_REQUEST,
        "the profile font cannot be the reserved name value"
    );
    // The name can follow the profile font; other unknown name fonts stay refused.
    let (st, me) = put(json!({"display_name": "Alice", "name_font": "profile"})).await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["name_font"], "profile");
    assert_eq!(me["profile_font"], "lora", "absent fields keep the profile font");
    assert_eq!(put(json!({"display_name": "Alice", "name_font": "nope"})).await.0, StatusCode::BAD_REQUEST);
    let (_, me) = put(json!({"display_name": "Alice", "profile_font": ""})).await;
    assert_eq!(me["profile_font"], "");

    // Uploaded profile font: only one's own font media.
    let (_, png_media) = upload(&app, &alice, "image/png", &png(8, 8)).await;
    let refused = put(json!({"display_name": "Alice", "profile_font_media": png_media["id"]})).await;
    assert_eq!(refused.0, StatusCode::BAD_REQUEST, "{}", refused.1);
    let (_, bobs_font) = upload_to(&app, "/api/me/font", &bob, "b.ttf", "font/ttf", b"\x00\x01\x00\x00bob-font").await;
    let refused = put(json!({"display_name": "Alice", "profile_font_media": bobs_font["id"]})).await;
    assert_eq!(refused.0, StatusCode::BAD_REQUEST, "{}", refused.1);
    let (st, font) = upload_to(&app, "/api/me/font", &alice, "card.otf", "font/otf", b"OTTOcard-font").await;
    assert_eq!(st, StatusCode::OK, "{font}");
    let font_id = font["id"].as_str().unwrap().to_string();
    let (st, me) = put(json!({"display_name": "Alice", "profile_font": "caveat", "profile_font_media": font_id})).await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["profile_font_media"], json!(font_id));
    assert_eq!(me["profile_font"], "caveat");
    let (_, prof) = call(&app, "GET", &format!("/api/users/{alice_id}"), &bob, Value::Null).await;
    assert_eq!(prof["user"]["profile_font_media"], json!(font_id));

    // In use while set: an old client's save (no font fields) and the hourly cleanup keep it.
    let (_, me) = put(json!({"display_name": "Alice 2"})).await;
    assert_eq!(me["profile_font_media"], json!(font_id));
    assert!(crate::media::in_use(&state, &font_id).await.unwrap());
    age_and_clean(&state, &json!(font_id)).await;
    assert!(media_exists(&state, &font_id).await);

    // Removed: the file goes with it.
    let (st, me) = put(json!({"display_name": "Alice", "remove_profile_font_media": true})).await;
    assert_eq!(st, StatusCode::OK, "{me}");
    assert_eq!(me["profile_font_media"], Value::Null);
    assert_eq!(me["profile_font"], "caveat", "the bundled choice stays");
    assert!(!media_exists(&state, &font_id).await);
    assert_eq!(file_status(&app, &json!(font_id)).await, StatusCode::NOT_FOUND);

    // Replaced: the previous upload is discarded; account deletion removes the current one.
    let (_, first) = upload_to(&app, "/api/me/font", &alice, "a.woff2", "font/woff2", b"wOF2first").await;
    let (_, second) = upload_to(&app, "/api/me/font", &alice, "b.woff2", "font/woff2", b"wOF2second").await;
    let first_id = first["id"].as_str().unwrap().to_string();
    let second_id = second["id"].as_str().unwrap().to_string();
    assert_eq!(put(json!({"display_name": "Alice", "profile_font_media": first_id})).await.0, StatusCode::OK);
    assert_eq!(put(json!({"display_name": "Alice", "profile_font_media": second_id})).await.0, StatusCode::OK);
    assert!(!media_exists(&state, &first_id).await);
    assert!(media_exists(&state, &second_id).await);
    let right = json!({"password": "motdepasse"});
    assert_eq!(call(&app, "POST", "/api/account/delete", &alice, right).await.0, StatusCode::NO_CONTENT);
    assert!(!media_exists(&state, &second_id).await);
}

/// The conversation as listed for `token`.
async fn listed(app: &Router, token: &str, conversation: &Value) -> Value {
    let (_, list) = call(app, "GET", "/api/conversations", token, Value::Null).await;
    list.as_array().unwrap().iter().find(|c| c["id"] == *conversation).cloned().unwrap_or(Value::Null)
}

#[tokio::test]
async fn adding_members_writes_system_lines() {
    let state = app_state("", "").await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, eve_id) = account(&app, "eve").await;
    let (dan, dan_id) = account(&app, "dan").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    befriend(&app, &alice, alice_id, &eve, "eve").await;
    let group = json!({"member_ids": [bob_id], "name": "Club"});
    let (_, created) = call(&app, "POST", "/api/conversations", &alice, group).await;
    let chat = created["id"].clone();
    let url = format!("/api/conversations/{chat}/members");
    say(&app, &alice, &chat, json!({"body": "avant"})).await;

    // Refusals: strangers, non-friends, nothing new, one-to-one conversations.
    assert_eq!(call(&app, "POST", &url, &dan, json!({"user_ids": [eve_id]})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "POST", &url, &alice, json!({"user_ids": [dan_id]})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "POST", &url, &bob, json!({"user_ids": [eve_id]})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "POST", &url, &alice, json!({"user_ids": []})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "POST", &url, &alice, json!({"user_ids": [bob_id, alice_id]})).await.0, StatusCode::BAD_REQUEST);
    let direct_chat = direct(&app, &alice, bob_id).await.1["id"].clone();
    let direct_url = format!("/api/conversations/{direct_chat}/members");
    assert_eq!(call(&app, "POST", &direct_url, &alice, json!({"user_ids": [eve_id]})).await.0, StatusCode::BAD_REQUEST);

    // A blocked friend cannot be added.
    befriend(&app, &alice, alice_id, &dan, "dan").await;
    call(&app, "PUT", &format!("/api/blocks/{dan_id}"), &alice, Value::Null).await;
    assert_eq!(call(&app, "POST", &url, &alice, json!({"user_ids": [dan_id]})).await.0, StatusCode::FORBIDDEN);

    // Adding works; duplicates and members are skipped; everyone hears about it.
    let mut eve_events = listen(&state, eve_id);
    let mut bob_events = listen(&state, bob_id);
    let (status, line) = call(&app, "POST", &url, &alice, json!({"user_ids": [eve_id, eve_id, bob_id]})).await;
    assert_eq!(status, StatusCode::OK, "{line}");
    assert_eq!(line["system"]["kind"], "added");
    assert_eq!(line["system"]["users"].as_array().unwrap().len(), 1);
    assert_eq!(line["system"]["users"][0]["id"], eve_id);
    assert_eq!(line["sender"]["id"], alice_id);
    assert_eq!(line["body"], "");
    for events in [drain(&mut eve_events), drain(&mut bob_events)] {
        assert!(events.iter().any(|e| matches!(e, proto::ServerEvent::Conversation { .. })));
        assert!(events
            .iter()
            .any(|e| matches!(e, proto::ServerEvent::Message { message } if message.system.is_some())));
    }
    // No unread backlog for the newcomer; the system line is nobody's unread, and it is
    // the last message in the list.
    let seen = listed(&app, &eve, &chat).await;
    assert_eq!(seen["unread"], 0);
    assert_eq!(seen["members"].as_array().unwrap().len(), 3);
    assert_eq!(seen["last_message"]["system"]["kind"], "added");
    assert_eq!(listed(&app, &bob, &chat).await["unread"], 1, "only the real message counts");
    assert_eq!(history(&app, &eve, &chat).await.as_array().unwrap().len(), 2, "history stays readable");
    assert_eq!(say(&app, &eve, &chat, json!({"body": "salut"})).await.0, StatusCode::OK);

    // System lines cannot be answered, edited, reacted to, deleted or pinned.
    let line_id = line["id"].clone();
    let reply = json!({"body": "x", "reply_to": line_id});
    assert_eq!(say(&app, &bob, &chat, reply).await.0, StatusCode::BAD_REQUEST);
    let own = format!("/api/messages/{line_id}");
    assert_eq!(call(&app, "PUT", &own, &alice, json!({"body": "x"})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "DELETE", &own, &alice, Value::Null).await.0, StatusCode::BAD_REQUEST);
    let react = format!("/api/messages/{line_id}/reaction");
    assert_eq!(call(&app, "PUT", &react, &bob, json!({"emoji": "\u{2764}\u{fe0f}"})).await.0, StatusCode::BAD_REQUEST);
    let pin = format!("/api/conversations/{chat}/pin");
    assert_eq!(call(&app, "PUT", &pin, &bob, json!({"message_id": line_id})).await.0, StatusCode::BAD_REQUEST);

    // Leaving leaves a line for those who stay, none when the group disappears.
    let leave = format!("/api/conversations/{chat}/leave");
    assert_eq!(call(&app, "POST", &leave, &bob, Value::Null).await.0, StatusCode::NO_CONTENT);
    let last = history(&app, &alice, &chat).await.as_array().unwrap().last().cloned().unwrap();
    assert_eq!((last["system"]["kind"].as_str(), &last["sender"]["id"]), (Some("left"), &json!(bob_id)));
    assert_eq!(listed(&app, &alice, &chat).await["unread"], 1, "eve's message, not the lines");
    call(&app, "POST", &leave, &eve, Value::Null).await;
    assert_eq!(call(&app, "POST", &leave, &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
    assert_eq!(row_count(&state, "SELECT COUNT(*) FROM messages WHERE conversation_id = ?", chat.as_i64().unwrap()).await, 0);
}

#[tokio::test]
async fn pinning_messages() {
    let state = app_state("", "").await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, eve_id) = account(&app, "eve").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    befriend(&app, &alice, alice_id, &eve, "eve").await;
    let chat = direct(&app, &alice, bob_id).await.1["id"].clone();
    let other = direct(&app, &alice, eve_id).await.1["id"].clone();
    let (_, first) = say(&app, &alice, &chat, json!({"body": "un"})).await;
    let (_, second) = say(&app, &bob, &chat, json!({"body": "deux"})).await;
    let (_, foreign) = say(&app, &alice, &other, json!({"body": "ailleurs"})).await;
    let pin = format!("/api/conversations/{chat}/pin");

    assert!(listed(&app, &bob, &chat).await["pinned"].is_null());
    assert_eq!(call(&app, "PUT", &pin, &eve, json!({"message_id": first["id"]})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&app, "PUT", &pin, &alice, json!({"message_id": foreign["id"]})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(call(&app, "PUT", &pin, &alice, json!({"message_id": 9999})).await.0, StatusCode::BAD_REQUEST);

    // Any member pins; the pin replaces the previous one and leaves a line each time.
    let mut alice_events = listen(&state, alice_id);
    assert_eq!(call(&app, "PUT", &pin, &bob, json!({"message_id": first["id"]})).await.0, StatusCode::NO_CONTENT);
    assert!(drain(&mut alice_events).iter().any(|e| matches!(e, proto::ServerEvent::Conversation { .. })));
    let seen = listed(&app, &alice, &chat).await;
    assert_eq!(seen["pinned"]["message"]["id"], first["id"]);
    assert_eq!(seen["pinned"]["by"]["id"], bob_id);
    assert_eq!(seen["last_message"]["system"]["kind"], "pinned");
    assert_eq!(seen["last_message"]["system"]["message_id"], first["id"]);
    assert_eq!(seen["unread"], 1, "only bob's real message is unread for alice");
    assert_eq!(call(&app, "PUT", &pin, &alice, json!({"message_id": second["id"]})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(listed(&app, &bob, &chat).await["pinned"]["message"]["id"], second["id"]);
    let lines = history(&app, &bob, &chat).await.as_array().unwrap().len();
    assert_eq!(lines, 4);
    // Pinning the pinned message again is a no-op.
    assert_eq!(call(&app, "PUT", &pin, &alice, json!({"message_id": second["id"]})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(history(&app, &bob, &chat).await.as_array().unwrap().len(), lines);

    // Deleting the pinned message clears the pin without a line.
    let delete = format!("/api/messages/{}", second["id"]);
    assert_eq!(call(&app, "DELETE", &delete, &bob, Value::Null).await.0, StatusCode::NO_CONTENT);
    assert!(listed(&app, &alice, &chat).await["pinned"].is_null());
    assert_eq!(history(&app, &bob, &chat).await.as_array().unwrap().len(), lines);
    assert_eq!(call(&app, "PUT", &pin, &alice, json!({"message_id": second["id"]})).await.0, StatusCode::BAD_REQUEST, "deleted");

    // Unpinning writes a line once; a second time does nothing.
    call(&app, "PUT", &pin, &alice, json!({"message_id": first["id"]})).await;
    assert_eq!(call(&app, "PUT", &pin, &alice, json!({"message_id": null})).await.0, StatusCode::NO_CONTENT);
    assert!(listed(&app, &alice, &chat).await["pinned"].is_null());
    let after = history(&app, &alice, &chat).await;
    assert_eq!(after.as_array().unwrap().last().unwrap()["system"]["kind"], "unpinned");
    assert_eq!(call(&app, "PUT", &pin, &alice, json!({"message_id": null})).await.0, StatusCode::NO_CONTENT);
    assert_eq!(history(&app, &alice, &chat).await.as_array().unwrap().len(), after.as_array().unwrap().len());

    // A locked one-to-one conversation cannot be pinned in.
    call(&app, "DELETE", &format!("/api/friends/{bob_id}"), &alice, Value::Null).await;
    assert_eq!(call(&app, "PUT", &pin, &alice, json!({"message_id": first["id"]})).await.0, StatusCode::FORBIDDEN);
}
