//! Live UI updates (proto::ui), on every platform (Windows, Linux, Android).
//!
//! The WebView's files come from [`LiveAssets`] instead of straight from the copy built
//! into the app. It serves the newest signed bundle found in the app's data folder, or
//! the built-in copy. The page keeps the same origin, so its storage (session, E2EE
//! keys) is untouched.
//!
//! A background thread asks the server for the latest bundle, checks the Ed25519
//! signature against the key built into this app, downloads the files, checks each
//! SHA-256, and keeps the bundle for the next start. The page can also apply it at once
//! (`ui_apply`, which reloads the page).
//!
//! Safety nets: a bundle that needs a newer shell ([`proto::ui::SHELL_API`]) is ignored.
//! A bundle whose page never reports `ui_booted` twice in a row is set aside, and the
//! built-in copy comes back.

use std::{
    borrow::Cow,
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock, RwLock,
    },
    time::Duration,
};

use proto::ui::{self, verify, FileEntry, Manifest, Published, MANIFEST_FILE, SIGNATURE_FILE};
use serde::{Deserialize, Serialize};
use tauri::{
    utils::assets::{AssetKey, AssetsIter, CspHash},
    App, AppHandle, Assets, Manager, Wry,
};

/// Same default as the interface (`app/src/api.rs`).
const SERVER: &str = match option_env!("CHAT_SERVER") {
    Some(s) => s,
    None => "https://goofychat.duckdns.org",
};
/// First check shortly after start, then this often while the app runs.
const FIRST_CHECK: Duration = Duration::from_secs(8);
const INTERVAL: Duration = Duration::from_secs(3 * 3600);
/// Starts without `ui_booted` before a bundle is set aside.
const MAX_FAILED_BOOTS: u32 = 2;
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_TOTAL: u64 = 256 * 1024 * 1024;

/// A bundle loaded into memory and fully checked.
struct Bundle {
    manifest: Manifest,
    files: HashMap<String, Vec<u8>>,
}

/// What survives restarts, in `<data>/ui/state.json`.
#[derive(Serialize, Deserialize, Default)]
struct Saved {
    /// The downloaded bundle to use, if newer than the built-in copy.
    current: Option<u64>,
    /// Starts of `current` not yet confirmed by `ui_booted`.
    boots: u32,
    /// Bundles that failed to start: never used or downloaded again.
    bad: Vec<u64>,
}

/// Shared by the asset provider, the updater thread and the commands.
pub struct Live {
    dir: OnceLock<PathBuf>,
    app: OnceLock<AppHandle>,
    /// The bundle served to the WebView; `None` = the built-in copy.
    active: RwLock<Option<Arc<Bundle>>>,
    decided: OnceLock<()>,
    /// Built into this app: from its `ui-manifest.json` (0 when it has none).
    builtin_build: u64,
    builtin_version: String,
    /// A newer bundle on disk, ready for `ui_apply` or the next start.
    ready: Mutex<Option<(u64, String)>>,
    checking: AtomicBool,
    saved: Mutex<()>,
}

/// The asset provider put into the Tauri context in place of the built-in one.
pub struct LiveAssets {
    builtin: Box<dyn Assets<Wry>>,
    live: Arc<Live>,
}

struct NoAssets;

impl Assets<Wry> for NoAssets {
    fn get(&self, _: &AssetKey) -> Option<Cow<'_, [u8]>> {
        None
    }
    fn iter(&self) -> Box<AssetsIter<'_>> {
        Box::new(std::iter::empty())
    }
    fn csp_hashes(&self, _: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
        Box::new(std::iter::empty())
    }
}

/// Wraps the context's assets. Returns the shared state for `.manage()` and the commands.
pub fn install(context: &mut tauri::Context<Wry>) -> Arc<Live> {
    let builtin = context.set_assets(Box::new(NoAssets));
    let (builtin_build, builtin_version) = builtin
        .get(&AssetKey::from(MANIFEST_FILE))
        .and_then(|bytes| serde_json::from_slice::<Manifest>(&bytes).ok())
        .map(|m| (m.build, m.version))
        .unwrap_or_else(|| (0, context.package_info().version.to_string()));
    let live = Arc::new(Live {
        dir: OnceLock::new(),
        app: OnceLock::new(),
        active: RwLock::new(None),
        decided: OnceLock::new(),
        builtin_build,
        builtin_version,
        ready: Mutex::new(None),
        checking: AtomicBool::new(false),
        saved: Mutex::new(()),
    });
    context.set_assets(Box::new(LiveAssets { builtin, live: live.clone() }));
    live
}

