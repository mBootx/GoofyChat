//! `goofy-ui`: the release side of live UI updates (see proto::ui).
//!
//!   goofy-ui keygen  <key-file>              new signing key (refuses to overwrite)
//!   goofy-ui pubkey  <key-file>              prints its public key (for proto/ui-signing.pub)
//!   goofy-ui manifest <dir> <version>        writes <dir>/ui-manifest.json for a trunk build
//!   goofy-ui sign    <key-file> <manifest>   writes the .sig next to the manifest
//!   goofy-ui verify  <dir>                   checks signature and every file
//!   goofy-ui publish <dir> <ui-root>         verify, copy to <ui-root>/builds/<build>,
//!                                            switch <ui-root>/latest.json, keep 3 builds
//!
//! The key file holds the 32-byte secret as hex. It stays on the release PC: anyone
//! holding it can push code into every installed app.

use ed25519_dalek::{Signer, SigningKey};
use proto::ui::{self, verify, FileEntry, Manifest, Published, MANIFEST_FILE, SIGNATURE_FILE};
use std::{
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match refs.as_slice() {
        ["keygen", key] => keygen(Path::new(key)),
        ["pubkey", key] => load_key(Path::new(key)).map(|k| println!("{}", hex::encode(k.verifying_key().as_bytes()))),
        ["manifest", dir, version] => manifest(Path::new(dir), version),
        ["sign", key, manifest] => sign(Path::new(key), Path::new(manifest)),
        ["verify", dir] => check_dir(Path::new(dir)).map(|m| println!("ok: build {} ({} files)", m.build, m.files.len())),
        ["publish", dir, root] => publish(Path::new(dir), Path::new(root)),
        _ => Err("usage: goofy-ui keygen|pubkey|manifest|sign|verify|publish … (see the source header)".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("goofy-ui: {e}");
            ExitCode::FAILURE
        }
    }
}

fn io<E: std::fmt::Display>(context: impl std::fmt::Display) -> impl FnOnce(E) -> String {
    move |e| format!("{context}: {e}")
}

fn keygen(path: &Path) -> Result<()> {
    if path.exists() {
        return Err(format!("{} existe déjà : je ne l'écrase pas", path.display()));
    }
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(io("aléa"))?;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir).map_err(io(dir.display()))?;
    }
    fs::write(path, format!("{}\n", hex::encode(seed))).map_err(io(path.display()))?;
    let key = SigningKey::from_bytes(&seed);
    println!("{}", hex::encode(key.verifying_key().as_bytes()));
    Ok(())
}

fn load_key(path: &Path) -> Result<SigningKey> {
    let text = fs::read_to_string(path).map_err(io(path.display()))?;
    let seed: [u8; 32] = hex::decode(text.trim())
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or("fichier de clé invalide")?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Every file under `dir`, as `/`-separated relative paths.
fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(io(dir.display()))? {
        let entry = entry.map_err(io(dir.display()))?;
        let name = entry.file_name().into_string().map_err(|n| format!("nom non UTF-8 : {n:?}"))?;
        let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let kind = entry.file_type().map_err(io(&rel))?;
        if kind.is_dir() {
            walk(&entry.path(), &rel, out)?;
        } else if kind.is_file() {
            out.push((rel, entry.path()));
        } else {
            return Err(format!("{rel} : ni fichier ni dossier"));
        }
    }
    Ok(())
}

fn manifest(dir: &Path, version: &str) -> Result<()> {
    let mut files = Vec::new();
    walk(dir, "", &mut files)?;
    files.retain(|(rel, _)| rel != MANIFEST_FILE && rel != SIGNATURE_FILE);
    files.sort();
    let mut entries = Vec::with_capacity(files.len());
    for (rel, path) in files {
        if !ui::safe_path(&rel) {
            return Err(format!("chemin refusé : {rel}"));
        }
        let bytes = fs::read(&path).map_err(io(&rel))?;
        entries.push(FileEntry { path: rel, size: bytes.len() as u64, sha256: verify::sha256_hex(&bytes) });
    }
    if !entries.iter().any(|e| e.path == "index.html") {
        return Err(format!("pas d'index.html dans {}", dir.display()));
    }
    let build = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io("horloge"))?.as_secs();
    let manifest = Manifest { build, version: version.trim().to_string(), min_shell_api: ui::SHELL_API, files: entries };
    let text = serde_json::to_string_pretty(&manifest).map_err(io("json"))?;
    fs::write(dir.join(MANIFEST_FILE), text).map_err(io(MANIFEST_FILE))?;
    // A signature of an older manifest must not linger next to the new one.
    let _ = fs::remove_file(dir.join(SIGNATURE_FILE));
    println!("build {build}, version {version}, {} files", manifest.files.len());
    Ok(())
}

