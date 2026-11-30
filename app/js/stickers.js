// Sticker maker (package C, docs/contract-0.5.0.md §6). Loads a picked or dropped image,
// keeps it whole or cuts a subject out with a freehand lasso (finger, pen or mouse), adds an
// optional white contour, trims the transparent margins, encodes it (WebP with alpha when
// the browser really encodes WebP, else PNG) within the sticker limits and uploads it
// through window.GoofyBridge.uploadBlob.
//
// One state per maker, keyed by the id Rust gives. Events reported through the callback:
//   "loading", "loaded", "err:<French message>"  image loading
//   "drawing"        a lasso started
//   "closed"         the lasso is closed and the cut-out is ready (also after a mode switch)
//   "open"           no closed lasso (restart, mode switch)
//   "short"          the lasso was too small (a slip): cleared
// Other modules are reached through globals only (window.GoofyBridge).

const WORK_SIDE = 2560;   // long side of the working copy: lasso precision vs memory
const MARGIN_PX = 14;     // free space around the image on the stage (CSS px)
const POINT_GAP_PX = 2;   // minimal distance between two lasso points (CSS px)
const MIN_SIDE_PX = 18;   // a lasso smaller than this on screen (CSS px)…
const MIN_AREA_PX = 500;  // …or enclosing less than this (CSS px²) is a slip
const ALPHA_MIN = 8;      // trimming: pixels at or below this alpha are empty
const CONTOUR = 0.028;    // white contour width, as a fraction of the sticker's long side

const makers = new Map();

function canvas(w, h) {
  const c = document.createElement("canvas");
  c.width = Math.max(1, Math.round(w));
  c.height = Math.max(1, Math.round(h));
  return c;
}

const dpr = () => window.devicePixelRatio || 1;
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const message = (e, fallback) => (typeof e === "string" ? e : fallback);

// ---- loading ----

async function decode(file) {
  if (file.type && !file.type.startsWith("image/")) throw "Ce fichier n'est pas une image.";
  const url = URL.createObjectURL(file);
  try {
    const img = new Image();
    img.decoding = "async";
    img.src = url;
    try {
      await img.decode();
    } catch {
      throw "Format d'image non pris en charge.";
    }
    const w = img.naturalWidth, h = img.naturalHeight;
    if (!w || !h) throw "Format d'image non pris en charge.";
    const scale = Math.min(1, WORK_SIDE / Math.max(w, h));
    const work = canvas(w * scale, h * scale);
    const g = work.getContext("2d");
    g.imageSmoothingQuality = "high";
    g.drawImage(img, 0, 0, work.width, work.height);
    return work;
  } finally {
    URL.revokeObjectURL(url);
  }
}

async function load(s, file) {
  const token = ++s.loads;
  s.callback("loading");
  try {
    const work = await decode(file);
    if (token !== s.loads || makers.get(s.id) !== s) return;
    s.work = work;
    s.points = [];
    s.closed = false;
    s.pointer = null;
    rebuild(s);
    draw(s);
    s.callback("loaded");
  } catch (e) {
    if (token === s.loads && makers.get(s.id) === s) {
      s.callback("err:" + message(e, "Impossible de lire cette image."));
    }
  }
}

// ---- geometry ----

// Where the image sits on the stage canvas ("contain", centred), in canvas pixels.
function fit(s) {
  const c = s.canvas;
  const d = dpr();
  const m = MARGIN_PX * d;
  const iw = s.work.width, ih = s.work.height;
  const k = Math.max(1e-4, Math.min((c.width - 2 * m) / iw, (c.height - 2 * m) / ih));
  const w = iw * k, h = ih * k;
  return { x: (c.width - w) / 2, y: (c.height - h) / 2, w, h, k, d };
}

function toImage(s, e) {
  const r = s.canvas.getBoundingClientRect();
  const f = s.fit;
  const px = (e.clientX - r.left) * (s.canvas.width / (r.width || 1));
  const py = (e.clientY - r.top) * (s.canvas.height / (r.height || 1));
  return { x: clamp((px - f.x) / f.k, 0, s.work.width), y: clamp((py - f.y) / f.k, 0, s.work.height) };
}

function bounds(points) {
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const p of points) {
    if (p.x < x0) x0 = p.x;
    if (p.y < y0) y0 = p.y;
    if (p.x > x1) x1 = p.x;
    if (p.y > y1) y1 = p.y;
  }
  return { x0, y0, x1, y1 };
}

