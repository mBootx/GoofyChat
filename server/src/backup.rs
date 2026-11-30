//! 0.7.0: automatic encrypted backups (docs/contract-0.7.0.md §6, README "Backups").
//!
//! Every night (at `BACKUP_HOUR`, the container's local time) the server writes to
//! `BACKUP_DIR`:
//! - `snapshots/YYYYMMDD-HHMMSS/`: `chat.db.gcm`, a consistent copy of the database
//!   (`VACUUM INTO`, safe while the server runs), and `secret.key.gcm`. A snapshot only
//!   counts once its `complete` marker exists.
//! - `media/<id>.gcm`: every stored file, encrypted once (media files never change).
//!   Files deleted from the server move to `trash/` and stay there for the retention
//!   window, so an older snapshot still finds its files.
//! - `status.json`: the result of the last run.
//!
//! Each new snapshot is decrypted again and checked (`PRAGMA integrity_check`, the key's
//! length) before older snapshots are pruned (`BACKUP_KEEP_DAILY` newest, then one per
//! week for `BACKUP_KEEP_WEEKLY` weeks).
//!
//! Encryption: XChaCha20-Poly1305 in the STREAM construction (64 KiB chunks, so a
//! truncated, reordered or modified file fails to decrypt), with `BACKUP_KEY` (64 hex
//! characters). The key is not stored in the backups: without a copy of it they are
//! unreadable, so keep one away from the server.
//!
//! Command line (`docker compose exec server chat-server <command>`):
//! - `backup-key`: prints a new random key for `BACKUP_KEY`;
//! - `backup-now`: runs one backup now;
//! - `backup-restore <snapshot|latest> <target dir>`: writes `chat.db`, `secret.key` and
//!   `media/` into a new or empty directory, ready to be used as `DATA_DIR`.

use chacha20poly1305::{
    aead::{
        generic_array::GenericArray,
        stream::{DecryptorBE32, EncryptorBE32},
        KeyInit,
    },
    XChaCha20Poly1305,
};
use chrono::{Datelike, Local, NaiveDateTime, TimeZone, Timelike};
use rand::RngCore;
use serde::Serialize;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

/// File header: magic and version, then the 19-byte STREAM nonce prefix.
const MAGIC: &[u8; 5] = b"GCBK\x01";
const NONCE: usize = 19;
const HEADER: u64 = (MAGIC.len() + NONCE) as u64;
/// Plaintext bytes per chunk; each chunk gains a 16-byte tag.
const CHUNK: usize = 64 * 1024;
const TAG: u64 = 16;
/// Files this recent may still be uploading: they wait for the next run.
const SETTLE: Duration = Duration::from_secs(10 * 60);
const SNAPSHOT_DB: &str = "chat.db.gcm";
const SNAPSHOT_KEY: &str = "secret.key.gcm";
const COMPLETE: &str = "complete";

type R<T> = Result<T, String>;

fn err(context: &str) -> impl Fn(io::Error) -> String + '_ {
    move |e| format!("{context}: {e}")
}

/// Backup settings, from the environment. None when `BACKUP_DIR` is empty.
#[derive(Clone)]
pub struct Settings {
    pub dir: PathBuf,
    key: [u8; 32],
    /// Hour of the day (0-23, local time) of the nightly run.
    pub hour: u32,
    pub keep_daily: usize,
    pub keep_weekly: usize,
}

impl Settings {
    pub fn from_env() -> R<Option<Settings>> {
        let var = |k: &str| std::env::var(k).unwrap_or_default().trim().to_string();
        let dir = var("BACKUP_DIR");
        if dir.is_empty() {
            return Ok(None);
        }
        let key = parse_key(&var("BACKUP_KEY"))
            .ok_or("BACKUP_KEY must be 64 hex characters (chat-server backup-key prints one)")?;
        let number = |k: &str, default: usize| -> R<usize> {
            let v = var(k);
            if v.is_empty() {
                Ok(default)
            } else {
                v.parse().map_err(|_| format!("{k} must be a number"))
            }
        };
        let hour = number("BACKUP_HOUR", 4)?;
        if hour > 23 {
            return Err("BACKUP_HOUR must be 0-23".into());
        }
        Ok(Some(Settings {
            dir: dir.into(),
            key,
            hour: hour as u32,
            keep_daily: number("BACKUP_KEEP_DAILY", 7)?.max(1),
            keep_weekly: number("BACKUP_KEEP_WEEKLY", 4)?,
        }))
    }

