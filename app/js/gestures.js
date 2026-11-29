// Message gestures and composer helpers (package C).
// - Long press (450 ms, < 10 px movement) on a touch screen, or right click, on an element
//   with data-msg="<id>": vibrates 12 ms and reports "long:<id>:<x>:<y>".
// - Double tap / double click: "double:<id>".
// - Single tap on a photo of a message (img[data-view]): "tap:<id>", sent once it is clear
//   the tap is not the start of a double tap.
// - Swipe left (> 10 px, mostly horizontal) on a bubble: it follows the finger; released past
//   56 px it reports "reply:<id>".
// Other modules are reached through globals only (window.GoofyBridge).

const LONG_MS = 450;
const MOVE_PX = 10;
const DOUBLE_MS = 300;
const SWIPE_PX = 56;
const SWIPE_MAX = 80;
const android = !!window.GoofyNative;

export function vibrate(ms) {
  try { window.GoofyBridge?.vibrate(ms); } catch {}
}

// Returns a function for offListener (bridge.js) that removes every listener.
export function attachGestures(containerId, callback) {
  let press = null;   // { id, x, y, target, timer, fired }
  let lastTap = null; // { id, x, y, t }
  let single = null;  // pending "tap" timer
  let suppressUntil = 0;
  let longAt = 0;
  let swipe = null;   // { id, x, bubble, icon, rect, passed, dx }

  const bubbleOf = (e) => {
    const container = document.getElementById(containerId);
    const bubble = e.target?.closest?.("[data-msg]");
    return container && bubble && container.contains(bubble) ? bubble : null;
  };
  const clear = () => {
    if (press) clearTimeout(press.timer);
    press = null;
  };
  const fireLong = (id, x, y) => {
    longAt = Date.now();
    suppressUntil = longAt + 500;
    clearTimeout(single);
    lastTap = null;
    vibrate(12);
    try { window.getSelection()?.removeAllRanges(); } catch {}
    callback(`long:${id}:${Math.round(x)}:${Math.round(y)}`);
  };

  const down = (e) => {
    if (e.pointerType === "mouse" && e.button !== 0) return; // right click: contextmenu
    const bubble = bubbleOf(e);
    if (!bubble || e.target.closest("button, a, input, textarea, select")) return;
    clear();
    press = { id: bubble.dataset.msg, x: e.clientX, y: e.clientY, target: e.target, fired: false };
    // A mouse opens the menu with the right button; holding the left one selects text.
    if (e.pointerType !== "mouse") {
      const current = press;
      current.timer = setTimeout(() => {
        if (press !== current) return;
        current.fired = true;
        fireLong(current.id, current.x, current.y);
      }, LONG_MS);
    }
  };
  // ---- swipe left to reply ----
  const reduced = () => matchMedia("(prefers-reduced-motion: reduce)").matches
    || document.documentElement.dataset.motion === "reduced";
  const startSwipe = (e) => {
    const container = document.getElementById(containerId);
    const bubble = press && container
      ? [...container.querySelectorAll("[data-msg]")].find((b) => b.dataset.msg === press.id) : null;
    if (!bubble) return false;
    const rect = bubble.getBoundingClientRect();
    const icon = document.createElement("span");
    icon.className = "swipe-reply-icon";
    icon.innerHTML = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" '
      + 'stroke-linecap="round" stroke-linejoin="round"><polyline points="9 14 4 9 9 4"/>'
      + '<path d="M20 20v-7a4 4 0 0 0-4-4H4"/></svg>';
    document.body.appendChild(icon);
    bubble.classList.remove("msg-swipe-back");
    bubble.classList.add("msg-swiping");
    swipe = { id: press.id, x: press.x, bubble, icon, rect, passed: false, dx: 0 };
    clear();
    try { window.getSelection()?.removeAllRanges(); } catch {}
    return true;
  };
  const moveSwipe = (e) => {
    const s = swipe;
    const raw = Math.max(0, s.x - e.clientX);
    // Follows the finger up to 56 px, then with resistance, never beyond 80 px.
    const d = raw <= SWIPE_PX ? raw : Math.min(SWIPE_MAX, SWIPE_PX + (raw - SWIPE_PX) * 0.4);
    s.dx = raw;
    const move = reduced() ? 0 : d;
    s.bubble.style.transform = `translateX(${-move}px)`;
    const ready = raw >= SWIPE_PX;
    if (ready && !s.passed) vibrate(10);
    s.passed = ready;
    const progress = Math.min(1, d / SWIPE_PX);
    s.icon.style.left = `${s.rect.right - d / 2}px`;
    s.icon.style.top = `${s.rect.top + s.rect.height / 2}px`;
    s.icon.style.opacity = String(progress);
    s.icon.style.transform = `scale(${0.6 + 0.4 * progress})`;
    s.icon.classList.toggle("ready", ready);
  };
  const endSwipe = (send) => {
    const s = swipe;
    swipe = null;
    if (!s) return;
    suppressUntil = Date.now() + 300;
    s.bubble.classList.remove("msg-swiping");
    s.bubble.classList.add("msg-swipe-back");
    s.bubble.style.transform = "";
    s.icon.style.opacity = "0";
    s.icon.style.transform = "scale(.6)";
    setTimeout(() => {
      s.bubble.classList.remove("msg-swipe-back");
      s.icon.remove();
    }, 300);
    if (send && s.dx >= SWIPE_PX) callback(`reply:${s.id}`);
  };

  const move = (e) => {
    if (swipe) {
      moveSwipe(e);
      return;
    }
    if (!press) return;
    const dx = e.clientX - press.x;
    const dy = e.clientY - press.y;
    if (dx < -MOVE_PX && Math.abs(dx) > Math.abs(dy) && startSwipe(e)) {
      moveSwipe(e);
      return;
    }
    if (Math.hypot(dx, dy) > MOVE_PX) clear();
  };
  const up = (e) => {
    if (swipe) {
      endSwipe(true);
      return;
    }
    const p = press;
    clear();
    if (!p || p.fired || Math.hypot(e.clientX - p.x, e.clientY - p.y) > MOVE_PX) return;
    if (p.target.closest("video, audio, .vm, [data-nodouble]")) return;
    const now = Date.now();
    if (lastTap && lastTap.id === p.id && now - lastTap.t < DOUBLE_MS
        && Math.hypot(e.clientX - lastTap.x, e.clientY - lastTap.y) < 30) {
      lastTap = null;
      clearTimeout(single);
      try { window.getSelection()?.removeAllRanges(); } catch {}
      callback(`double:${p.id}`);
      return;
    }
    lastTap = { id: p.id, x: e.clientX, y: e.clientY, t: now };
    if (p.target.closest("img[data-view]")) {
      clearTimeout(single);
      single = setTimeout(() => callback(`tap:${p.id}`), DOUBLE_MS);
    }
  };
  const cancel = () => {
    endSwipe(false);
    clear();
  };
  const context = (e) => {
    const bubble = bubbleOf(e);
    if (!bubble) return;
    e.preventDefault();
    // Touch screens also send contextmenu after our own long press.
    if (Date.now() - longAt < 1000) return;
    clear();
    fireLong(bubble.dataset.msg, e.clientX, e.clientY);
  };
  // The click that ends a long press must not reach the page.
  const click = (e) => {
    if (Date.now() < suppressUntil && bubbleOf(e)) {
      e.preventDefault();
      e.stopPropagation();
    }
  };
  const dbl = (e) => { if (bubbleOf(e)) try { window.getSelection()?.removeAllRanges(); } catch {} };

  const listeners = [
    ["pointerdown", down], ["pointermove", move], ["pointerup", up], ["pointercancel", cancel],
    ["contextmenu", context], ["click", click], ["dblclick", dbl],
  ];
  for (const [type, fn] of listeners) document.addEventListener(type, fn, true);
  return () => {
    endSwipe(false);
    clear();
    clearTimeout(single);
    for (const [type, fn] of listeners) document.removeEventListener(type, fn, true);
  };
}

