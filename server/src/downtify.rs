//! Downtify (song downloader): find a song that is not in goofysound yet and download
//! it. Downtify saves into the folder Navidrome reads, so once Navidrome has indexed the
//! file the song is an ordinary goofysound track, shared like any other.
//!
//! A download takes from seconds to minutes: `POST /api/downtify/download` starts a job
//! and answers at once; the app polls `GET /api/downtify/jobs/{id}`.

use crate::{
    auth::{random_hex, Auth},
    error::{Error, Result},
    links::require_music,
    music::{creds_of, search_songs, Creds},
    state::AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use proto::{DowntifyDownload, DowntifyJob, DowntifySong, Track};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

/// How long a download (and Navidrome noticing the file) may take.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const INDEX_TIMEOUT: Duration = Duration::from_secs(180);
const POLL: Duration = Duration::from_secs(4);

struct Job {
    user: i64,
    started: Instant,
    view: DowntifyJob,
}

fn jobs() -> &'static Mutex<HashMap<String, Job>> {
    static JOBS: OnceLock<Mutex<HashMap<String, Job>>> = OnceLock::new();
    JOBS.get_or_init(Default::default)
}

fn require(state: &AppState) -> Result<()> {
    require_music(state)?;
    if state.config.downtify_url.is_empty() {
        return Err(Error(StatusCode::SERVICE_UNAVAILABLE, "Le téléchargement de musique n'est pas disponible.".into()));
    }
    Ok(())
}

async fn linked(state: &AppState, user: i64) -> Result<Creds> {
    creds_of(state, user)
        .await?
        .ok_or_else(|| Error(StatusCode::FORBIDDEN, "Liez votre compte goofysound dans les réglages.".into()))
}

fn unreachable() -> Error {
    Error(StatusCode::BAD_GATEWAY, "Le téléchargeur ne répond pas, réessayez plus tard.".into())
}

fn text(value: &Value, max: usize) -> String {
    value.as_str().unwrap_or_default().trim().chars().take(max).collect()
}

/// Only song pages of the services Downtify knows.
fn valid_url(url: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "https://music.youtube.com/",
        "https://www.youtube.com/",
        "https://youtube.com/",
        "https://youtu.be/",
        "https://open.spotify.com/track/",
    ];
    url.len() <= 300 && !url.chars().any(char::is_whitespace) && PREFIXES.iter().any(|p| url.starts_with(p))
}

fn song_of(value: &Value) -> Option<DowntifySong> {
    let url = text(&value["url"], 300);
    if !valid_url(&url) {
        return None;
    }
    let artist = match &value["artists"] {
        Value::Array(list) => list.iter().filter_map(|a| a.as_str()).collect::<Vec<_>>().join(", "),
        other => text(other, 200),
    };
    let cover = text(&value["cover_url"], 500);
    Some(DowntifySong {
        url,
        title: Some(text(&value["name"], 200)).filter(|t| !t.is_empty())?,
        artist: artist.chars().take(200).collect(),
        album: text(&value["album_name"], 200),
        duration: value["duration"].as_i64().unwrap_or(0).max(0),
        cover_url: if cover.starts_with("https://") { cover } else { String::new() },
    })
}

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
}

pub async fn search(
    State(state): State<AppState>,
    Auth(user): Auth,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<DowntifySong>>> {
    require(&state)?;
    linked(&state, user.id).await?;
    let q = query.q.trim();
    if q.is_empty() || q.chars().count() > 100 {
        return Ok(Json(vec![]));
    }
    if !state.allow(user.id.to_string(), "downtify-search", 30, Duration::from_secs(60)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Doucement ! Patientez un instant.".into()));
    }
    let url = format!("{}/api/songs/search", state.config.downtify_url);
    let response = state
        .http
        .get(url)
        .query(&[("query", q)])
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| {
            tracing::warn!("downtify search: {}", e.without_url());
            unreachable()
        })?;
    if !response.status().is_success() {
        tracing::warn!("downtify search: HTTP {}", response.status());
        return Err(unreachable());
    }
    let body = crate::music::read_limited(response, 2 << 20).await.ok_or_else(unreachable)?;
    let list: Vec<Value> = serde_json::from_slice(&body).map_err(|_| unreachable())?;
    Ok(Json(list.iter().filter_map(song_of).take(25).collect()))
}

