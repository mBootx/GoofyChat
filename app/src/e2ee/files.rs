//! Encrypted files of conversations: what the composer, drop/paste, voice notes and the
//! camera upload, and the decrypted `blob:` URLs the bubbles show.
//!
//! Uploads go through `window.GoofyCrypto.upload(blob, name)`, which the JS modules call
//! instead of posting to `/api/media`: the file is encrypted here (a random key per file,
//! `crypto::media`) and posted to `/api/blobs`. The key only travels inside the encrypted
//! message. A whole file is held in memory while it is encrypted or decrypted, so the
//! server's upload limit also bounds memory.

use super::content::FileRef;
use crate::{api, Ctx};
use crypto::secret::SecretKey;
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use js_sys::{Array, Object, Promise, Reflect, Uint8Array};
use proto::{Media, TempFile};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{future_to_promise, JsFuture};

/// Largest encrypted file (the server's `MAX_UPLOAD_MB`).
const MAX_BLOB: u64 = 400 * 1024 * 1024;

#[derive(Clone, PartialEq)]
enum Loaded {
    Ready(String),
    Failed,
}

/// Decrypted files by media id (`e:<blob id>`). Read while rendering, so bubbles update
/// once their file is ready.
static URLS: GlobalSignal<HashMap<String, Loaded>> = Signal::global(HashMap::new);

thread_local! {
    /// Keys of the files seen in events or uploaded here, by media id.
    static FILES: RefCell<HashMap<String, FileRef>> = RefCell::new(HashMap::new());
    static STARTED: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// Temporary files uploaded here, until their message is sent.
    static TEMP: RefCell<HashMap<String, TempFile>> = RefCell::new(HashMap::new());
}

/// Remembers the key of an encrypted file seen in an event.
pub fn remember(file: &FileRef) {
    // The id ends up in a URL path: only blob ids as the server makes them.
    let safe = !file.id.is_empty() && file.id.len() <= 64 && file.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if file.key.is_some() && safe {
        FILES.with(|f| f.borrow_mut().insert(file.media().id, file.clone()));
    }
}

/// A plaintext media (an imported photo) about to be sent: lets [`file`] find it.
pub fn remember_plain(media: &Media) {
    let file = FileRef { id: media.id.clone(), key: None, mime: media.mime.clone(), name: media.name.clone(), size: media.size };
    FILES.with(|f| f.borrow_mut().insert(media.id.clone(), file));
}

pub fn remember_temp(file: &TempFile) {
    TEMP.with(|t| t.borrow_mut().insert(file.id.clone(), file.clone()));
}

/// The file behind a media id produced by an upload (or [`remember_plain`]).
pub fn file(media_id: &str) -> Option<FileRef> {
    FILES.with(|f| f.borrow().get(media_id).cloned())
}

pub fn temp_file(id: &str) -> Option<TempFile> {
    TEMP.with(|t| t.borrow().get(id).cloned())
}

/// Signed out: frees the decrypted files.
pub fn reset() {
    for loaded in URLS.peek().values() {
        if let Loaded::Ready(url) = loaded {
            let _ = web_sys::Url::revoke_object_url(url);
        }
    }
    URLS.write().clear();
    FILES.with(|f| f.borrow_mut().clear());
    STARTED.with(|s| s.borrow_mut().clear());
    TEMP.with(|t| t.borrow_mut().clear());
}

/// The URL to show a media: plaintext media as before, encrypted ones once decrypted
/// (empty meanwhile, and the caller re-renders when it is ready).
pub fn media_url(id: &str) -> String {
    if !id.starts_with("e:") {
        return api::plain_media_url(id);
    }
    match URLS.read().get(id) {
        Some(Loaded::Ready(url)) => return url.clone(),
        Some(Loaded::Failed) => return String::new(),
        None => {}
    }
    let first = STARTED.with(|s| s.borrow_mut().insert(id.to_string()));
    if first {
        let id = id.to_string();
        spawn_forever(async move {
            match fetch(&id).await {
                Some(loaded) => {
                    URLS.write().insert(id, loaded);
                }
                // Key not known yet: try again on the next render.
                None => {
                    STARTED.with(|s| s.borrow_mut().remove(&id));
                }
            }
        });
    }
    String::new()
}

fn object_url(bytes: &[u8], mime: &str) -> Option<String> {
    let parts = Array::of1(&Uint8Array::from(bytes));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options).ok()?;
    web_sys::Url::create_object_url_with_blob(&blob).ok()
}

async fn fetch(id: &str) -> Option<Loaded> {
    let file = file(id)?;
    let key = file.key.as_deref().and_then(|k| SecretKey::from_b64(k).ok());
    let Some(key) = key else { return Some(Loaded::Failed) };
    let Ok(sealed) = api::get_bytes(&format!("/api/blobs/{}", file.id)).await else { return Some(Loaded::Failed) };
    let Ok(plain) = crypto::media::decrypt(&key, &sealed, file.size.max(0) as u64) else {
        return Some(Loaded::Failed);
    };
    Some(object_url(&plain, &file.mime).map_or(Loaded::Failed, Loaded::Ready))
}

