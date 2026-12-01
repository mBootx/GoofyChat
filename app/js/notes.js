// Notes (package D, docs/contract-0.5.0.md §7): the short video of a note. Front camera
// recording (≤ 10 s, getUserMedia + MediaRecorder), gallery pick with a duration check,
// preview, upload through window.GoofyBridge.uploadBlob, and the bubble / viewer video
// helpers. The story and chat cameras have their own copies of the camera code on purpose
// (parallel packages). Errors are French strings.
//
// Two slots: `draft` is the clip being reviewed in the capture view, `pending` the clip the
// note will use (accepted with notesAccept, uploaded on "Partager").

const MAX_VIDEO_BYTES = 100 * 1024 * 1024; // proto::limits::NOTE_VIDEO_BYTES
const MAX_VIDEO_MS = 10000;               // proto::limits::NOTE_VIDEO_MS
const PICK_TOLERANCE_MS = 500;            // gallery files up to 10.5 s
const MIN_RECORD_MS = 500;

let stream = null;     // front camera (video only)
let audioStream = null; // microphone, only while a clip is recorded
let startTask = null;  // promise of a recording waiting for the microphone
let preview = null;    // <video> showing the camera
let opening = 0;       // bumped on close so a late getUserMedia answer is dropped
let recorder = null;
let chunks = [];
let recordDone = null;
let recordStart = 0;
let tickTimer = null;
let stopTimer = null;
let draft = null;      // { blob, name, url }
let pending = null;    // { blob, name, url }

function stopStream() {
  if (stream) stream.getTracks().forEach((t) => t.stop());
  stream = null;
  if (preview) preview.srcObject = null;
}

function cameraError(e) {
  switch (e && e.name) {
    case "NotAllowedError":
    case "SecurityError":
      return "Accès à la caméra refusé.";
    case "NotFoundError":
    case "OverconstrainedError":
      return "Aucune caméra trouvée.";
    case "NotReadableError":
      return "La caméra est utilisée par une autre application.";
    default:
      return "Caméra indisponible.";
  }
}

async function getStream() {
  // Square-ish and modest: the clip is shown in a circle and must stay light.
  const video = { facingMode: { ideal: "user" }, width: { ideal: 720 }, height: { ideal: 720 } };
  // Video only: opening the microphone here would switch Bluetooth earbuds to the
  // hands-free profile. The microphone is requested when a recording starts.
  return navigator.mediaDevices.getUserMedia({ video, audio: false });
}

// The microphone for one recording, or null when refused or missing (silent clip).
// Without echo cancellation etc. Android avoids the voice-communication input path.
async function getAudio() {
  const devices = navigator.mediaDevices;
  try {
    return await devices.getUserMedia({
      audio: { echoCancellation: false, noiseSuppression: false, autoGainControl: false },
    });
  } catch {
    try {
      return await devices.getUserMedia({ audio: true });
    } catch {
      return null;
    }
  }
}

function stopAudio() {
  if (audioStream) audioStream.getTracks().forEach((t) => t.stop());
  audioStream = null;
}

// Starts the front camera in <video id=videoId>. Resolves to true, or false when the
// capture view was closed meanwhile.
export async function notesCameraOpen(videoId) {
  const ticket = ++opening;
  if (!navigator.mediaDevices || !navigator.mediaDevices.getUserMedia) throw "Caméra indisponible sur cet appareil.";
  stopStream();
  let s;
  try {
    s = await getStream();
  } catch (e) {
    throw cameraError(e);
  }
  const el = document.getElementById(videoId);
  if (ticket !== opening || !el) {
    s.getTracks().forEach((t) => t.stop());
    return false;
  }
  stream = s;
  preview = el;
  el.muted = true;
  el.playsInline = true;
  el.srcObject = s;
  try { await el.play(); } catch {}
  return true;
}

function recorderType() {
  if (typeof MediaRecorder === "undefined") return null;
  const choices = ["video/mp4;codecs=avc1,mp4a", "video/mp4", "video/webm;codecs=vp9,opus", "video/webm;codecs=vp8,opus", "video/webm"];
  return choices.find((t) => MediaRecorder.isTypeSupported && MediaRecorder.isTypeSupported(t)) || "";
}

function clearTimers() {
  clearInterval(tickTimer);
  clearTimeout(stopTimer);
  tickTimer = stopTimer = null;
}

function setDraft(blob, name) {
  notesDiscardDraft();
  draft = { blob, name, url: URL.createObjectURL(blob) };
  return draft.url;
}