/// Lowercase letters and digits only, to compare titles across tag spellings.
fn plain(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// The library song matching what was downloaded, if Navidrome has it.
pub fn best_match(found: &[Track], title: &str, artist: &str) -> Option<Track> {
    let title = plain(title);
    let first_artist = plain(artist.split(',').next().unwrap_or_default());
    let score = |t: &Track| {
        let (got_title, got_artist) = (plain(&t.title), plain(&t.artist));
        let title_ok = got_title == title
            || (!got_title.is_empty() && (title.contains(&got_title) || got_title.contains(&title)));
        let artist_ok = first_artist.is_empty()
            || got_artist.contains(&first_artist)
            || (!got_artist.is_empty() && first_artist.contains(&got_artist));
        match (title_ok, artist_ok, got_title == title) {
            (true, true, true) => 3,
            (true, true, false) => 2,
            _ => 0,
        }
    };
    found.iter().map(|t| (score(t), t)).filter(|(s, _)| *s > 0).max_by_key(|(s, _)| *s).map(|(_, t)| t.clone())
}

fn finish(id: &str, result: std::result::Result<Track, String>) {
    if let Some(job) = jobs().lock().unwrap().get_mut(id) {
        match result {
            Ok(track) => {
                job.view.state = "done".into();
                job.view.track = Some(track);
            }
            Err(message) => {
                job.view.state = "failed".into();
                job.view.error = message;
            }
        }
    }
}

async fn run(state: AppState, creds: Creds, id: String, wanted: DowntifyDownload) {
    let query = format!("{} {}", wanted.title, wanted.artist.split(',').next().unwrap_or_default());
    // Already in the library: nothing to download.
    if let Ok(found) = search_songs(&state, &creds, query.trim()).await {
        if let Some(track) = best_match(&found, &wanted.title, &wanted.artist) {
            return finish(&id, Ok(track));
        }
    }
    let url = format!("{}/api/download/url", state.config.downtify_url);
    let sent = state
        .streaming
        .post(url)
        .query(&[("url", wanted.url.as_str())])
        .header("content-type", "application/json")
        .body("null")
        .timeout(DOWNLOAD_TIMEOUT)
        .send()
        .await;
    match sent {
        Ok(response) if response.status().is_success() => {}
        Ok(response) => {
            tracing::warn!("downtify download: HTTP {}", response.status());
            return finish(&id, Err("Le téléchargement a échoué.".into()));
        }
        Err(e) => {
            tracing::warn!("downtify download: {}", e.without_url());
            return finish(&id, Err("Le téléchargeur ne répond pas, réessayez plus tard.".into()));
        }
    }
    // Navidrome watches its folder; a scan request speeds it up when the account may
    // ask for one (admins), and is harmless otherwise.
    crate::music::start_scan(&state, &creds).await;
    let start = Instant::now();
    loop {
        if let Ok(found) = search_songs(&state, &creds, query.trim()).await {
            if let Some(track) = best_match(&found, &wanted.title, &wanted.artist) {
                return finish(&id, Ok(track));
            }
        }
        if start.elapsed() > INDEX_TIMEOUT {
            return finish(&id, Err("Téléchargé, mais goofysound ne l'a pas encore trouvé. Cherchez-le dans quelques minutes.".into()));
        }
        tokio::time::sleep(POLL).await;
    }
}

pub async fn download(
    State(state): State<AppState>,
    Auth(user): Auth,
    Json(body): Json<DowntifyDownload>,
) -> Result<Json<DowntifyJob>> {
    require(&state)?;
    let creds = linked(&state, user.id).await?;
    if !valid_url(&body.url) || body.title.trim().is_empty() || body.title.chars().count() > 200 || body.artist.chars().count() > 200 {
        return Err(Error(StatusCode::BAD_REQUEST, "Morceau invalide.".into()));
    }
    if !state.allow(user.id.to_string(), "downtify-download", 20, Duration::from_secs(3600)) {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "Trop de téléchargements : réessayez dans une heure.".into()));
    }
    let id = random_hex(12);
    let view = DowntifyJob { id: id.clone(), state: "pending".into(), track: None, error: String::new() };
    {
        let mut all = jobs().lock().unwrap();
        // Finished jobs are kept an hour for the app to read them.
        all.retain(|_, j| j.started.elapsed() < Duration::from_secs(3600));
        all.insert(id.clone(), Job { user: user.id, started: Instant::now(), view: view.clone() });
    }
    tokio::spawn(run(state, creds, id, body));
    Ok(Json(view))
}

pub async fn job(State(state): State<AppState>, Auth(user): Auth, Path(id): Path<String>) -> Result<Json<DowntifyJob>> {
    require(&state)?;
    let all = jobs().lock().unwrap();
    match all.get(&id).filter(|j| j.user == user.id) {
        Some(job) => Ok(Json(job.view.clone())),
        None => Err(Error(StatusCode::NOT_FOUND, "Téléchargement introuvable.".into())),
    }
}