fn sign(key: &Path, manifest_path: &Path) -> Result<()> {
    let key = load_key(key)?;
    let public = hex::encode(key.verifying_key().as_bytes());
    if public != ui::public_key_hex() {
        return Err(format!(
            "cette clé ({public}) n'est pas celle des applications ({}) : mettez la bonne clé ou proto/ui-signing.pub à jour",
            ui::public_key_hex()
        ));
    }
    let bytes = fs::read(manifest_path).map_err(io(manifest_path.display()))?;
    let signature = hex::encode(key.sign(&bytes).to_bytes());
    let manifest = verify::manifest(&bytes, &signature)?;
    let out = manifest_path.with_file_name(SIGNATURE_FILE);
    fs::write(&out, format!("{signature}\n")).map_err(io(out.display()))?;
    println!("signé : build {} ({})", manifest.build, manifest.version);
    Ok(())
}

fn check_dir(dir: &Path) -> Result<Manifest> {
    let bytes = fs::read(dir.join(MANIFEST_FILE)).map_err(io(MANIFEST_FILE))?;
    let signature = fs::read_to_string(dir.join(SIGNATURE_FILE)).map_err(io(SIGNATURE_FILE))?;
    let manifest = verify::manifest(&bytes, &signature)?;
    for entry in &manifest.files {
        let data = fs::read(dir.join(&entry.path)).map_err(io(&entry.path))?;
        if !verify::file(entry, &data) {
            return Err(format!("{} ne correspond pas au manifeste", entry.path));
        }
    }
    Ok(manifest)
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).map_err(io(to.display()))?;
    for entry in fs::read_dir(from).map_err(io(from.display()))? {
        let entry = entry.map_err(io(from.display()))?;
        let target = to.join(entry.file_name());
        if entry.file_type().map_err(io(target.display()))?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target).map_err(io(target.display()))?;
        }
    }
    Ok(())
}

fn publish(dir: &Path, root: &Path) -> Result<()> {
    let manifest = check_dir(dir)?;
    let builds = root.join("builds");
    let target = builds.join(manifest.build.to_string());
    let staging = builds.join(format!(".{}.part", manifest.build));
    let _ = fs::remove_dir_all(&staging);
    copy_tree(dir, &staging)?;
    let _ = fs::remove_dir_all(&target);
    fs::rename(&staging, &target).map_err(io(target.display()))?;
    // Switch atomically: the server reads latest.json on every request.
    let published = Published {
        manifest: fs::read_to_string(target.join(MANIFEST_FILE)).map_err(io(MANIFEST_FILE))?,
        signature: fs::read_to_string(target.join(SIGNATURE_FILE)).map_err(io(SIGNATURE_FILE))?.trim().to_string(),
    };
    let tmp = root.join(".latest.json.part");
    fs::write(&tmp, serde_json::to_string(&published).map_err(io("json"))?).map_err(io(tmp.display()))?;
    fs::rename(&tmp, root.join("latest.json")).map_err(io("latest.json"))?;
    // Keep the 3 newest builds: apps that are downloading an older one can finish.
    let mut all: Vec<u64> = fs::read_dir(&builds)
        .map_err(io(builds.display()))?
        .filter_map(|e| e.ok()?.file_name().into_string().ok()?.parse().ok())
        .collect();
    all.sort_unstable_by(|a, b| b.cmp(a));
    for old in all.into_iter().skip(3) {
        let _ = fs::remove_dir_all(builds.join(old.to_string()));
    }
    println!("publié : build {} ({}) dans {}", manifest.build, manifest.version, root.display());
    Ok(())
}
