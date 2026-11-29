// Decor editor (package B, docs/contract-0.5.0.md §5): moving, pinching, twisting and
// deleting the text and sticker layers drawn over a photo or video, plus the helpers that
// keep a song and a video playing together.
//
// During a gesture the DOM is updated directly (60 fps, no Rust render); Rust receives the
// result through the callback of decorAttach:
//   "move:<i>:<x>:<y>:<scale>:<rotation>"  a layer was moved, resized or turned
//   "tap:<i>"                              a short tap on a layer (edit a text)
//   "del:<i>"                              dropped on the bin, or Delete key
//   "blank"                                a tap on the media outside any layer
//   "escape"                               Escape while a sheet or the text entry is open
// Positions are fractions of the displayed media box (.decor-box), see §5.2.

const MIN_SCALE = 0.2;   // proto::valid_layers range
const MAX_SCALE = 6;
const SNAP = 0.012;      // centre guides, as a fraction of the box
const ROT_SNAP = 4;      // degrees around 0, 90, 180, -90
const TAP_MS = 350;
const TAP_PX = 6;

let modal = false;       // a sheet or the text entry covers the editor

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const norm = (r) => ((((r + 180) % 360) + 360) % 360) - 180;
const vibrate = (ms) => window.GoofyBridge?.vibrate?.(ms);
const num = (v, fallback) => (Number.isFinite(v) ? v : fallback);

// Layer values, kept in data-v="x y scale rotation" (rendered by Rust, updated here).
function read(el) {
  const [x, y, s, r] = (el.dataset.v || "").split(" ").map(Number);
  return { x: num(x, 0.5), y: num(y, 0.5), s: num(s, 1), r: num(r, 0) };
}

function apply(el, v) {
  el.style.left = v.x * 100 + "%";
  el.style.top = v.y * 100 + "%";
  el.style.setProperty("--s", String(v.s));
  el.style.setProperty("--r", v.r + "deg");
  el.dataset.v = `${v.x} ${v.y} ${v.s} ${v.r}`;
}

function moved(i, v) {
  return `move:${i}:${v.x.toFixed(4)}:${v.y.toFixed(4)}:${v.s.toFixed(3)}:${v.r.toFixed(1)}`;
}