fn guess_mime(name: &str) -> String {
    let lower = name.to_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or_default();
    match ext {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" if lower.contains("vocal") => "audio/webm",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
    .into()
}

/// Encrypts and uploads a file; returns the media id (`e:<blob id>`) for `NewMessage`.
pub async fn upload(ctx: Ctx, blob: web_sys::Blob, name: String) -> Result<String, String> {
    if !super::ready() {
        return Err(super::NOT_READY.into());
    }
    let mime = Some(blob.type_()).filter(|t| !t.is_empty()).unwrap_or_else(|| guess_mime(&name));
    if crypto::media::blob_len(blob.size() as u64) > MAX_BLOB {
        return Err("Fichier trop volumineux.".into());
    }
    let buffer = JsFuture::from(blob.array_buffer()).await.map_err(|_| "Impossible de lire le fichier.")?;
    let plain = Uint8Array::new(&buffer).to_vec();
    let (key, sealed) = crypto::media::encrypt(&plain);
    let stored: proto::e2ee::Blob = match api::post_bytes(&ctx.token(), "/api/blobs", &sealed).await {
        Ok(stored) => stored,
        Err(f) if f.status == 401 => {
            ctx.fail(f.clone());
            return Err(f.message);
        }
        Err(f) => return Err(f.message),
    };
    let file = FileRef { id: stored.id, key: Some(key.to_b64()), mime, name, size: plain.len() as i64 };
    let media_id = file.media().id;
    // Shown at once from the plaintext this device already has.
    if let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) {
        URLS.write().insert(media_id.clone(), Loaded::Ready(url));
        STARTED.with(|s| s.borrow_mut().insert(media_id.clone()));
    }
    remember(&file);
    Ok(media_id)
}

/// The decrypted bytes of an encrypted file (`e:` id) whose key is known; fonts load
/// from bytes.
pub async fn plain_bytes(id: &str) -> Option<Vec<u8>> {
    let file = file(id)?;
    let key = SecretKey::from_b64(file.key.as_deref()?).ok()?;
    let sealed = api::get_bytes(&format!("/api/blobs/{}", file.id)).await.ok()?;
    crypto::media::decrypt(&key, &sealed, file.size.max(0) as u64).ok()
}

/// Encrypts bytes this device already has and uploads them.
pub async fn upload_bytes(ctx: Ctx, plain: &[u8], mime: String, name: String) -> Result<FileRef, String> {
    if !super::ready() {
        return Err(super::NOT_READY.into());
    }
    let (key, sealed) = crypto::media::encrypt(plain);
    let stored: proto::e2ee::Blob = api::post_bytes(&ctx.token(), "/api/blobs", &sealed).await.map_err(|f| {
        if f.status == 401 {
            ctx.fail(f.clone());
        }
        f.message
    })?;
    let file = FileRef { id: stored.id, key: Some(key.to_b64()), mime: mime.clone(), name, size: plain.len() as i64 };
    if let Some(url) = object_url(plain, &mime) {
        let media_id = file.media().id;
        URLS.write().insert(media_id.clone(), Loaded::Ready(url));
        STARTED.with(|s| s.borrow_mut().insert(media_id));
    }
    remember(&file);
    Ok(file)
}

thread_local! {
    /// Plaintext media already copied encrypted (by its old id), so saving twice does not
    /// upload twice.
    static COPIES: RefCell<HashMap<String, FileRef>> = RefCell::new(HashMap::new());
}

/// The file behind a media id, as an encrypted file: `e:` ids as they are, older
/// plaintext media (`/api/media/{id}`) downloaded and uploaded again encrypted. Used when
/// profiles, notes and stories become sealed.
pub async fn encrypted(ctx: Ctx, id: &str) -> Result<FileRef, String> {
    if id.starts_with("e:") {
        return file(id).ok_or_else(|| "Fichier introuvable : choisissez-le à nouveau.".to_string());
    }
    if let Some(copy) = COPIES.with(|c| c.borrow().get(id).cloned()) {
        return Ok(copy);
    }
    let response = gloo_net::http::Request::get(&api::plain_media_url(id))
        .send()
        .await
        .map_err(|_| "Connexion impossible.".to_string())?;
    if !response.ok() {
        return Err("Un ancien fichier est introuvable : choisissez-le à nouveau.".into());
    }
    let mime = response.headers().get("content-type").unwrap_or_else(|| "application/octet-stream".into());
    let plain = response.binary().await.map_err(|_| "Connexion impossible.".to_string())?;
    let name = file(id).map(|f| f.name).unwrap_or_else(|| "fichier".into());
    let copy = upload_bytes(ctx, &plain, mime, name).await?;
    COPIES.with(|c| c.borrow_mut().insert(id.to_string(), copy.clone()));
    Ok(copy)
}

/// Installs `window.GoofyCrypto.{upload, sendCall}` for the JS modules.
pub fn install(ctx: Ctx) {
    let upload = Closure::<dyn FnMut(JsValue, JsValue) -> Promise>::new(move |blob: JsValue, name: JsValue| {
        future_to_promise(async move {
            let blob: web_sys::Blob = blob.dyn_into().map_err(|_| JsValue::from_str("Fichier invalide."))?;
            let name = name.as_string().unwrap_or_default();
            upload(ctx, blob, name).await.map(|id| JsValue::from_str(&id)).map_err(|e| JsValue::from_str(&e))
        })
    });
    let send_call = Closure::<dyn FnMut(JsValue, JsValue) -> Promise>::new(move |peer: JsValue, signal: JsValue| {
        future_to_promise(async move {
            let peer_id = peer.as_f64().unwrap_or(0.0) as i64;
            let signal = signal.as_string().unwrap_or_default();
            super::calls::send_signal(ctx, peer_id, signal)
                .await
                .map(|()| JsValue::UNDEFINED)
                .map_err(|e| JsValue::from_str(&e))
        })
    });
    let api = Object::new();
    let _ = Reflect::set(&api, &"upload".into(), upload.as_ref());
    let _ = Reflect::set(&api, &"sendCall".into(), send_call.as_ref());
    if let Some(window) = web_sys::window() {
        let _ = Reflect::set(&window, &"GoofyCrypto".into(), &api);
    }
    upload.forget();
    send_call.forget();
}
