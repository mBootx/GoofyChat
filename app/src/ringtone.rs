//! Pure-Rust custom `.mp3` ringtone manager: validation, IndexedDB storage,
//! `HtmlAudioElement` looped/preview playback, and JS bridge for `look.js`.

use crate::local_store;
use js_sys::{Array, Function, Reflect, Uint8Array};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Blob, BlobPropertyBag, HtmlAudioElement, Url};

const RINGTONES_KEY: &str = "goofychat.custom_ringtones";
const MAX_RINGTONES: usize = 10;
const MAX_MP3_BYTES: usize = 100 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomRingtone {
    pub id: String,
    pub name: String,
    pub size: usize,
}

struct ActiveAudio {
    audio: HtmlAudioElement,
    url: String,
}

thread_local! {
    static ACTIVE: RefCell<Option<ActiveAudio>> = const { RefCell::new(None) };
    static BRIDGE_INSTALLED: RefCell<bool> = const { RefCell::new(false) };
}

pub fn looks_like_mp3(bytes: &[u8]) -> bool {
    if bytes.len() < 4 {
        return false;
    }
    if bytes.starts_with(b"ID3") {
        return true;
    }
    bytes
        .windows(2)
        .take(4096)
        .any(|w| w[0] == 0xFF && (w[1] & 0xE0) == 0xE0)
}

pub fn list_ringtones() -> Vec<CustomRingtone> {
    local_store::ls_get(RINGTONES_KEY)
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_list(list: &[CustomRingtone]) {
    if let Ok(json) = serde_json::to_string(list) {
        local_store::ls_set(RINGTONES_KEY, &json);
    }
}

pub async fn import_mp3(file: web_sys::File) -> Result<CustomRingtone, String> {
    let mut list = list_ringtones();
    if list.len() >= MAX_RINGTONES {
        return Err("Maximum 10 sonneries personnalisées.".into());
    }
    if file.size() > MAX_MP3_BYTES as f64 {
        return Err("Fichier MP3 trop volumineux (100 Mo max).".into());
    }
    let bytes = local_store::read_file_bytes(&file).await?;
    if !looks_like_mp3(&bytes) {
        return Err("Le fichier sélectionné n'est pas un MP3 valide.".into());
    }
    let id = format!("r{}", (local_store::now_ms() as u64));
    let key = format!("ringtone:{id}");
    local_store::put_bytes(&key, &bytes).await?;
    let entry = CustomRingtone {
        id,
        name: file.name(),
        size: bytes.len(),
    };
    list.push(entry.clone());
    save_list(&list);
    Ok(entry)
}

pub async fn delete_ringtone(id: &str) {
    let mut list = list_ringtones();
    list.retain(|r| r.id != id);
    save_list(&list);
    let _ = local_store::delete_key(&format!("ringtone:{id}")).await;
}

pub fn stop_custom_ringtone() {
    ACTIVE.with(|cell| {
        if let Some(active) = cell.borrow_mut().take() {
            let _ = active.audio.pause();
            let _ = active.audio.remove_attribute("src");
            let _ = Url::revoke_object_url(&active.url);
        }
    });
}

pub async fn play_custom_ringtone(id: &str, looped: bool, start_sec: f64) -> Result<(), String> {
    stop_custom_ringtone();
    let key = format!("ringtone:{id}");
    let bytes = local_store::get_bytes(&key)
        .await?
        .ok_or_else(|| "Sonnerie introuvable.".to_string())?;

    let arr = Uint8Array::from(bytes.as_slice());
    let parts = Array::new();
    parts.push(&arr.into());
    let bag = BlobPropertyBag::new();
    bag.set_type("audio/mpeg");
    let blob = Blob::new_with_u8_array_sequence_and_options(&parts, &bag)
        .map_err(|_| "Création audio impossible.".to_string())?;
    let url = Url::create_object_url_with_blob(&blob)
        .map_err(|_| "URL audio impossible.".to_string())?;

    let audio = HtmlAudioElement::new_with_src(&url)
        .map_err(|_| "Lecteur audio indisponible.".to_string())?;
    audio.set_loop(looped);
    if start_sec > 0.0 {
        let a = audio.clone();
        let on_meta = Closure::once(move |_: web_sys::Event| {
            let d = a.duration();
            if d.is_finite() && d > start_sec + 2.0 {
                a.set_current_time(start_sec);
            }
        });
        let _ = audio.add_event_listener_with_callback("loadedmetadata", on_meta.as_ref().unchecked_ref());
        on_meta.forget();
    }

    ACTIVE.with(|cell| {
        *cell.borrow_mut() = Some(ActiveAudio {
            audio: audio.clone(),
            url: url.clone(),
        });
    });

    if let Ok(promise) = audio.play() {
        let _ = JsFuture::from(promise).await;
    }
    Ok(())
}

/// Exposes `window.GoofyCustomRing = { start(id, startSec), stop() }` so `js/look.js`
/// can trigger pure-Rust IndexedDB MP3 playback when `sounds.ring === "custom"`.
pub fn install_bridge() {
    let already = BRIDGE_INSTALLED.with(|b| {
        let was = *b.borrow();
        *b.borrow_mut() = true;
        was
    });
    if already {
        return;
    }
    let Some(win) = web_sys::window() else { return };
    let obj = js_sys::Object::new();

    let start_cb = Closure::<dyn Fn(JsValue, JsValue)>::new(|id: JsValue, start: JsValue| {
        let Some(id) = id.as_string() else { return };
        let start_sec = start.as_f64().unwrap_or(0.0);
        wasm_bindgen_futures::spawn_local(async move {
            let _ = play_custom_ringtone(&id, true, start_sec).await;
        });
    });
    let stop_cb = Closure::<dyn Fn()>::new(|| {
        stop_custom_ringtone();
    });

    let start_fn: &Function = start_cb.as_ref().unchecked_ref();
    let stop_fn: &Function = stop_cb.as_ref().unchecked_ref();
    let _ = Reflect::set(&obj, &JsValue::from_str("start"), start_fn);
    let _ = Reflect::set(&obj, &JsValue::from_str("stop"), stop_fn);
    let _ = Reflect::set(&win, &JsValue::from_str("GoofyCustomRing"), &obj);
    start_cb.forget();
    stop_cb.forget();
}