// Shoelace formula.
function area(points) {
  let a = 0;
  for (let i = 0, n = points.length; i < n; i++) {
    const p = points[i], q = points[(i + 1) % n];
    a += p.x * q.y - q.x * p.y;
  }
  return Math.abs(a) / 2;
}

// Traces the lasso smoothed with quadratic curves through the midpoints, mapped by
// (x, y) -> (tx + x * k, ty + y * k). Closed: back to the start.
function trace(g, points, tx, ty, k, close) {
  const n = points.length;
  const X = (p) => tx + p.x * k, Y = (p) => ty + p.y * k;
  g.beginPath();
  if (!n) return;
  if (n < 3) {
    g.moveTo(X(points[0]), Y(points[0]));
    for (const p of points) g.lineTo(X(p), Y(p));
    if (close) g.closePath();
    return;
  }
  const mid = (a, b) => [(X(a) + X(b)) / 2, (Y(a) + Y(b)) / 2];
  if (close) {
    const [sx, sy] = mid(points[n - 1], points[0]);
    g.moveTo(sx, sy);
    for (let i = 0; i < n; i++) {
      const p = points[i], [mx, my] = mid(p, points[(i + 1) % n]);
      g.quadraticCurveTo(X(p), Y(p), mx, my);
    }
    g.closePath();
  } else {
    g.moveTo(X(points[0]), Y(points[0]));
    for (let i = 1; i < n - 1; i++) {
      const p = points[i], [mx, my] = mid(p, points[i + 1]);
      g.quadraticCurveTo(X(p), Y(p), mx, my);
    }
    g.lineTo(X(points[n - 1]), Y(points[n - 1]));
  }
}

// ---- stage drawing ----

function stroke(g, s, f, close) {
  g.save();
  g.lineJoin = "round";
  g.lineCap = "round";
  trace(g, s.points, f.x, f.y, f.k, close);
  g.strokeStyle = "rgba(0, 0, 0, .45)";
  g.lineWidth = 5 * f.d;
  g.stroke();
  g.strokeStyle = "#fff";
  g.lineWidth = 2.5 * f.d;
  g.stroke();
  g.restore();
}

function draw(s) {
  s.raf = 0;
  const c = s.canvas;
  if (!c || !s.work || c.width < 2 || c.height < 2) return;
  const g = c.getContext("2d");
  const f = fit(s);
  s.fit = f;
  g.clearRect(0, 0, c.width, c.height);
  g.imageSmoothingEnabled = true;
  g.imageSmoothingQuality = "high";
  g.drawImage(s.work, f.x, f.y, f.w, f.h);
  if (!s.cut) return;
  const n = s.points.length;
  if (s.closed && n > 2) {
    // Outside the lasso dimmed, inside at full brightness.
    g.fillStyle = "rgba(0, 0, 0, .58)";
    g.fillRect(f.x, f.y, f.w, f.h);
    g.save();
    trace(g, s.points, f.x, f.y, f.k, true);
    g.clip();
    g.drawImage(s.work, f.x, f.y, f.w, f.h);
    g.restore();
    stroke(g, s, f, true);
  } else if (n) {
    stroke(g, s, f, false);
    const first = s.points[0], last = s.points[n - 1];
    const fx = f.x + first.x * f.k, fy = f.y + first.y * f.k;
    // Dashed line back to the start: the lasso closes there on release.
    if (n > 2) {
      g.save();
      g.setLineDash([4 * f.d, 5 * f.d]);
      g.strokeStyle = "rgba(255, 255, 255, .75)";
      g.lineWidth = 1.5 * f.d;
      g.beginPath();
      g.moveTo(f.x + last.x * f.k, f.y + last.y * f.k);
      g.lineTo(fx, fy);
      g.stroke();
      g.restore();
    }
    g.beginPath();
    g.arc(fx, fy, 5 * f.d, 0, Math.PI * 2);
    g.fillStyle = "#fff";
    g.fill();
    g.lineWidth = 2 * f.d;
    g.strokeStyle = "rgba(0, 0, 0, .45)";
    g.stroke();
  }
}

function schedule(s) {
  if (!s.raf) s.raf = requestAnimationFrame(() => draw(s));
}

// ---- the sticker itself ----

