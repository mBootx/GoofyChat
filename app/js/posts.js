// 0.8.1 posts (docs/contract-0.8.1.md): thin glue for the composer. Picks several files,
// re-encodes photos (JPEG, long side 1920, EXIF dropped), checks videos, then encrypts and
// uploads them with window.GoofyCrypto.upload (the keys stay in Rust). Errors are French
// strings.

const MAX_ITEMS = 10;                       // proto::limits::POST_ITEMS
const MAX_SIDE = 1920;
const JPEG_QUALITY = 0.86;
const MAX_VIDEO_BYTES = 380 * 1024 * 1024;   // proto::limits::POST_VIDEO_BYTES
const VIDEO_TYPES = ["video/mp4", "video/webm", "video/quicktime"];

let pending = []; // [{ blob, name, video, url }]

function fit(w, h) {
  const scale = Math.min(1, MAX_SIDE / Math.max(w, h));
  return [Math.max(1, Math.round(w * scale)), Math.max(1, Math.round(h * scale))];
}

function toJpeg(canvas) {
  return new Promise((resolve, reject) =>
    canvas.toBlob((b) => (b ? resolve(b) : reject("Image illisible.")), "image/jpeg", JPEG_QUALITY));
}

async function decodeImage(file) {
  if (typeof createImageBitmap === "function") {
    try {
      return await createImageBitmap(file, { imageOrientation: "from-image" });
    } catch {}
  }
  return new Promise((resolve, reject) => {
    const img = new Image();
    const url = URL.createObjectURL(file);
    img.onload = () => { URL.revokeObjectURL(url); resolve(img); };
    img.onerror = () => { URL.revokeObjectURL(url); reject("Image illisible."); };
    img.src = url;
  });
}

async function normalisePhoto(file) {
  const image = await decodeImage(file);
  const [w, h] = fit(image.width || image.naturalWidth, image.height || image.naturalHeight);
  const canvas = document.createElement("canvas");
  canvas.width = w;
  canvas.height = h;
  canvas.getContext("2d").drawImage(image, 0, 0, w, h);
  if (image.close) image.close();
  return toJpeg(canvas);
}

function videoType(file) {
  let type = (file.type || "").toLowerCase();
  if (!type && file.name) {
    const ext = file.name.split(".").pop().toLowerCase();
    if (ext === "mp4" || ext === "m4v") type = "video/mp4";
    else if (ext === "webm") type = "video/webm";
    else if (ext === "mov") type = "video/quicktime";
  }
  return type;
}

// Adds the files chosen in <input type=file multiple id=inputId>. Resolves to a JSON string
// { items: [{ url, video }], error } with the new previews; `error` names a refused file.
export async function postPick(inputId) {
  const input = document.getElementById(inputId);
  const files = input && input.files ? [...input.files] : [];
  if (input) input.value = "";
  const items = [];
  let error = "";
  for (const file of files) {
    if (pending.length >= MAX_ITEMS) {
      error = "10 photos ou vidéos au plus.";
      break;
    }
    const type = videoType(file);
    try {
      if (type.startsWith("video/")) {
        if (!VIDEO_TYPES.includes(type)) throw "Format vidéo non pris en charge (MP4, WebM ou MOV).";
        if (file.size > MAX_VIDEO_BYTES) throw "Vidéo trop lourde (380 Mo max).";
        const ext = type === "video/webm" ? "webm" : type === "video/quicktime" ? "mov" : "mp4";
        const blob = file.type ? file : new Blob([file], { type });
        const item = { blob, name: "post." + ext, video: true, url: URL.createObjectURL(blob) };
        pending.push(item);
        items.push({ url: item.url, video: true });
      } else if (type.startsWith("image/") || !type) {
        const blob = await normalisePhoto(file);
        const item = { blob, name: "post.jpg", video: false, url: URL.createObjectURL(blob) };
        pending.push(item);
        items.push({ url: item.url, video: false });
      } else {
        throw "Choisissez des photos ou des vidéos.";
      }
    } catch (e) {
      error = typeof e === "string" ? e : "Fichier illisible.";
    }
  }
  return JSON.stringify({ items, error });
}

// Forgets one prepared file (the composer's ✕).
export function postRemove(index) {
  const [item] = pending.splice(index, 1);
  if (item) URL.revokeObjectURL(item.url);
}