// Grows the composer textarea with its content, up to 5 lines.
export function autosize(textareaId) {
  const el = document.getElementById(textareaId);
  if (!el) return;
  const style = getComputedStyle(el);
  const line = parseFloat(style.lineHeight) || parseFloat(style.fontSize) * 1.4 || 22;
  const extra = parseFloat(style.paddingTop) + parseFloat(style.paddingBottom)
    + parseFloat(style.borderTopWidth) + parseFloat(style.borderBottomWidth);
  const max = line * 5 + extra;
  el.style.height = "auto";
  const wanted = el.scrollHeight + parseFloat(style.borderTopWidth) + parseFloat(style.borderBottomWidth);
  el.style.height = Math.min(wanted, max) + "px";
  el.style.overflowY = wanted > max ? "auto" : "hidden";
}

// Enter sends on devices with a real keyboard (desktop app, mouse-driven browser); on phones
// Enter makes a new line and the send button sends.
export function enterSends() {
  if (android) return false;
  return !!window.__TAURI_INTERNALS__ || matchMedia("(hover: hover) and (pointer: fine)").matches;
}

// Places the long-press menu next to the press point, inside the window, then shows it.
export function placeMenu(menuId, x, y) {
  requestAnimationFrame(() => {
    const el = document.getElementById(menuId);
    if (!el) return;
    const w = el.offsetWidth, h = el.offsetHeight;
    const vw = window.innerWidth, vh = window.innerHeight;
    const left = Math.max(8, Math.min(x - w / 2, vw - w - 8));
    let top = y + 14;
    if (top + h > vh - 8) top = y - h - 14;
    top = Math.max(8, Math.min(top, vh - h - 8));
    el.style.left = left + "px";
    el.style.top = top + "px";
    el.style.transformOrigin = `${x - left}px ${y - top}px`;
    el.classList.add("placed");
  });
}

export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const area = document.createElement("textarea");
    area.value = text;
    area.style.position = "fixed";
    area.style.opacity = "0";
    document.body.appendChild(area);
    area.select();
    let ok = false;
    try { ok = document.execCommand("copy"); } catch {}
    area.remove();
    return ok;
  }
}