// Draws a region of `src` at tw × th, halving step by step first so strong reductions
// stay smooth.
function region(src, sx, sy, sw, sh, tw, th) {
  tw = Math.max(1, Math.round(tw));
  th = Math.max(1, Math.round(th));
  let cur = src, cx = sx, cy = sy, cw = sw, ch = sh;
  while (cw >= tw * 2 && ch >= th * 2) {
    const half = canvas(cw / 2, ch / 2);
    const g = half.getContext("2d");
    g.imageSmoothingQuality = "high";
    g.drawImage(cur, cx, cy, cw, ch, 0, 0, half.width, half.height);
    cur = half;
    cx = 0;
    cy = 0;
    cw = half.width;
    ch = half.height;
  }
  const out = canvas(tw, th);
  const g = out.getContext("2d");
  g.imageSmoothingQuality = "high";
  g.drawImage(cur, cx, cy, cw, ch, 0, 0, tw, th);
  return out;
}

// Crops the fully transparent margins; null when nothing is left.
function trim(c) {
  let data;
  try {
    data = c.getContext("2d").getImageData(0, 0, c.width, c.height).data;
  } catch {
    return c;
  }
  const w = c.width, h = c.height;
  let x0 = w, y0 = h, x1 = -1, y1 = -1;
  for (let y = 0; y < h; y++) {
    const row = y * w * 4;
    for (let x = 0; x < w; x++) {
      if (data[row + x * 4 + 3] > ALPHA_MIN) {
        if (x < x0) x0 = x;
        if (x > x1) x1 = x;
        if (y < y0) y0 = y;
        y1 = y;
      }
    }
  }
  if (x1 < 0) return null;
  if (x0 === 0 && y0 === 0 && x1 === w - 1 && y1 === h - 1) return c;
  const out = canvas(x1 - x0 + 1, y1 - y0 + 1);
  out.getContext("2d").drawImage(c, x0, y0, out.width, out.height, 0, 0, out.width, out.height);
  return out;
}

// The sticker, long side at most `side`, or null (no closed lasso, empty result).
// Whole: the image scaled down. Cut: the lasso's bounding box scaled down, then the lasso
// filled as a mask (anti-aliased) and the pixels kept with "source-in". Contour: the
// silhouette dilated by stamping the cut-out on rings of offsets, painted white with
// "source-in", the cut-out drawn on top. Finally the transparent margins are trimmed.
function build(s, side) {
  const work = s.work;
  if (!work) return null;
  let bx = 0, by = 0, bw = work.width, bh = work.height;
  const lasso = s.cut;
  if (lasso) {
    if (!s.closed || s.points.length < 3) return null;
    const b = bounds(s.points);
    bx = Math.max(0, Math.floor(b.x0));
    by = Math.max(0, Math.floor(b.y0));
    bw = Math.min(work.width, Math.ceil(b.x1)) - bx;
    bh = Math.min(work.height, Math.ceil(b.y1)) - by;
    if (bw < 2 || bh < 2) return null;
  }
  const long = Math.max(bw, bh);
  const total = Math.min(side, long); // never upscales
  const c = s.outline ? Math.max(3, Math.round(total * CONTOUR)) : 0;
  const k = Math.max(1, total - 2 * c) / long;
  const cw = Math.max(1, Math.round(bw * k)), ch = Math.max(1, Math.round(bh * k));
  let content = region(work, bx, by, bw, bh, cw, ch);
  if (lasso) {
    const masked = canvas(cw, ch);
    const g = masked.getContext("2d");
    trace(g, s.points, -bx * k, -by * k, k, true);
    g.fillStyle = "#000";
    g.fill();
    g.globalCompositeOperation = "source-in";
    g.drawImage(content, 0, 0);
    content = masked;
  }
  let out = content;
  if (c > 0) {
    out = canvas(cw + 2 * c, ch + 2 * c);
    const g = out.getContext("2d");
    const steps = 36;
    for (const r of [c, c * 0.66, c * 0.33]) {
      for (let i = 0; i < steps; i++) {
        const a = (i / steps) * Math.PI * 2;
        g.drawImage(content, c + Math.cos(a) * r, c + Math.sin(a) * r);
      }
    }
    g.globalCompositeOperation = "source-in";
    g.fillStyle = "#fff";
    g.fillRect(0, 0, out.width, out.height);
    g.globalCompositeOperation = "source-over";
    g.drawImage(content, c, c);
  }
  return trim(out);
}

function preview(s) {
  const c = s.previewId ? document.getElementById(s.previewId) : null;
  if (!c) return;
  const r = c.getBoundingClientRect();
  const W = Math.max(1, Math.round(r.width * dpr())), H = Math.max(1, Math.round(r.height * dpr()));
  if (c.width !== W) c.width = W;
  if (c.height !== H) c.height = H;
  const g = c.getContext("2d");
  g.clearRect(0, 0, W, H);
  const out = s.result;
  if (!out) return;
  const k = Math.min(W / out.width, H / out.height);
  const w = out.width * k, h = out.height * k;
  g.imageSmoothingQuality = "high";
  g.drawImage(out, (W - w) / 2, (H - h) / 2, w, h);
}