// Forgets every prepared file (draft published or discarded).
export function postClear() {
  for (const item of pending) URL.revokeObjectURL(item.url);
  pending = [];
}

// Size, length and first frame of a video, measured here: the server cannot see it.
function videoFacts(blob) {
  return new Promise((resolve) => {
    const v = document.createElement("video");
    const url = URL.createObjectURL(blob);
    let done = false;
    const finish = (facts) => {
      if (done) return;
      done = true;
      URL.revokeObjectURL(url);
      v.removeAttribute("src");
      resolve(facts);
    };
    v.preload = "auto";
    v.muted = true;
    v.playsInline = true;
    v.onloadedmetadata = () => {
      try { v.currentTime = Math.min(0.1, (v.duration || 1) / 2); } catch { finish(null); }
    };
    v.onseeked = async () => {
      const ms = isFinite(v.duration) ? Math.round(v.duration * 1000) : 0;
      const [w, h] = fit(v.videoWidth || 1, v.videoHeight || 1);
      const canvas = document.createElement("canvas");
      canvas.width = w;
      canvas.height = h;
      let poster = null;
      try {
        canvas.getContext("2d").drawImage(v, 0, 0, w, h);
        poster = await toJpeg(canvas);
      } catch {}
      finish({ ms, width: v.videoWidth || 0, height: v.videoHeight || 0, poster });
    };
    v.onerror = () => finish(null);
    setTimeout(() => finish(null), 15000);
    v.src = url;
  });
}

async function photoSize(blob) {
  try {
    const image = await createImageBitmap(blob);
    const size = { width: image.width, height: image.height };
    if (image.close) image.close();
    return size;
  } catch {
    return { width: 0, height: 0 };
  }
}

// Encrypts and uploads every prepared file in order. onProgress receives the fraction done
// (0..1) as a string. Resolves to a JSON array of
// { media, poster, video, width, height, duration_ms } (media ids).
export async function postUpload(onProgress) {
  const crypto = window.GoofyCrypto;
  if (!crypto || !crypto.upload) throw "Le chiffrement n'est pas encore prêt.";
  const progress = (f) => { if (onProgress) onProgress(String(f)); };
  const total = pending.reduce((n, p) => n + p.blob.size, 0) || 1;
  let sent = 0;
  const out = [];
  progress(0.02);
  for (const item of pending) {
    const facts = { width: 0, height: 0, duration_ms: 0, poster: null };
    if (item.video) {
      const found = await videoFacts(item.blob);
      if (!found) throw "Vidéo illisible.";
      Object.assign(facts, { width: found.width, height: found.height, duration_ms: found.ms });
      if (found.poster) facts.poster = await crypto.upload(found.poster, "poster.jpg");
    } else {
      Object.assign(facts, await photoSize(item.blob));
    }
    const media = await crypto.upload(item.blob, item.name);
    sent += item.blob.size;
    progress(Math.min(0.98, sent / total));
    out.push({ media, video: item.video, ...facts });
  }
  progress(1);
  return JSON.stringify(out);
}

// 0.8.2: feed videos play muted while mostly on screen and pause when scrolled away. Once
// the user touches a video's controls (unmutes, pauses), it is left alone.
let watcher = null;
function autoplayWatcher() {
  if (watcher || typeof IntersectionObserver !== "function") return watcher;
  watcher = new IntersectionObserver((entries) => {
    for (const { target: v, isIntersecting } of entries) {
      if (v.dataset.touched) continue;
      if (isIntersecting) {
        v.muted = true;
        v.play().catch(() => {});
      } else if (!v.paused) {
        v.pause();
      }
    }
  }, { threshold: 0.6 });
  return watcher;
}

export function postAutoplay(id) {
  const v = document.getElementById(id);
  const w = autoplayWatcher();
  if (!v || !w || v.dataset.watched) return;
  v.dataset.watched = "1";
  v.loop = true;
  const touched = () => { v.dataset.touched = "1"; };
  v.addEventListener("volumechange", () => { if (!v.muted) touched(); });
  v.addEventListener("pointerdown", touched, { once: true });
  w.observe(v);
}

// Plays or pauses a post video (only the shown one plays).
export function postVideoPaused(id, paused) {
  const v = document.getElementById(id);
  if (!v) return;
  if (paused) v.pause();
  else v.play().catch(() => {});
}
