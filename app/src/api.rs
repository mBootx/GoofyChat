//! REST client.

use dioxus::prelude::{GlobalSignal, Signal};
use gloo_net::http::{Request, RequestBuilder, Response};
use proto::*;
use serde::{de::DeserializeOwned, Serialize};

/// Override at build time with CHAT_SERVER=https://example.org
pub const SERVER: &str = match option_env!("CHAT_SERVER") {
    Some(s) => s,
    None => "https://goofychat.duckdns.org",
};

/// Set when the server refuses this app version (`426 Upgrade Required` or `Outdated`).
pub static OUTDATED: GlobalSignal<Option<String>> = Signal::global(|| None);

#[derive(Debug, Clone)]
pub struct Failure {
    pub status: u16,
    pub message: String,
}

fn offline<E>(_: E) -> Failure {
    Failure { status: 0, message: "Serveur injoignable. Vérifiez votre connexion.".into() }
}

async fn check(response: Response) -> Result<Response, Failure> {
    if response.ok() {
        return Ok(response);
    }
    let status = response.status();
    let message = response
        .json::<ApiError>()
        .await
        .map(|e| e.error)
        .unwrap_or_else(|_| format!("Erreur {status}"));
    if status == 426 {
        *OUTDATED.write() = Some(message.clone());
    }
    Err(Failure { status, message })
}

fn version(builder: RequestBuilder) -> RequestBuilder {
    builder.header(e2ee::VERSION_HEADER, crate::changelog::APP_VERSION)
}

fn auth(builder: RequestBuilder, token: &str) -> RequestBuilder {
    version(builder).header("Authorization", &format!("Bearer {token}"))
}

/// Raw bytes (an encrypted file) to an endpoint answering JSON.
pub async fn post_bytes<T: DeserializeOwned>(token: &str, path: &str, bytes: &[u8]) -> Result<T, Failure> {
    let response = auth(Request::post(&format!("{SERVER}{path}")), token)
        .header("Content-Type", "application/octet-stream")
        .body(js_sys::Uint8Array::from(bytes))
        .map_err(offline)?
        .send()
        .await
        .map_err(offline)?;
    check(response).await?.json().await.map_err(offline)
}

/// An encrypted file by its id: no session needed (the id is unguessable).
pub async fn get_bytes(path: &str) -> Result<Vec<u8>, Failure> {
    let response = version(Request::get(&format!("{SERVER}{path}"))).send().await.map_err(offline)?;
    check(response).await?.binary().await.map_err(offline)
}

/// E2EE sealed sender: posts an event with the conversation's delivery token and no
/// session, so the server cannot tell who sent it.
pub async fn post_sealed<B: Serialize, T: DeserializeOwned>(path: &str, delivery: &str, body: &B) -> Result<T, Failure> {
    let response = version(Request::post(&format!("{SERVER}{path}")))
        .header(e2ee::DELIVERY_HEADER, delivery)
        .json(body)
        .map_err(offline)?
        .send()
        .await
        .map_err(offline)?;
    check(response).await?.json().await.map_err(offline)
}

/// Deletes an event with its delete secret, without the session.
pub async fn delete_sealed(path: &str, secret: &str) -> Result<(), Failure> {
    let response = version(Request::delete(&format!("{SERVER}{path}")))
        .header(e2ee::DELETE_HEADER, secret)
        .send()
        .await
        .map_err(offline)?;
    check(response).await.map(|_| ())
}

pub async fn get<T: DeserializeOwned>(token: &str, path: &str) -> Result<T, Failure> {
    let response = auth(Request::get(&format!("{SERVER}{path}")), token)
        .send()
        .await
        .map_err(offline)?;
    check(response).await?.json().await.map_err(offline)
}

async fn with_body<B: Serialize>(builder: RequestBuilder, token: &str, body: &B) -> Result<Response, Failure> {
    let response = auth(builder, token)
        .json(body)
        .map_err(offline)?
        .send()
        .await
        .map_err(offline)?;
    check(response).await
}

pub async fn post<B: Serialize, T: DeserializeOwned>(token: &str, path: &str, body: &B) -> Result<T, Failure> {
    let builder = Request::post(&format!("{SERVER}{path}"));
    with_body(builder, token, body).await?.json().await.map_err(offline)
}

/// For endpoints that answer with no content.
pub async fn post_empty(token: &str, path: &str) -> Result<(), Failure> {
    post_unit(token, path, &()).await
}

/// Sends a body to an endpoint that answers with no content.
pub async fn post_unit<B: Serialize>(token: &str, path: &str, body: &B) -> Result<(), Failure> {
    with_body(Request::post(&format!("{SERVER}{path}")), token, body).await.map(|_| ())
}

pub async fn put<B: Serialize, T: DeserializeOwned>(token: &str, path: &str, body: &B) -> Result<T, Failure> {
    let builder = Request::put(&format!("{SERVER}{path}"));
    with_body(builder, token, body).await?.json().await.map_err(offline)
}

pub async fn put_unit<B: Serialize>(token: &str, path: &str, body: &B) -> Result<(), Failure> {
    with_body(Request::put(&format!("{SERVER}{path}")), token, body).await.map(|_| ())
}

pub async fn delete(token: &str, path: &str) -> Result<(), Failure> {
    let response = auth(Request::delete(&format!("{SERVER}{path}")), token)
        .send()
        .await
        .map_err(offline)?;
    check(response).await.map(|_| ())
}

/// URL of a media: encrypted ones (`e:` ids) are decrypted by `e2ee` (empty until ready).
pub fn media_url(id: &str) -> String {
    crate::e2ee::media_url(id)
}

pub fn plain_media_url(id: &str) -> String {
    format!("{SERVER}/api/media/{id}")
}