function rebuild(s) {
  s.result = s.work ? build(s, s.side) : null;
  preview(s);
}

// ---- encoding ----

let webpSupport = null;

// Whether canvas.toBlob really produces WebP (Safari silently falls back to PNG).
function webpWorks() {
  if (!webpSupport) {
    webpSupport = new Promise((done) => {
      const c = canvas(2, 2);
      const g = c.getContext("2d");
      g.fillStyle = "rgba(255, 0, 0, .5)";
      g.fillRect(0, 0, 1, 1);
      try {
        c.toBlob((b) => done(!!b && b.type === "image/webp"), "image/webp", 0.9);
      } catch {
        done(false);
      }
    });
  }
  return webpSupport;
}

function toBlob(c, type, quality) {
  return new Promise((done) => {
    try {
      c.toBlob(done, type, quality);
    } catch {
      done(null);
    }
  });
}

// Smallest acceptable encoding: WebP at decreasing qualities (or PNG), shrinking the image
// by 15 % until it fits in `bytes`.
async function encode(c, bytes) {
  const webp = await webpWorks();
  let cur = c;
  for (let round = 0; round < 12; round++) {
    if (webp) {
      for (const q of [0.92, 0.82, 0.7]) {
        const b = await toBlob(cur, "image/webp", q);
        if (b && b.type === "image/webp" && b.size <= bytes) return { blob: b, name: "sticker.webp" };
      }
    } else {
      const b = await toBlob(cur, "image/png");
      if (b && b.size <= bytes) return { blob: b, name: "sticker.png" };
    }
    if (Math.max(cur.width, cur.height) <= 64) break;
    cur = region(cur, 0, 0, cur.width, cur.height, cur.width * 0.85, cur.height * 0.85);
  }
  throw "Image trop lourde pour un sticker.";
}

// ---- API ----

// Creates the maker's state. `rootId`: the maker element, which also accepts dropped
// images (they never reach the window's own drop handler, which would send them).
export function stickerOpen(id, rootId, side, callback) {
  stickerClose(id);
  const s = {
    id, callback, side: side || 512, loads: 0, work: null, cut: false, outline: false,
    points: [], closed: false, pointer: null, canvas: null, fit: null, previewId: "",
    result: null, raf: 0, stageOff: null, rootOff: null,
  };
  makers.set(id, s);
  const root = document.getElementById(rootId);
  if (!root) return;
  const hasFiles = (e) => [...(e.dataTransfer?.types || [])].includes("Files");
  const over = (e) => {
    if (!hasFiles(e)) return;
    e.preventDefault();
    e.stopPropagation();
    document.body.classList.remove("dropping");
    root.classList.add("sm-dropping");
  };
  const leave = (e) => {
    if (!root.contains(e.relatedTarget)) root.classList.remove("sm-dropping");
  };
  const drop = (e) => {
    root.classList.remove("sm-dropping");
    if (!hasFiles(e)) return;
    e.preventDefault();
    e.stopPropagation();
    document.body.classList.remove("dropping");
    const file = [...e.dataTransfer.files].find((f) => f.type.startsWith("image/"));
    if (file) load(s, file);
    else s.callback("err:Dépose une image.");
  };
  root.addEventListener("dragover", over);
  root.addEventListener("dragleave", leave);
  root.addEventListener("drop", drop);
  s.rootOff = () => {
    root.removeEventListener("dragover", over);
    root.removeEventListener("dragleave", leave);
    root.removeEventListener("drop", drop);
  };
}

export function stickerClose(id) {
  const s = makers.get(id);
  if (!s) return;
  s.loads++;
  if (s.raf) cancelAnimationFrame(s.raf);
  s.stageOff?.();
  s.rootOff?.();
  makers.delete(id);
}

// Loads the file chosen in the <input type=file>.
export function stickerLoadInput(id, inputId) {
  const s = makers.get(id);
  const input = document.getElementById(inputId);
  const file = input?.files?.[0];
  if (input) input.value = "";
  if (s && file) load(s, file);
}

