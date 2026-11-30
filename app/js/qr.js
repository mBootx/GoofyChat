// Camera QR scanner glue for device linking and safety-code verification (step 6).
// Uses the browser's built-in BarcodeDetector where supported (Android WebView, Edge/WebView2);
// elsewhere `qrCanScan()` returns false and the 6-word / 20-digit codes are used directly.

let activeStream = null;
let activeTimer = null;
let sessionGen = 0;

export function qrCanScan() {
  return Boolean(
    typeof BarcodeDetector !== "undefined" &&
    navigator.mediaDevices &&
    typeof navigator.mediaDevices.getUserMedia === "function"
  );
}

export function qrStop() {
  sessionGen++;
  clearInterval(activeTimer);
  activeTimer = null;
  if (activeStream) {
    activeStream.getTracks().forEach((t) => t.stop());
    activeStream = null;
  }
}

export async function qrStart(videoId, callback) {
  qrStop();
  const mine = sessionGen;
  if (!qrCanScan()) throw "Lecteur QR indisponible sur cet appareil.";
  let detector;
  try {
    detector = new BarcodeDetector({ formats: ["qr_code"] });
  } catch {
    throw "Lecteur QR indisponible sur cet appareil.";
  }
  let stream;
  try {
    stream = await navigator.mediaDevices.getUserMedia({
      video: { facingMode: { ideal: "environment" }, width: { ideal: 1280 } },
      audio: false,
    });
  } catch {
    throw "Accès à la caméra refusé.";
  }
  const el = document.getElementById(videoId);
  if (mine !== sessionGen || !el) {
    stream.getTracks().forEach((t) => t.stop());
    return;
  }
  activeStream = stream;
  el.muted = true;
  el.playsInline = true;
  el.srcObject = stream;
  try { await el.play(); } catch {}

  let busy = false;
  activeTimer = setInterval(async () => {
    if (busy || mine !== sessionGen || !el.videoWidth) return;
    busy = true;
    try {
      const codes = await detector.detect(el);
      const raw = codes?.[0]?.rawValue;
      if (raw && mine === sessionGen) {
        qrStop();
        callback(String(raw));
      }
    } catch {}
    busy = false;
  }, 220);
}

export async function copyPlainText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}