    #[cfg(test)]
    pub fn for_tests(dir: PathBuf, key: [u8; 32]) -> Settings {
        Settings { dir, key, hour: 4, keep_daily: 2, keep_weekly: 1 }
    }

    /// Days a deleted file stays in `trash/`: as long as the oldest kept snapshot.
    fn trash_days(&self) -> u64 {
        (self.keep_daily + 7 * self.keep_weekly + 1) as u64
    }
}

fn parse_key(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(key)
}

fn new_key() -> String {
    let mut key = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut key);
    key.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- encryption ----

fn aead(key: &[u8; 32]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(GenericArray::from_slice(key))
}

/// Size of the sealed form of `size` plaintext bytes (used to skip files already mirrored).
fn sealed_len(size: u64) -> u64 {
    let chunks = if size == 0 { 1 } else { size.div_ceil(CHUNK as u64) };
    HEADER + size + chunks * TAG
}

/// Encrypts while writing. Call [`Sealer::finish`]: dropping it loses the last chunk.
struct Sealer<W: Write> {
    out: W,
    stream: Option<EncryptorBE32<XChaCha20Poly1305>>,
    buf: Vec<u8>,
}

impl<W: Write> Sealer<W> {
    fn new(mut out: W, key: &[u8; 32]) -> io::Result<Self> {
        let mut nonce = [0u8; NONCE];
        rand::rngs::OsRng.fill_bytes(&mut nonce);
        out.write_all(MAGIC)?;
        out.write_all(&nonce)?;
        let stream = EncryptorBE32::from_aead(aead(key), GenericArray::from_slice(&nonce));
        Ok(Sealer { out, stream: Some(stream), buf: Vec::with_capacity(2 * CHUNK) })
    }

    fn finish(mut self) -> io::Result<W> {
        let stream = self.stream.take().expect("finished once");
        let sealed = stream.encrypt_last(self.buf.as_slice()).map_err(|_| io::Error::other("encryption"))?;
        self.out.write_all(&sealed)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

impl<W: Write> Write for Sealer<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        // Keep at least one byte back, so the last chunk is never an empty extra one.
        while self.buf.len() > CHUNK {
            let rest = self.buf.split_off(CHUNK);
            let stream = self.stream.as_mut().expect("not finished");
            let sealed = stream.encrypt_next(self.buf.as_slice()).map_err(|_| io::Error::other("encryption"))?;
            self.out.write_all(&sealed)?;
            self.buf = rest;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Reads up to `n` bytes; fewer only at the end of the input.
fn read_up_to(input: &mut impl Read, n: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; n];
    let mut filled = 0;
    while filled < n {
        match input.read(&mut buf[filled..])? {
            0 => break,
            read => filled += read,
        }
    }
    buf.truncate(filled);
    Ok(buf)
}

/// Decrypts a sealed stream into `out`; fails on a wrong key or any change to the file.
fn open_stream(mut input: impl Read, out: &mut impl Write, key: &[u8; 32]) -> R<u64> {
    let mut header = [0u8; HEADER as usize];
    input.read_exact(&mut header).map_err(|_| "not a Goofy Chat backup file".to_string())?;
    if &header[..MAGIC.len()] != MAGIC {
        return Err("not a Goofy Chat backup file".into());
    }
    let mut stream = Some(DecryptorBE32::from_aead(aead(key), GenericArray::from_slice(&header[MAGIC.len()..])));
    let bad = || "wrong BACKUP_KEY, or the file is damaged".to_string();
    let size = CHUNK + TAG as usize;
    let mut current = read_up_to(&mut input, size).map_err(err("read"))?;
    let mut written = 0u64;
    loop {
        let next = read_up_to(&mut input, size).map_err(err("read"))?;
        let plain = if next.is_empty() {
            stream.take().expect("last chunk once").decrypt_last(current.as_slice()).map_err(|_| bad())?
        } else {
            stream.as_mut().expect("not finished").decrypt_next(current.as_slice()).map_err(|_| bad())?
        };
        out.write_all(&plain).map_err(err("write"))?;
        written += plain.len() as u64;
        if next.is_empty() {
            return Ok(written);
        }
        current = next;
    }
}

/// Encrypts `src` into `dst` through a `.part` file, so `dst` is always complete.
fn seal_file(src: &Path, dst: &Path, key: &[u8; 32]) -> R<()> {
    let part = dst.with_extension("part");
    let result = (|| -> io::Result<()> {
        let mut input = BufReader::new(File::open(src)?);
        let mut sealer = Sealer::new(BufWriter::new(File::create(&part)?), key)?;
        io::copy(&mut input, &mut sealer)?;
        let out = sealer.finish()?;
        out.into_inner().map_err(|e| e.into_error())?.sync_all()
    })();
    match result.and_then(|()| fs::rename(&part, dst)) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&part);
            Err(format!("{}: {e}", src.display()))
        }
    }
}