impl Assets<Wry> for LiveAssets {
    fn setup(&self, app: &App<Wry>) {
        if let Ok(data) = app.path().app_local_data_dir() {
            let _ = self.live.dir.set(data.join("ui"));
        }
        let _ = self.live.app.set(app.handle().clone());
        // Before the page asks for its first file, when possible.
        self.live.decide();
        let live = self.live.clone();
        std::thread::spawn(move || {
            std::thread::sleep(FIRST_CHECK);
            loop {
                let _ = live.check();
                std::thread::sleep(INTERVAL);
            }
        });
    }

    fn get(&self, key: &AssetKey) -> Option<Cow<'_, [u8]>> {
        self.live.decide();
        let path = key.as_ref().trim_start_matches('/');
        let active = self.live.active.read().unwrap().clone();
        match active {
            // Only this bundle's files: never a mix of two versions.
            Some(bundle) => bundle.files.get(path).map(|b| Cow::Owned(b.clone())),
            None => self.builtin.get(key),
        }
    }

    fn iter(&self) -> Box<AssetsIter<'_>> {
        self.builtin.iter()
    }

    fn csp_hashes(&self, html_path: &AssetKey) -> Box<dyn Iterator<Item = CspHash<'_>> + '_> {
        self.builtin.csp_hashes(html_path)
    }
}

fn agent() -> Result<ureq::Agent, String> {
    let builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(60))
        .user_agent("GoofyChat-shell");
    #[cfg(desktop)]
    let builder = {
        let tls = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
        builder.tls_connector(Arc::new(tls))
    };
    Ok(builder.build())
}

/// Percent-encodes a bundle path for the URL (keeps `/` and unreserved characters).
fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn get_bytes(agent: &ureq::Agent, url: &str, limit: u64) -> Result<Option<Vec<u8>>, String> {
    let response = match agent.get(url).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut bytes = Vec::new();
    response.into_reader().take(limit + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("réponse trop grande".into());
    }
    Ok(Some(bytes))
}

/// Reads and checks a bundle kept on disk.
fn load_bundle(dir: &Path) -> Result<Bundle, String> {
    let manifest_bytes = std::fs::read(dir.join(MANIFEST_FILE)).map_err(|e| e.to_string())?;
    let signature = std::fs::read_to_string(dir.join(SIGNATURE_FILE)).map_err(|e| e.to_string())?;
    let manifest = verify::manifest(&manifest_bytes, &signature)?;
    if manifest.min_shell_api > ui::SHELL_API {
        return Err("interface trop récente pour cette application".into());
    }
    let mut files = HashMap::with_capacity(manifest.files.len());
    for entry in &manifest.files {
        let data = std::fs::read(dir.join(&entry.path)).map_err(|e| format!("{}: {e}", entry.path))?;
        if !verify::file(entry, &data) {
            return Err(format!("{} altéré", entry.path));
        }
        files.insert(entry.path.clone(), data);
    }
    Ok(Bundle { manifest, files })
}

fn write_file(dir: &Path, entry: &FileEntry, data: &[u8]) -> Result<(), String> {
    let path = dir.join(&entry.path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, data).map_err(|e| format!("{}: {e}", entry.path))
}

#[derive(Serialize, Clone)]
pub struct Status {
    /// Version of the interface on screen, and its build (0 = built in).
    version: String,
    build: u64,
    builtin_version: String,
    /// A newer interface downloaded and ready (`ui_apply`).
    ready: Option<String>,
    shell_api: u32,
}

impl Live {
    fn dir(&self) -> Option<&PathBuf> {
        self.dir.get()
    }

    fn load_saved(&self) -> Saved {
        self.dir()
            .and_then(|d| std::fs::read(d.join("state.json")).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn store(&self, saved: &Saved) {
        let Some(dir) = self.dir() else { return };
        let _ = std::fs::create_dir_all(dir);
        let tmp = dir.join(".state.json.part");
        if let Ok(json) = serde_json::to_vec(saved) {
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join("state.json"));
            }
        }
    }

