//! Device linking (docs/plan-e2ee.md, step 6): a new device displays a QR code and a
//! 6-word French code (48 bits of entropy). An existing device of the same user scans or
//! types the code, opens a forward-secret Olm channel authenticated by the out-of-band
//! secret, signs the new device with the user's master key and hands over the backup key
//! and current key state.

use crate::{
    b64,
    backup::{BackupContents, WrappedKey},
    identity::{check, public_key, DeviceKeys, PeerDevice, SignedDevice, UserIdentity},
    olm::{Device, Envelope, SignedOneTimeKey},
    random_bytes,
    secret::SecretKey,
    sha256_hex, unb64, Error, Result,
};
use serde::{Deserialize, Serialize};
use vodozemac::Curve25519PublicKey;

pub const QR_PREFIX: &str = "goofychat-link:v1:";
const REQ_LABEL: &str = "goofychat/link-req/v1";
const ANS_LABEL: &str = "goofychat/link-ans/v1";

/// 256 short, distinct, accent-free French words (8 bits per word, 6 words = 48 bits).
const WORDS: [&str; 256] = [
    "abricot", "accord", "acier", "adroit", "agile", "agneau", "aigle", "aimant",
    "alarme", "album", "alerte", "algue", "alliee", "amande", "ambre", "amical",
    "ananas", "ancre", "anneau", "apache", "appel", "arbe", "arcade", "argent",
    "armure", "arome", "astuce", "atlas", "atome", "aube", "audace", "avril",
    "azur", "bagage", "bague", "balade", "balcon", "baleine", "ballon", "bambou",
    "banane", "banque", "barque", "bassin", "bateau", "baton", "beaute", "belier",
    "berceau", "beton", "bijou", "billet", "bison", "blason", "bleuet", "bloc",
    "bocage", "boiser", "bonbon", "bonheur", "bordure", "bosquet", "bottes", "boucle",
    "bougie", "boussole", "bouton", "branche", "bravo", "brebis", "brique", "brise",
    "bronze", "brume", "bulle", "bureau", "cabane", "cacao", "cactus", "cadeau",
    "cadran", "caillou", "calme", "camera", "camp", "canal", "canard", "canot",
    "canyon", "capuche", "carafe", "carnet", "carotte", "carte", "casque", "castor",
    "cedre", "cerise", "chale", "chalet", "chameau", "champ", "chance", "chant",
    "chapeau", "charme", "chaton", "chemin", "chene", "cheval", "chevre", "chiffre",
    "cigale", "cime", "cinema", "cirque", "citron", "clair", "clavier", "cloche",
    "clou", "cobalt", "cocon", "coffre", "colibri", "colline", "comete", "compas",
    "conte", "corail", "corde", "cornet", "cosmos", "coton", "coude", "couleur",
    "coupe", "couronne", "coussin", "crabe", "craie", "crayon", "creme", "cristal",
    "croissant", "cuivre", "cygne", "dahlia", "damier", "danse", "dauphin", "declic",
    "delice", "dentelle", "desert", "dessin", "diamant", "dindon", "disque", "domino",
    "donjon", "dragon", "drapeau", "dune", "ecaille", "echarpe", "eclair", "ecole",
    "ecorce", "ecoute", "ecran", "ecume", "ecureuil", "edifice", "elan", "email",
    "emeraude", "empire", "encre", "enigme", "envol", "epice", "epingle", "equipe",
    "erable", "escale", "espace", "esprit", "etoile", "etude", "fable", "falaise",
    "fanion", "farine", "faucon", "faune", "faveur", "fenetre", "ferme", "festin",
    "feuille", "feutre", "ficelle", "figure", "flacon", "flamme", "fleche", "fleur",
    "fleuve", "flocon", "flotte", "flute", "foret", "forge", "forme", "fossile",
    "foudre", "foulard", "fourmi", "fraise", "framboise", "fresque", "frisson", "fromage",
    "fruit", "fusee", "galet", "galop", "garage", "gardien", "gateau", "gazelle",
    "gazon", "gele", "gemme", "genie", "gerbe", "geyser", "girafe", "givre",
    "glacier", "glaive", "globe", "gondole", "gorge", "goutte", "graine", "granit",
    "grappe", "gravier", "grenat", "griffe", "grillon", "grotte", "guitare", "hamac",
];