// Wires the editor surface (<div id=surfaceId>, inside .decor-editor). Returns a function
// that removes every listener (for js::off_listener).
export function decorAttach(surfaceId, callback) {
  const surface = document.getElementById(surfaceId);
  if (!surface) return () => {};
  const editor = surface.closest(".decor-editor") || surface;
  const emit = (s) => { try { callback(s); } catch { /* editor gone */ } };
  const box = () => surface.querySelector(".decor-box");
  const indexOf = (el) => Number(el.dataset.layer);
  const flag = (name, on) => {
    if (on) editor.dataset[name] = "1";
    else delete editor.dataset[name];
  };

  const pointers = new Map(); // pointerId -> { x, y }, only during a layer gesture
  let g = null;               // the layer gesture
  let blank = null;           // a press on the media outside the layers
  let selected = null;        // last touched layer (wheel, Delete key)
  let wheelTimer = null;

  const select = (el) => {
    if (selected && selected !== el) delete selected.dataset.selected;
    selected = el;
    if (el) el.dataset.selected = "1";
  };

  // The first two pointers: centre, distance and angle.
  function snapshot() {
    const [a, b] = [...pointers.values()];
    if (!b) return { n: 1, mx: a.x, my: a.y, d: 0, a: 0 };
    return {
      n: 2,
      mx: (a.x + b.x) / 2,
      my: (a.y + b.y) / 2,
      d: Math.hypot(b.x - a.x, b.y - a.y),
      a: (Math.atan2(b.y - a.y, b.x - a.x) * 180) / Math.PI,
    };
  }

  // Restarts the maths from the current values (a finger was added or lifted).
  function rebase() {
    if (!g || !pointers.size) return;
    g.v0 = { ...g.v };
    g.s0 = snapshot();
    const b = box();
    if (b) g.rect = b.getBoundingClientRect();
  }

  function capture(e) {
    try { surface.setPointerCapture(e.pointerId); } catch { /* already released */ }
  }

  function end(cancelled) {
    const done = g;
    g = null;
    pointers.clear();
    flag("drag", false);
    flag("over", false);
    flag("snapx", false);
    flag("snapy", false);
    if (!done) return;
    const i = indexOf(done.el);
    delete done.el.dataset.doomed;
    if (done.over && !cancelled) {
      select(null);
      vibrate(20);
      emit("del:" + i);
    } else if (!done.moved) {
      if (!cancelled && Date.now() - done.t < TAP_MS) emit("tap:" + i);
    } else {
      emit(moved(i, done.v));
    }
  }

  const down = (e) => {
    if (modal || (e.pointerType === "mouse" && e.button !== 0)) return;
    const layer = e.target.closest ? e.target.closest("[data-layer]") : null;
    if (g) {
      // A second finger anywhere pinches and twists the layer being moved.
      if (pointers.size >= 2) return;
      e.preventDefault();
      pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
      capture(e);
      if (!g.moved) {
        g.moved = true;
        flag("drag", true);
      }
      rebase();
      return;
    }
    if (!layer || !surface.contains(layer)) {
      select(null);
      blank = { id: e.pointerId, x: e.clientX, y: e.clientY, t: Date.now() };
      return;
    }
    e.preventDefault();
    blank = null;
    pointers.clear();
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    capture(e);
    select(layer);
    const v = read(layer);
    g = {
      el: layer, v, v0: { ...v }, s0: null, rect: null,
      moved: false, over: false, snapX: false, snapY: false,
      t: Date.now(), startX: e.clientX, startY: e.clientY,
    };
    rebase();
  };

  const move = (e) => {
    if (!g || !pointers.has(e.pointerId)) return;
    pointers.set(e.pointerId, { x: e.clientX, y: e.clientY });
    if (!g.moved) {
      if (Math.hypot(e.clientX - g.startX, e.clientY - g.startY) < TAP_PX) return;
      g.moved = true;
      flag("drag", true);
    }
    const now = snapshot();
    const { s0, v0, rect } = g;
    if (!s0 || !rect || !rect.width || !rect.height) return;
    let x = v0.x + (now.mx - s0.mx) / rect.width;
    let y = v0.y + (now.my - s0.my) / rect.height;
    let s = v0.s;
    let r = v0.r;
    if (now.n === 2 && s0.n === 2 && s0.d > 0) {
      s = (v0.s * now.d) / s0.d;
      r = norm(v0.r + (now.a - s0.a));
      const straight = Math.round(r / 90) * 90;
      if (Math.abs(r - straight) < ROT_SNAP) r = norm(straight);
    }
    // Centre guides.
    const sx = Math.abs(x - 0.5) < SNAP;
    const sy = Math.abs(y - 0.5) < SNAP;
    if (sx) x = 0.5;
    if (sy) y = 0.5;
    if ((sx && !g.snapX) || (sy && !g.snapY)) vibrate(6);
    g.snapX = sx;
    g.snapY = sy;
    flag("snapx", sx);
    flag("snapy", sy);
    g.v = { x: clamp(x, 0, 1), y: clamp(y, 0, 1), s: clamp(s, MIN_SCALE, MAX_SCALE), r: norm(r) };
    apply(g.el, g.v);
    // The bin is hit by the finger, not by the layer (which stays inside the media box).
    let over = false;
    const bin = editor.querySelector("[data-bin]");
    if (bin && now.n === 1) {
      const b = bin.getBoundingClientRect();
      const pad = 18;
      over = e.clientX > b.left - pad && e.clientX < b.right + pad && e.clientY > b.top - pad && e.clientY < b.bottom + pad;
    }
    if (over !== g.over) {
      g.over = over;
      flag("over", over);
      if (over) {
        g.el.dataset.doomed = "1";
        vibrate(12);
      } else {
        delete g.el.dataset.doomed;
      }
    }
  };

  const up = (e) => {
    if (blank && e.pointerId === blank.id) {
      const b = blank;
      blank = null;
      const quick = Date.now() - b.t < TAP_MS && Math.hypot(e.clientX - b.x, e.clientY - b.y) < TAP_PX;
      const r = box()?.getBoundingClientRect();
      const inside = r && e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom;
      if (e.type === "pointerup" && quick && inside && !modal) emit("blank");
      return;
    }
    if (!g || !pointers.has(e.pointerId)) return;
    pointers.delete(e.pointerId);
    if (pointers.size) {
      // Pinch to drag: carry on with the remaining finger.
      rebase();
      return;
    }
    end(e.type !== "pointerup");
  };

  // Desktop: wheel = size, Shift+wheel = rotation (ctrl+wheel is a trackpad pinch).
  const wheel = (e) => {
    if (modal || g) return;
    const hit = e.target.closest ? e.target.closest("[data-layer]") : null;
    const layer = hit && surface.contains(hit) ? hit : selected && selected.isConnected ? selected : null;
    if (!layer) return;
    e.preventDefault();
    select(layer);
    const v = read(layer);
    const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? 400 : 1;
    const d = (e.deltaY || e.deltaX) * unit;
    if (e.shiftKey) v.r = norm(v.r + d * 0.12);
    else v.s = clamp(v.s * Math.exp(-d * (e.ctrlKey ? 0.01 : 0.0015)), MIN_SCALE, MAX_SCALE);
    apply(layer, v);
    clearTimeout(wheelTimer);
    wheelTimer = setTimeout(() => {
      if (layer.isConnected) emit(moved(indexOf(layer), read(layer)));
    }, 160);
  };

  // Escape closes the open sheet or text entry, not the whole overlay; Delete removes the
  // selected layer.
  const key = (e) => {
    if (!surface.isConnected) return;
    if (e.key === "Escape" && modal && !e.isComposing) {
      e.stopPropagation();
      e.preventDefault();
      emit("escape");
      return;
    }
    if (modal || (e.key !== "Delete" && e.key !== "Backspace") || !selected || !selected.isConnected) return;
    const a = document.activeElement;
    if (a && (a.tagName === "INPUT" || a.tagName === "TEXTAREA" || a.isContentEditable)) return;
    e.preventDefault();
    const i = indexOf(selected);
    delete selected.dataset.selected;
    selected = null;
    emit("del:" + i);
  };

  const context = (e) => e.preventDefault();
  surface.addEventListener("pointerdown", down);
  surface.addEventListener("pointermove", move);
  surface.addEventListener("pointerup", up);
  surface.addEventListener("pointercancel", up);
  surface.addEventListener("wheel", wheel, { passive: false });
  surface.addEventListener("contextmenu", context);
  window.addEventListener("keydown", key, true);
  return () => {
    clearTimeout(wheelTimer);
    surface.removeEventListener("pointerdown", down);
    surface.removeEventListener("pointermove", move);
    surface.removeEventListener("pointerup", up);
    surface.removeEventListener("pointercancel", up);
    surface.removeEventListener("wheel", wheel);
    surface.removeEventListener("contextmenu", context);
    window.removeEventListener("keydown", key, true);
  };
}

