//! Pure-Rust localStorage & IndexedDB binary asset store for custom fonts,
//! custom ringtones, and client preferences.

use futures_channel::oneshot;
use js_sys::{ArrayBuffer, Uint8Array};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    IdbDatabase, IdbFactory, IdbOpenDbRequest, IdbRequest, IdbTransactionMode, IdbVersionChangeEvent,
};

const DB_NAME: &str = "goofychat_assets";
const STORE_NAME: &str = "blobs";

pub fn ls_get(key: &str) -> Option<String> {
    let win = web_sys::window()?;
    let storage = win.local_storage().ok()??;
    storage.get_item(key).ok()?
}

pub fn ls_set(key: &str, val: &str) {
    if let Some(win) = web_sys::window() {
        if let Ok(Some(storage)) = win.local_storage() {
            let _ = storage.set_item(key, val);
        }
    }
}

pub fn ls_remove(key: &str) {
    if let Some(win) = web_sys::window() {
        if let Ok(Some(storage)) = win.local_storage() {
            let _ = storage.remove_item(key);
        }
    }
}

pub fn now_ms() -> f64 {
    js_sys::Date::now()
}

pub async fn read_file_bytes(file: &web_sys::File) -> Result<Vec<u8>, String> {
    let promise = file.array_buffer();
    let buf = JsFuture::from(promise)
        .await
        .map_err(|_| "Impossible de lire le fichier.".to_string())?;
    let ab: ArrayBuffer = buf
        .dyn_into()
        .map_err(|_| "Tampon de fichier invalide.".to_string())?;
    let view = Uint8Array::new(&ab);
    Ok(view.to_vec())
}

fn idb_factory() -> Result<IdbFactory, String> {
    let win = web_sys::window().ok_or_else(|| "Fenêtre indisponible.".to_string())?;
    let val = js_sys::Reflect::get(&win, &JsValue::from_str("indexedDB"))
        .map_err(|_| "IndexedDB indisponible.".to_string())?;
    val.dyn_into::<IdbFactory>()
        .map_err(|_| "IndexedDB non supporté.".to_string())
}

async fn open_db() -> Result<IdbDatabase, String> {
    let factory = idb_factory()?;
    let req: IdbOpenDbRequest = factory
        .open_with_u32(DB_NAME, 1)
        .map_err(|_| "Ouverture IndexedDB impossible.".to_string())?;

    let req_upgrade = req.clone();
    let on_upgrade = Closure::once(move |_ev: IdbVersionChangeEvent| {
        if let Ok(res) = req_upgrade.result() {
            if let Ok(db) = res.dyn_into::<IdbDatabase>() {
                let names = db.object_store_names();
                if !names.contains(STORE_NAME) {
                    let _ = db.create_object_store(STORE_NAME);
                }
            }
        }
    });
    req.set_onupgradeneeded(Some(on_upgrade.as_ref().unchecked_ref()));

    let (tx, rx) = oneshot::channel::<Result<IdbDatabase, String>>();
    let tx_ok = std::rc::Rc::new(std::cell::RefCell::new(Some(tx)));
    let tx_err = tx_ok.clone();

    let req_ok = req.clone();
    let on_success = Closure::once(move |_ev: web_sys::Event| {
        let res = req_ok
            .result()
            .ok()
            .and_then(|v| v.dyn_into::<IdbDatabase>().ok())
            .ok_or_else(|| "Base locale invalide.".to_string());
        if let Some(tx) = tx_ok.borrow_mut().take() {
            let _ = tx.send(res);
        }
    });
    let on_error = Closure::once(move |_ev: web_sys::Event| {
        if let Some(tx) = tx_err.borrow_mut().take() {
            let _ = tx.send(Err("Erreur d'ouverture IndexedDB.".to_string()));
        }
    });

    req.set_onsuccess(Some(on_success.as_ref().unchecked_ref()));
    req.set_onerror(Some(on_error.as_ref().unchecked_ref()));

    let result = rx
        .await
        .map_err(|_| "Ouverture annulée.".to_string())?;
    req.set_onupgradeneeded(None);
    req.set_onsuccess(None);
    req.set_onerror(None);
    drop(on_upgrade);
    drop(on_success);
    drop(on_error);
    result
}

