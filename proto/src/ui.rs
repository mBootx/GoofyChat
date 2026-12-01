//! Live UI updates. The interface (wasm, JS, CSS, fonts) is published as a signed
//! bundle; the app shells download it and serve it to their WebView instead of the copy
//! built into them, so most updates need no new APK, installer or Flatpak.
//!
//! Trust: the manifest lists every file with its SHA-256 and is signed with an Ed25519
//! key that never leaves the release PC. The shells only accept a manifest signed by
//! [`public_key`], so whoever controls the server cannot push code into the apps.

use serde::{Deserialize, Serialize};

/// Version of what the shell offers to the interface (Tauri commands, the Android
/// `GoofyNative` bridge, live-update commands). Bump it when the interface starts to
/// need something new from the shell: older shells then keep their built-in interface
/// until the app itself is updated.
pub const SHELL_API: u32 = 1;

/// The manifest's name inside a bundle (also embedded in the shells' built-in copy).
pub const MANIFEST_FILE: &str = "ui-manifest.json";
/// Its detached signature: the hex Ed25519 signature of the manifest's exact bytes.
pub const SIGNATURE_FILE: &str = "ui-manifest.sig";

/// Hex of the Ed25519 public key that signs bundles (`goofy-ui keygen` prints it).
pub const PUBLIC_KEY_HEX: &str = include_str!("../ui-signing.pub");

pub fn public_key_hex() -> &'static str {
    PUBLIC_KEY_HEX.trim()
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Manifest {
    /// Increases with every published bundle (Unix seconds at build time).
    pub build: u64,
    /// The interface's version (`changelog::APP_VERSION`), for display.
    pub version: String,
    /// The lowest [`SHELL_API`] this interface works with.
    pub min_shell_api: u32,
    /// Every file but the manifest and its signature, sorted by path.
    pub files: Vec<FileEntry>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct FileEntry {
    /// Relative, `/`-separated, never `..` (see [`safe_path`]).
    pub path: String,
    pub size: u64,
    /// Lowercase hex.
    pub sha256: String,
}

/// `GET /api/ui/latest`: the published manifest as the exact signed text, and its signature.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Published {
    pub manifest: String,
    pub signature: String,
}

/// A bundle path the shells and the server accept: relative, `/`-separated, made of
/// plain names (no `.`/`..`, no backslash, no control characters).
pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 512
        && !path.contains('\\')
        && !path.chars().any(|c| c.is_control())
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

#[cfg(feature = "ui-verify")]
pub mod verify {
    use super::*;
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    use sha2::{Digest, Sha256};

    pub fn sha256_hex(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    /// Checks the signature of `manifest` (exact bytes) with `public_key_hex`, then
    /// parses it and checks its paths. Errors are short French sentences for logs.
    pub fn manifest_with(public_key_hex: &str, manifest: &[u8], signature_hex: &str) -> Result<Manifest, String> {
        let key: [u8; 32] = hex::decode(public_key_hex.trim())
            .ok()
            .and_then(|k| k.try_into().ok())
            .ok_or("clé publique invalide")?;
        let key = VerifyingKey::from_bytes(&key).map_err(|_| "clé publique invalide")?;
        let signature: [u8; 64] = hex::decode(signature_hex.trim())
            .ok()
            .and_then(|s| s.try_into().ok())
            .ok_or("signature illisible")?;
        key.verify(manifest, &Signature::from_bytes(&signature)).map_err(|_| "signature refusée")?;
        let parsed: Manifest = serde_json::from_slice(manifest).map_err(|e| format!("manifeste illisible : {e}"))?;
        let mut seen = std::collections::HashSet::new();
        for file in &parsed.files {
            if !safe_path(&file.path)
                || file.path == MANIFEST_FILE
                || file.path == SIGNATURE_FILE
                || !seen.insert(file.path.as_str())
                || file.sha256.len() != 64
            {
                return Err(format!("entrée refusée : {}", file.path));
            }
        }
        if !seen.contains("index.html") {
            return Err("index.html manquant".into());
        }
        Ok(parsed)
    }

    /// [`manifest_with`] and the built-in [`public_key`](super::public_key_hex).
    pub fn manifest(manifest: &[u8], signature_hex: &str) -> Result<Manifest, String> {
        manifest_with(public_key_hex(), manifest, signature_hex)
    }

    /// Whether `bytes` are the file `entry` describes.
    pub fn file(entry: &FileEntry, bytes: &[u8]) -> bool {
        bytes.len() as u64 == entry.size && sha256_hex(bytes) == entry.sha256
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert!(safe_path("index.html"));
        assert!(safe_path("snippets/app-1/js/bridge.js"));
        assert!(safe_path("fonts/Caveat Brush.woff2"));
        for bad in ["", "/etc/passwd", "a/../b", "./a", "a//b", "a\\b", "..", "a/"] {
            assert!(!safe_path(bad), "{bad}");
        }
    }
}