// Starts recording. onTick receives the elapsed milliseconds as a string, then "end" when
// the recording stopped by itself at maxMs (the caller then calls notesRecordStop).
// Returns at once: the microphone is requested in the background and the recorder starts
// when it answers; notesRecordStop waits for that, so a release during the wait is safe.
export function notesRecordStart(maxMs, onTick) {
  if (!stream || recorder || startTask) throw "La caméra n'est pas encore prête.";
  const type = recorderType();
  if (type === null) throw "L'enregistrement vidéo n'est pas pris en charge ici.";
  const mine = opening;
  const task = (async () => {
    const audio = await getAudio();
    if (startTask !== task || mine !== opening || !stream) {
      // Closed while the microphone was being acquired.
      if (audio) audio.getTracks().forEach((t) => t.stop());
      return;
    }
    audioStream = audio;
    const options = { videoBitsPerSecond: 1500000 };
    if (audio) options.audioBitsPerSecond = 96000;
    if (type) options.mimeType = type;
    let rec;
    try {
      rec = new MediaRecorder(new MediaStream([...stream.getVideoTracks(), ...(audio ? audio.getAudioTracks() : [])]), options);
    } catch {
      stopAudio();
      throw "L'enregistrement vidéo n'est pas pris en charge ici.";
    }
    recorder = rec;
    chunks = [];
    rec.ondataavailable = (e) => { if (e.data && e.data.size) chunks.push(e.data); };
    recordDone = new Promise((resolve) => { rec.onstop = () => resolve(); });
    rec.start(250);
    recordStart = Date.now();
    const limit = Math.min(maxMs || MAX_VIDEO_MS, MAX_VIDEO_MS);
    tickTimer = setInterval(() => onTick && onTick(String(Math.min(limit, Date.now() - recordStart))), 100);
    stopTimer = setTimeout(() => {
      clearTimers();
      try { if (rec.state !== "inactive") rec.stop(); } catch {}
      if (onTick) onTick("end");
    }, limit);
  })();
  startTask = task;
  task.catch(() => {}); // the error is reported by notesRecordStop
}

// Ends the recording. Resolves to an object URL of the clip (the draft), or "" when it was
// too short to keep.
export async function notesRecordStop() {
  const task = startTask;
  if (task) {
    try {
      await task;
    } catch (e) {
      if (startTask === task) startTask = null;
      throw e;
    }
    if (startTask === task) startTask = null;
  }
  const rec = recorder;
  if (!rec) return "";
  clearTimers();
  const elapsed = Date.now() - recordStart;
  try { if (rec.state !== "inactive") rec.stop(); } catch {}
  await recordDone;
  recorder = null;
  stopAudio(); // back to music quality on Bluetooth earbuds; the preview keeps running
  const parts = chunks;
  chunks = [];
  if (elapsed < MIN_RECORD_MS || !parts.length) return "";
  // A plain type (no codecs) so the server recognises it.
  const base = (rec.mimeType || parts[0].type || "video/webm").split(";")[0];
  const mime = base === "video/mp4" ? "video/mp4" : "video/webm";
  const blob = new Blob(parts, { type: mime });
  if (blob.size > MAX_VIDEO_BYTES) throw "Vidéo trop lourde (100 Mo max).";
  return setDraft(blob, mime === "video/mp4" ? "note.mp4" : "note.webm");
}

function videoDuration(file) {
  return new Promise((resolve) => {
    const v = document.createElement("video");
    const url = URL.createObjectURL(file);
    let done = false;
    const finish = (ms) => {
      if (done) return;
      done = true;
      URL.revokeObjectURL(url);
      v.removeAttribute("src");
      try { v.load(); } catch {}
      resolve(ms);
    };
    v.preload = "metadata";
    v.muted = true;
    v.onloadedmetadata = () => {
      if (isFinite(v.duration)) return finish(v.duration * 1000);
      // Some recordings (WebM) report Infinity until the end is read: seek far to learn it.
      v.ontimeupdate = () => { v.ontimeupdate = null; finish(isFinite(v.duration) ? v.duration * 1000 : NaN); };
      try { v.currentTime = 1e9; } catch { finish(NaN); }
    };
    v.onerror = () => finish(NaN);
    setTimeout(() => finish(NaN), 10000);
    v.src = url;
  });
}

function typeOf(file) {
  let type = (file.type || "").toLowerCase();
  if (!type && file.name) {
    const ext = file.name.split(".").pop().toLowerCase();
    if (ext === "mp4" || ext === "m4v") type = "video/mp4";
    else if (ext === "webm") type = "video/webm";
    else if (ext === "mov") type = "video/quicktime";
  }
  return type;
}

