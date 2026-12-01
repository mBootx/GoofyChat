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
    let ui_dir = data_dir.join("ui");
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
        min_app_version: String::new(),
        downtify_url: fake.into(),
        ui_dir,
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
    assert_eq!(refused["error"], "Choisissez une image JPEG, PNG, WebP ou GIF de 100 Mo au plus.");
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
    // 0.8.3: an animated GIF is a valid banner.
    assert_eq!(put(json!({"display_name": "Alice", "banner_id": gif["id"]})).await.0, StatusCode::OK);
    let refused = put(json!({"display_name": "Alice", "banner_id": theirs["id"]})).await;
    assert_eq!(refused.0, StatusCode::BAD_REQUEST);
    assert_eq!(refused.1["error"], "Choisissez une bannière JPEG, PNG, WebP ou GIF de 100 Mo au plus.");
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
    // E2EE columns: old conversations wait for their first epoch.
    let e2ee: Vec<(i64, Option<String>)> =
        sqlx::query_as("SELECT e2ee_epoch, delivery_hash FROM conversations").fetch_all(&db).await.unwrap();
    assert!(e2ee.iter().all(|c| c == &(0, None)));
    let reads: Vec<(i64,)> = sqlx::query_as("SELECT last_read_event FROM members").fetch_all(&db).await.unwrap();
    assert!(reads.iter().all(|r| r.0 == 0));
    sqlx::query("SELECT device_id FROM sessions").fetch_all(&db).await.unwrap();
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
        // Downtify.
        .route("/api/songs/search", get(|Query(q): Q| async move {
            let query = q.get("query").cloned().unwrap_or_default();
            axum::Json(json!([
                {"song_id": "x1", "name": "Song", "artists": ["Artist", "Guest"], "album_name": "Album",
                 "cover_url": "https://img.test/c.jpg", "duration": 213, "url": "https://music.youtube.com/watch?v=x1",
                 "query": query},
                {"song_id": "x2", "name": "Bad", "artists": ["X"], "url": "javascript:alert(1)"},
            ]))
        }))
        .route("/api/download/url", post(|| async { axum::Json(json!({"ok": true})) }))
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
async fn downtify_search_and_download() {
    let state = app_state("", &fake_services().await).await;
    let app = api::router(state.clone());
    let (alice, _) = account(&app, "alice").await;
    let (bob, _) = account(&app, "bob").await;

    assert_eq!(call(&app, "GET", "/api/downtify/search?q=song", &alice, Value::Null).await.0, StatusCode::FORBIDDEN, "goofysound not linked");
    let right = json!({"username": "alice", "password": "pw"});
    assert_eq!(call(&app, "POST", "/api/links/navidrome", &alice, right).await.0, StatusCode::OK);

    let (status, found) = call(&app, "GET", "/api/downtify/search?q=song", &alice, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(found.as_array().unwrap().len(), 1, "unsafe urls are dropped: {found}");
    assert_eq!((&found[0]["title"], &found[0]["artist"]), (&json!("Song"), &json!("Artist, Guest")));

    let bad = json!({"url": "https://evil.test/x", "title": "Song", "artist": "Artist"});
    assert_eq!(call(&app, "POST", "/api/downtify/download", &alice, bad).await.0, StatusCode::BAD_REQUEST);
    let body = json!({"url": found[0]["url"], "title": "Song", "artist": "Artist, Guest"});
    let (status, job) = call(&app, "POST", "/api/downtify/download", &alice, body).await;
    assert_eq!((status, &job["state"]), (StatusCode::OK, &json!("pending")));
    let path = format!("/api/downtify/jobs/{}", job["id"].as_str().unwrap());
    assert_eq!(call(&app, "GET", &path, &bob, Value::Null).await.0, StatusCode::NOT_FOUND, "someone else's job");
    let mut done = Value::Null;
    for _ in 0..50 {
        done = call(&app, "GET", &path, &alice, Value::Null).await.1;
        if done["state"] != "pending" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // The fake library already has "Song" by "Artist": it is found without waiting.
    assert_eq!((&done["state"], &done["track"]["id"]), (&json!("done"), &json!("s1")), "{done}");
}

/// The call signals (action, sender, `to`) received since the last look.
fn calls_seen(rx: &mut tokio::sync::mpsc::Receiver<proto::ServerEvent>) -> Vec<(proto::CallAction, i64, String)> {
    drain(rx)
        .into_iter()
        .filter_map(|e| match e {
            proto::ServerEvent::Call { from, signal } => {
                assert!(signal.group, "group signals are marked");
                Some((signal.action, from.id, signal.call_id))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn group_calls_are_a_mesh() {
    use proto::{CallAction as A, CallSignal};
    let state = app_state("", "").await;
    let app = api::router(state.clone());
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (eve, eve_id) = account(&app, "eve").await;
    let (dan, dan_id) = account(&app, "dan").await;
    befriend(&app, &alice, alice_id, &bob, "bob").await;
    befriend(&app, &alice, alice_id, &eve, "eve").await;
    befriend(&app, &alice, alice_id, &dan, "dan").await;
    let (status, group) =
        call(&app, "POST", "/api/conversations", &alice, json!({"member_ids": [bob_id, eve_id, dan_id], "name": "Club"})).await;
    assert_eq!(status, StatusCode::OK);
    let conv = group["id"].as_i64().unwrap();
    let user = |token: String| {
        let state = state.clone();
        async move { crate::auth::user_for_token(&state, &token).await.unwrap() }
    };
    let (a, b, e, d) = (user(alice).await, user(bob).await, user(eve).await, user(dan).await);
    let mut rx: Vec<_> = [alice_id, bob_id, eve_id, dan_id].iter().map(|&id| listen(&state, id)).collect();
    // 0.8.1: what Dan's "Rejoindre" bar is told.
    let mut dan_bar = listen(&state, dan_id);
    // 0.8.2: the end of a call, for its line in the chat.
    let mut dan_end = listen(&state, dan_id);
    let bar = |rx: &mut tokio::sync::mpsc::Receiver<proto::ServerEvent>| -> Vec<Option<Vec<i64>>> {
        drain(rx)
            .into_iter()
            .filter_map(|e| match e {
                proto::ServerEvent::GroupCall { conversation_id, call, .. } if conversation_id == conv => {
                    Some(call.map(|c| c.participants))
                }
                _ => None,
            })
            .collect()
    };
    let ends = |rx: &mut tokio::sync::mpsc::Receiver<proto::ServerEvent>| -> Vec<proto::GroupCallEnded> {
        drain(rx)
            .into_iter()
            .filter_map(|e| match e {
                proto::ServerEvent::GroupCall { conversation_id, ended, .. } if conversation_id == conv => ended,
                _ => None,
            })
            .collect()
    };
    let sig = |id: &str, action, to: Option<i64>| CallSignal {
        call_id: id.into(), conversation_id: conv, action, video: false, payload: Value::Null, to, group: false,
    };
    let mut seen = |i: usize| calls_seen(&mut rx[i]);

    // Alice starts: everyone else rings.
    crate::ws::relay(&state, &a, sig("c1", A::Invite, None)).await;
    assert!(seen(0).is_empty());
    for i in 1..4 {
        assert_eq!(seen(i), vec![(A::Invite, alice_id, "c1".to_string())]);
    }
    assert_eq!(bar(&mut dan_bar), vec![Some(vec![alice_id])]);
    // Calling again while a call is on: Bob is told to join that one.
    crate::ws::relay(&state, &b, sig("c2", A::Invite, None)).await;
    assert_eq!(seen(1), vec![(A::Invite, bob_id, "c1".to_string())]);
    assert!(seen(0).is_empty() && seen(2).is_empty());

    // Joining: the ones already in hear of it (and offer), the joiner's devices too.
    crate::ws::relay(&state, &b, sig("c1", A::Accept, None)).await;
    assert_eq!(seen(0), vec![(A::Accept, bob_id, "c1".to_string())]);
    assert_eq!(seen(1).len(), 1);
    crate::ws::relay(&state, &e, sig("c1", A::Accept, None)).await;
    assert_eq!(seen(0).len(), 1);
    assert_eq!(seen(1), vec![(A::Accept, eve_id, "c1".to_string())]);
    seen(2);
    assert_eq!(bar(&mut dan_bar).last(), Some(&Some(vec![alice_id, bob_id, eve_id])));

    // Plaintext SDP offers, answers, ICE candidates and screen ids are never relayed by the
    // server (E2EE step 5: they travel end-to-end as Olm to-device messages).
    crate::ws::relay(&state, &a, sig("c1", A::Offer, Some(eve_id))).await;
    crate::ws::relay(&state, &e, sig("c1", A::Answer, Some(alice_id))).await;
    crate::ws::relay(&state, &a, sig("c1", A::Ice, Some(eve_id))).await;
    crate::ws::relay(&state, &a, sig("c1", A::Screen, Some(eve_id))).await;
    assert!(seen(0).is_empty() && seen(1).is_empty() && seen(2).is_empty() && seen(3).is_empty());

    // A refusal stays on the user's own devices.
    crate::ws::relay(&state, &d, sig("c1", A::Reject, None)).await;
    assert_eq!(seen(3).len(), 1);
    assert!(seen(0).is_empty());

    // 0.8.1: someone in the call rings Dan again, him only; someone outside cannot.
    crate::ws::relay(&state, &e, sig("c1", A::Invite, Some(dan_id))).await;
    assert_eq!(seen(3), vec![(A::Invite, eve_id, "c1".to_string())]);
    assert!(seen(0).is_empty() && seen(1).is_empty());
    crate::ws::relay(&state, &d, sig("c1", A::Invite, Some(alice_id))).await;
    assert!(seen(0).is_empty(), "Dan is not in the call: he cannot ring anyone");

    // Leaving: the others hear of it; the last one out stops the ringing everywhere.
    crate::ws::relay(&state, &b, sig("c1", A::Hangup, None)).await;
    assert_eq!(seen(0), vec![(A::Hangup, bob_id, "c1".to_string())]);
    assert_eq!(seen(2).len(), 1);
    assert!(seen(3).is_empty());
    crate::ws::relay(&state, &a, sig("c1", A::Hangup, None)).await;
    assert_eq!(seen(2).len(), 1);
    crate::ws::relay(&state, &e, sig("c1", A::Hangup, None)).await;
    for i in [0, 1, 3] {
        assert_eq!(seen(i), vec![(A::Hangup, eve_id, "c1".to_string())]);
    }
    assert!(state.group_calls.lock().unwrap().is_empty());
    assert_eq!(bar(&mut dan_bar).last(), Some(&None), "the bar goes when the call ends");
    // 0.8.2: one summary, once; the last one out writes the call line.
    let summary = ends(&mut dan_end);
    assert_eq!(summary.len(), 1);
    assert_eq!((summary[0].call_id.as_str(), summary[0].people, summary[0].last), ("c1", 3, eve_id));
    assert!(summary[0].ended_at >= summary[0].since);

    // Joining an ended call says so.
    crate::ws::relay(&state, &d, sig("c1", A::Accept, None)).await;
    assert_eq!(seen(3), vec![(A::Hangup, dan_id, "c1".to_string())]);

    // A full call refuses newcomers.
    crate::ws::relay(&state, &a, sig("c3", A::Invite, None)).await;
    state.group_calls.lock().unwrap().get_mut(&conv).unwrap().participants.extend(1000..1007);
    for i in 0..4 {
        seen(i);
    }
    crate::ws::relay(&state, &d, sig("c3", A::Accept, None)).await;
    assert_eq!(seen(3), vec![(A::Reject, dan_id, "c3".to_string())]);

    // A user whose last device went leaves the call.
    state.group_calls.lock().unwrap().get_mut(&conv).unwrap().participants.retain(|&p| p < 1000);
    crate::ws::relay(&state, &b, sig("c3", A::Accept, None)).await;
    seen(0);
    seen(1);
    crate::ws::leave_group_calls(&state, &b).await;
    assert_eq!(seen(0), vec![(A::Hangup, bob_id, "c3".to_string())]);
    assert_eq!(state.group_calls.lock().unwrap()[&conv].participants, vec![alice_id]);
    // The last one dropping off: the line falls to the last who hung up (none here).
    ends(&mut dan_end);
    crate::ws::leave_group_calls(&state, &a).await;
    assert!(state.group_calls.lock().unwrap().is_empty());
    assert!(ends(&mut dan_end).is_empty(), "nobody online to write the line");
}

#[test]
fn custom_particles_and_frames_are_validated() {
    use proto::{CustomFrame, CustomParticles, ProfileCustom};
    let mut c = ProfileCustom { particles: "custom".into(), ..Default::default() };
    assert!(c.validate().is_err(), "custom particles need a design");
    c.custom_particles = Some(CustomParticles { colors: vec!["#FF00AA".into()], ..Default::default() });
    c.avatar_frame = "custom".into();
    c.custom_frame = Some(CustomFrame::default());
    assert!(c.validate().is_ok());
    assert_eq!(c.custom_particles.as_ref().unwrap().colors, vec!["#ff00aa".to_string()], "colors are normalized");
    let bad = [
        CustomParticles { count: 200, ..Default::default() },
        CustomParticles { shape: "emoji".into(), emoji: String::new(), ..Default::default() },
        CustomParticles { colors: vec!["red".into()], ..Default::default() },
        CustomParticles { direction: "sideways".into(), ..Default::default() },
    ];
    for p in bad {
        let mut c = ProfileCustom { custom_particles: Some(p), ..Default::default() };
        assert!(c.validate().is_err());
    }
    let mut c = ProfileCustom { custom_frame: Some(CustomFrame { colors: vec![], ..Default::default() }), ..Default::default() };
    assert!(c.validate().is_err(), "a frame needs a color");
    let mut c = ProfileCustom { custom_frame: Some(CustomFrame { width: 30, ..Default::default() }), ..Default::default() };
    assert!(c.validate().is_err());
}

#[test]
fn downtify_matches_library_songs() {
    let track = |title: &str, artist: &str| proto::Track {
        id: title.into(), title: title.into(), artist: artist.into(), album: String::new(),
        duration: 0, has_cover: false, key: String::new(),
    };
    let found = vec![track("One More Time (Live)", "Daft Punk"), track("One More Time", "Daft Punk"), track("One More Time", "Other")];
    let best = crate::downtify::best_match(&found, "One More Time", "Daft Punk, Romanthony").unwrap();
    assert_eq!((best.title.as_str(), best.artist.as_str()), ("One More Time", "Daft Punk"));
    assert!(crate::downtify::best_match(&found, "Around the World", "Daft Punk").is_none());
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
    assert_eq!(refused["error"], "Un sticker est une image PNG ou WebP de 512 × 512 pixels et 100 Mo au plus.");
    let (_, sound) = upload(&app, &alice, "audio/ogg", b"ogg").await;
    assert_eq!(add_sticker(&app, &alice, &sound["id"]).await.0, StatusCode::BAD_REQUEST);
    // Too heavy (recorded size only; it then fills the test quota, so it comes last here).
    let (_, heavy) = upload(&app, &alice, "image/png", &png(8, 8)).await;
    sqlx::query("UPDATE media SET size = ? WHERE id = ?")
        .bind(proto::limits::STICKER_BYTES + 1)
        .bind(heavy["id"].as_str().unwrap())
        .execute(&state.db)
        .await
        .unwrap();
    assert_eq!(add_sticker(&app, &alice, &heavy["id"]).await.0, StatusCode::BAD_REQUEST);
    sqlx::query("UPDATE media SET size = 1 WHERE id = ?").bind(heavy["id"].as_str().unwrap()).execute(&state.db).await.unwrap();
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

/// E2EE (docs/plan-e2ee.md), driven with the app's real `crypto` crate.
mod e2ee {
    use super::*;
    use crate::auth::now_ms;
    use crypto::{
        group::{open_event, ConversationSecret, InboundGroup, OutboundGroup},
        identity::{random_token, PeerDevice, SignedDevice, UserIdentity},
        olm::{Device, Envelope, SignedOneTimeKey},
        sha256_hex,
    };

    struct Member {
        token: String,
        id: i64,
        identity: UserIdentity,
        device: Device,
    }

    /// An account with a master key and one published device (3 one-time keys and a
    /// fallback key).
    async fn member(app: &Router, name: &str) -> Member {
        let (token, id) = account(app, name).await;
        let identity = UserIdentity::generate();
        let mut device = Device::new(id);
        let master = json!({"public_key": identity.public_key()});
        assert_eq!(call(app, "PUT", "/api/keys/master", &token, master).await.0, StatusCode::NO_CONTENT);
        let one_time_keys = device.generate_one_time_keys(3);
        let fallback = device.generate_fallback_key();
        device.mark_published();
        let body = json!({
            "device": device.signed(&identity),
            "name": "Test",
            "one_time_keys": one_time_keys,
            "fallback_key": fallback,
        });
        let (status, count) = call(app, "POST", "/api/keys/devices", &token, body).await;
        assert_eq!(status, StatusCode::OK, "{count}");
        assert_eq!(count, json!({"one_time_keys": 3, "has_fallback": true}));
        Member { token, id, identity, device }
    }

    /// `of`'s device as `me` trusts it: through the server, checked against `of`'s master
    /// key (pinned out of band by the app; known here).
    async fn peer(app: &Router, me: &Member, of: &Member) -> PeerDevice {
        let url = format!("/api/users/{}/keys", of.id);
        let (status, keys) = call(app, "GET", &url, &me.token, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{keys}");
        assert_eq!(keys["master_key"], of.identity.public_key());
        let device: SignedDevice = serde_json::from_value(keys["devices"][0].clone()).unwrap();
        device.verify(of.id, &of.identity.public_key()).unwrap()
    }

    /// A request with exactly these headers (no session unless given).
    async fn anonymous(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let body = Body::from(if body.is_null() { String::new() } else { body.to_string() });
        let (status, bytes) = send(app, request.body(body).unwrap()).await;
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn upload_blob(app: &Router, token: &str, bytes: Vec<u8>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method("POST")
            .uri("/api/blobs")
            .header("authorization", format!("Bearer {token}"))
            .header("x-app-version", "0.7.0")
            .header("content-type", "application/octet-stream")
            .body(Body::from(bytes))
            .unwrap();
        let (status, body) = send(app, request).await;
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn entry(app: &Router, token: &str, id: i64) -> Value {
        let (_, list) = call(app, "GET", "/api/conversations", token, Value::Null).await;
        list.as_array().unwrap().iter().find(|c| c["id"] == id).cloned().unwrap()
    }

    fn delivery(secret: &ConversationSecret) -> Value {
        json!({"epoch": secret.epoch, "delivery_hash": secret.delivery_hash()})
    }

    #[tokio::test]
    async fn devices_keys_and_to_device() {
        let state = app_state("", "").await;
        let app = api::router(state.clone());
        let (eve, eve_id) = account(&app, "eve").await;
        let early = json!({"device": Device::new(eve_id).signed(&UserIdentity::generate())});
        let (status, _) = call(&app, "POST", "/api/keys/devices", &eve, early).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "no master key yet");

        let mut alice = member(&app, "alice").await;
        let mut bob = member(&app, "bob").await;
        befriend(&app, &alice.token, alice.id, &bob.token, "bob").await;

        // A device of someone else is refused.
        let foreign = json!({"device": Device::new(bob.id).signed(&alice.identity)});
        assert_eq!(call(&app, "POST", "/api/keys/devices", &alice.token, foreign).await.0, StatusCode::BAD_REQUEST);
        // The master key is set once; replacing it needs the password.
        let other = json!({"public_key": UserIdentity::generate().public_key()});
        assert_eq!(call(&app, "PUT", "/api/keys/master", &alice.token, other.clone()).await.0, StatusCode::CONFLICT);
        let mut replace = other.clone();
        replace["replace"] = json!(true);
        replace["password"] = json!("mauvais-mdp");
        assert_eq!(call(&app, "PUT", "/api/keys/master", &alice.token, replace).await.0, StatusCode::FORBIDDEN);
        let same = json!({"public_key": alice.identity.public_key()});
        assert_eq!(call(&app, "PUT", "/api/keys/master", &alice.token, same).await.0, StatusCode::NO_CONTENT);

        // Keys are for friends (and people sharing a conversation) only.
        let url = format!("/api/users/{}/keys", alice.id);
        assert_eq!(call(&app, "GET", &url, &eve, Value::Null).await.0, StatusCode::NOT_FOUND);
        let alice_peer = peer(&app, &bob, &alice).await;
        let bob_peer = peer(&app, &alice, &bob).await;

        // Bob claims one of Alice's one-time keys and opens an Olm session.
        let claim = json!({"devices": [{"user_id": alice.id, "device_id": alice.device.device_id()}]});
        let (status, claimed) = call(&app, "POST", "/api/keys/claim", &bob.token, claim.clone()).await;
        assert_eq!(status, StatusCode::OK, "{claimed}");
        assert_eq!(claimed[0]["fallback"], false);
        let key: SignedOneTimeKey = serde_json::from_value(claimed[0]["key"].clone()).unwrap();
        let (_, count) = call(&app, "GET", "/api/keys/one-time", &alice.token, Value::Null).await;
        assert_eq!(count["one_time_keys"], 2);
        let envelope = bob.device.encrypt_to(&alice_peer, Some(&key), b"bonjour").unwrap();
        let mut alice_events = listen(&state, alice.id);
        let message = json!({"messages": [
            {"user_id": alice.id, "device_id": alice.device.device_id(), "envelope": envelope}
        ]});
        assert_eq!(call(&app, "POST", "/api/to-device", &bob.token, message.clone()).await.0, StatusCode::NO_CONTENT);
        assert!(drain(&mut alice_events).iter().any(|e| matches!(e, proto::ServerEvent::ToDevice)));
        // Eve has no device (and is no friend): refused.
        assert_eq!(call(&app, "POST", "/api/to-device", &eve, message).await.0, StatusCode::BAD_REQUEST);

        // Alice fetches, decrypts, then acknowledges.
        let (status, inbox) = call(&app, "GET", "/api/to-device", &alice.token, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        assert_eq!(inbox.as_array().unwrap().len(), 1);
        assert_eq!(inbox[0]["sender_user"], bob.id);
        assert_eq!(inbox[0]["sender_device"], bob.device.device_id());
        let envelope: Envelope = serde_json::from_value(inbox[0]["envelope"].clone()).unwrap();
        assert_eq!(alice.device.decrypt(&envelope, &bob_peer).unwrap(), b"bonjour");
        let ack = format!("/api/to-device?after={}", inbox[0]["id"]);
        assert_eq!(call(&app, "GET", &ack, &alice.token, Value::Null).await.1, json!([]));
        assert_eq!(call(&app, "GET", "/api/to-device", &alice.token, Value::Null).await.1, json!([]));

        // Once the one-time keys run out, the fallback key is handed out.
        for _ in 0..2 {
            assert_eq!(call(&app, "POST", "/api/keys/claim", &bob.token, claim.clone()).await.1[0]["fallback"], false);
        }
        let (_, last) = call(&app, "POST", "/api/keys/claim", &bob.token, claim).await;
        assert_eq!(last[0]["fallback"], true);
        assert!(last[0]["key"].is_object());

        // Removing a device signs its sessions out and tells friends.
        let mut bob_events = listen(&state, bob.id);
        let url = format!("/api/keys/devices/{}", alice.device.device_id());
        assert_eq!(call(&app, "DELETE", &url, &alice.token, Value::Null).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "GET", "/api/me", &alice.token, Value::Null).await.0, StatusCode::UNAUTHORIZED);
        let told = drain(&mut bob_events);
        assert!(told.iter().any(|e| matches!(e, proto::ServerEvent::Devices { user_id } if *user_id == alice.id)));
        let (_, keys) = call(&app, "GET", &format!("/api/users/{}/keys", alice.id), &bob.token, Value::Null).await;
        assert_eq!(keys["devices"], json!([]));
    }

    #[tokio::test]
    async fn sealed_sender_events() {
        let state = app_state("", "").await;
        let app = api::router(state.clone());
        let alice = member(&app, "alice").await;
        let bob = member(&app, "bob").await;
        let (eve, _) = account(&app, "eve").await;
        befriend(&app, &alice.token, alice.id, &bob.token, "bob").await;
        let chat = direct(&app, &alice.token, bob.id).await.1["id"].as_i64().unwrap();
        let fresh = entry(&app, &bob.token, chat).await;
        assert_eq!((fresh["needs_rotation"].clone(), fresh["epoch"].clone()), (json!(true), json!(0)));

        // The first epoch: members only, exactly one step, first writer wins.
        let secret = ConversationSecret::generate(chat, 1);
        let url = format!("/api/conversations/{chat}/delivery");
        assert_eq!(call(&app, "PUT", &url, &eve, delivery(&secret)).await.0, StatusCode::NOT_FOUND);
        let skip = json!({"epoch": 2, "delivery_hash": secret.delivery_hash()});
        assert_eq!(call(&app, "PUT", &url, &alice.token, skip).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "PUT", &url, &alice.token, delivery(&secret)).await.0, StatusCode::NO_CONTENT);
        let late = ConversationSecret::generate(chat, 1);
        assert_eq!(call(&app, "PUT", &url, &bob.token, delivery(&late)).await.0, StatusCode::CONFLICT);
        assert_eq!(entry(&app, &bob.token, chat).await["needs_rotation"], false);

        // Alice posts with the delivery token only, no session.
        let mut group = OutboundGroup::new(chat, alice.id, alice.device.device_id(), now_ms());
        let mut bob_in = InboundGroup::from_room_key(&group.room_key(), &peer(&app, &bob, &alice).await).unwrap();
        let blob = crypto::b64(&group.encrypt(&secret, b"salut").unwrap());
        let delete_secret = random_token();
        let events = format!("/api/conversations/{chat}/events");
        let event = json!({"blob": blob, "delete_hash": sha256_hex(&delete_secret), "counts": true});
        let token = secret.delivery_token();
        let sealed = [("x-delivery-token", token.as_str())];
        assert_eq!(anonymous(&app, "POST", &events, &[], event.clone()).await.0, StatusCode::FORBIDDEN);
        let wrong = late.delivery_token();
        let (status, _) = anonymous(&app, "POST", &events, &[("x-delivery-token", &wrong)], event.clone()).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let mut bob_events = listen(&state, bob.id);
        let (status, posted) = anonymous(&app, "POST", &events, &sealed, event).await;
        assert_eq!(status, StatusCode::OK, "{posted}");
        let pushed = drain(&mut bob_events);
        assert!(pushed.iter().any(|e| matches!(e, proto::ServerEvent::Event { event } if event.blob == blob)));

        // Nothing stored says who wrote it.
        let columns: Vec<(String,)> =
            sqlx::query_as("SELECT name FROM pragma_table_info('events')").fetch_all(&state.db).await.unwrap();
        assert!(columns.iter().all(|(c,)| !c.contains("sender") && !c.contains("user")), "{columns:?}");

        // Members read it back; Bob's app learns the sender from inside the blob.
        let (_, list) = call(&app, "GET", &events, &bob.token, Value::Null).await;
        assert_eq!(list.as_array().unwrap().len(), 1);
        let stored = crypto::unb64(list[0]["blob"].as_str().unwrap()).unwrap();
        let read = bob_in.decrypt(&open_event(&secret, &stored).unwrap()).unwrap();
        assert_eq!((read.sender_user, read.body.as_slice()), (alice.id, &b"salut"[..]));
        assert_eq!(call(&app, "GET", &events, &eve, Value::Null).await.0, StatusCode::NOT_FOUND);

        // A blob sealed for another epoch is refused.
        let other_epoch = crypto::b64(&group.encrypt(&secret.rotate(), b"x").unwrap());
        let (status, _) = anonymous(&app, "POST", &events, &sealed, json!({"blob": other_epoch})).await;
        assert_eq!(status, StatusCode::CONFLICT);

        // Unread counts and read marks on events.
        let listed = entry(&app, &bob.token, chat).await;
        assert_eq!(listed["event_unread"], 1);
        assert_eq!(listed["last_event"]["id"], posted["id"]);
        let mut alice_events = listen(&state, alice.id);
        let read_url = format!("/api/conversations/{chat}/events/read");
        let mark = json!({"up_to": posted["id"]});
        assert_eq!(call(&app, "POST", &read_url, &bob.token, mark).await.0, StatusCode::NO_CONTENT);
        assert_eq!(entry(&app, &bob.token, chat).await["event_unread"], 0);
        assert!(drain(&mut alice_events).iter().any(|e| matches!(e, proto::ServerEvent::EventsRead { .. })));

        // Deleting needs the secret; the content is erased.
        let one = format!("/api/conversations/{chat}/events/{}", posted["id"]);
        let (status, _) = anonymous(&app, "DELETE", &one, &[("x-delete-secret", "devine")], Value::Null).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = anonymous(&app, "DELETE", &one, &[("x-delete-secret", &delete_secret)], Value::Null).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, list) = call(&app, "GET", &events, &bob.token, Value::Null).await;
        assert_eq!((list[0]["deleted"].clone(), list[0]["blob"].clone()), (json!(true), json!("")));

        // No longer friends: the conversation is locked, the token no longer posts.
        call(&app, "DELETE", &format!("/api/friends/{}", bob.id), &alice.token, Value::Null).await;
        let next = json!({"blob": crypto::b64(&group.encrypt(&secret, b"encore").unwrap())});
        assert_eq!(anonymous(&app, "POST", &events, &sealed, next).await.0, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn membership_changes_revoke_the_delivery_token() {
        let state = app_state("", "").await;
        let app = api::router(state.clone());
        let (alice, alice_id) = account(&app, "alice").await;
        let (bob, bob_id) = account(&app, "bob").await;
        let (carol, carol_id) = account(&app, "carol").await;
        befriend(&app, &alice, alice_id, &bob, "bob").await;
        befriend(&app, &alice, alice_id, &carol, "carol").await;
        let new = json!({"member_ids": [bob_id], "name": "Groupe"});
        let id = call(&app, "POST", "/api/conversations", &alice, new).await.1["id"].as_i64().unwrap();
        let url = format!("/api/conversations/{id}/delivery");
        let events = format!("/api/conversations/{id}/events");
        let first = ConversationSecret::generate(id, 1);
        assert_eq!(call(&app, "PUT", &url, &alice, delivery(&first)).await.0, StatusCode::NO_CONTENT);
        let mut group = OutboundGroup::new(id, alice_id, "dev", now_ms());
        let token = first.delivery_token();
        let post = json!({"blob": crypto::b64(&group.encrypt(&first, b"un").unwrap()), "counts": true});
        assert_eq!(anonymous(&app, "POST", &events, &[("x-delivery-token", &token)], post).await.0, StatusCode::OK);

        // Carol joins: the old token stops, a member starts the next epoch.
        let mut bob_events = listen(&state, bob_id);
        let add = format!("/api/conversations/{id}/members");
        assert_eq!(call(&app, "POST", &add, &alice, json!({"user_ids": [carol_id]})).await.0, StatusCode::OK);
        let told = drain(&mut bob_events);
        assert!(told.iter().any(|e| matches!(e, proto::ServerEvent::Rotate { conversation_id } if *conversation_id == id)));
        assert_eq!(entry(&app, &carol, id).await["needs_rotation"], true);
        let stale = json!({"blob": crypto::b64(&group.encrypt(&first, b"deux").unwrap())});
        assert_eq!(anonymous(&app, "POST", &events, &[("x-delivery-token", &token)], stale).await.0, StatusCode::FORBIDDEN);
        let second = first.rotate();
        assert_eq!(call(&app, "PUT", &url, &bob, delivery(&second)).await.0, StatusCode::NO_CONTENT);
        let token = second.delivery_token();
        let post = json!({"blob": crypto::b64(&group.encrypt(&second, b"trois").unwrap())});
        assert_eq!(anonymous(&app, "POST", &events, &[("x-delivery-token", &token)], post).await.0, StatusCode::OK);

        // Leaving revokes it again.
        let leave = format!("/api/conversations/{id}/leave");
        assert_eq!(call(&app, "POST", &leave, &carol, Value::Null).await.0, StatusCode::NO_CONTENT);
        assert_eq!(entry(&app, &bob, id).await["needs_rotation"], true);
    }

    #[tokio::test]
    async fn encrypted_blobs() {
        let mut state = app_state("", "").await;
        {
            let config = std::sync::Arc::make_mut(&mut state.config);
            config.max_upload = 1_000_000;
            config.user_quota = 300_000;
        }
        let app = api::router(state.clone());
        let (alice, alice_id) = account(&app, "alice").await;
        let (bob, bob_id) = account(&app, "bob").await;
        befriend(&app, &alice, alice_id, &bob, "bob").await;

        // Only the shape of crypto::media output is accepted.
        assert_eq!(upload_blob(&app, &alice, b"GCM1 too short".to_vec()).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(upload_blob(&app, &alice, vec![0; 20 + 65_552]).await.0, StatusCode::BAD_REQUEST);
        let (key, sealed) = crypto::media::encrypt(b"une photo");
        let (status, blob) = upload_blob(&app, &alice, sealed.clone()).await;
        assert_eq!(status, StatusCode::OK, "{blob}");
        assert_eq!(blob["size"], sealed.len());

        // Anyone with the id downloads it (no header); only the key opens it.
        let id = blob["id"].as_str().unwrap().to_string();
        let request = Request::builder().uri(format!("/api/blobs/{id}")).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.headers()["content-type"], "application/octet-stream");
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        assert_eq!(crypto::media::decrypt(&key, &bytes, 9).unwrap(), b"une photo");

        // The padded size counts against the quota: four fit in 300 000 bytes.
        for _ in 0..3 {
            assert_eq!(upload_blob(&app, &alice, crypto::media::encrypt(b"x").1).await.0, StatusCode::OK);
        }
        let (status, _) = upload_blob(&app, &alice, crypto::media::encrypt(b"x").1).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

        // An event keeps its blobs; deleting the event deletes them.
        let chat = direct(&app, &alice, bob_id).await.1["id"].as_i64().unwrap();
        let secret = ConversationSecret::generate(chat, 1);
        let url = format!("/api/conversations/{chat}/delivery");
        assert_eq!(call(&app, "PUT", &url, &alice, delivery(&secret)).await.0, StatusCode::NO_CONTENT);
        let mut group = OutboundGroup::new(chat, alice_id, "dev", now_ms());
        let events = format!("/api/conversations/{chat}/events");
        let token = secret.delivery_token();
        let sealed_header = [("x-delivery-token", token.as_str())];
        let delete_secret = random_token();
        let mut event = json!({
            "blob": crypto::b64(&group.encrypt(&secret, b"photo").unwrap()),
            "refs": [id, "inconnu"],
            "delete_hash": sha256_hex(&delete_secret),
            "counts": true,
        });
        assert_eq!(anonymous(&app, "POST", &events, &sealed_header, event.clone()).await.0, StatusCode::BAD_REQUEST);
        event["refs"] = json!([id]);
        let (status, posted) = anonymous(&app, "POST", &events, &sealed_header, event).await;
        assert_eq!(status, StatusCode::OK, "{posted}");
        let blob_url = format!("/api/blobs/{id}");
        assert_eq!(call(&app, "DELETE", &blob_url, &bob, Value::Null).await.0, StatusCode::NOT_FOUND, "not the uploader");
        assert_eq!(call(&app, "DELETE", &blob_url, &alice, Value::Null).await.0, StatusCode::CONFLICT, "still used");
        let one = format!("/api/conversations/{chat}/events/{}", posted["id"]);
        let (status, _) = anonymous(&app, "DELETE", &one, &[("x-delete-secret", &delete_secret)], Value::Null).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let gone = Request::builder().uri(&blob_url).body(Body::empty()).unwrap();
        assert_eq!(send(&app, gone).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn key_backup_and_account_data_are_versioned() {
        let state = app_state("", "").await;
        let app = api::router(state.clone());
        let (alice, alice_id) = account(&app, "alice").await;
        assert_eq!(call(&app, "GET", "/api/keys/backup", &alice, Value::Null).await.0, StatusCode::NOT_FOUND);
        let wrapped = json!({"version": 1, "salt": "c2Vs", "kdf": {"m_kib": 65536, "t": 3, "p": 1}, "sealed": "AAAA"});
        let put = |expected: i64| json!({"wrapped": wrapped, "backup": "YmFja3Vw", "expected_version": expected});
        assert_eq!(call(&app, "PUT", "/api/keys/backup", &alice, put(0)).await.1["version"], 1);
        assert_eq!(call(&app, "PUT", "/api/keys/backup", &alice, put(0)).await.0, StatusCode::CONFLICT);
        assert_eq!(call(&app, "PUT", "/api/keys/backup", &alice, put(1)).await.1["version"], 2);
        let (_, backup) = call(&app, "GET", "/api/keys/backup", &alice, Value::Null).await;
        assert_eq!((backup["version"].clone(), backup["wrapped"].clone()), (json!(2), wrapped.clone()));
        let garbage = json!({"wrapped": wrapped, "backup": "pas du base64 !", "expected_version": 2});
        assert_eq!(call(&app, "PUT", "/api/keys/backup", &alice, garbage).await.0, StatusCode::BAD_REQUEST);

        // Account data names the blobs it keeps; they must exist; other devices hear of it.
        let mut events = listen(&state, alice_id);
        let data = |refs: Value| json!({"data": "ZGF0YQ", "expected_version": 0, "refs": refs});
        let url = "/api/keys/account-data";
        assert_eq!(call(&app, "PUT", url, &alice, data(json!(["inconnu"]))).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "PUT", url, &alice, data(json!([]))).await.1["version"], 1);
        assert!(drain(&mut events).iter().any(|e| matches!(e, proto::ServerEvent::Stickers)));
        assert_eq!(call(&app, "GET", url, &alice, Value::Null).await.1["data"], "ZGF0YQ");
    }

    #[tokio::test]
    async fn outdated_apps_are_refused() {
        let mut state = app_state("", "").await;
        std::sync::Arc::make_mut(&mut state.config).min_app_version = "0.7.0".into();
        let app = api::router(state);
        let body = json!({"username": "alice", "display_name": "A", "password": "motdepasse"});
        let (status, error) = call(&app, "POST", "/api/register", "", body.clone()).await;
        assert_eq!(status, StatusCode::UPGRADE_REQUIRED);
        assert!(error["error"].as_str().unwrap().contains("mise à jour"));
        let (status, session) = anonymous(&app, "POST", "/api/register", &[("x-app-version", "0.7.0")], body).await;
        assert_eq!(status, StatusCode::OK, "{session}");
        let auth = format!("Bearer {}", session["token"].as_str().unwrap());
        let old = [("authorization", auth.as_str()), ("x-app-version", "0.6.2")];
        assert_eq!(anonymous(&app, "GET", "/api/me", &old, Value::Null).await.0, StatusCode::UPGRADE_REQUIRED);
        let new = [("authorization", auth.as_str()), ("x-app-version", "0.7.1")];
        assert_eq!(anonymous(&app, "GET", "/api/me", &new, Value::Null).await.0, StatusCode::OK);
        // File reads by id carry no header and are not checked.
        assert_eq!(anonymous(&app, "GET", "/api/blobs/inconnu", &[], Value::Null).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn audience_epochs_rotate_when_friendships_end() {
        let app = app().await;
        let (alice, alice_id) = account(&app, "alice").await;
        let (bob, _) = account(&app, "bob").await;
        let url = "/api/keys/audience";
        assert_eq!(call(&app, "GET", url, &alice, Value::Null).await.1, json!({"epoch": 0, "needs_rotation": false}));
        assert_eq!(call(&app, "PUT", url, &alice, json!({"epoch": 2})).await.0, StatusCode::CONFLICT);
        assert_eq!(call(&app, "PUT", url, &alice, json!({"epoch": 1})).await.0, StatusCode::NO_CONTENT);
        // Another device of hers raced: it uses her key instead.
        assert_eq!(call(&app, "PUT", url, &alice, json!({"epoch": 1})).await.0, StatusCode::CONFLICT);
        befriend(&app, &alice, alice_id, &bob, "bob").await;
        assert_eq!(call(&app, "GET", url, &alice, Value::Null).await.1["needs_rotation"], false);
        // The friendship ends: Alice's next sealing uses a new epoch; Bob has none yet.
        call(&app, "DELETE", &format!("/api/friends/{alice_id}"), &bob, Value::Null).await;
        assert_eq!(call(&app, "GET", url, &alice, Value::Null).await.1, json!({"epoch": 1, "needs_rotation": true}));
        assert_eq!(call(&app, "GET", url, &bob, Value::Null).await.1["needs_rotation"], false);
        assert_eq!(call(&app, "PUT", url, &alice, json!({"epoch": 2})).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "GET", url, &alice, Value::Null).await.1, json!({"epoch": 2, "needs_rotation": false}));
        // Blocking asks too.
        befriend(&app, &alice, alice_id, &bob, "bob").await;
        call(&app, "PUT", &format!("/api/blocks/{alice_id}"), &bob, Value::Null).await;
        assert_eq!(call(&app, "GET", url, &alice, Value::Null).await.1["needs_rotation"], true);
    }

    /// A sealed blob as the app makes it: the epoch, then opaque bytes.
    fn sealed_blob(epoch: u32, text: &str) -> String {
        let mut bytes = epoch.to_be_bytes().to_vec();
        bytes.extend(std::iter::repeat(7u8).take(60));
        bytes.extend(text.as_bytes());
        crypto::b64(&bytes)
    }

    #[tokio::test]
    async fn sealed_profiles_notes_stories_and_guestbook() {
        let mut state = app_state("", "").await;
        {
            let config = std::sync::Arc::make_mut(&mut state.config);
            config.max_upload = 1_000_000;
            config.user_quota = 1_000_000;
        }
        let app = api::router(state.clone());
        let (alice, alice_id) = account(&app, "alice").await;
        let (bob, bob_id) = account(&app, "bob").await;
        let (eve, eve_id) = account(&app, "eve").await;
        befriend(&app, &alice, alice_id, &bob, "bob").await;
        let (status, group) =
            call(&app, "POST", "/api/conversations", &alice, json!({"member_ids": [bob_id], "name": "G"})).await;
        assert_eq!(status, StatusCode::OK);
        // Eve shares a group with Alice (she sees her profile) but is no friend.
        befriend(&app, &alice, alice_id, &eve, "eve").await;
        let add = format!("/api/conversations/{}/members", group["id"]);
        assert_eq!(call(&app, "POST", &add, &alice, json!({"user_ids": [eve_id]})).await.0, StatusCode::OK);
        call(&app, "DELETE", &format!("/api/friends/{eve_id}"), &alice, Value::Null).await;
        let file = |token: String| {
            let app = app.clone();
            async move {
                let (_, blob) = upload_blob(&app, &token, crypto::media::encrypt(b"banniere").1).await;
                blob["id"].as_str().unwrap().to_string()
            }
        };

        // Profile: the plaintext customisation goes, the sealed one is for friends.
        let plain = json!({"display_name": "Alice", "bio": "en clair", "custom": {"card_bg": "#112233"}});
        assert_eq!(call(&app, "PUT", "/api/me", &alice, plain).await.0, StatusCode::OK);
        let banner = file(alice.clone()).await;
        let bad = json!({"blob": "pas du base64 !", "refs": []});
        assert_eq!(call(&app, "PUT", "/api/me/sealed", &alice, bad).await.0, StatusCode::BAD_REQUEST);
        let missing = json!({"blob": sealed_blob(1, "profil"), "refs": ["inconnu"]});
        assert_eq!(call(&app, "PUT", "/api/me/sealed", &alice, missing).await.0, StatusCode::BAD_REQUEST);
        let profile = json!({"blob": sealed_blob(1, "profil"), "refs": [banner], "guestbook_open": false});
        assert_eq!(call(&app, "PUT", "/api/me/sealed", &alice, profile).await.0, StatusCode::NO_CONTENT);
        let me = format!("/api/users/{alice_id}");
        let (_, seen) = call(&app, "GET", &me, &bob, Value::Null).await;
        assert_eq!(seen["sealed"], sealed_blob(1, "profil"));
        assert_eq!((seen["bio"].as_str(), &seen["custom"]["card_bg"]), (Some(""), &json!("")));
        let (status, stranger) = call(&app, "GET", &me, &eve, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert!(stranger.get("sealed").is_none(), "not a friend: name and photo only");
        let (_, friends) = call(&app, "GET", "/api/friends", &bob, Value::Null).await;
        assert_eq!(friends[0]["sealed_profile"], sealed_blob(1, "profil"));
        let banner_url = format!("/api/blobs/{banner}");
        assert_eq!(call(&app, "DELETE", &banner_url, &alice, Value::Null).await.0, StatusCode::CONFLICT, "kept by the profile");

        // Guestbook: closed by the owner's sealed setting; friends only.
        let wall = format!("/api/users/{alice_id}/guestbook/sealed");
        let entry = json!({"blob": sealed_blob(1, "coucou"), "refs": []});
        assert_eq!(call(&app, "POST", &wall, &bob, entry.clone()).await.0, StatusCode::FORBIDDEN);
        let open = json!({"blob": sealed_blob(1, "profil"), "refs": [], "guestbook_open": true});
        assert_eq!(call(&app, "PUT", "/api/me/sealed", &alice, open).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "POST", &wall, &eve, entry.clone()).await.0, StatusCode::FORBIDDEN);
        let (status, posted) = call(&app, "POST", &wall, &bob, entry).await;
        assert_eq!(status, StatusCode::OK, "{posted}");
        let (_, entries) = call(&app, "GET", &format!("/api/users/{alice_id}/guestbook"), &alice, Value::Null).await;
        assert_eq!((entries[0]["sealed"].clone(), entries[0]["author"]["id"].clone()), (json!(sealed_blob(1, "coucou")), json!(bob_id)));
        let (status, hidden) = call(&app, "GET", &format!("/api/users/{alice_id}/guestbook"), &eve, Value::Null).await;
        assert_eq!((status, hidden), (StatusCode::OK, json!([])), "not a friend: not even who wrote");
        // The banner left the profile: deleted at once.
        assert_eq!(send(&app, Request::builder().uri(&banner_url).body(Body::empty()).unwrap()).await.0, StatusCode::NOT_FOUND);

        // Notes: friends see the sealed note; deleting it drops its file.
        let clip = file(alice.clone()).await;
        let mut bob_events = listen(&state, bob_id);
        let (status, note) = call(&app, "PUT", "/api/notes/sealed", &alice, json!({"blob": sealed_blob(1, "note"), "refs": [clip]})).await;
        assert_eq!(status, StatusCode::OK, "{note}");
        assert!(drain(&mut bob_events).iter().any(|e| matches!(e, proto::ServerEvent::Note { entry } if entry.note.sealed.is_some())));
        let (_, notes) = call(&app, "GET", "/api/notes", &bob, Value::Null).await;
        assert_eq!((notes[0]["note"]["sealed"].clone(), notes[0]["note"]["text"].clone()), (json!(sealed_blob(1, "note")), json!("")));
        assert_eq!(call(&app, "GET", "/api/notes", &eve, Value::Null).await.1, json!([]));
        assert_eq!(call(&app, "DELETE", "/api/notes", &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
        let clip_url = format!("/api/blobs/{clip}");
        assert_eq!(send(&app, Request::builder().uri(&clip_url).body(Body::empty()).unwrap()).await.0, StatusCode::NOT_FOUND);

        // Stories: live at once, never served by the plaintext routes; a reshare keeps
        // the files after the original is deleted.
        let photo = file(alice.clone()).await;
        assert_eq!(
            call(&app, "POST", "/api/stories/sealed", &alice, json!({"blob": sealed_blob(1, "story"), "refs": []})).await.0,
            StatusCode::BAD_REQUEST
        );
        let (status, story) =
            call(&app, "POST", "/api/stories/sealed", &alice, json!({"blob": sealed_blob(1, "story"), "refs": [photo]})).await;
        assert_eq!(status, StatusCode::OK, "{story}");
        assert_eq!(story["state"], "live");
        let (_, reels) = call(&app, "GET", "/api/stories", &bob, Value::Null).await;
        assert_eq!(reels[0]["stories"][0]["sealed"], sealed_blob(1, "story"));
        let media = format!("/api/stories/{}/media?k={}", story["id"], story["key"].as_str().unwrap());
        assert_eq!(send(&app, Request::builder().uri(&media).body(Body::empty()).unwrap()).await.0, StatusCode::NOT_FOUND);
        sqlx::query("UPDATE stories SET state = 'archived'").execute(&state.db).await.unwrap();
        let (status, reshared) = call(&app, "POST", &format!("/api/stories/{}/reshare", story["id"]), &alice, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{reshared}");
        assert_eq!(reshared["sealed"], sealed_blob(1, "story"));
        let photo_url = format!("/api/blobs/{photo}");
        assert_eq!(call(&app, "DELETE", &format!("/api/stories/{}", reshared["id"]), &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
        assert_eq!(send(&app, Request::builder().uri(&photo_url).body(Body::empty()).unwrap()).await.0, StatusCode::OK, "the archive keeps it");
        assert_eq!(call(&app, "DELETE", &format!("/api/stories/{}", story["id"]), &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
        assert_eq!(send(&app, Request::builder().uri(&photo_url).body(Body::empty()).unwrap()).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn call_signalling_travels_over_olm() {
        let state = app_state("", "").await;
        let app = api::router(state.clone());
        let mut alice = member(&app, "alice").await;
        let mut bob = member(&app, "bob").await;
        befriend(&app, &alice.token, alice.id, &bob.token, "bob").await;
        let chat = direct(&app, &alice.token, bob.id).await.1["id"].as_i64().unwrap();

        // Invite and Accept still wake the callee on the socket, while Offer/Answer/Ice
        // are dropped if sent unencrypted over WebSocket.
        let alice_user = crate::auth::user_for_token(&state, &alice.token).await.unwrap();
        let mut bob_events = listen(&state, bob.id);
        let plain = |action| proto::CallSignal {
            call_id: "c1".into(),
            conversation_id: chat,
            action,
            video: true,
            payload: json!({"sdp": "v=0"}),
            to: None,
            group: false,
        };
        crate::ws::relay(&state, &alice_user, plain(proto::CallAction::Invite)).await;
        crate::ws::relay(&state, &alice_user, plain(proto::CallAction::Offer)).await;
        crate::ws::relay(&state, &alice_user, plain(proto::CallAction::Ice)).await;
        let relayed: Vec<_> = drain(&mut bob_events)
            .into_iter()
            .filter_map(|e| match e {
                proto::ServerEvent::Call { signal, .. } => Some(signal.action),
                _ => None,
            })
            .collect();
        assert_eq!(relayed, vec![proto::CallAction::Invite], "SDP and ICE never cross ws::relay");

        // Instead, Alice claims Bob's key and sends Offer + ICE as Olm to-device envelopes.
        let bob_peer = peer(&app, &alice, &bob).await;
        let alice_peer = peer(&app, &bob, &alice).await;
        let claim = json!({"devices": [{"user_id": bob.id, "device_id": bob.device.device_id()}]});
        let (_, claimed) = call(&app, "POST", "/api/keys/claim", &alice.token, claim).await;
        let otk: SignedOneTimeKey = serde_json::from_value(claimed[0]["key"].clone()).unwrap();

        let offer_json = serde_json::to_string(&plain(proto::CallAction::Offer)).unwrap();
        let ice_json = serde_json::to_string(&plain(proto::CallAction::Ice)).unwrap();
        let env1 = alice
            .device
            .encrypt_to(&bob_peer, Some(&otk), &serde_json::to_vec(&crypto::keyring::ToDevice::CallSignal { signal: offer_json.clone() }).unwrap())
            .unwrap();
        let env2 = alice
            .device
            .encrypt_to(&bob_peer, None, &serde_json::to_vec(&crypto::keyring::ToDevice::CallSignal { signal: ice_json.clone() }).unwrap())
            .unwrap();
        let batch = json!({"messages": [
            {"user_id": bob.id, "device_id": bob.device.device_id(), "envelope": env1},
            {"user_id": bob.id, "device_id": bob.device.device_id(), "envelope": env2},
        ]});
        assert_eq!(call(&app, "POST", "/api/to-device", &alice.token, batch).await.0, StatusCode::NO_CONTENT);
        assert!(drain(&mut bob_events).iter().any(|e| matches!(e, proto::ServerEvent::ToDevice)));

        let (_, inbox) = call(&app, "GET", "/api/to-device", &bob.token, Value::Null).await;
        assert_eq!(inbox.as_array().unwrap().len(), 2);
        for (item, expected) in inbox.as_array().unwrap().iter().zip([offer_json, ice_json]) {
            let env: Envelope = serde_json::from_value(item["envelope"].clone()).unwrap();
            let decrypted = bob.device.decrypt(&env, &alice_peer).unwrap();
            let parsed: crypto::keyring::ToDevice = serde_json::from_slice(&decrypted).unwrap();
            assert_eq!(parsed, crypto::keyring::ToDevice::CallSignal { signal: expected });
        }
    }

    #[tokio::test]
    async fn device_rename_and_linking() {
        let state = app_state("", "").await;
        let app = api::router(state.clone());
        let (alice_token, alice_id) = account(&app, "alice").await;
        let (bob_token, _) = account(&app, "bob").await;

        let mut phone = crypto::keyring::Keyring::create(alice_id, "une phrase assez longue", crypto::backup::KdfParams::MINIMUM).unwrap();
        assert_eq!(
            call(&app, "PUT", "/api/keys/master", &alice_token, json!({"public_key": phone.master_key()})).await.0,
            StatusCode::NO_CONTENT
        );
        let up = phone.device_upload();
        phone.mark_published();
        let add = json!({"device": up.device, "name": "Téléphone", "one_time_keys": up.one_time_keys, "fallback_key": up.fallback_key});
        assert_eq!(call(&app, "POST", "/api/keys/devices", &alice_token, add).await.0, StatusCode::OK);

        // Renaming a device.
        let dev_url = format!("/api/keys/devices/{}", phone.device_id());
        assert_eq!(call(&app, "PUT", &dev_url, &alice_token, json!({"name": "  "})).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&app, "PUT", &dev_url, &alice_token, json!({"name": "Pixel 9"})).await.0, StatusCode::NO_CONTENT);
        let (_, listed) = call(&app, "GET", "/api/keys/devices", &alice_token, Value::Null).await;
        assert_eq!(listed[0]["name"], "Pixel 9");
        assert_eq!(listed[0]["current"], true);

        // Second session (new desktop, no device yet) creates a 6-word link request.
        let (_, desktop_sess) = call(&app, "POST", "/api/login", "", json!({"username": "alice", "password": "motdepasse"})).await;
        let desktop_token = desktop_sess["token"].as_str().unwrap().to_string();
        let pending = crypto::link::PendingLink::create(alice_id);
        let req_body = json!({"code_hash": pending.code_hash(), "request": pending.request_blob()});
        assert_eq!(call(&app, "POST", "/api/keys/link", &desktop_token, req_body).await.0, StatusCode::NO_CONTENT);

        // Another user cannot read or approve Alice's link; un-published session cannot approve.
        let link_url = format!("/api/keys/link/{}", pending.code_hash());
        assert_eq!(call(&app, "GET", &link_url, &bob_token, Value::Null).await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            call(&app, "PUT", &link_url, &desktop_token, json!({"answer": "AAAA"})).await.0,
            StatusCode::BAD_REQUEST,
            "desktop session has no bound device yet"
        );

        // Phone reads, signs & wraps over Olm, approves; desktop wakes up and completes.
        let mut events = listen(&state, alice_id);
        let (status, fetched) = call(&app, "GET", &link_url, &alice_token, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert!(fetched["answer"].is_null());
        let answer = phone.approve_link(pending.words(), fetched["request"].as_str().unwrap()).unwrap();
        assert_eq!(call(&app, "PUT", &link_url, &alice_token, json!({"answer": answer})).await.0, StatusCode::NO_CONTENT);
        assert!(drain(&mut events).iter().any(|e| matches!(e, proto::ServerEvent::DeviceLink)));

        let (_, ready) = call(&app, "GET", &link_url, &desktop_token, Value::Null).await;
        let desktop_kr = crypto::keyring::Keyring::from_link(pending, ready["answer"].as_str().unwrap()).unwrap();
        assert_eq!(desktop_kr.master_key(), phone.master_key());
        assert_eq!(call(&app, "DELETE", &link_url, &desktop_token, Value::Null).await.0, StatusCode::NO_CONTENT);
        assert_eq!(call(&app, "GET", &link_url, &desktop_token, Value::Null).await.0, StatusCode::NOT_FOUND);

        // Desktop now publishes its master-signed device cleanly.
        let pub_desktop = json!({"device": desktop_kr.signed_device(), "name": "PC Bureau"});
        assert_eq!(call(&app, "POST", "/api/keys/devices", &desktop_token, pub_desktop).await.0, StatusCode::OK);
        let (_, both) = call(&app, "GET", "/api/keys/devices", &desktop_token, Value::Null).await;
        assert_eq!(both.as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn legacy_migration_and_30_day_wipe() {
        let mut state = app_state("", "").await;
        {
            let config = std::sync::Arc::make_mut(&mut state.config);
            config.max_upload = 1_000_000;
            config.user_quota = 5_000_000;
        }
        let pre_app = api::router(state.clone());
        let alice = member(&pre_app, "alice").await;
        let bob = member(&pre_app, "bob").await;
        let (carol, carol_id) = account(&pre_app, "carol").await;
        befriend(&pre_app, &alice.token, alice.id, &bob.token, "bob").await;
        befriend(&pre_app, &alice.token, alice.id, &carol, "carol").await;

        // Pre-0.7.0 plaintext data for Alice, Bob and Carol.
        let (_, banner_media) = upload(&pre_app, &alice.token, "image/png", &png(40, 20)).await;
        let banner_id = banner_media["id"].as_str().unwrap().to_string();
        assert_eq!(
            call(&pre_app, "PUT", "/api/me", &alice.token, json!({"display_name": "Alice", "bio": "ancienne bio", "banner_id": banner_id})).await.0,
            StatusCode::OK
        );
        let (_, st_media) = upload(&pre_app, &alice.token, "image/png", &png(64, 64)).await;
        let st_media_id = st_media["id"].as_str().unwrap().to_string();
        let (_, sticker) = call(&pre_app, "POST", "/api/stickers", &alice.token, json!({"media_id": st_media_id})).await;
        let sticker_id = sticker["id"].as_i64().unwrap();

        let (_, story_pic) = upload(&pre_app, &alice.token, "image/png", &png(30, 40)).await;
        let story_pic_id = story_pic["id"].as_str().unwrap().to_string();
        let (_, story) = call(&pre_app, "POST", "/api/stories", &alice.token, json!({"media_id": story_pic_id})).await;
        let story_id = story["id"].as_i64().unwrap();
        crate::stories::expire(&state, story["expires_at"].as_i64().unwrap() + 1).await.unwrap();

        assert_eq!(
            call(&pre_app, "PUT", "/api/notes", &alice.token, json!({"text": "note en clair"})).await.0,
            StatusCode::OK
        );

        let (_, gb_entry) = call(
            &pre_app,
            "POST",
            &format!("/api/users/{}/guestbook", alice.id),
            &bob.token,
            json!({"body": "salut en clair"}),
        )
        .await;
        let gb_id = gb_entry["id"].as_i64().unwrap();

        // Alice and Bob chat with an image and a pin, then unfriend so the 1:1 is locked.
        let chat = direct(&pre_app, &alice.token, bob.id).await.1["id"].as_i64().unwrap();
        let (_, msg_pic) = upload(&pre_app, &alice.token, "image/png", &png(16, 16)).await;
        let msg_pic_id = msg_pic["id"].as_str().unwrap().to_string();
        let (_, m1) = say(&pre_app, &alice.token, &json!(chat), json!({"body": "photo", "media_id": msg_pic_id})).await;
        let (_, m2) = say(&pre_app, &bob.token, &json!(chat), json!({"body": "réponse", "media_id": null})).await;
        assert_eq!(
            call(&pre_app, "PUT", &format!("/api/conversations/{chat}/pin"), &bob.token, json!({"message_id": m1["id"]})).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(call(&pre_app, "DELETE", &format!("/api/friends/{}", bob.id), &alice.token, Value::Null).await.0, StatusCode::NO_CONTENT);

        // Carol also leaves plaintext behind (never migrated by her app).
        let (_, carol_pic) = upload(&pre_app, &carol, "image/png", &png(12, 12)).await;
        let carol_pic_id = carol_pic["id"].as_str().unwrap().to_string();
        assert_eq!(call(&pre_app, "PUT", "/api/me", &carol, json!({"display_name": "Carol", "bio": "bio carol"})).await.0, StatusCode::OK);
        assert_eq!(call(&pre_app, "PUT", "/api/notes", &carol, json!({"text": "note carol"})).await.0, StatusCode::OK);
        let carol_chat = direct(&pre_app, &carol, alice.id).await.1["id"].as_i64().unwrap();
        say(&pre_app, &carol, &json!(carol_chat), json!({"body": "vieux msg", "media_id": carol_pic_id})).await;

        // Activate 0.7.0 cutover: legacy write routes become read-only (410 Gone).
        std::sync::Arc::make_mut(&mut state.config).min_app_version = "0.7.0".into();
        let app = api::router(state.clone());
        let vcall = |method: &str, uri: &str, token: &str, body: Value| {
            let app = app.clone();
            let method = method.to_string();
            let auth = format!("Bearer {token}");
            let uri = uri.to_string();
            async move {
                let req = Request::builder()
                    .method(method.as_str())
                    .uri(&uri)
                    .header("authorization", auth)
                    .header("x-app-version", "0.7.0")
                    .header("content-type", "application/json")
                    .body(Body::from(if body.is_null() { String::new() } else { body.to_string() }))
                    .unwrap();
                let (st, bytes) = send(&app, req).await;
                (st, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
            }
        };

        assert_eq!(vcall("POST", &format!("/api/conversations/{carol_chat}/messages"), &carol, json!({"body": "non"})).await.0, StatusCode::GONE);
        assert_eq!(vcall("PUT", "/api/notes", &carol, json!({"text": "non"})).await.0, StatusCode::GONE);
        assert_eq!(vcall("POST", "/api/stories", &carol, json!({"media_id": "x"})).await.0, StatusCode::GONE);
        assert_eq!(vcall("POST", "/api/stickers", &carol, json!({"media_id": "x"})).await.0, StatusCode::GONE);
        assert_eq!(vcall("POST", &format!("/api/users/{carol_id}/guestbook"), &alice.token, json!({"body": "non"})).await.0, StatusCode::GONE);
        assert_eq!(vcall("PUT", "/api/me", &carol, json!({"display_name": "Carol", "bio": "interdit"})).await.0, StatusCode::GONE);
        assert_eq!(vcall("PUT", "/api/me", &carol, json!({"display_name": "Carol 2"})).await.0, StatusCode::OK);

        // Alice checks legacy status.
        let (st, status) = vcall("GET", "/api/legacy/status", &alice.token, Value::Null).await;
        assert_eq!(st, StatusCode::OK, "{status}");
        assert_eq!(status["has_profile"], true);
        assert_eq!(status["has_note"], true);
        assert_eq!(status["stickers"], 1);
        assert_eq!(status["stories"].as_array().unwrap().len(), 1);
        assert_eq!(status["guestbook"].as_array().unwrap().len(), 1);
        assert_eq!(status["conversations"], json!([chat, carol_chat]));
        let cutoff = status["cutoff_at"].as_i64().unwrap();

        // Alice claims the locked conversation; Bob cannot double-claim or import.
        let (_, claimed) = vcall("POST", &format!("/api/legacy/conversations/{chat}/claim"), &alice.token, Value::Null).await;
        assert_eq!(claimed["claimed"], true);
        let (_, bob_claim) = vcall("POST", &format!("/api/legacy/conversations/{chat}/claim"), &bob.token, Value::Null).await;
        assert_eq!(bob_claim["claimed"], false);
        assert_eq!(
            vcall("POST", &format!("/api/legacy/conversations/{chat}/import"), &bob.token, json!({"events": []})).await.0,
            StatusCode::CONFLICT
        );

        let (_, page) = vcall("GET", &format!("/api/legacy/conversations/{chat}/messages"), &alice.token, Value::Null).await;
        assert_eq!(page["messages"].as_array().unwrap().len(), 2);
        assert_eq!(page["pinned"]["message_id"], m1["id"]);

        // Alice sets epoch 1, uploads encrypted blob, imports the 2 messages and finishes.
        let secret = ConversationSecret::generate(chat, 1);
        assert_eq!(vcall("PUT", &format!("/api/conversations/{chat}/delivery"), &alice.token, delivery(&secret)).await.0, StatusCode::NO_CONTENT);
        let (_, enc_pic) = upload_blob(&app, &alice.token, crypto::media::encrypt(b"img").1).await;
        let enc_pic_id = enc_pic["id"].as_str().unwrap().to_string();
        let mut group = OutboundGroup::new(chat, alice.id, alice.device.device_id(), now_ms());
        let b1 = crypto::b64(&group.encrypt(&secret, b"m1").unwrap());
        let b2 = crypto::b64(&group.encrypt(&secret, b"m2").unwrap());
        let batch = json!({
            "events": [
                {"created_at": m1["created_at"], "blob": b1, "refs": [enc_pic_id]},
                {"created_at": m2["created_at"], "blob": b2, "refs": []},
            ],
            "done": false,
        });
        let (st, imported) = vcall("POST", &format!("/api/legacy/conversations/{chat}/import"), &alice.token, batch).await;
        assert_eq!(st, StatusCode::OK, "{imported}");
        assert_eq!(imported["ids"].as_array().unwrap().len(), 2);
        assert_eq!(vcall("POST", &format!("/api/legacy/conversations/{chat}/done"), &alice.token, Value::Null).await.0, StatusCode::NO_CONTENT);

        // Plaintext messages and media of `chat` are gone; system pin line stays; events remain.
        let (_, left_msgs) = vcall("GET", &format!("/api/conversations/{chat}/messages"), &alice.token, Value::Null).await;
        assert!(left_msgs.as_array().unwrap().iter().all(|m| !m["system"].is_null()));
        assert_eq!(get_raw(&app, &format!("/api/media/{msg_pic_id}")).await.0, StatusCode::NOT_FOUND);
        let (_, evs) = vcall("GET", &format!("/api/conversations/{chat}/events"), &alice.token, Value::Null).await;
        assert_eq!(evs.as_array().unwrap().len(), 2);
        assert_eq!(evs[0]["counts"], false);

        // Alice seals her note, archived story, guestbook entry and profile, and deletes legacy sticker.
        let (_, story_blob) = upload_blob(&app, &alice.token, crypto::media::encrypt(b"story").1).await;
        let story_blob_id = story_blob["id"].as_str().unwrap().to_string();
        assert_eq!(
            vcall("PUT", "/api/legacy/note/sealed", &alice.token, json!({"blob": sealed_blob(1, "note"), "refs": []})).await.0,
            StatusCode::OK
        );
        assert_eq!(
            vcall("PUT", &format!("/api/legacy/stories/{story_id}/sealed"), &alice.token, json!({"blob": sealed_blob(1, "story"), "refs": [story_blob_id]})).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(get_raw(&app, &format!("/api/media/{story_pic_id}")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            vcall("PUT", &format!("/api/legacy/guestbook/{gb_id}/sealed"), &alice.token, json!({"blob": sealed_blob(1, "gb"), "refs": []})).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            vcall("PUT", "/api/me/sealed", &alice.token, json!({"blob": sealed_blob(1, "profil"), "refs": [], "guestbook_open": true})).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(get_raw(&app, &format!("/api/media/{banner_id}")).await.0, StatusCode::NOT_FOUND);
        assert_eq!(vcall("DELETE", &format!("/api/stickers/{sticker_id}"), &alice.token, Value::Null).await.0, StatusCode::NO_CONTENT);
        assert_eq!(get_raw(&app, &format!("/api/media/{st_media_id}")).await.0, StatusCode::NOT_FOUND);

        let (_, after_alice) = vcall("GET", "/api/legacy/status", &alice.token, Value::Null).await;
        assert_eq!(after_alice["has_profile"], false);
        assert_eq!(after_alice["has_note"], false);
        assert_eq!(after_alice["stickers"], 0);
        assert_eq!(after_alice["stories"], json!([]));
        assert_eq!(after_alice["guestbook"], json!([]));
        assert_eq!(after_alice["conversations"], json!([carol_chat]));

        // Before 30 days: Carol's unmigrated plaintext is still waiting.
        crate::legacy::wipe_expired(&state, cutoff - 1).await.unwrap();
        let (_, before_wipe) = vcall("GET", "/api/legacy/status", &carol, Value::Null).await;
        assert_eq!(before_wipe["conversations"], json!([carol_chat]));

        // At 30 days: Carol's plaintext is wiped; Alice's encrypted content survives.
        crate::legacy::wipe_expired(&state, cutoff).await.unwrap();
        let (_, after_wipe) = vcall("GET", "/api/legacy/status", &carol, Value::Null).await;
        assert_eq!(after_wipe["conversations"], json!([]));
        assert_eq!(after_wipe["has_profile"], false);
        assert_eq!(after_wipe["has_note"], false);
        assert_eq!(get_raw(&app, &format!("/api/media/{carol_pic_id}")).await.0, StatusCode::NOT_FOUND);

        let (_, kept_events) = vcall("GET", &format!("/api/conversations/{chat}/events"), &alice.token, Value::Null).await;
        assert_eq!(kept_events.as_array().unwrap().len(), 2);
        let (_, kept_arch) = vcall("GET", "/api/stories/archive", &alice.token, Value::Null).await;
        assert_eq!(kept_arch["stories"][0]["sealed"], sealed_blob(1, "story"));
        let (_, kept_gb) = vcall("GET", &format!("/api/users/{}/guestbook", alice.id), &alice.token, Value::Null).await;
        assert_eq!(kept_gb[0]["sealed"], sealed_blob(1, "gb"));
    }

    /// 0.8.1 posts: friends only, likes, comments, deletion with the files.
    #[tokio::test]
    async fn posts_likes_and_comments() {
        let mut state = app_state("", "").await;
        {
            let config = std::sync::Arc::make_mut(&mut state.config);
            config.max_upload = 1_000_000;
            config.user_quota = 1_000_000;
        }
        let app = api::router(state.clone());
        let (alice, alice_id) = account(&app, "alice").await;
        let (bob, bob_id) = account(&app, "bob").await;
        let (eve, _) = account(&app, "eve").await;
        befriend(&app, &alice, alice_id, &bob, "bob").await;
        let (_, blob) = upload_blob(&app, &alice, crypto::media::encrypt(b"photo").1).await;
        let photo = blob["id"].as_str().unwrap().to_string();

        // Publishing: the files must exist; friends hear of it.
        let missing = json!({"blob": sealed_blob(1, "post"), "refs": ["inconnu"]});
        assert_eq!(call(&app, "POST", "/api/posts", &alice, missing).await.0, StatusCode::BAD_REQUEST);
        let mut bob_events = listen(&state, bob_id);
        let (status, post) = call(&app, "POST", "/api/posts", &alice, json!({"blob": sealed_blob(1, "post"), "refs": [photo]})).await;
        assert_eq!(status, StatusCode::OK, "{post}");
        let id = post["id"].as_i64().unwrap();
        assert!(drain(&mut bob_events).iter().any(|e| matches!(e, proto::ServerEvent::Post { post } if post.id == id)));
        let (status, text_only) = call(&app, "POST", "/api/posts", &bob, json!({"blob": sealed_blob(1, "texte"), "refs": []})).await;
        assert_eq!(status, StatusCode::OK, "{text_only}");

        // Feeds: both see both posts, newest first; Eve sees nothing.
        let (_, feed) = call(&app, "GET", "/api/posts", &alice, Value::Null).await;
        assert_eq!((feed["posts"][0]["author"]["id"].clone(), feed["posts"][1]["id"].clone()), (json!(bob_id), json!(id)));
        assert_eq!(feed["posts"][1]["sealed"], sealed_blob(1, "post"));
        assert_eq!(call(&app, "GET", "/api/posts", &eve, Value::Null).await.1["posts"], json!([]));
        let profile = format!("/api/users/{alice_id}/posts");
        assert_eq!(call(&app, "GET", &profile, &bob, Value::Null).await.1["posts"][0]["id"], json!(id));
        assert_eq!(call(&app, "GET", &profile, &eve, Value::Null).await.1["posts"], json!([]));

        // Likes: once per person, counted, friends only.
        let like = format!("/api/posts/{id}/like");
        assert_eq!(call(&app, "PUT", &like, &eve, Value::Null).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "PUT", &like, &bob, Value::Null).await.1, json!({"likes": 1, "liked": true}));
        assert_eq!(call(&app, "PUT", &like, &bob, Value::Null).await.1, json!({"likes": 1, "liked": true}));
        assert_eq!(call(&app, "PUT", &like, &alice, Value::Null).await.1["likes"], 2);
        let (_, likers) = call(&app, "GET", &format!("/api/posts/{id}/likes"), &bob, Value::Null).await;
        assert_eq!(likers.as_array().unwrap().len(), 2);
        assert_eq!(call(&app, "DELETE", &like, &alice, Value::Null).await.1, json!({"likes": 1, "liked": false}));
        let (_, feed) = call(&app, "GET", "/api/posts", &bob, Value::Null).await;
        assert_eq!((feed["posts"][1]["likes"].clone(), feed["posts"][1]["liked"].clone()), (json!(1), json!(true)));

        // Comments: sealed, text only (files are not part of a comment); the post's author
        // may delete any of them.
        let comments = format!("/api/posts/{id}/comments");
        let garbage = json!({"blob": "pas du base64 !"});
        assert_eq!(call(&app, "POST", &comments, &bob, garbage).await.0, StatusCode::BAD_REQUEST);
        let text = json!({"blob": sealed_blob(1, "joli"), "refs": []});
        assert_eq!(call(&app, "POST", &comments, &eve, text.clone()).await.0, StatusCode::NOT_FOUND);
        let (status, first) = call(&app, "POST", &comments, &bob, text.clone()).await;
        assert_eq!(status, StatusCode::OK, "{first}");
        call(&app, "POST", &comments, &alice, text).await;
        let (_, list) = call(&app, "GET", &comments, &alice, Value::Null).await;
        assert_eq!((list.as_array().unwrap().len(), list[0]["author"]["id"].clone()), (2, json!(bob_id)));
        assert_eq!(call(&app, "GET", "/api/posts", &bob, Value::Null).await.1["posts"][1]["comments"], 2);
        let alice_comment = format!("{comments}/{}", list[1]["id"]);
        assert_eq!(call(&app, "DELETE", &alice_comment, &bob, Value::Null).await.0, StatusCode::NOT_FOUND, "not his");
        let bob_comment = format!("{comments}/{}", first["id"]);
        assert_eq!(call(&app, "DELETE", &bob_comment, &alice, Value::Null).await.0, StatusCode::NO_CONTENT);

        // No longer friends: the post is hidden at once.
        call(&app, "DELETE", &format!("/api/friends/{alice_id}"), &bob, Value::Null).await;
        assert_eq!(call(&app, "GET", &comments, &bob, Value::Null).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "GET", "/api/posts", &bob, Value::Null).await.1["posts"].as_array().unwrap().len(), 1);

        // Deleting: author only; the files go too.
        let url = format!("/api/posts/{id}");
        assert_eq!(call(&app, "DELETE", &url, &bob, Value::Null).await.0, StatusCode::NOT_FOUND);
        let photo_url = format!("/api/blobs/{photo}");
        assert_eq!(send(&app, Request::builder().uri(&photo_url).body(Body::empty()).unwrap()).await.0, StatusCode::OK);
        assert_eq!(call(&app, "DELETE", &url, &alice, Value::Null).await.0, StatusCode::NO_CONTENT);
        assert_eq!(send(&app, Request::builder().uri(&photo_url).body(Body::empty()).unwrap()).await.0, StatusCode::NOT_FOUND);
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM post_comments").fetch_one(&state.db).await.unwrap();
        assert_eq!(n, 0, "comments go with their post");
    }

    /// 0.8.2: one post alone, caption edits, pinning, comment replies and mentions, and
    /// the notifications they make.
    #[tokio::test]
    async fn post_edits_pins_replies_and_notices() {
        let mut state = app_state("", "").await;
        {
            let config = std::sync::Arc::make_mut(&mut state.config);
            config.max_upload = 1_000_000;
            config.user_quota = 1_000_000;
        }
        let app = api::router(state.clone());
        let (alice, alice_id) = account(&app, "alice").await;
        let (bob, bob_id) = account(&app, "bob").await;
        let (carol, carol_id) = account(&app, "carol").await;
        let (eve, eve_id) = account(&app, "eve").await;
        befriend(&app, &alice, alice_id, &bob, "bob").await;
        befriend(&app, &alice, alice_id, &carol, "carol").await;
        let (_, old) = upload_blob(&app, &alice, crypto::media::encrypt(b"old").1).await;
        let (_, new) = upload_blob(&app, &alice, crypto::media::encrypt(b"new").1).await;
        let (old, new) = (old["id"].as_str().unwrap().to_string(), new["id"].as_str().unwrap().to_string());
        let (_, post) = call(&app, "POST", "/api/posts", &alice, json!({"blob": sealed_blob(1, "v1"), "refs": [old]})).await;
        let id = post["id"].as_i64().unwrap();
        let url = format!("/api/posts/{id}");

        // One post alone: friends of its author only.
        assert_eq!(call(&app, "GET", &url, &bob, Value::Null).await.1["id"], json!(id));
        assert_eq!(call(&app, "GET", &url, &eve, Value::Null).await.0, StatusCode::NOT_FOUND);

        // Caption edit: author only; files no longer used are deleted.
        let edit = json!({"blob": sealed_blob(1, "v2"), "refs": [new]});
        assert_eq!(call(&app, "PUT", &url, &bob, edit.clone()).await.0, StatusCode::NOT_FOUND);
        let mut bob_events = listen(&state, bob_id);
        let (status, edited) = call(&app, "PUT", &url, &alice, edit).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        assert_eq!(edited["sealed"], sealed_blob(1, "v2"));
        assert!(edited["edited_at"].as_i64().is_some());
        assert!(drain(&mut bob_events).iter().any(|e| matches!(e, proto::ServerEvent::Post { post } if post.id == id)));
        let blob = |b: &str| Request::builder().uri(format!("/api/blobs/{b}")).body(Body::empty()).unwrap();
        assert_eq!(send(&app, blob(&old)).await.0, StatusCode::NOT_FOUND, "the replaced file is gone");
        assert_eq!(send(&app, blob(&new)).await.0, StatusCode::OK);

        // Pinning: one per author, named on the profile's first page.
        let (_, second) = call(&app, "POST", "/api/posts", &alice, json!({"blob": sealed_blob(1, "deux"), "refs": []})).await;
        let second = second["id"].as_i64().unwrap();
        let profile = format!("/api/users/{alice_id}/posts");
        assert_eq!(call(&app, "GET", &profile, &bob, Value::Null).await.1["pinned"], Value::Null);
        let pin = |p: i64| format!("/api/posts/{p}/pin");
        assert_eq!(call(&app, "PUT", &pin(id), &bob, json!({"pinned": true})).await.0, StatusCode::NOT_FOUND);
        assert_eq!(call(&app, "PUT", &pin(id), &alice, json!({"pinned": true})).await.1["pinned"], true);
        assert_eq!(call(&app, "GET", &profile, &bob, Value::Null).await.1["pinned"]["id"], json!(id));
        call(&app, "PUT", &pin(second), &alice, json!({"pinned": true})).await;
        let (_, page) = call(&app, "GET", &profile, &bob, Value::Null).await;
        assert_eq!(page["pinned"]["id"], json!(second));
        assert_eq!(page["posts"][1]["pinned"], false, "the first one was unpinned");
        call(&app, "PUT", &pin(second), &alice, json!({"pinned": false})).await;
        assert_eq!(call(&app, "GET", &profile, &bob, Value::Null).await.1["pinned"], Value::Null);

        // Likes notify the author; taking one back takes the notification back.
        let mut alice_events = listen(&state, alice_id);
        let like = format!("{url}/like");
        call(&app, "PUT", &like, &bob, Value::Null).await;
        call(&app, "PUT", &like, &alice, Value::Null).await;
        let (_, notices) = call(&app, "GET", "/api/notices", &alice, Value::Null).await;
        assert_eq!(notices["unread"], 1, "her own like does not notify her");
        assert_eq!((notices["notices"][0]["kind"].clone(), notices["notices"][0]["actor"]["id"].clone()), (json!("like"), json!(bob_id)));
        assert!(drain(&mut alice_events).iter().any(|e| matches!(e, proto::ServerEvent::Notice { unread: 1, .. })));
        call(&app, "DELETE", &like, &bob, Value::Null).await;
        assert_eq!(call(&app, "GET", "/api/notices", &alice, Value::Null).await.1["unread"], 0);
        assert!(drain(&mut alice_events).iter().any(|e| matches!(e, proto::ServerEvent::Notices { unread: 0 })));

        // Comments: the author hears of each; a reply tells the comment's author; mentions
        // reach those who can see the post, once each.
        let comments = format!("{url}/comments");
        let (_, first) = call(&app, "POST", &comments, &bob, json!({"blob": sealed_blob(1, "c1")})).await;
        let first_id = first["id"].as_i64().unwrap();
        let reply = json!({"blob": sealed_blob(1, "c2"), "reply_to": first_id, "mentions": [carol_id, eve_id, bob_id, alice_id]});
        let (status, answer) = call(&app, "POST", &comments, &alice, reply).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["reply_to"], json!(first_id));
        let kinds = |token: String| {
            let app = app.clone();
            async move {
                let (_, n) = call(&app, "GET", "/api/notices", &token, Value::Null).await;
                n["notices"].as_array().unwrap().iter().map(|n| n["kind"].as_str().unwrap().to_string()).collect::<Vec<_>>()
            }
        };
        assert_eq!(kinds(alice.clone()).await, vec!["comment".to_string()], "Bob's comment; not her own reply");
        assert_eq!(kinds(bob.clone()).await, vec!["reply".to_string()], "a reply, not also a mention");
        assert_eq!(kinds(carol.clone()).await, vec!["mention".to_string()]);
        assert!(kinds(eve.clone()).await.is_empty(), "Eve cannot see the post");
        let elsewhere = json!({"blob": sealed_blob(1, "c3"), "reply_to": 999_999});
        assert_eq!(call(&app, "POST", &comments, &carol, elsewhere).await.0, StatusCode::BAD_REQUEST);
        let (_, list) = call(&app, "GET", &comments, &carol, Value::Null).await;
        assert_eq!(list[1]["reply_to"], json!(first_id));

        // Reading all of them; deleting a comment takes its notifications back.
        assert_eq!(call(&app, "POST", "/api/notices/read", &carol, Value::Null).await.0, StatusCode::NO_CONTENT);
        let (_, n) = call(&app, "GET", "/api/notices", &carol, Value::Null).await;
        assert_eq!((n["unread"].clone(), n["notices"][0]["read"].clone()), (json!(0), json!(true)));
        call(&app, "DELETE", &format!("{comments}/{}", answer["id"]), &alice, Value::Null).await;
        assert!(kinds(bob.clone()).await.is_empty());
        assert!(kinds(carol.clone()).await.is_empty());

        // Deleting the post takes the rest.
        call(&app, "DELETE", &url, &alice, Value::Null).await;
        let (n,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM notices").fetch_one(&state.db).await.unwrap();
        assert_eq!(n, 0);
    }
}

#[tokio::test]
async fn feedback_and_admins() {
    let app = app().await;
    let (owner, owner_id) = account(&app, "mbootx").await;
    let (alice, alice_id) = account(&app, "alice").await;
    let (bob, bob_id) = account(&app, "bob").await;
    let (_, me) = call(&app, "GET", "/api/me", &owner, Value::Null).await;
    assert_eq!(me["is_admin"], true, "the owner is an admin from sign-up");
    let (_, me) = call(&app, "GET", "/api/me", &alice, Value::Null).await;
    assert!(me.get("is_admin").is_none(), "others are not");

    let empty = json!({"kind": "bug", "body": "   "});
    assert_eq!(call(&app, "POST", "/api/feedback", &alice, empty).await.0, StatusCode::BAD_REQUEST);
    let long = json!({"kind": "idea", "body": "x".repeat(proto::limits::FEEDBACK_CHARS + 1)});
    assert_eq!(call(&app, "POST", "/api/feedback", &alice, long).await.0, StatusCode::BAD_REQUEST);
    let sent = json!({"kind": "bug", "body": " Ça plante ", "app_version": "0.7.0", "platform": "android"});
    assert_eq!(call(&app, "POST", "/api/feedback", &alice, sent).await.0, StatusCode::NO_CONTENT);

    assert_eq!(call(&app, "GET", "/api/feedback", &alice, Value::Null).await.0, StatusCode::FORBIDDEN);
    let (status, list) = call(&app, "GET", "/api/feedback", &owner, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list[0]["body"], "Ça plante");
    assert_eq!(list[0]["kind"], "bug");
    assert_eq!(list[0]["status"], "open");
    assert_eq!(list[0]["author"]["id"], alice_id);
    assert_eq!(list[0]["author_username"], "alice");
    assert_eq!(list[0]["platform"], "android");
    let url = format!("/api/feedback/{}", list[0]["id"]);

    let done = json!({"status": "done", "note": "corrigé"});
    assert_eq!(call(&app, "PUT", &url, &alice, done.clone()).await.0, StatusCode::FORBIDDEN);
    let (status, entry) = call(&app, "PUT", &url, &owner, done).await;
    assert_eq!(status, StatusCode::OK, "{entry}");
    assert_eq!(entry["status"], "done");
    assert_eq!(entry["note"], "corrigé");
    assert_eq!(entry["handled_by"]["id"], owner_id);

    // Promotion: friends only, never oneself, and the owner keeps the role.
    let grant = json!({"admin": true});
    let promote = format!("/api/admins/{bob_id}");
    assert_eq!(call(&app, "PUT", &promote, &alice, grant.clone()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "PUT", &promote, &owner, grant.clone()).await.0, StatusCode::FORBIDDEN, "not friends");
    befriend(&app, &owner, owner_id, &bob, "bob").await;
    let (status, user) = call(&app, "PUT", &promote, &owner, grant).await;
    assert_eq!(status, StatusCode::OK, "{user}");
    assert_eq!(user["is_admin"], true);
    let (_, friends) = call(&app, "GET", "/api/friends", &owner, Value::Null).await;
    assert_eq!(friends[0]["user"]["is_admin"], true);
    assert_eq!(call(&app, "GET", "/api/feedback", &bob, Value::Null).await.0, StatusCode::OK);
    let revoke = json!({"admin": false});
    let demote_owner = format!("/api/admins/{owner_id}");
    assert_eq!(call(&app, "PUT", &demote_owner, &bob, revoke.clone()).await.0, StatusCode::FORBIDDEN);
    assert_eq!(call(&app, "PUT", &promote, &bob, revoke.clone()).await.0, StatusCode::BAD_REQUEST, "own role");
    let (status, user) = call(&app, "PUT", &promote, &owner, revoke).await;
    assert_eq!(status, StatusCode::OK);
    assert!(user.get("is_admin").is_none());
    assert_eq!(call(&app, "GET", "/api/feedback", &bob, Value::Null).await.0, StatusCode::FORBIDDEN);

    // The feedback outlives its author's account.
    let delete = json!({"password": "motdepasse"});
    assert_eq!(call(&app, "POST", "/api/account/delete", &alice, delete).await.0, StatusCode::NO_CONTENT);
    let (_, list) = call(&app, "GET", "/api/feedback", &owner, Value::Null).await;
    assert_eq!(list[0]["author"], Value::Null);
    assert_eq!(list[0]["author_username"], "alice");
    assert_eq!(call(&app, "DELETE", &url, &owner, Value::Null).await.0, StatusCode::NO_CONTENT);
    let (_, list) = call(&app, "GET", "/api/feedback", &owner, Value::Null).await;
    assert_eq!(list, json!([]));
}

#[tokio::test]
async fn ui_bundle_is_served() {
    let state = app_state("", "").await;
    let root = state.config.ui_dir.clone();
    let app = api::router(state);
    let get = |uri: &str| Request::builder().uri(uri).body(Body::empty()).unwrap();
    assert_eq!(send(&app, get("/api/ui/latest")).await.0, StatusCode::NOT_FOUND, "nothing published yet");

    std::fs::create_dir_all(root.join("builds/42/snippets")).unwrap();
    std::fs::write(root.join("builds/42/index.html"), "<p>ui</p>").unwrap();
    std::fs::write(root.join("builds/42/snippets/a.js"), "x").unwrap();
    std::fs::write(root.join("latest.json"), r#"{"manifest":"{}","signature":"00"}"#).unwrap();
    std::fs::write(root.join("secret.txt"), "no").unwrap();

    let (status, body) = send(&app, get("/api/ui/latest")).await;
    assert_eq!(status, StatusCode::OK);
    let published: proto::ui::Published = serde_json::from_slice(&body).unwrap();
    assert_eq!(published.signature, "00");
    let (status, body) = send(&app, get("/api/ui/files/42/index.html")).await;
    assert_eq!((status, body.as_slice()), (StatusCode::OK, b"<p>ui</p>".as_slice()));
    assert_eq!(send(&app, get("/api/ui/files/42/snippets/a.js")).await.0, StatusCode::OK);
    assert_ne!(send(&app, get("/api/ui/files/42/../../secret.txt")).await.0, StatusCode::OK);
    assert_ne!(send(&app, get("/api/ui/files/42/%2e%2e/%2e%2e/secret.txt")).await.0, StatusCode::OK);
}
