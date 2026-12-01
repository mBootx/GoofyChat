//! Live UI updates (proto::ui): the published interface bundle, for the app shells.
//!
//! `tools/ui-bundle publish` writes `UI_DIR/latest.json` and `UI_DIR/builds/<build>/…`
//! (a host folder mounted read-only). The server only hands them out: the shells check
//! the Ed25519 signature themselves, so nothing here is trusted. No session is needed,
//! since the sign-in screen is part of the bundle.

use crate::{error::Result, state::AppState};
use axum::{
    extract::State,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
};

/// `GET /api/ui/latest`: proto::ui::Published, or 404 before the first publication.
pub async fn latest(State(state): State<AppState>) -> Result<Response> {
    let path = state.config.ui_dir.join("latest.json");
    match tokio::fs::read(&path).await {
        Ok(bytes) => Ok((
            [(header::CONTENT_TYPE, "application/json"), (header::CACHE_CONTROL, "no-cache")],
            bytes,
        )
            .into_response()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(StatusCode::NOT_FOUND.into_response()),
        Err(e) => Err(e.into()),
    }
}