// The file chosen in <input type=file id=inputId>: a video ≤ 20 MB and ≤ 10.5 s. Resolves to
// an object URL of the draft, or "" when nothing was chosen.
export async function notesPick(inputId) {
  const input = document.getElementById(inputId);
  const file = input && input.files && input.files[0];
  if (input) input.value = "";
  if (!file) return "";
  const type = typeOf(file);
  if (!type.startsWith("video/")) throw "Choisis une vidéo.";
  if (file.size > MAX_VIDEO_BYTES) throw "Vidéo trop lourde (100 Mo max).";
  const ms = await videoDuration(file);
  if (!isFinite(ms)) throw "Impossible de lire cette vidéo.";
  if (ms > MAX_VIDEO_MS + PICK_TOLERANCE_MS) throw "Vidéo trop longue (10 s max).";
  const ext = type === "video/webm" ? "webm" : type === "video/quicktime" ? "mov" : "mp4";
  return setDraft(file.type ? file : new Blob([file], { type }), "note." + ext);
}

// The draft becomes the note's clip (replacing the previous one). Resolves to its URL.
export function notesAccept() {
  if (!draft) return pending ? pending.url : "";
  if (pending) URL.revokeObjectURL(pending.url);
  pending = draft;
  draft = null;
  return pending.url;
}

// Forgets the clip under review (retake).
export function notesDiscardDraft() {
  if (draft) URL.revokeObjectURL(draft.url);
  draft = null;
}

// Forgets the note's clip (another attachment was chosen, or the editor closed).
export function notesDiscard() {
  if (pending) URL.revokeObjectURL(pending.url);
  pending = null;
}

// Encrypts and uploads the note's clip (window.GoofyCrypto.upload). onProgress receives
// the fraction done (0..1) as a string. Resolves to the media id (`e:…`).
export async function notesUpload(onProgress) {
  if (!pending) throw "Aucune vidéo à envoyer.";
  const crypto = window.GoofyCrypto;
  if (!crypto || !crypto.upload) throw "Le chiffrement n'est pas encore prêt.";
  if (onProgress) onProgress("0.1");
  const id = await crypto.upload(pending.blob, pending.name);
  if (onProgress) onProgress("1");
  return id;
}

// Stops the recording and the camera, and forgets the draft. The accepted clip stays.
export function notesCameraClose() {
  opening++;
  startTask = null;
  clearTimers();
  if (recorder) {
    try { if (recorder.state !== "inactive") recorder.stop(); } catch {}
    recorder = null;
  }
  stopAudio();
  chunks = [];
  notesDiscardDraft();
  stopStream();
  preview = null;
}

// ---- playback ----

// A silent looping clip (bubbles, previews). The muted property must be set from script:
// the attribute alone does not allow autoplay on every WebView.
export function notesLoop(id) {
  const v = document.getElementById(id);
  if (!v) return;
  v.muted = true;
  v.defaultMuted = true;
  v.loop = true;
  v.playsInline = true;
  v.autoplay = true;
  const p = v.play();
  if (p && p.catch) p.catch(() => {});
}

// A looping clip with sound; falls back to muted when the browser refuses sound without a
// gesture. Resolves to true when it ended up muted.
export async function notesPlay(id) {
  const v = document.getElementById(id);
  if (!v) return true;
  v.loop = true;
  v.playsInline = true;
  v.muted = false;
  try {
    await v.play();
    return false;
  } catch {
    v.muted = true;
    try { await v.play(); } catch {}
    return true;
  }
}

// Toggles the sound of a clip. Returns true when it is now muted.
export function notesToggleMute(id) {
  const v = document.getElementById(id);
  if (!v) return true;
  v.muted = !v.muted;
  if (v.paused) v.play().catch(() => {});
  return v.muted;
}

// A vertical mouse wheel scrolls the notes row sideways (desktop). Added once per element.
export function notesWheel(id) {
  const row = document.getElementById(id);
  if (!row || row.dataset.wheel) return;
  row.dataset.wheel = "1";
  row.addEventListener("wheel", (e) => {
    if (e.ctrlKey || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
    if (row.scrollWidth <= row.clientWidth) return;
    const before = row.scrollLeft;
    row.scrollLeft += e.deltaY;
    if (row.scrollLeft !== before) e.preventDefault();
  }, { passive: false });
}

// Short haptic feedback via the shared bridge (no-op where unsupported).
export function notesVibrate(ms) {
  window.GoofyBridge?.vibrate?.(ms);
}
