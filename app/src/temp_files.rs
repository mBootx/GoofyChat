//! Pure-Rust chunked uploader and formatters for 24-hour temporary large files (up to 1 GB).

use crate::{api, local_store};
use gloo_net::http::Request;
use js_sys::{ArrayBuffer, Uint8Array};
use proto::{limits, ChunkResponse, InitTempResponse, InitTempUpload, TempFile};
use std::{cell::Cell, rc::Rc};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

#[derive(Clone, Debug, PartialEq)]
pub struct UploadProgress {
    pub name: String,
    pub sent: u64,
    pub total: u64,
}

pub fn temp_file_url(id: &str) -> String {
    format!("{}/api/temp-files/{id}", api::SERVER)
}

pub fn format_size(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    if b >= 1024.0 * 1024.0 * 1024.0 {
        format!("{:.2} Go", b / (1024.0 * 1024.0 * 1024.0))
    } else if b >= 1024.0 * 1024.0 {
        format!("{:.1} Mo", b / (1024.0 * 1024.0))
    } else if b >= 1024.0 {
        format!("{:.0} Ko", b / 1024.0)
    } else {
        format!("{bytes} o")
    }
}

pub fn format_remaining(expires_at_ms: i64) -> String {
    let now = local_store::now_ms() as i64;
    let diff = expires_at_ms - now;
    if diff <= 0 {
        return "Expiré".into();
    }
    let mins = diff / 60_000;
    let hours = mins / 60;
    let rem_m = mins % 60;
    if hours > 0 {
        format!("Expire dans {hours} h {rem_m:02}")
    } else {
        format!("Expire dans {} min", mins.max(1))
    }
}

pub async fn upload_large_file(
    token: &str,
    file: web_sys::File,
    cancelled: Rc<Cell<bool>>,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<TempFile, String> {
    let total = file.size() as u64;
    if total == 0 || total > limits::TEMP_FILE_BYTES {
        return Err("Taille autorisée : entre 1 octet et 5 Go.".into());
    }
    let name = file.name();
    let mime = file.type_();
    let init: InitTempResponse = api::post(
        token,
        "/api/temp-files/init",
        &InitTempUpload {
            name,
            mime: if mime.is_empty() {
                "application/octet-stream".into()
            } else {
                mime
            },
            size: total,
        },
    )
    .await
    .map_err(|f| f.message)?;

    let chunk_size = (init.chunk_size as u64).max(256 * 1024);
    let mut offset = 0u64;
    on_progress(0, total);

    while offset < total {
        if cancelled.get() {
            let _ = api::delete(token, &format!("/api/temp-files/{}", init.id)).await;
            return Err("Envoi annulé.".into());
        }
        let end = (offset + chunk_size).min(total);
        let slice = file
            .slice_with_f64_and_f64(offset as f64, end as f64)
            .map_err(|_| "Lecture du fragment impossible.".to_string())?;
        let ab_val = JsFuture::from(slice.array_buffer())
            .await
            .map_err(|_| "Lecture du fichier échouée.".to_string())?;
        let ab: ArrayBuffer = ab_val
            .dyn_into()
            .map_err(|_| "Tampon de fragment invalide.".to_string())?;
        let bytes = Uint8Array::new(&ab);

        let url = format!("{}/api/temp-files/{}/chunk?offset={offset}", api::SERVER, init.id);
        let resp = Request::post(&url)
            .header("Authorization", &format!("Bearer {token}"))
            .header(proto::e2ee::VERSION_HEADER, crate::changelog::APP_VERSION)
            .header("Content-Type", "application/octet-stream")
            .body(JsValue::from(bytes))
            .map_err(|_| "Requête fragment invalide.".to_string())?
            .send()
            .await
            .map_err(|_| "Connexion interrompue pendant l'envoi.".to_string())?;

        if !resp.ok() {
            let msg = resp
                .json::<proto::ApiError>()
                .await
                .map(|e| e.error)
                .unwrap_or_else(|_| format!("Erreur {}", resp.status()));
            let _ = api::delete(token, &format!("/api/temp-files/{}", init.id)).await;
            return Err(msg);
        }
        let chunk_res: ChunkResponse = resp
            .json()
            .await
            .map_err(|_| "Réponse fragment invalide.".to_string())?;
        offset = chunk_res.uploaded;
        on_progress(offset, total);
    }

    if cancelled.get() {
        let _ = api::delete(token, &format!("/api/temp-files/{}", init.id)).await;
        return Err("Envoi annulé.".into());
    }

    api::post(token, &format!("/api/temp-files/{}/finish", init.id), &())
        .await
        .map_err(|f| f.message)
}