async fn await_request(req: &IdbRequest) -> Result<JsValue, String> {
    let (tx, rx) = oneshot::channel::<Result<JsValue, String>>();
    let tx_ok = std::rc::Rc::new(std::cell::RefCell::new(Some(tx)));
    let tx_err = tx_ok.clone();
    let req_ok = req.clone();

    let on_success = Closure::once(move |_ev: web_sys::Event| {
        let res = req_ok
            .result()
            .map_err(|_| "Lecture IndexedDB échouée.".to_string());
        if let Some(tx) = tx_ok.borrow_mut().take() {
            let _ = tx.send(res);
        }
    });
    let on_error = Closure::once(move |_ev: web_sys::Event| {
        if let Some(tx) = tx_err.borrow_mut().take() {
            let _ = tx.send(Err("Requête IndexedDB échouée.".to_string()));
        }
    });
    req.set_onsuccess(Some(on_success.as_ref().unchecked_ref()));
    req.set_onerror(Some(on_error.as_ref().unchecked_ref()));

    let result = rx.await.map_err(|_| "Requête annulée.".to_string())?;
    req.set_onsuccess(None);
    req.set_onerror(None);
    drop(on_success);
    drop(on_error);
    result
}

pub async fn put_bytes(key: &str, bytes: &[u8]) -> Result<(), String> {
    let db = open_db().await?;
    let tx = db
        .transaction_with_str_and_mode(STORE_NAME, IdbTransactionMode::Readwrite)
        .map_err(|_| "Transaction IndexedDB impossible.".to_string())?;
    let store = tx
        .object_store(STORE_NAME)
        .map_err(|_| "Magasin IndexedDB introuvable.".to_string())?;
    let arr = Uint8Array::from(bytes);
    let req = store
        .put_with_key(&arr.into(), &JsValue::from_str(key))
        .map_err(|_| "Écriture IndexedDB impossible.".to_string())?;
    let res = await_request(&req).await;
    db.close();
    res.map(|_| ())
}

pub async fn get_bytes(key: &str) -> Result<Option<Vec<u8>>, String> {
    let db = open_db().await?;
    let tx = db
        .transaction_with_str_and_mode(STORE_NAME, IdbTransactionMode::Readonly)
        .map_err(|_| "Transaction IndexedDB impossible.".to_string())?;
    let store = tx
        .object_store(STORE_NAME)
        .map_err(|_| "Magasin IndexedDB introuvable.".to_string())?;
    let req = store
        .get(&JsValue::from_str(key))
        .map_err(|_| "Lecture IndexedDB impossible.".to_string())?;
    let val = await_request(&req).await;
    db.close();
    let val = val?;
    if val.is_undefined() || val.is_null() {
        return Ok(None);
    }
    if let Ok(arr) = val.clone().dyn_into::<Uint8Array>() {
        return Ok(Some(arr.to_vec()));
    }
    if let Ok(ab) = val.dyn_into::<ArrayBuffer>() {
        return Ok(Some(Uint8Array::new(&ab).to_vec()));
    }
    Ok(None)
}

pub async fn delete_key(key: &str) -> Result<(), String> {
    let db = open_db().await?;
    let tx = db
        .transaction_with_str_and_mode(STORE_NAME, IdbTransactionMode::Readwrite)
        .map_err(|_| "Transaction IndexedDB impossible.".to_string())?;
    let store = tx
        .object_store(STORE_NAME)
        .map_err(|_| "Magasin IndexedDB introuvable.".to_string())?;
    let req = store
        .delete(&JsValue::from_str(key))
        .map_err(|_| "Suppression IndexedDB impossible.".to_string())?;
    let res = await_request(&req).await;
    db.close();
    res.map(|_| ())
}