/// Decrypts `src` into a new file `dst`.
fn open_file(src: &Path, dst: &Path, key: &[u8; 32]) -> R<u64> {
    let input = BufReader::new(File::open(src).map_err(err("open backup"))?);
    let mut out = BufWriter::new(File::create_new(dst).map_err(err("create"))?);
    let result = open_stream(input, &mut out, key).and_then(|n| out.flush().map(|()| n).map_err(|e| e.to_string()));
    if result.is_err() {
        let _ = fs::remove_file(dst);
    }
    result.map_err(|e| format!("{}: {e}", src.display()))
}

// ---- one run ----

/// What the last run did, in `status.json`.
#[derive(Serialize, Default)]
pub struct Status {
    pub ok: bool,
    /// Unix ms.
    pub finished_at: i64,
    pub duration_ms: u64,
    pub snapshot: String,
    pub database_bytes: u64,
    pub media_files: usize,
    pub media_new: usize,
    pub media_trashed: usize,
    pub snapshots_kept: usize,
    pub error: Option<String>,
}

/// Runs one backup of `data_dir` (database through `db`) and records it in `status.json`.
pub async fn run(db: &SqlitePool, data_dir: &Path, settings: &Settings) -> Status {
    let started = Instant::now();
    let mut status = Status::default();
    if let Err(e) = run_inner(db, data_dir, settings, &mut status).await {
        status.error = Some(e);
    } else {
        status.ok = true;
    }
    status.finished_at = crate::auth::now_ms();
    status.duration_ms = started.elapsed().as_millis() as u64;
    if let Ok(json) = serde_json::to_vec_pretty(&status) {
        let _ = fs::write(settings.dir.join("status.json"), json);
    }
    status
}

async fn run_inner(db: &SqlitePool, data_dir: &Path, settings: &Settings, status: &mut Status) -> R<()> {
    for sub in ["snapshots", "media", "trash"] {
        fs::create_dir_all(settings.dir.join(sub)).map_err(err("create the backup folders"))?;
    }
    // Media first: a snapshot then never refers to a file missing from the backup.
    let (dir, data, s) = (settings.dir.clone(), data_dir.to_path_buf(), settings.clone());
    let (files, new, trashed) = tokio::task::spawn_blocking(move || mirror_media(&data, &dir, &s))
        .await
        .map_err(|e| e.to_string())??;
    status.media_files = files;
    status.media_new = new;
    status.media_trashed = trashed;

    let name = Local::now().format("%Y%m%d-%H%M%S").to_string();
    let copy = data_dir.join(format!("backup-{name}.db"));
    let _ = fs::remove_file(&copy);
    sqlx::query("VACUUM INTO ?")
        .bind(copy.to_string_lossy().into_owned())
        .execute(db)
        .await
        .map_err(|e| format!("database copy: {e}"))?;
    status.database_bytes = fs::metadata(&copy).map(|m| m.len()).unwrap_or(0);
    let part = settings.dir.join("snapshots").join(format!("{name}.part"));
    let sealed = (|| -> R<()> {
        fs::create_dir_all(&part).map_err(err("create the snapshot"))?;
        seal_file(&copy, &part.join(SNAPSHOT_DB), &settings.key)?;
        seal_file(&data_dir.join("secret.key"), &part.join(SNAPSHOT_KEY), &settings.key)
    })();
    let _ = fs::remove_file(&copy);
    if let Err(e) = sealed {
        let _ = fs::remove_dir_all(&part);
        return Err(e);
    }

    // Restore test: decrypt what was just written and open it as a database.
    if let Err(e) = verify(&part, data_dir, &settings.key, &name).await {
        let _ = fs::remove_dir_all(&part);
        return Err(format!("restore test failed: {e}"));
    }
    let done = settings.dir.join("snapshots").join(&name);
    fs::rename(&part, &done).map_err(err("finish the snapshot"))?;
    File::create(done.join(COMPLETE)).map_err(err("finish the snapshot"))?;
    status.snapshot = name;
    status.snapshots_kept = prune(settings)?;
    Ok(())
}

