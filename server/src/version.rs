//! Forced update (docs/plan-e2ee.md, "Cutover"): with `MIN_APP_VERSION` set, apps older
//! than it are refused with 426, so nothing unencrypted is sent once E2EE is on.

use crate::{error::Error, state::AppState};
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use proto::e2ee::{too_old, DELIVERY_HEADER, VERSION_HEADER};

pub fn outdated() -> Error {
    Error(
        StatusCode::UPGRADE_REQUIRED,
        "Cette version de Goofy Chat est trop ancienne : installez la mise à jour.".into(),
    )
}

/// Whether the server refuses this app version (never when no minimum is set).
pub fn refused(state: &AppState, version: Option<&str>) -> bool {
    let minimum = &state.config.min_app_version;
    !minimum.is_empty() && too_old(minimum, version)
}

/// Checks requests made by an app: with a session or a delivery token, and sign-in.
/// Plain file reads (`<img>`, `<video>`) carry no header and are let through.
pub async fn check(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let blocked = {
        let headers = request.headers();
        let path = request.uri().path();
        let from_app = headers.contains_key(header::AUTHORIZATION)
            || headers.contains_key(DELIVERY_HEADER)
            || path == "/api/login"
            || path == "/api/register";
        let version = headers.get(VERSION_HEADER).and_then(|v| v.to_str().ok());
        from_app && refused(&state, version)
    };
    if blocked {
        return outdated().into_response();
    }
    next.run(request).await
}