#[derive(Serialize, Deserialize)]
pub(crate) struct LinkRequest {
    pub keys: DeviceKeys,
    pub device_signature: String,
    pub one_time_key: SignedOneTimeKey,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LinkAnswer {
    pub approver: SignedDevice,
    pub envelope: Envelope,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LinkPayload {
    pub signed_device: SignedDevice,
    pub backup_key: SecretKey,
    pub wrapped: WrappedKey,
    pub contents: BackupContents,
}

/// Parses either a 6-word code ("mot1 mot2 ...") or a `goofychat-link:v1:...` QR payload.
pub fn parse_code(input: &str) -> Result<[u8; 6]> {
    let trimmed = input.trim();
    let body = trimmed.strip_prefix(QR_PREFIX).unwrap_or(trimmed);
    let tokens: Vec<String> = body
        .split(|c: char| c.is_whitespace() || c == '-')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();
    if tokens.len() != 6 {
        return Err(Error::Format("six words expected"));
    }
    let mut out = [0u8; 6];
    for (slot, word) in out.iter_mut().zip(&tokens) {
        let idx = WORDS.iter().position(|w| w == word).ok_or(Error::Format("unknown link word"))?;
        *slot = idx as u8;
    }
    Ok(out)
}

pub(crate) fn derive(user_id: i64, code: &[u8; 6]) -> (String, SecretKey) {
    let canonical = code.iter().map(|&i| WORDS[i as usize]).collect::<Vec<_>>().join("-");
    let hash = sha256_hex(&format!("goofychat/link-id/v1/{user_id}/{canonical}"));
    let seed = SecretKey::from_bytes(
        unb64_32_from_hash(&format!("goofychat/link-seed/v1/{user_id}/{canonical}")),
    );
    let key = seed.derive("goofychat/link-key/v1");
    (hash, key)
}

fn unb64_32_from_hash(label: &str) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(label.as_bytes()).into()
}

/// Ephemeral linking session held on a new device while displaying the QR / 6-word code.
pub struct PendingLink {
    pub(crate) user_id: i64,
    words: String,
    qr_uri: String,
    code_hash: String,
    pub(crate) link_key: SecretKey,
    pub(crate) device: Device,
    request: String,
}

impl PendingLink {
    pub fn create(user_id: i64) -> Self {
        let code: [u8; 6] = random_bytes();
        let list: Vec<&str> = code.iter().map(|&i| WORDS[i as usize]).collect();
        let words = list.join(" ");
        let qr_uri = format!("{QR_PREFIX}{}", list.join("-"));
        let (code_hash, link_key) = derive(user_id, &code);
        let mut device = Device::new(user_id);
        let one_time_key = device.generate_one_time_keys(1).remove(0);
        device.mark_published();
        let keys = device.keys();
        let device_signature = device.sign(&keys.canonical());
        let req = LinkRequest { keys, device_signature, one_time_key };
        let request = b64(&link_key.seal_labeled(REQ_LABEL, &serde_json::to_vec(&req).expect("request serializes")));
        PendingLink { user_id, words, qr_uri, code_hash, link_key, device, request }
    }

    /// Six space-separated French words for manual entry on desktops without a camera.
    pub fn words(&self) -> &str {
        &self.words
    }

    /// Compact ASCII payload to render as a QR code.
    pub fn qr_uri(&self) -> &str {
        &self.qr_uri
    }

    /// Lookup key for `/api/keys/link/{code_hash}` (never reveals `link_key`).
    pub fn code_hash(&self) -> &str {
        &self.code_hash
    }

    /// Encrypted `LinkRequest` posted to `POST /api/keys/link`.
    pub fn request_blob(&self) -> &str {
        &self.request
    }
}

pub(crate) fn open_request(user_id: i64, link_key: &SecretKey, blob: &str) -> Result<(LinkRequest, PeerDevice)> {
    let json = link_key.open_labeled(REQ_LABEL, &unb64(blob)?)?;
    let req: LinkRequest = serde_json::from_slice(&json).map_err(|_| Error::Format("link request"))?;
    if req.keys.user_id != user_id {
        return Err(Error::Untrusted("link request of another user"));
    }
    let ed25519 = public_key(&req.keys.ed25519)?;
    check(&ed25519, &req.keys.canonical(), &req.device_signature, "device signature")?;
    let otk_msg = format!("goofychat-otk-v1\n{}\n{}", req.one_time_key.key_id, req.one_time_key.key);
    check(&ed25519, otk_msg.as_bytes(), &req.one_time_key.signature, "one-time key signature")?;
    let curve25519 =
        Curve25519PublicKey::from_base64(&req.keys.curve25519).map_err(|_| Error::Format("curve25519 key"))?;
    let peer = PeerDevice { user_id, device_id: req.keys.device_id.clone(), curve25519, ed25519 };
    Ok((req, peer))
}

pub(crate) fn seal_answer(link_key: &SecretKey, answer: &LinkAnswer) -> String {
    b64(&link_key.seal_labeled(ANS_LABEL, &serde_json::to_vec(answer).expect("answer serializes")))
}

pub(crate) fn open_answer(
    user_id: i64,
    link_key: &SecretKey,
    device: &mut Device,
    blob: &str,
) -> Result<(UserIdentity, LinkPayload)> {
    let json = link_key.open_labeled(ANS_LABEL, &unb64(blob)?)?;
    let ans: LinkAnswer = serde_json::from_slice(&json).map_err(|_| Error::Format("link answer"))?;
    if ans.approver.keys.user_id != user_id {
        return Err(Error::Untrusted("approver of another user"));
    }
    let ed25519 = public_key(&ans.approver.keys.ed25519)?;
    check(&ed25519, &ans.approver.keys.canonical(), &ans.approver.device_signature, "approver device signature")?;
    let curve25519 = Curve25519PublicKey::from_base64(&ans.approver.keys.curve25519)
        .map_err(|_| Error::Format("curve25519 key"))?;
    let approver_peer = PeerDevice {
        user_id,
        device_id: ans.approver.keys.device_id.clone(),
        curve25519,
        ed25519,
    };
    let plain = device.decrypt(&ans.envelope, &approver_peer)?;
    let payload: LinkPayload = serde_json::from_slice(&plain).map_err(|_| Error::Format("link payload"))?;
    let identity = UserIdentity::import(&payload.contents.master)?;
    let master_pub = identity.public_key();
    ans.approver.verify(user_id, &master_pub)?;
    payload.signed_device.verify(user_id, &master_pub)?;
    if payload.signed_device.keys != device.keys() {
        return Err(Error::Untrusted("signed device mismatch"));
    }
    Ok((identity, payload))
}