async fn verify(snapshot: &Path, scratch: &Path, key: &[u8; 32], name: &str) -> R<()> {
    let db_path = scratch.join(format!("backup-verify-{name}.db"));
    let key_path = scratch.join(format!("backup-verify-{name}.key"));
    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(&key_path);
    let result = async {
        open_file(&snapshot.join(SNAPSHOT_KEY), &key_path, key)?;
        if fs::metadata(&key_path).map(|m| m.len()).unwrap_or(0) != 32 {
            return Err("secret.key is not 32 bytes".to_string());
        }
        open_file(&snapshot.join(SNAPSHOT_DB), &db_path, key)?;
        check_database(&db_path).await
    }
    .await;
    let _ = fs::remove_file(&db_path);
    let _ = fs::remove_file(&key_path);
    result
}

/// Opens a restored database read-only and checks it.
async fn check_database(path: &Path) -> R<()> {
    let options = SqliteConnectOptions::new().filename(path).read_only(true);
    let pool = SqlitePoolOptions::new().max_connections(1).connect_with(options).await.map_err(|e| e.to_string())?;
    let result = async {
        let (check,): (String,) = sqlx::query_as("PRAGMA integrity_check").fetch_one(&pool).await.map_err(|e| e.to_string())?;
        if check != "ok" {
            return Err(format!("integrity_check: {check}"));
        }
        sqlx::query("SELECT count(*) FROM users").execute(&pool).await.map_err(|e| e.to_string())?;
        Ok(())
    }
    .await;
    pool.close().await;
    result
}