// Binds the stage canvas: sizing, drawing and the lasso (pointer events, so finger, pen
// and mouse alike; one pointer at a time).
export function stickerStage(id, canvasId) {
  const s = makers.get(id);
  const c = document.getElementById(canvasId);
  if (!s || !c) return;
  s.stageOff?.();
  s.canvas = c;
  const resize = () => {
    const r = c.getBoundingClientRect();
    const W = Math.round(r.width * dpr()), H = Math.round(r.height * dpr());
    if (W > 1 && H > 1 && (c.width !== W || c.height !== H)) {
      c.width = W;
      c.height = H;
    }
    draw(s);
    preview(s);
  };
  const observer = new ResizeObserver(resize);
  observer.observe(c);
  const down = (e) => {
    if (!s.cut || !s.work || !s.fit || s.pointer !== null) return;
    if (e.pointerType === "mouse" && e.button !== 0) return;
    e.preventDefault();
    s.pointer = e.pointerId;
    try { c.setPointerCapture(e.pointerId); } catch {}
    s.points = [toImage(s, e)];
    s.closed = false;
    s.result = null;
    preview(s);
    s.callback("drawing");
    schedule(s);
  };
  const move = (e) => {
    if (e.pointerId !== s.pointer) return;
    e.preventDefault();
    const gap = (POINT_GAP_PX * s.fit.d) / s.fit.k;
    const events = e.getCoalescedEvents?.() || [];
    for (const ev of events.length ? events : [e]) {
      const p = toImage(s, ev);
      const last = s.points[s.points.length - 1];
      if (!last || Math.hypot(p.x - last.x, p.y - last.y) >= gap) s.points.push(p);
    }
    schedule(s);
  };
  const up = (e) => {
    if (e.pointerId !== s.pointer) return;
    s.pointer = null;
    // Released: the lasso closes by itself, unless it was a slip.
    const f = s.fit;
    const css = f.k / f.d; // image px -> CSS px
    const b = bounds(s.points);
    const ok = s.points.length >= 6
      && (b.x1 - b.x0) * css >= MIN_SIDE_PX
      && (b.y1 - b.y0) * css >= MIN_SIDE_PX
      && area(s.points) * css * css >= MIN_AREA_PX;
    if (ok) {
      s.closed = true;
      rebuild(s);
    }
    if (ok && s.result) {
      s.callback("closed");
    } else {
      s.points = [];
      s.closed = false;
      s.result = null;
      preview(s);
      s.callback("short");
    }
    schedule(s);
  };
  const context = (e) => e.preventDefault();
  c.addEventListener("pointerdown", down);
  c.addEventListener("pointermove", move);
  c.addEventListener("pointerup", up);
  c.addEventListener("pointercancel", up);
  c.addEventListener("contextmenu", context);
  s.stageOff = () => {
    observer.disconnect();
    c.removeEventListener("pointerdown", down);
    c.removeEventListener("pointermove", move);
    c.removeEventListener("pointerup", up);
    c.removeEventListener("pointercancel", up);
    c.removeEventListener("contextmenu", context);
    if (s.canvas === c) s.canvas = null;
    s.stageOff = null;
  };
  resize();
}

// Binds the small result preview (its size is read from the layout: keep it laid out).
export function stickerPreview(id, canvasId) {
  const s = makers.get(id);
  if (!s) return;
  s.previewId = canvasId;
  preview(s);
}

// "Image entière" (false) or "Découper" (true).
export function stickerSetMode(id, cut) {
  const s = makers.get(id);
  if (!s) return;
  s.cut = !!cut;
  s.pointer = null;
  rebuild(s);
  schedule(s);
  if (s.cut) s.callback(s.closed && s.result ? "closed" : "open");
}

export function stickerSetOutline(id, on) {
  const s = makers.get(id);
  if (!s) return;
  s.outline = !!on;
  rebuild(s);
}

// "Recommencer": clears the lasso.
export function stickerRestart(id) {
  const s = makers.get(id);
  if (!s) return;
  s.points = [];
  s.closed = false;
  s.pointer = null;
  rebuild(s);
  schedule(s);
  s.callback("open");
}

// Builds, encodes and uploads the sticker; onProgress(fraction as a string). Resolves to
// the media id, rejects with a French message.
export async function stickerExport(id, side, bytes, onProgress) {
  const s = makers.get(id);
  if (!s?.work) throw "Choisis d'abord une image.";
  const out = build(s, side);
  if (!out) throw s.cut ? "Entoure d'abord ce que tu veux garder." : "Cette image est vide.";
  const { blob, name } = await encode(out, bytes);
  const crypto = window.GoofyCrypto;
  if (!crypto?.upload) throw "Le chiffrement n'est pas encore prêt.";
  onProgress?.("0.2");
  const media = await crypto.upload(blob, name);
  onProgress?.("1");
  return media;
}