    /// Picks the bundle for this run, once: the downloaded one when it is newer than the
    /// built-in copy, checks out, and has not failed to start too often.
    fn decide(&self) {
        self.decided.get_or_init(|| {
            let Some(dir) = self.dir().cloned() else { return };
            let _guard = self.saved.lock().unwrap();
            let mut saved = self.load_saved();
            let Some(build) = saved.current.filter(|b| *b > self.builtin_build && !saved.bad.contains(b)) else {
                return;
            };
            if saved.boots >= MAX_FAILED_BOOTS {
                eprintln!("live UI: build {build} never started, back to the built-in interface");
                saved.bad.push(build);
                saved.current = None;
                saved.boots = 0;
                self.store(&saved);
                return;
            }
            match load_bundle(&dir.join(build.to_string())) {
                Ok(bundle) if bundle.manifest.build == build => {
                    saved.boots += 1;
                    self.store(&saved);
                    *self.active.write().unwrap() = Some(Arc::new(bundle));
                }
                Ok(_) | Err(_) => {
                    saved.current = None;
                    saved.boots = 0;
                    self.store(&saved);
                }
            }
        });
    }

    fn active_build(&self) -> u64 {
        self.active.read().unwrap().as_ref().map_or(self.builtin_build, |b| b.manifest.build)
    }

    pub fn status(&self) -> Status {
        let active = self.active.read().unwrap().clone();
        Status {
            version: active.as_ref().map_or_else(|| self.builtin_version.clone(), |b| b.manifest.version.clone()),
            build: active.as_ref().map_or(self.builtin_build, |b| b.manifest.build),
            builtin_version: self.builtin_version.clone(),
            ready: self.ready.lock().unwrap().as_ref().map(|(_, v)| v.clone()),
            shell_api: ui::SHELL_API,
        }
    }

    /// The page started fine: the bundle on screen is good.
    pub fn booted(&self) {
        let _guard = self.saved.lock().unwrap();
        let mut saved = self.load_saved();
        if saved.boots != 0 {
            saved.boots = 0;
            self.store(&saved);
        }
    }

    /// Asks the server for a newer bundle and downloads it. `Ok(Some(version))` when one
    /// is ready (now or from an earlier check), `Ok(None)` when up to date.
    pub fn check(&self) -> Result<Option<String>, String> {
        if self.checking.swap(true, Ordering::SeqCst) {
            return Ok(self.ready.lock().unwrap().as_ref().map(|(_, v)| v.clone()));
        }
        let result = self.check_inner();
        self.checking.store(false, Ordering::SeqCst);
        if let Err(e) = &result {
            eprintln!("live UI: {e}");
        }
        result
    }

    fn check_inner(&self) -> Result<Option<String>, String> {
        let dir = self.dir().cloned().ok_or("dossier de données indisponible")?;
        let agent = agent()?;
        let Some(body) = get_bytes(&agent, &format!("{SERVER}/api/ui/latest"), 1024 * 1024)? else {
            return Ok(None);
        };
        let published: Published = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        let manifest = verify::manifest(published.manifest.as_bytes(), &published.signature)?;
        let build = manifest.build;
        let saved = self.load_saved();
        let newest_known = self.active_build().max(saved.current.unwrap_or(0));
        if manifest.min_shell_api > ui::SHELL_API || saved.bad.contains(&build) {
            return Ok(None);
        }
        if build <= newest_known {
            // Already on screen, or downloaded earlier and waiting.
            let ready = (build > self.active_build() && saved.current == Some(build)).then(|| manifest.version.clone());
            if let Some(version) = &ready {
                *self.ready.lock().unwrap() = Some((build, version.clone()));
            }
            return Ok(ready);
        }
        let total: u64 = manifest.files.iter().map(|f| f.size).sum();
        if total > MAX_TOTAL || manifest.files.iter().any(|f| f.size > MAX_FILE) {
            return Err("interface trop volumineuse".into());
        }

        let staging = dir.join(format!(".{build}.part"));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
        // Files that did not change (fonts...) are copied from the bundle on screen.
        let active = self.active.read().unwrap().clone();
        let known: HashMap<&str, &Vec<u8>> = active
            .as_ref()
            .map(|b| b.manifest.files.iter().filter_map(|f| Some((f.sha256.as_str(), b.files.get(&f.path)?))).collect())
            .unwrap_or_default();
        for entry in &manifest.files {
            let data = match known.get(entry.sha256.as_str()) {
                Some(bytes) => (*bytes).clone(),
                None => {
                    let url = format!("{SERVER}/api/ui/files/{build}/{}", encode_path(&entry.path));
                    get_bytes(&agent, &url, entry.size)?.ok_or_else(|| format!("{} introuvable", entry.path))?
                }
            };
            if !verify::file(entry, &data) {
                return Err(format!("{} ne correspond pas au manifeste", entry.path));
            }
            write_file(&staging, entry, &data)?;
        }
        std::fs::write(staging.join(MANIFEST_FILE), published.manifest.as_bytes()).map_err(|e| e.to_string())?;
        std::fs::write(staging.join(SIGNATURE_FILE), published.signature.as_bytes()).map_err(|e| e.to_string())?;
        let target = dir.join(build.to_string());
        let _ = std::fs::remove_dir_all(&target);
        std::fs::rename(&staging, &target).map_err(|e| e.to_string())?;

        {
            let _guard = self.saved.lock().unwrap();
            let mut saved = self.load_saved();
            saved.current = Some(build);
            saved.boots = 0;
            self.store(&saved);
        }
        self.prune(&dir, build);
        *self.ready.lock().unwrap() = Some((build, manifest.version.clone()));
        self.announce(&manifest.version);
        Ok(Some(manifest.version))
    }

