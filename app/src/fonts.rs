//! Pure-Rust custom `.ttf`/`.otf`/`.woff2` font loader, IndexedDB persistence for the
//! full-app font, and server-synced profile font loader.

use crate::{api, local_store};
use gloo_net::http::Request;
use js_sys::{Array, Uint8Array};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::HashSet};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, BlobPropertyBag, FontFace, FormData, Url};

const APP_FONT_KEY: &str = "app_custom_font";
const APP_FONT_META_KEY: &str = "goofychat.app_font_meta";
const APP_FONT_FAMILY: &str = "GC-App-Custom";
const MAX_APP_FONT_BYTES: usize = 10 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppFontMeta {
    pub name: String,
    pub active: bool,
}

thread_local! {
    static LOADED_PROFILES: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

pub fn detect_font_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 4 {
        return None;
    }
    if bytes.starts_with(&[0x00, 0x01, 0x00, 0x00]) || bytes.starts_with(b"true") {
        Some("font/ttf")
    } else if bytes.starts_with(b"OTTO") {
        Some("font/otf")
    } else if bytes.starts_with(b"wOF2") {
        Some("font/woff2")
    } else {
        None
    }
}

pub fn app_font_meta() -> Option<AppFontMeta> {
    local_store::ls_get(APP_FONT_META_KEY).and_then(|s| serde_json::from_str(&s).ok())
}

fn set_app_font_css(active: bool) {
    let Some(win) = web_sys::window() else { return };
    let Some(doc) = win.document() else { return };
    let Some(root) = doc.document_element() else { return };
    let Ok(html) = root.dyn_into::<web_sys::HtmlElement>() else { return };
    let style = html.style();
    if active {
        let _ = style.set_property(
            "--app-font",
            "'GC-App-Custom', 'GC Inter', system-ui, -apple-system, sans-serif",
        );
    } else {
        let _ = style.remove_property("--app-font");
    }
}

pub async fn load_font_from_bytes(family: &str, bytes: &[u8]) -> Result<(), String> {
    let mime = detect_font_mime(bytes)
        .ok_or_else(|| "Format de police invalide (.ttf, .otf ou .woff2 requis).".to_string())?;
    let win = web_sys::window().ok_or_else(|| "Fenêtre indisponible.".to_string())?;
    let doc = win.document().ok_or_else(|| "Document indisponible.".to_string())?;

    let arr = Uint8Array::from(bytes);
    let parts = Array::new();
    parts.push(&arr.into());
    let bag = BlobPropertyBag::new();
    bag.set_type(mime);
    let blob = Blob::new_with_u8_array_sequence_and_options(&parts, &bag)
        .map_err(|_| "Création du blob de police impossible.".to_string())?;
    let url = Url::create_object_url_with_blob(&blob)
        .map_err(|_| "URL de police impossible.".to_string())?;

    let src = format!("url({url})");
    let face = FontFace::new_with_str(family, &src)
        .map_err(|_| "Création FontFace impossible.".to_string())?;
    let load_promise = face
        .load()
        .map_err(|_| "Chargement FontFace impossible.".to_string())?;
    let loaded_res = JsFuture::from(load_promise).await;
    let _ = Url::revoke_object_url(&url);
    loaded_res.map_err(|_| "La police n'a pas pu être décodée.".to_string())?;

    let fonts = doc.fonts();
    let _ = fonts.add(&face);
    Ok(())
}

pub async fn init_app_font() {
    let Some(meta) = app_font_meta() else {
        set_app_font_css(false);
        return;
    };
    if !meta.active {
        set_app_font_css(false);
        return;
    }
    if let Ok(Some(bytes)) = local_store::get_bytes(APP_FONT_KEY).await {
        if load_font_from_bytes(APP_FONT_FAMILY, &bytes).await.is_ok() {
            set_app_font_css(true);
            return;
        }
    }
    set_app_font_css(false);
}

pub async fn import_app_font(file: web_sys::File) -> Result<AppFontMeta, String> {
    if file.size() > MAX_APP_FONT_BYTES as f64 {
        return Err("Police trop volumineuse (10 Mo max).".into());
    }
    let bytes = local_store::read_file_bytes(&file).await?;
    load_font_from_bytes(APP_FONT_FAMILY, &bytes).await?;
    local_store::put_bytes(APP_FONT_KEY, &bytes).await?;
    let meta = AppFontMeta {
        name: file.name(),
        active: true,
    };
    if let Ok(json) = serde_json::to_string(&meta) {
        local_store::ls_set(APP_FONT_META_KEY, &json);
    }
    set_app_font_css(true);
    Ok(meta)
}

pub async fn clear_app_font() {
    local_store::ls_remove(APP_FONT_META_KEY);
    let _ = local_store::delete_key(APP_FONT_KEY).await;
    set_app_font_css(false);
}

pub fn profile_font_family(media_id: &str) -> String {
    format!("GC-Prof-{media_id}")
}

pub fn ensure_profile_font(media_id: &str) {
    if media_id.is_empty() {
        return;
    }
    let already = LOADED_PROFILES.with(|set| !set.borrow_mut().insert(media_id.to_string()));
    if already {
        return;
    }
    let id = media_id.to_string();
    wasm_bindgen_futures::spawn_local(async move {
        let url = api::media_url(&id);
        let Ok(resp) = Request::get(&url).send().await else {
            LOADED_PROFILES.with(|set| {
                set.borrow_mut().remove(&id);
            });
            return;
        };
        if !resp.ok() {
            LOADED_PROFILES.with(|set| {
                set.borrow_mut().remove(&id);
            });
            return;
        }
        let Ok(bytes) = resp.binary().await else {
            LOADED_PROFILES.with(|set| {
                set.borrow_mut().remove(&id);
            });
            return;
        };
        let family = profile_font_family(&id);
        if load_font_from_bytes(&family, &bytes).await.is_err() {
            LOADED_PROFILES.with(|set| {
                set.borrow_mut().remove(&id);
            });
        }
    });
}

/// Uploads a `web_sys::File` via multipart FormData in pure Rust (used for `.ttf` profile
/// fonts and `.mp3` profile anthems).
pub async fn upload_file_multipart(
    token: &str,
    path: &str,
    file: &web_sys::File,
) -> Result<proto::Media, String> {
    let form = FormData::new().map_err(|_| "FormData indisponible.".to_string())?;
    form.append_with_blob_and_filename("file", file, &file.name())
        .map_err(|_| "Ajout du fichier impossible.".to_string())?;
    let url = format!("{}{}", api::SERVER, path);
    let resp = Request::post(&url)
        .header("Authorization", &format!("Bearer {token}"))
        .body(JsValue::from(form))
        .map_err(|_| "Requête invalide.".to_string())?
        .send()
        .await
        .map_err(|_| "Serveur injoignable.".to_string())?;
    if resp.ok() {
        resp.json::<proto::Media>()
            .await
            .map_err(|_| "Réponse serveur invalide.".to_string())
    } else {
        let msg = resp
            .json::<proto::ApiError>()
            .await
            .map(|e| e.error)
            .unwrap_or_else(|_| format!("Erreur {}", resp.status()));
        Err(msg)
    }
}