// A sheet or the text entry is open: gestures pause and Escape belongs to the editor.
export function decorModal(open) {
  modal = !!open;
}

// Width / height of a loaded <img> or <video>, 0 when unknown yet.
export function decorRatio(id) {
  const el = document.getElementById(id);
  if (!el) return 0;
  const w = el.videoWidth || el.naturalWidth || 0;
  const h = el.videoHeight || el.naturalHeight || 0;
  return w > 0 && h > 0 ? w / h : 0;
}

// The editor's song is on (or off): preview videos (<video data-decor-media>) go muted and
// keep playing beside it. Only a mute set here is undone.
export function decorMusic(on) {
  document.querySelectorAll("video[data-decor-media]").forEach((v) => {
    if (on) {
      if (!v.muted) {
        v.muted = true;
        v.dataset.decorMuted = "1";
      }
      v.dataset.withMusic = "1";
    } else {
      delete v.dataset.withMusic;
      if (v.dataset.decorMuted) {
        delete v.dataset.decorMuted;
        v.muted = false;
      }
    }
    if (v.paused && !v.ended) v.play().catch(() => {});
  });
}

// A video marked data-with-music (decor preview, story with a song) plays together with the
// shared music player (js/music.js), which otherwise pauses every other media of the page:
// its "play" never reaches music.js (window capture runs before music.js's document capture),
// and when the song starts it resumes, unless held (data-held, story hold-to-pause).
window.addEventListener("play", (e) => {
  const t = e.target;
  if (t && t.dataset && t.dataset.withMusic) e.stopPropagation();
}, true);
window.addEventListener("goofy-music-play", () => {
  document.querySelectorAll("video[data-with-music]").forEach((v) => {
    if (v.paused && !v.ended && !v.dataset.held) v.play().catch(() => {});
  });
});