    /// Deletes downloaded bundles other than `keep` and the one on screen.
    fn prune(&self, dir: &Path, keep: u64) {
        let on_screen = self.active_build();
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let stale = match name.parse::<u64>() {
                Ok(build) => build != keep && build != on_screen,
                Err(_) => name.ends_with(".part") && name != ".state.json.part",
            };
            if stale && entry.path().is_dir() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// Tells the page a new interface is ready (it offers to reload).
    fn announce(&self, version: &str) {
        let Some(window) = self.app.get().and_then(|a| a.get_webview_window("main")) else { return };
        let arg = serde_json::to_string(version).unwrap_or_else(|_| "\"\"".into());
        let _ = window.eval(format!("window.__goofyUiUpdate && window.__goofyUiUpdate({arg})"));
    }

    /// Switches to the ready bundle now and reloads the page.
    pub fn apply(&self) -> Result<(), String> {
        let (build, _) = self.ready.lock().unwrap().clone().ok_or("Aucune mise à jour prête.")?;
        let dir = self.dir().cloned().ok_or("dossier de données indisponible")?;
        let bundle = load_bundle(&dir.join(build.to_string()))?;
        {
            let _guard = self.saved.lock().unwrap();
            let mut saved = self.load_saved();
            saved.current = Some(build);
            saved.boots = 1;
            self.store(&saved);
        }
        *self.active.write().unwrap() = Some(Arc::new(bundle));
        *self.ready.lock().unwrap() = None;
        let window = self.app.get().and_then(|a| a.get_webview_window("main")).ok_or("fenêtre introuvable")?;
        window.eval("location.reload()").map_err(|e| e.to_string())
    }
}

// ---- commands (registered in lib.rs) ----

#[tauri::command]
pub fn ui_status(live: tauri::State<'_, Arc<Live>>) -> Status {
    live.status()
}

#[tauri::command]
pub fn ui_booted(live: tauri::State<'_, Arc<Live>>) {
    live.booted();
}

/// "update:<version>" (downloaded and ready), "latest" or "error".
#[tauri::command]
pub async fn ui_check_now(live: tauri::State<'_, Arc<Live>>) -> Result<String, String> {
    let live = live.inner().clone();
    let result = tauri::async_runtime::spawn_blocking(move || live.check()).await.map_err(|e| e.to_string())?;
    Ok(match result {
        Ok(Some(version)) => format!("update:{version}"),
        Ok(None) => "latest".into(),
        Err(_) => "error".into(),
    })
}

#[tauri::command]
pub async fn ui_apply(live: tauri::State<'_, Arc<Live>>) -> Result<(), String> {
    let live = live.inner().clone();
    tauri::async_runtime::spawn_blocking(move || live.apply()).await.map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::encode_path;

    #[test]
    fn paths_are_encoded() {
        assert_eq!(encode_path("snippets/a-1/js/bridge.js"), "snippets/a-1/js/bridge.js");
        assert_eq!(encode_path("fonts/Caveat Brush.woff2"), "fonts/Caveat%20Brush.woff2");
        assert_eq!(encode_path("é"), "%C3%A9");
    }
}