/// Mirrors `data_dir/media` into `dir/media` (encrypted) and moves files deleted from the
/// server to `dir/trash`. Returns (live files, newly sealed, moved to trash).
fn mirror_media(data_dir: &Path, dir: &Path, settings: &Settings) -> R<(usize, usize, usize)> {
    let live_dir = data_dir.join("media");
    let mirror = dir.join("media");
    let trash = dir.join("trash");
    let mut live = HashSet::new();
    let mut new = 0;
    let now = SystemTime::now();
    for entry in fs::read_dir(&live_dir).map_err(err("read media"))? {
        let entry = entry.map_err(err("read media"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata().map_err(err("read media"))?;
        // Stories worker outputs in progress and anything unusual.
        if !meta.is_file() || name.ends_with(".part") || name.starts_with('.') {
            continue;
        }
        live.insert(name.clone());
        let target = mirror.join(format!("{name}.gcm"));
        let expected = sealed_len(meta.len());
        if fs::metadata(&target).is_ok_and(|m| m.len() == expected) {
            continue;
        }
        // Deleted, then back (a restored server): reuse the trashed copy.
        let trashed = trash.join(format!("{name}.gcm"));
        if fs::metadata(&trashed).is_ok_and(|m| m.len() == expected) && fs::rename(&trashed, &target).is_ok() {
            continue;
        }
        let settled = meta.modified().ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age >= SETTLE);
        if !settled {
            continue;
        }
        seal_file(&entry.path(), &target, &settings.key)?;
        new += 1;
    }

    let mut trashed = 0;
    for entry in fs::read_dir(&mirror).map_err(err("read backup media"))? {
        let entry = entry.map_err(err("read backup media"))?;
        let file = entry.file_name().to_string_lossy().into_owned();
        if file.ends_with(".part") {
            let _ = fs::remove_file(entry.path());
            continue;
        }
        let Some(name) = file.strip_suffix(".gcm") else { continue };
        if live.contains(name) {
            continue;
        }
        let to = trash.join(&file);
        if fs::rename(entry.path(), &to).is_ok() {
            // The move date, for the purge below.
            if let Ok(f) = File::options().write(true).open(&to) {
                let _ = f.set_modified(now);
            }
            trashed += 1;
        }
    }
    let keep = Duration::from_secs(settings.trash_days() * 24 * 3600);
    for entry in fs::read_dir(&trash).map_err(err("read backup trash"))?.flatten() {
        let old = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| now.duration_since(t).ok());
        if old.is_some_and(|age| age > keep) {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok((live.len(), new, trashed))
}

/// Complete snapshots, newest first, with their local time.
fn snapshots(dir: &Path) -> Vec<(String, NaiveDateTime)> {
    let mut list: Vec<(String, NaiveDateTime)> = fs::read_dir(dir.join("snapshots"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let time = NaiveDateTime::parse_from_str(&name, "%Y%m%d-%H%M%S").ok()?;
            entry.path().join(COMPLETE).exists().then_some((name, time))
        })
        .collect();
    list.sort_by(|a, b| b.1.cmp(&a.1));
    list
}

/// Keeps the `keep_daily` newest snapshots, then the newest of each older week for
/// `keep_weekly` weeks; removes the rest and stale unfinished ones. Returns how many remain.
fn prune(settings: &Settings) -> R<usize> {
    let list = snapshots(&settings.dir);
    // Weeks already represented by a daily snapshot, and the weekly ones kept beyond.
    let mut daily_weeks = Vec::new();
    let mut weekly = Vec::new();
    let mut kept = 0;
    for (i, (name, time)) in list.iter().enumerate() {
        let week = (time.iso_week().year(), time.iso_week().week());
        let keep = if i < settings.keep_daily {
            daily_weeks.push(week);
            true
        } else if !daily_weeks.contains(&week) && !weekly.contains(&week) && weekly.len() < settings.keep_weekly {
            weekly.push(week);
            true
        } else {
            false
        };
        if keep {
            kept += 1;
        } else {
            fs::remove_dir_all(settings.dir.join("snapshots").join(name)).map_err(err("prune"))?;
        }
    }
    let day = Duration::from_secs(24 * 3600);
    for entry in fs::read_dir(settings.dir.join("snapshots")).map_err(err("prune"))?.flatten() {
        let path = entry.path();
        let complete = path.join(COMPLETE).exists();
        let old = entry.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|a| a > day);
        if !complete && old {
            let _ = fs::remove_dir_all(path);
        }
    }
    Ok(kept)
}

/// Whether the nightly run is due: never ran, the newest snapshot is over 30 h old (a
/// missed night), or it is the backup hour and the newest is over 20 h old.
fn due(settings: &Settings) -> bool {
    let now = Local::now();
    let Some((_, newest)) = snapshots(&settings.dir).into_iter().next() else { return true };
    let Some(newest) = Local.from_local_datetime(&newest).earliest() else { return true };
    let age = now.signed_duration_since(newest);
    age > chrono::Duration::hours(30) || (now.hour() == settings.hour && age > chrono::Duration::hours(20))
}

/// The nightly loop, spawned by `main` when `BACKUP_DIR` is set.
pub async fn backup_loop(state: crate::state::AppState, settings: Settings) {
    tracing::info!(
        "backups to {} at {}:00, keeping {} daily and {} weekly",
        settings.dir.display(),
        settings.hour,
        settings.keep_daily,
        settings.keep_weekly
    );
    // Let the server settle after a start.
    tokio::time::sleep(Duration::from_secs(120)).await;
    let mut every = tokio::time::interval(Duration::from_secs(600));
    let mut failed_at: Option<Instant> = None;
    loop {
        every.tick().await;
        // After a failure (disk full, folder not writable…), retry hourly, not every tick.
        if failed_at.is_some_and(|t| t.elapsed() < Duration::from_secs(3600)) || !due(&settings) {
            continue;
        }
        let status = run(&state.db, &state.config.data_dir, &settings).await;
        match &status.error {
            None => {
                failed_at = None;
                tracing::info!(
                    "backup {} done in {} s: {} new media files, {} snapshots kept",
                    status.snapshot,
                    status.duration_ms / 1000,
                    status.media_new,
                    status.snapshots_kept
                )
            }
            Some(e) => {
                failed_at = Some(Instant::now());
                tracing::error!("backup failed: {e}");
            }
        }
    }
}

// ---- command line ----

/// Handles `chat-server <command>`; None when the arguments are not a backup command.
pub async fn cli(args: &[String]) -> Option<Result<(), String>> {
    let command = args.first()?.as_str();
    Some(match command {
        "backup-key" => {
            println!("{}", new_key());
            Ok(())
        }
        "backup-now" => backup_now().await,
        "backup-restore" => match args {
            [_, snapshot, target] => restore(snapshot, Path::new(target)).await,
            _ => Err("usage: chat-server backup-restore <snapshot|latest> <target dir>".into()),
        },
        _ => return None,
    })
}

fn settings_or_err() -> R<Settings> {
    Settings::from_env()?.ok_or_else(|| "BACKUP_DIR is not set".into())
}

async fn backup_now() -> R<()> {
    let settings = settings_or_err()?;
    let data_dir: PathBuf = std::env::var("DATA_DIR").unwrap_or_else(|_| "/data".into()).into();
    let options = SqliteConnectOptions::new().filename(data_dir.join("chat.db"));
    let db = SqlitePoolOptions::new().max_connections(1).connect_with(options).await.map_err(|e| e.to_string())?;
    let status = run(&db, &data_dir, &settings).await;
    db.close().await;
    match status.error {
        None => {
            println!(
                "backup {} OK: database {} bytes, {} media files ({} new), {} snapshots kept",
                status.snapshot, status.database_bytes, status.media_files, status.media_new, status.snapshots_kept
            );
            Ok(())
        }
        Some(e) => Err(e),
    }
}

/// Restores a snapshot and all backed-up media into `target` (new or empty).
async fn restore(snapshot: &str, target: &Path) -> R<()> {
    let settings = settings_or_err()?;
    let found = restore_into(&settings, snapshot, target).await?;
    println!(
        "restored snapshot {} into {} ({} media files). Point DATA_DIR at it to use it.",
        found.0,
        target.display(),
        found.1
    );
    Ok(())
}

async fn restore_into(settings: &Settings, snapshot: &str, target: &Path) -> R<(String, usize)> {
    let list = snapshots(&settings.dir);
    let (name, _) = if snapshot == "latest" {
        list.first().cloned().ok_or("no complete snapshot")?
    } else {
        list.iter().find(|(n, _)| n == snapshot).cloned().ok_or_else(|| format!("no complete snapshot {snapshot}"))?
    };
    if fs::read_dir(target).is_ok_and(|mut d| d.next().is_some()) {
        return Err(format!("{} is not empty", target.display()));
    }
    let media = target.join("media");
    fs::create_dir_all(&media).map_err(err("create the target"))?;
    let from = settings.dir.join("snapshots").join(&name);
    open_file(&from.join(SNAPSHOT_KEY), &target.join("secret.key"), &settings.key)?;
    open_file(&from.join(SNAPSHOT_DB), &target.join("chat.db"), &settings.key)?;
    check_database(&target.join("chat.db")).await?;
    let mut files = 0;
    for sub in ["media", "trash"] {
        for entry in fs::read_dir(settings.dir.join(sub)).map_err(err("read backup media"))?.flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = file.strip_suffix(".gcm") else { continue };
            let dst = media.join(id);
            if dst.exists() {
                continue;
            }
            open_file(&entry.path(), &dst, &settings.key)?;
            files += 1;
        }
    }
    Ok((name, files))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("chat-backup-{tag}-{}", crate::auth::random_hex(6)));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn seal(data: &[u8], key: &[u8; 32]) -> Vec<u8> {
        let mut sealer = Sealer::new(Vec::new(), key).unwrap();
        sealer.write_all(data).unwrap();
        sealer.finish().unwrap()
    }

    #[test]
    fn stream_round_trip_and_tampering() {
        let key = [7u8; 32];
        for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 5] {
            let data: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
            let sealed = seal(&data, &key);
            assert_eq!(sealed.len() as u64, sealed_len(size as u64), "size {size}");
            let mut out = Vec::new();
            assert_eq!(open_stream(sealed.as_slice(), &mut out, &key).unwrap(), size as u64);
            assert_eq!(out, data);
            // Wrong key, flipped byte, truncation and an appended chunk all fail.
            assert!(open_stream(sealed.as_slice(), &mut Vec::new(), &[8u8; 32]).is_err());
            let mut flipped = sealed.clone();
            *flipped.last_mut().unwrap() ^= 1;
            assert!(open_stream(flipped.as_slice(), &mut Vec::new(), &key).is_err());
            if size > CHUNK {
                let cut = &sealed[..HEADER as usize + CHUNK + TAG as usize];
                assert!(open_stream(cut, &mut Vec::new(), &key).is_err());
            }
        }
        assert!(open_stream(&b"nope"[..], &mut Vec::new(), &key).is_err());
    }

    #[test]
    fn keys() {
        let key = new_key();
        assert_eq!(parse_key(&key).map(|k| k.len()), Some(32));
        assert!(parse_key("abc").is_none());
        assert!(parse_key(&"zz".repeat(32)).is_none());
    }

    #[tokio::test]
    async fn backup_restore_and_retention() {
        let data = temp("data");
        let dir = temp("dir");
        fs::create_dir_all(data.join("media")).unwrap();
        fs::write(data.join("secret.key"), [3u8; 32]).unwrap();
        let old = SystemTime::now() - Duration::from_secs(3600);
        for (name, body) in [("m1", &b"first"[..]), ("m2", &b"second file"[..])] {
            fs::write(data.join("media").join(name), body).unwrap();
            File::options().write(true).open(data.join("media").join(name)).unwrap().set_modified(old).unwrap();
        }
        // Too recent: waits for the next run.
        fs::write(data.join("media").join("m3"), b"uploading").unwrap();
        let options = SqliteConnectOptions::new().filename(data.join("chat.db")).create_if_missing(true);
        let db = SqlitePoolOptions::new().max_connections(1).connect_with(options).await.unwrap();
        sqlx::query("CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT)").execute(&db).await.unwrap();
        sqlx::query("INSERT INTO users (name) VALUES ('alice')").execute(&db).await.unwrap();

        let settings = Settings::for_tests(dir.clone(), [9u8; 32]);
        let status = run(&db, &data, &settings).await;
        assert!(status.ok, "{:?}", status.error);
        assert_eq!((status.media_files, status.media_new), (3, 2));
        assert!(dir.join("status.json").exists());
        assert!(!dir.join("media/m3.gcm").exists());
        // No plaintext in the backup.
        let sealed = fs::read(dir.join("media/m2.gcm")).unwrap();
        assert!(!sealed.windows(6).any(|w| w == b"second"));

        // A deleted file moves to the trash; nothing is sealed twice.
        fs::remove_file(data.join("media/m1")).unwrap();
        tokio::time::sleep(Duration::from_millis(1100)).await;
        let status = run(&db, &data, &settings).await;
        assert!(status.ok, "{:?}", status.error);
        assert_eq!((status.media_new, status.media_trashed), (0, 1));
        assert!(dir.join("trash/m1.gcm").exists());

        // Restore the latest snapshot: database, key and every file, the trashed one too.
        let target = temp("restore");
        let (_, files) = restore_into(&settings, "latest", &target).await.unwrap();
        assert_eq!(files, 2);
        assert_eq!(fs::read(target.join("secret.key")).unwrap(), [3u8; 32]);
        assert_eq!(fs::read(target.join("media/m1")).unwrap(), b"first");
        let restored = SqlitePoolOptions::new()
            .connect_with(SqliteConnectOptions::new().filename(target.join("chat.db")).read_only(true))
            .await
            .unwrap();
        let (name,): (String,) = sqlx::query_as("SELECT name FROM users").fetch_one(&restored).await.unwrap();
        assert_eq!(name, "alice");
        restored.close().await;
        // Refuses a non-empty target and a wrong key.
        assert!(restore_into(&settings, "latest", &target).await.is_err());
        let wrong = Settings::for_tests(dir.clone(), [1u8; 32]);
        assert!(restore_into(&wrong, "latest", &temp("wrong")).await.is_err());

        // Retention: 2 daily + 1 weekly.
        for name in ["20200106-040000", "20200107-040000", "20200113-040000", "20200120-040000"] {
            let path = dir.join("snapshots").join(name);
            fs::create_dir_all(&path).unwrap();
            File::create(path.join(COMPLETE)).unwrap();
        }
        let kept = prune(&settings).unwrap();
        assert_eq!(kept, 3);
        let names: Vec<String> = snapshots(&dir).into_iter().map(|s| s.0).collect();
        assert_eq!(names.len(), 3);
        assert!(names.contains(&"20200120-040000".to_string()));
        assert!(!names.contains(&"20200106-040000".to_string()));
        db.close().await;
        for d in [data, dir, target] {
            let _ = fs::remove_dir_all(d);
        }
    }
}
