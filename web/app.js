"use strict";
const $ = (id) => document.getElementById(id);
const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};
const store = {
  get(k, d) { try { return JSON.parse(localStorage.getItem(k)) ?? d; } catch { return d; } },
  set(k, v) { try { localStorage.setItem(k, JSON.stringify(v)); } catch { /* privater Modus */ } },
};
const S = { clips: [], mixer: [], icons: {}, deck: [], eq: {}, obs: {}, sounds: [], hello: {}, devices: {}, settings: null, censor: {}, monitor: {} };

const clamp = (v) => Math.min(1, Math.max(0, v));
const calm = matchMedia("(prefers-reduced-motion: reduce)");
const LOOK = { size: "normal", fader: "normal", text: "normal", start: "live", accent: "", percent: true, fine: false, labels: true, bg: true, bgmove: true, awake: true, mixer: true, wave: true, clock: true, motion: true, haptic: true, ...store.get("look", {}) };
const animate = (node, frames, opt) => (calm.matches || !LOOK.motion ? null : node.animate(frames, { easing: "cubic-bezier(.16,1,.3,1)", fill: "backwards", ...opt }));
/** Kinder kommen nacheinander herein. */
const cascade = (nodes, from = "translateY(28px)") => [...nodes].forEach((n, i) =>
  animate(n, [{ opacity: 0, transform: from }, { opacity: 1, transform: "none" }], { duration: 520, delay: Math.min(i, 14) * 32 }));

/* ---------- Symbole ---------- */
const ICONS = {
  playpause: "M4 5v14l9-7zM17 5v14M21 5v14", prev: "M19 5v14L9 12zM5 5v14", next: "M5 5v14l10-7zM19 5v14", stop: "M6 6h12v12H6z",
  mic: "M12 3a3 3 0 0 0-3 3v5a3 3 0 0 0 6 0V6a3 3 0 0 0-3-3zM5 11a7 7 0 0 0 14 0M12 18v3",
  micoff: "M9 9v2a3 3 0 0 0 5 2.2M15 9V6a3 3 0 0 0-5.7-1.3M5 11a7 7 0 0 0 11 5.7M19 11a7 7 0 0 1-.6 2.9M12 18v3M4 4l16 16",
  volume: "M4 9v6h4l5 4V5L8 9zM16.5 9a4 4 0 0 1 0 6M19 6.5a8 8 0 0 1 0 11", mute: "M4 9v6h4l5 4V5L8 9zM17 9.5l5 5M22 9.5l-5 5",
  headset: "M4 15v-3a8 8 0 0 1 16 0v3M4 14h3v6H5a1 1 0 0 1-1-1zM20 14h-3v6h2a1 1 0 0 0 1-1z",
  record: "M12 4a8 8 0 1 0 0 16a8 8 0 1 0 0-16zM12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6z",
  stream: "M12 10.5a1.5 1.5 0 1 0 0 3a1.5 1.5 0 1 0 0-3zM8 8a5.7 5.7 0 0 0 0 8M16 8a5.7 5.7 0 0 1 0 8M5 5a10 10 0 0 0 0 14M19 5a10 10 0 0 1 0 14",
  scene: "M12 4l9 5-9 5-9-5zM3 14l9 5 9-5", camera: "M3 7h4l2-2h6l2 2h4v12H3zM12 9.5a3.5 3.5 0 1 0 0 7a3.5 3.5 0 1 0 0-7z",
  monitor: "M3 5h18v11H3zM8 20h8M12 16v4", sliders: "M6 4v8M6 17v3M12 4v3M12 12v8M18 4v10M18 19v1M3.5 14.5h5M9.5 9.5h5M15.5 16.5h5",
  music: "M9 18V6l11-2v12M9 18a2.5 2.5 0 1 1-5 0a2.5 2.5 0 1 1 5 0zM20 16a2.5 2.5 0 1 1-5 0a2.5 2.5 0 1 1 5 0z",
  horn: "M4 10v4h3l11 5V5L7 10zM8 14.5l1 5h3M21 10v4", chat: "M4 5h16v11H10l-5 4v-4H4z", keyboard: "M2 7h20v11H2zM6 11h.01M10 11h.01M14 11h.01M18 11h.01M8 14.5h8",
  gamepad: "M8 7h8a5 5 0 0 1 5 5v2.5a3 3 0 0 1-5.5 1.5h-7A3 3 0 0 1 3 14.5V12a5 5 0 0 1 5-5zM8 10v4M6 12h4M15.5 11h.01M17.5 13h.01",
  globe: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM3 12h18M12 3c5 5 5 13 0 18M12 3c-5 5-5 13 0 18", folder: "M3 6h6l2 3h10v10H3z",
  app: "M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h6v6h-6z", bolt: "M13 3L5 14h6l-1 7 8-11h-6z", power: "M12 3v8M7 6.5a8 8 0 1 0 10 0",
  shot_region: "M3 8V3h5M16 3h5v5M21 16v5h-5M8 21H3v-5M12 8v8M8 12h8",
  shot_screen: "M3 4h18v13H3zM8 21h8M12 17v4M6 9.5V7h2.5M15.5 7H18v2.5M18 11.5V14h-2.5M8.5 14H6v-2.5",
  shot_window: "M3 4h18v16H3zM3 9h18M6 6.5h.01M9 6.5h.01M12 6.5h.01",
  shot_scroll: "M6 10V3h12v7M6 14v7h12v-7M12 7v10M9 14l3 3 3-3",
  shot_video: "M3 7h12v10H3zM15 10.5l6-3.5v10l-6-3.5M6.5 10.5h.01",
  shot_gif: "M2 5h20v14H2zM10 9.5H6.5v5H10V12H8.5M13 9.5v5M16 14.5v-5h3M16 12h2.5",
  shot_stop: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM9 9h6v6H9z",
  shot_ocr: "M3 8V3h5M16 3h5v5M21 16v5h-5M8 21H3v-5M8 9.5V8h8v1.5M12 8v8M10 16h4",
  picker: "M13 7l4 4M15 9l3-3a2.1 2.1 0 0 0-3-3l-3 3M14 8l-8.5 8.5V19H8l8.5-8.5M3.5 21l2-2",
  pin: "M8 3h8M9.5 3v6L7 13h10l-2.5-4V3M12 13v8",
  cloud: "M7 18a4.5 4.5 0 0 1-.6-9A6 6 0 0 1 18 9.6a4.2 4.2 0 0 1-.6 8.4M12 21v-9M8.5 15.5L12 12l3.5 3.5",
  history: "M4 12a8 8 0 1 0 2.5-5.8L4 8.5M4 3.5v5h5M12 8v4.5l3 2",
  gallery: "M3 5h6l2 3h10v11H3zM6 17l4-4 3 3 2-2 3 3",
  clip_1: "M9 4H5v17h14V4h-4M9 2.5h6V6H9zM10.5 11.5l2-1.5v8",
  clip_2: "M9 4H5v17h14V4h-4M9 2.5h6V6H9zM9.5 12a2.5 2.2 0 0 1 5 0c0 2-5 3.5-5 6h5",
  clip_3: "M9 4H5v17h14V4h-4M9 2.5h6V6H9zM9.5 10h5l-3 3.5a2.5 2.3 0 1 1-2.2 3.5",
  clip_4: "M9 4H5v17h14V4h-4M9 2.5h6V6H9zM13.5 18v-8L9 15.5h6.5",
  clip_5: "M9 4H5v17h14V4h-4M9 2.5h6V6H9zM14.5 10H10v3.5h2a2.5 2.3 0 1 1-2.5 3.5",
  paste_text: "M9 4H5v17h14V4h-4M9 2.5h6V6H9zM8.5 10.5h7M8.5 14h7M8.5 17.5h4",
  clip_history: "M9 4H5v17h14V4h-4M9 2.5h6V6H9zM12 9.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 1 0 0-9zM12 11.5V14l1.8 1.2",
  clipboard: "M9 4h6v3H9zM9 5H6v16h12V5h-3M9 12h6M9 16h4", crop: "M7 3v14h14M3 7h14v14",
  text: "M5 6h14M12 6v13M9 19h6", upload: "M12 16V4M7 9l5-5 5 5M4 17v3h16v-3",
  star: "M12 3l2.7 5.9 6.3.7-4.7 4.3 1.3 6.3L12 17l-5.6 3.2 1.3-6.3L3 9.6l6.3-.7z",
  heart: "M12 20s-8-5-8-11a4.3 4.3 0 0 1 8-2a4.3 4.3 0 0 1 8 2c0 6-8 11-8 11z", lock: "M6 11h12v9H6zM8 11V8a4 4 0 0 1 8 0v3",
  bleep: "M4 5h16v11H10l-5 4v-4H4zM8 10.5h.01M12 10.5h.01M16 10.5h.01",
  gear: "M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2zM12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6z",
  clock: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM12 7v5l3 2", pencil: "M4 20h4L19 9l-4-4L4 16zM13.5 6.5l4 4", search: "M10.5 4a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0-13zM15.5 15.5 20 20", smile: "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18zM9 10h.01M15 10h.01M8 14a5 5 0 0 0 8 0",
};
// Decks aus der ersten Version haben noch Emojis gespeichert.
const OLD = { "⏮": "prev", "⏯": "playpause", "⏭": "next", "🎙": "mic", "⏺": "record", "📡": "stream", "🔇": "mute" };
function icon(name) {
  const path = ICONS[OLD[name] || name];
  if (!path) return document.createTextNode(name || "");
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
  for (const [k, v] of Object.entries({ viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", "stroke-width": "1.9", "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true" })) svg.setAttribute(k, v);
  p.setAttribute("d", path);
  svg.append(p);
  return svg;
}

/* ---------- Verbindung ----------
   Im Browser kommt die Seite vom PC selbst, in der Android-App liegt sie im Paket
   und der PC steckt im gescannten Link. */
const APP = window.RakuApp;
APP?.language?.(LANG);
const parseLink = (text) => {
  const m = /^\s*(?:http:\/\/)?([^\/\s#]+)\/?#([0-9a-f]{32})\s*$/.exec(text || "");
  return m && { host: m[1], token: m[2] };
};
let link = APP ? store.get("link", null) : { host: location.host, token: location.hash.slice(1) || store.get("token", "") };
if (!APP) store.set("token", link.token);
let ws, lastMessage = 0, denied = false, wasOnline = false, failures = 0;

function offline(text, pairing) {
  $("offline").classList.remove("gone");
  $("offtext").textContent = text;
  $("pairing").hidden = !(APP && pairing);
}
function connect() {
  if (!link) return offline(t("Willkommen! Klick am PC in Raku Deck auf „⚙ > System > Tablet verbinden“ und scanne den Code bei Schritt 2."), true);
  if (denied || (ws && ws.readyState < 2)) return;
  let sock;
  try {
    sock = ws = new WebSocket(`ws://${link.host}/ws`);
  } catch {
    // Vertippte Adresse: nicht behalten, sonst käme man nie mehr zum Scanner.
    link = null;
    store.set("link", null);
    return offline(t("Dieser Link passt nicht. Nimm den bei Schritt 2 am PC."), true);
  }
  lastMessage = performance.now();
  sock.onopen = () => sock.send(link.token);
  sock.onmessage = (e) => {
    if (sock !== ws) return;
    lastMessage = performance.now();
    const { t, d } = JSON.parse(e.data);
    on[t]?.(d);
  };
  sock.onclose = () => { if (sock === ws && !denied) lost(); };
}
function lost() {
  failures++;
  offline(failures > 4 ? t("Der PC antwortet nicht. Läuft Raku Deck dort, und seid ihr im selben Netzwerk?") : t("Verbinde mit dem PC …"), failures > 4);
  setTimeout(connect, 600);
}
/** Neuer Link, vom Scanner oder von Hand. */
function paired(text) {
  const next = parseLink(text);
  if (!next) return toast("Dieser Link passt nicht. Nimm den bei Schritt 2 am PC.");
  link = next;
  store.set("link", link);
  denied = false;
  failures = 0;
  const old = ws;
  ws = null;
  old?.close();
  offline(t("Verbinde mit dem PC …"), false);
  connect();
}
$("scan").onclick = () => APP.scan();

/* PCs im WLAN suchen (nur in der App). Der PC fragt nach, erst nach „Erlauben“ gibt es den Schlüssel. */
$("discover").hidden = !APP?.discover;
$("discover").onclick = () => {
  $("discover").disabled = true;
  $("discover").textContent = t("Suche …");
  $("found").replaceChildren();
  APP.discover();
};
/** Ruft die App mit den gefundenen PCs auf: [{name, ip, port}] */
window.found = (list) => {
  $("discover").disabled = false;
  $("discover").textContent = t("Noch mal suchen");
  $("found").replaceChildren(...(list.length ? list.map((pc) => {
    const b = el("button", "", `${pc.name} · ${pc.ip}`);
    b.onclick = () => pairWith(pc);
    return b;
  }) : [el("p", "note", t("Kein PC gefunden. Läuft Raku Deck dort, und seid ihr im selben WLAN?"))]));
};
function pairWith(pc) {
  const host = `${pc.ip}:${pc.port}`;
  const why = {
    denied: t("Am PC abgelehnt oder nicht rechtzeitig erlaubt."),
    busy: t("Am PC wartet schon eine andere Anfrage. Versuch es gleich noch mal."),
    wait: t("Kurz warten, dann noch mal versuchen."),
  };
  offline(t("Drück am PC auf „Erlauben“ …"), false);
  let done = false;
  const sock = new WebSocket(`ws://${host}/ws`);
  sock.onopen = () => sock.send(`pair:${APP.deviceName?.() || "Tablet"}`);
  sock.onmessage = (e) => {
    const { t: kind, d } = JSON.parse(e.data);
    if (kind !== "pair" || d.result === "waiting") return;
    done = true;
    sock.close();
    if (d.result === "ok") paired(`${host}/#${d.token}`);
    else offline(why[d.result] || why.denied, true);
  };
  sock.onclose = () => { if (!done) offline(t("Der PC antwortet nicht. Läuft Raku Deck dort, und seid ihr im selben Netzwerk?"), true); };
}
$("manual").onsubmit = (e) => { e.preventDefault(); $("link").blur(); paired($("link").value); };
const haptic = (strong) => { if (LOOK.haptic) APP?.haptic(strong); };

const send = (m) => { if (ws?.readyState === 1) ws.send(JSON.stringify(m)); };
const act = (action) => send({ t: "do", action });
// Der Server meldet sich mindestens jede Sekunde. Bleibt er still, ist die Leitung tot.
setInterval(() => {
  if (ws?.readyState < 2 && performance.now() - lastMessage > 4000) {
    const dead = ws;
    ws = null;
    dead.close();
    lost();
  }
}, 1000);
document.addEventListener("visibilitychange", () => { if (!document.hidden) { connect(); wakeMeters(); } });

let toastTimer;
function toast(text) {
  $("toast").textContent = text;
  $("toast").classList.add("on");
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => $("toast").classList.remove("on"), 4000);
}

const on = {
  denied() {
    denied = true;
    offline(t("Kein Zugriff. Klick am PC in Raku Deck auf „⚙ > System > Tablet verbinden“ und scanne den Code neu."), true);
  },
  /** Ein Gerät aus dem WLAN möchte sich verbinden (kommt nur am PC an). */
  pair_request(d) {
    pairRequest = d;
    if (!d) return $("pairbox").close();
    $("pairwho").textContent = t("„{x}“ möchte sich mit Raku Deck verbinden.", d.name) + ` (${d.ip})`;
    if (!$("pairbox").open) $("pairbox").showModal();
  },
  hello(d) {
    S.hello = d;
    failures = 0;
    broken.clear(); // vielleicht lag es nur am WLAN
    $("offline").classList.add("gone");
    if (!wasOnline) { wasOnline = true; setTimeout(entrance, 60); }
    $("edit").replaceChildren(icon("pencil"));
    $("edit").setAttribute("aria-label", editLabel());
    $("edit").title = editLabel();
    $("edit").hidden = false;
    $("pcopts").hidden = !d.local;
    $("connectcard").hidden = !d.local;
    offerUpdate();
    for (const id of ["connect", "opensounds", "devicebox", "padopts", "uploadcard", "cloudcard"]) $(id).hidden = !d.local;
    // Den Equalizer gibt es nicht überall; er bleibt dann ganz verborgen.
    for (const n of document.querySelectorAll("[data-eq]")) n.hidden = !d.eq;
    fillActions($("actionsearch").value);
    if (d.local) {
      renderDevices();
      renderSoundOptions();
      if (document.activeElement !== $("setupload")) $("setupload").value = d.uploadCommand || "";
    }
  },
  error: (d) => toast(tServer(d)),
  image(d) { uploads.get(d.id)?.(d); },
  mixer(d) { S.mixer = d || []; renderMixer(); renderPressed(); },
  icons(d) { S.icons = d || {}; for (const [id, f] of strips) paintBadge(id, f); },
  meters(d) { for (const k in d) if (strips.has(k)) strips.get(k).peak = d[k]; wakeMeters(); },
  deck(d) { S.deck = d || []; renderDeck(); },
  clips(d) { S.clips = d || []; renderDeck(); },
  eq(d) { S.eq = d || {}; renderEq(); renderPressed(); },
  obs(d) { S.obs = d || {}; renderObs(); renderPressed(); },
  sounds(d) { S.sounds = d || []; renderSounds(); },
  devices(d) { S.devices = d || {}; renderSettings(); },
  nextcloud(d) { S.cloud = d; renderCloud(); },
  settings(d) {
    const columns = S.settings?.columns;
    S.settings = d;
    paintBackground();
    if (d.columns !== columns) renderDeck();
    else renderSettings();
  },
  system(d) { if (d) renderSystem(d); },
  monitor(d) { S.monitor = d || {}; renderSelf(); renderPressed(); },
  censor(d) { S.censor = d || {}; renderCensor(); renderPressed(); },
};

/* ---------- Fader ----------
   Position kommt sofort vom Finger, nie vom Server. Bewegt wird relativ, damit
   beim Antippen nichts springt. Pro Bild geht höchstens eine Nachricht raus. */
function makeFader({ name, unit = "%", label, onmove, onend, step = 0.02 }) {
  const root = el("div", "strip");
  const head = el("div", "head");
  const badge = el("div", "badge");
  const title = el("div", "name", name);
  const value = el("div", "value");
  const number = el("span");
  const fader = el("div", "fader");
  const travel = el("div", "travel");
  const cap = el("div", "cap");
  head.append(badge, title);
  value.append(number, el("small", "", ` ${unit}`));
  travel.append(cap);
  fader.append(travel);
  root.append(head, fader, value);
  fader.tabIndex = 0;
  fader.setAttribute("role", "slider");
  fader.setAttribute("aria-orientation", "vertical");
  fader.setAttribute("aria-label", name);
  const f = { root, badge, title, fader, v: 0, peak: 0, shown: 0, top: 0, topAt: 0, holdUntil: 0 };
  let drag = null, queued = false, height = 0, glideTimer;

  const paint = () => {
    cap.style.transform = `translate3d(0,${-f.v * height}px,0)`;
    const text = label(f.v);
    if (number.textContent !== text) {
      number.textContent = text;
      fader.setAttribute("aria-valuetext", `${text} ${unit}`);
      fader.setAttribute("aria-valuenow", Math.round(f.v * 100));
    }
  };
  new ResizeObserver(() => { height = Math.max(0, travel.clientHeight - cap.clientHeight); paint(); }).observe(travel);
  const flush = () => {
    queued = false;
    paint();
    onmove?.(f.v);
  };
  const move = (v) => {
    const before = f.v;
    f.v = clamp(v);
    if (f.v !== before && (f.v === 0 || f.v === 1)) haptic(false); // Anschlag
    f.holdUntil = performance.now() + 400;
    if (!queued) { queued = true; requestAnimationFrame(flush); }
  };
  fader.addEventListener("pointerdown", (e) => {
    if (drag || e.button) return;
    fader.setPointerCapture(e.pointerId);
    drag = { id: e.pointerId, y: e.clientY, v: f.v };
    root.classList.remove("glide");
    fader.classList.add("held");
  });
  fader.addEventListener("pointermove", (e) => {
    if (drag?.id === e.pointerId) move(drag.v + (drag.y - e.clientY) / (height || 1) * (LOOK.fine ? 0.35 : 1));
  });
  const end = (e) => {
    if (drag?.id !== e.pointerId) return;
    const moved = f.v !== drag.v;
    drag = null;
    fader.classList.remove("held");
    if (moved) onend?.(f.v);
  };
  fader.addEventListener("pointerup", end);
  fader.addEventListener("pointercancel", end);
  fader.addEventListener("keydown", (e) => {
    const dir = { ArrowUp: 1, ArrowRight: 1, ArrowDown: -1, ArrowLeft: -1 }[e.key];
    if (!dir) return;
    e.preventDefault();
    move(f.v + dir * step);
    onend?.(f.v);
  });
  // Serverwert übernehmen, außer der Finger ist (oder war gerade) am Fader.
  f.sync = (v) => {
    if (drag || performance.now() < f.holdUntil || v === f.v) return;
    f.v = v;
    // Fremde Änderungen gleiten, die eigene Hand nie.
    root.classList.add("glide");
    clearTimeout(glideTimer);
    glideTimer = setTimeout(() => root.classList.remove("glide"), 450);
    paint();
  };
  return f;
}

/* ---------- Mischpult ---------- */
const strips = new Map();
let hiddenStrips = new Set(store.get("hidden", []));

/** Nur die eigenen Kanäle übersetzen, Programme behalten ihren Namen. */
const stripName = (s) => (["master", "mic", "app:systemklänge"].includes(s.id) ? t(s.name) : s.name);

function renderMixer() {
  const ids = new Set(S.mixer.map((s) => s.id));
  for (const [id, f] of strips) if (!ids.has(id)) { f.root.remove(); strips.delete(id); }
  S.mixer.forEach((s, i) => {
    let f = strips.get(s.id);
    if (!f) {
      f = makeFader({
        name: stripName(s),
        label: (v) => `${Math.round(v * 100)}`,
        onmove: (v) => send({ t: "vol", id: s.id, v }),
      });
      f.mute = el("button", "mute");
      f.isMic = s.id === "mic";
      f.mute.onclick = () => {
        f.muted = !f.muted;
        haptic(true);
        paintMute(f);
        send({ t: "mute", id: s.id, m: f.muted });
      };
      f.root.append(f.mute);
      strips.set(s.id, f);
      paintBadge(s.id, f);
      if (wasOnline) cascade([f.root]);
    }
    if ($("strips").children[i] !== f.root) $("strips").insertBefore(f.root, $("strips").children[i] || null);
    f.muted = s.m;
    paintMute(f);
    f.sync(s.v);
  });
  paintHidden();
}
function paintMute(f) {
  if (f.mute.getAttribute("aria-pressed") === String(f.muted)) return;
  f.root.classList.toggle("muted", f.muted);
  f.mute.setAttribute("aria-pressed", f.muted);
  f.mute.setAttribute("aria-label", t("Stumm"));
  f.mute.replaceChildren(icon(f.isMic ? (f.muted ? "micoff" : "mic") : f.muted ? "mute" : "volume"));
}
/** Symbol und Farbe der App: Der Pegel leuchtet in der Farbe des Programms. */
function paintBadge(id, f) {
  const info = S.icons[id];
  f.color = info?.color || "#f6f6f4";
  f.root.style.setProperty("--c", f.color);
  if (info) {
    const img = el("img");
    img.src = info.src;
    img.alt = "";
    f.badge.replaceChildren(img);
  } else f.badge.replaceChildren(icon({ master: "sliders", mic: "mic" }[id] || "app"));
}
function hideStrip(id, off) {
  hiddenStrips[off ? "add" : "delete"](id);
  store.set("hidden", [...hiddenStrips]);
  paintHidden();
}
function paintHidden() {
  for (const [id, f] of strips) {
    const off = hiddenStrips.has(id);
    f.root.hidden = off;
  }
  measureLevels();
}

/* Alle Pegel liegen auf einer gemeinsamen Zeichenfläche, die mit den Reglern scrollt. */
const levels = { ctx: $("levels").getContext("2d"), dirty: true, patterns: new Map() };
let measuring = false;
function measureLevels() {
  if (measuring) return;
  measuring = true;
  requestAnimationFrame(() => {
    measuring = false;
    const shownStrips = [...strips.values()].filter((f) => !f.root.hidden);
    let right = 0, bottom = 0;
    for (const f of shownStrips) {
      f.x = f.root.offsetLeft;
      f.w = f.root.offsetWidth;
      f.y = f.fader.offsetTop;
      f.h = f.fader.offsetHeight;
      right = Math.max(right, f.x + f.w);
      bottom = Math.max(bottom, f.y + f.h);
    }
    const dpr = devicePixelRatio > 1.4 ? 2 : 1;
    const canvas = $("levels");
    if (canvas.width !== right * dpr || canvas.height !== bottom * dpr) {
      canvas.width = right * dpr;
      canvas.height = bottom * dpr;
      canvas.style.width = `${right}px`;
      canvas.style.height = `${bottom}px`;
    }
    const { ctx } = levels;
    ctx.reset?.();
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    // Einmal die runden Ecken ausschneiden, dann reichen Rechtecke.
    ctx.beginPath();
    for (const f of shownStrips) ctx.roundRect ? ctx.roundRect(f.x, f.y, f.w, f.h, 16) : ctx.rect(f.x, f.y, f.w, f.h);
    ctx.clip();
    for (const f of strips.values()) f.drawn = f.topDrawn = -1;
    levels.dirty = true;
    drawLevels();
    wakeMeters();
  });
}
new ResizeObserver(measureLevels).observe($("strips"));
/** Leuchtsegmente mit Fugen, als fertiges Muster je Farbe. */
function segments(color) {
  let p = levels.patterns.get(color);
  if (!p) {
    const c = el("canvas");
    c.width = 1;
    c.height = 9;
    const x = c.getContext("2d");
    x.fillStyle = color;
    x.fillRect(0, 3, 1, 6);
    levels.patterns.set(color, p = levels.ctx.createPattern(c, "repeat"));
  }
  return p;
}
/** Zeichnet nur Regler neu, deren Pegel sich um mindestens einen Bildpunkt bewegt hat. */
function drawLevels() {
  const { ctx } = levels;
  for (const f of strips.values()) {
    if (f.root.hidden || !f.h) continue;
    const y = Math.round(f.shown * f.v * f.h), top = Math.round(f.top * f.h);
    const color = f.muted ? "#3a3a3f" : f.color;
    if (y === f.drawn && top === f.topDrawn && color === f.colorDrawn) continue;
    f.drawn = y;
    f.topDrawn = top;
    f.colorDrawn = color;
    ctx.clearRect(f.x, f.y, f.w, f.h);
    ctx.save();
    ctx.translate(f.x, f.y + f.h);
    ctx.fillStyle = segments(color);
    if (y) ctx.fillRect(0, -y, f.w, y);
    ctx.fillStyle = color;
    if (top > 3) ctx.fillRect(0, -top - 3, f.w, 3);
    ctx.restore();
  }
}

/* Pegel und Wellenband teilen sich eine Bildschleife, die bei Stille schläft. */
const wave = { bars: [], at: 0, step: 45, ctx: $("wave").getContext("2d"), w: 0, h: 0, quiet: 0 };
new ResizeObserver(([e]) => {
  const dpr = Math.min(2, devicePixelRatio || 1);
  wave.w = e.contentRect.width;
  wave.h = e.contentRect.height;
  $("wave").width = Math.round(wave.w * dpr);
  $("wave").height = Math.round(wave.h * dpr);
  wave.ctx.scale(dpr, dpr);
  drawWave(performance.now());
}).observe($("wave"));

let metersRunning = false;
function wakeMeters() {
  if (metersRunning || view !== "live") return;
  metersRunning = true;
  requestAnimationFrame(drawMeters);
}
const loudness = (p) => (p > 0.001 ? clamp((20 * Math.log10(p) + 60) / 60) : 0);
let lastFrame = 0;
function drawMeters(now) {
  // Mehr als 60 Bilder pro Sekunde sieht bei Pegeln niemand.
  if (now - lastFrame < 14) return requestAnimationFrame(drawMeters);
  const dt = Math.min(50, now - lastFrame) / 16.7; // gleiches Tempo bei 60 und 120 Hz
  lastFrame = now;
  let busy = false, color = "#f6f6f4", loudest = 0;
  for (const [id, f] of strips) {
    const target = loudness(f.peak);
    const next = target > f.shown ? f.shown + (target - f.shown) * Math.min(1, 0.55 * dt) : Math.max(target, f.shown - 0.016 * dt);
    if (Math.abs(next - f.shown) > 0.0005) { f.shown = next; busy = true; }
    // Der Fader ist die Decke: Der Pegel steigt nie über die Kappe.
    const y = f.shown * f.v;
    if (y >= f.top) { f.top = y; f.topAt = now; }
    else if (now - f.topAt > 700) { f.top = Math.max(y, f.top - 0.006 * dt); }
    if (f.top > y) busy = true;
    if (id.startsWith("app:") && !f.muted && f.shown > loudest) { loudest = f.shown; color = f.color; }
  }
  drawLevels();
  const master = strips.get("master");
  if (now - wave.at >= wave.step) {
    wave.at = now - wave.at > 500 ? now : wave.at + wave.step;
    const level = master && !master.muted ? master.shown : 0;
    wave.bars.unshift({ level: level ** 2, color });
    wave.bars.length = Math.min(wave.bars.length, Math.ceil(wave.w / 6) + 2);
    wave.quiet = level > 0.01 ? 0 : wave.quiet + 1;
  }
  const flowing = wave.quiet <= wave.w / 6 + 2;
  if (flowing) drawWave(now);
  metersRunning = (busy || flowing) && view === "live" && !document.hidden;
  if (metersRunning) requestAnimationFrame(drawMeters);
}
/** Der Verlauf der letzten Sekunden, gefärbt nach der lautesten App. */
function drawWave(now) {
  const { ctx, w, h, bars } = wave;
  const shift = Math.min(1, (now - wave.at) / wave.step) * 6;
  ctx.clearRect(0, 0, w, h);
  for (let i = 0; i * 6 < w + 6; i++) {
    const b = bars[i];
    const size = Math.max(3, (b?.level || 0) * h);
    const x = w - i * 6 - 3 + 6 - shift;
    ctx.fillStyle = b && b.level > 0.002 ? b.color : "#2b2b2f";
    ctx.globalAlpha = 0.15 + 0.85 * clamp(x / w);
    ctx.fillRect(x, (h - size) / 2, 3, size);
  }
  ctx.globalAlpha = 1;
}

/* ---------- Kacheln ---------- */
/** Baut Kacheln nicht neu, sondern ändert sie: Nur so laufen Animationen durch. */
function tiles(box, scroller, items, press) {
  const old = new Map([...box.children].filter((n) => n.key != null).map((n) => [n.key, n]));
  const fresh = [];
  const nodes = items.map((d) => {
    let n = old.get(d.key);
    old.delete(d.key);
    if (!n) { n = makeTile(scroller); n.key = d.key; fresh.push(n); }
    n.press = () => press(d);
    n.long = d.long || null;
    n.holdable = !!d.hold;
    paintTile(n, d);
    return n;
  });
  for (const n of old.values()) n.remove();
  nodes.forEach((n, i) => { if (box.children[i] !== n) box.insertBefore(n, box.children[i] || null); });
  if (wasOnline && fresh.length) cascade(fresh, "scale(.7)");
}
function makeTile(scroller) {
  const n = el("button", "tile");
  const foot = el("span", "foot");
  foot.append(n.txt = el("span", "text"), n.sub = el("small"));
  n.append(el("i", "fill"), el("i", "ring"), n.ico = el("span", "icon"), foot);
  // Löst schon beim Berühren aus. Nur wenn die Fläche scrollt, erst beim Loslassen.
  let fired = false, timer = null;
  const forget = () => { clearTimeout(timer); timer = null; };
  n.addEventListener("pointerup", () => { if (timer) { forget(); fire(n); } });
  for (const ev of ["pointercancel", "pointerleave"]) n.addEventListener(ev, forget);
  n.addEventListener("pointerdown", (e) => {
    if (e.button) return;
    const r = n.getBoundingClientRect();
    n.style.setProperty("--x", `${e.clientX - r.left}px`);
    n.style.setProperty("--y", `${e.clientY - r.top}px`);
    n.classList.add("down");
    if (n.long) {
      // Erst beim Loslassen oder nach dem langen Druck steht fest, was gemeint war.
      fired = true;
      forget();
      timer = setTimeout(() => { timer = null; haptic(true); n.long(); }, 600);
      return;
    }
    if (n.holdable) { fired = true; n.setPointerCapture(e.pointerId); haptic(true); return bleep(n, true); }
    fired = !(editing && scroller === $("tiles")) && scroller.scrollHeight <= scroller.clientHeight + 4;
    if (fired) fire(n);
  });
  for (const ev of ["pointerup", "pointercancel", "pointerleave"]) n.addEventListener(ev, () => { n.classList.remove("down"); bleep(n, false); });
  // Auch mit Leertaste oder Enter lässt sich halten.
  n.addEventListener("keydown", (e) => {
    if (!n.holdable || ![" ", "Enter"].includes(e.key)) return;
    e.preventDefault();
    if (!e.repeat) bleep(n, true);
  });
  for (const ev of ["keyup", "blur"]) n.addEventListener(ev, () => bleep(n, false));
  n.addEventListener("click", () => {
    if (!fired) fire(n);
    fired = false;
  });
  return n;
}
function fire(n) {
  haptic(true);
  if (!n.hasAttribute("aria-pressed")) {
    animate(n.querySelector(".ring"), [{ transform: "scale(0)", opacity: 0.9 }, { transform: "scale(1)", opacity: 0 }], { duration: 650 });
  }
  n.press();
}
/** Auspiepen: Solange gehalten wird, meldet sich das Gerät. Bricht die Verbindung ab, endet der Piep von selbst. */
const holding = new Map();
function bleep(n, down) {
  if (down === holding.has(n)) return;
  if (down) {
    send({ t: "censor", down: true });
    holding.set(n, setInterval(() => send({ t: "censor", down: true }), 400));
  } else {
    clearInterval(holding.get(n));
    holding.delete(n);
    if (!holding.size) send({ t: "censor", down: false });
  }
  renderPressed();
}
const letGo = () => { for (const n of [...holding.keys()]) bleep(n, false); };
addEventListener("blur", letGo);
document.addEventListener("visibilitychange", letGo);
/** Bilder, die nicht zu laden waren. Dort erscheint wieder das Symbol. */
const broken = new Set();
/** Liegt immer auf dem PC, auch wenn die Seite aus der Android-App kommt. */
function paintPhoto(n, image) {
  const src = image && !broken.has(image) ? `http://${link.host}/images/${image}` : "";
  if ((n.photo?.src || "") === src) return !!src;
  n.photo?.remove();
  n.photo = null;
  if (!src) return false;
  const img = n.photo = el("img", "photo");
  img.alt = "";
  img.draggable = false;
  img.onerror = () => { broken.add(image); renderDeck(); paintPreview(); };
  img.src = src;
  n.prepend(img);
  return true;
}
function paintTile(n, { label, icon: name, image, color, note, warn, pressed, dim, hold, menu }) {
  const photo = paintPhoto(n, image);
  if (!label && !name) name = "bolt"; // sonst bliebe die Taste ohne Bild leer
  n.className = `tile g-${color || "ash"}${photo ? " pic" : ""}${warn ? " warn" : ""}${dim ? " hiddenkey" : ""}${hold ? " holdkey" : ""}${menu ? " menukey" : ""}${n.classList.contains("down") ? " down" : ""}`;
  if (n.iconName !== name) { n.iconName = name; n.ico.replaceChildren(icon(name)); }
  n.ico.hidden = !name || photo;
  n.txt.textContent = label;
  if (label) n.removeAttribute("aria-label");
  else n.setAttribute("aria-label", t("Taste ohne Namen"));
  n.sub.textContent = note || "";
  n.sub.hidden = !note;
  if (pressed == null) n.removeAttribute("aria-pressed");
  else n.setAttribute("aria-pressed", pressed);
}

/* ---------- Deck ---------- */
let page = store.get("page", ""), folder = "", editing = false;
const editLabel = () => (S.hello.local ? t("Tasten bearbeiten") : t("Tasten verschieben und ausblenden"));
const visible = () => S.deck.filter((b) => editing || !b.hidden);
const hide = (b, hidden) => send({ t: "hide", id: b.id, hidden });
const buttonById = (id) => S.deck.find((b) => b.id === id);
/** Der Ordner einer Taste; "" = direkt auf der Seite. */
const folderOf = (b) => (buttonById(b.folder)?.action.type === "folder" ? b.folder : "");
const inView = (b) => (folder ? folderOf(b) === folder : !folderOf(b) && b.page === page);
const pagesOf = () => [...new Set(visible().filter((b) => !folderOf(b)).map((b) => b.page))].sort((a, b) => (a !== "") - (b !== ""));
/** Verteilt Tasten auf Plätze: erst die mit festem Platz, der Rest füllt die Lücken. */
function layout(list) {
  const slots = [], rest = [];
  for (const b of list) if (b.slot != null && !slots[b.slot]) slots[b.slot] = b; else rest.push(b);
  let i = 0;
  for (const b of rest) {
    while (slots[i]) i++;
    slots[i] = b;
  }
  return slots;
}
const columns = () => S.settings?.columns || getComputedStyle($("tiles")).gridTemplateColumns.split("px ").length || 5;

/** Mitgelieferte Tasten übersetzen, solange sie niemand umbenannt hat. */
const BUILTIN = { prev: "Zurück", play: "Play / Pause", next: "Weiter", mic: "Mikrofon", rec: "Aufnahme", live: "Stream", bleep: "Auspiepen", hush: "Sounds stoppen" };
const buttonName = (b) => (BUILTIN[b.id] === b.label ? t(b.label) : b.label);

const clipNote = (b) => (b.action.type !== "clip" ? "" : S.clips.includes(b.id) ? t("Belegt") : t("Leer: halten"));
function keep(id) {
  send({ t: "keep", id });
  toast(t("Das Kopierte wird gemerkt."));
}

/* Fertige Ordner zum Anlegen */
const TEMPLATES = {
  sharex: [t("Aufnahme"), "camera", "cobalt", () => [
    ["Bereich", "shot_region", "teal", "RectangleRegion"], ["Bildschirm", "shot_screen", "teal", "PrintScreen"], ["Fenster", "shot_window", "teal", "ActiveWindow"],
    ["Video", "shot_video", "red", "ScreenRecorder"], ["GIF", "shot_gif", "red", "ScreenRecorderGIF"], ["Text erkennen", "shot_ocr", "plum", "OCR"],
    ["Hochladen", "cloud", "copper", "ClipboardUpload"], ["Bilderordner", "gallery", "ash", "OpenScreenshotsFolder"],
  ].map(([label, icon, color, task]) => ({ label: t(label), icon, color, action: { type: "sharex", task } }))],
  obsclip: ["Clips", "record", "red", () => [[15, "15 s"], [30, "30 s"], [60, "1 min"], [180, "3 min"]]
    .map(([seconds, label]) => ({ label, icon: "record", color: "red", action: { type: "obs_clip", seconds } }))],
  clip: ["Zwischenablage", "clipboard", "soot", () => [
    ...[1, 2, 3, 4, 5].map((i) => ({ label: t("Platz {x}", i), icon: `clip_${i}`, color: "soot", action: { type: "clip" } })),
    { label: t("Verlauf"), icon: "clip_history", color: "ash", action: { type: "hotkey", keys: "win+v" } },
  ]],
};
function addTemplate(key) {
  const [name, icon, color, make] = TEMPLATES[key];
  const stamp = Date.now().toString(36);
  const button = (b, id, inFolder) => ({ image: "", hidden: false, page: "", slot: null, folder: inFolder, id, ...b });
  const parent = `b${stamp}`;
  send({ t: "deck_save", buttons: [...S.deck, button({ label: t(name), icon, color, action: { type: "folder" } }, parent, ""), ...make().map((b, i) => button(b, `${parent}-${i}`, parent))] });
  toast(t("Der Ordner liegt jetzt auf der ersten Seite."));
}
for (const b of document.querySelectorAll("[data-template]")) b.onclick = () => addTemplate(b.dataset.template);

function openFolder(id) {
  const deeper = id && buttonById(id)?.folder === folder;
  folder = id;
  renderDeck();
  cascade($("tiles").children, deeper ? "scale(.7)" : "scale(1.15)");
}
function renderBar() {
  const bar = $("pages");
  $("folderfoot").hidden = !folder;
  if (folder) {
    const here = buttonById(folder);
    // Zurück steht in jedem Ordner an derselben Stelle: unten links.
    const back = el("button", "back");
    back.append(icon("prev"), el("span", "", t("Eine Ebene zurück")));
    back.dataset.drop = "back";
    back.onclick = () => openFolder(folderOf(here));
    $("folderfoot").replaceChildren(back);
    const parts = [el("h2", "", buttonName(here))];
    if (editing && S.hello.local) {
      const change = el("button", "", t("Ordner bearbeiten"));
      change.onclick = () => openEditor(here);
      parts.push(change);
    }
    bar.hidden = false;
    return bar.replaceChildren(...parts);
  }
  const pages = pagesOf();
  bar.hidden = pages.length < 2;
  bar.replaceChildren(...pages.map((p) => {
    const b = el("button", "", p || t("Start"));
    b.dataset.drop = "page";
    b.dataset.page = p;
    b.setAttribute("aria-pressed", p === page);
    b.onclick = () => {
      const dir = pages.indexOf(p) - pages.indexOf(page);
      if (!dir) return;
      page = p;
      store.set("page", p);
      renderDeck();
      cascade($("tiles").children, `translateX(${dir > 0 ? 70 : -70}px)`);
    };
    return b;
  }));
}

function renderDeck() {
  const open = folder && buttonById(folder);
  if (folder && (open?.action.type !== "folder" || (!editing && open.hidden))) folder = "";
  const pages = pagesOf();
  if (!pages.includes(page)) page = pages[0] || "";
  renderBar();
  const box = $("tiles");
  box.style.setProperty("--cols", S.settings?.columns || 5);
  box.classList.toggle("fixed", S.settings?.columns !== 0);
  box.classList.toggle("editing", editing);
  for (const n of box.querySelectorAll(".slot")) n.remove();
  // Solange nichts von Hand angeordnet ist, rücken ausgeblendete Tasten zusammen.
  const all = S.deck.filter(inView);
  const slots = layout(all.some((b) => b.slot != null) ? all : all.filter((b) => editing || !b.hidden));
  const shown = [];
  slots.forEach((b, i) => { if (b && (editing || !b.hidden)) shown[i] = b; });
  const items = Object.values(shown).map((b) => ({ ...b, label: buttonName(b), key: b.id, icon: iconOf(b), pressed: isActive(b.action), dim: b.hidden, note: b.hidden ? t("Ausgeblendet") : clipNote(b), hold: !editing && b.action.type === "censor", long: !editing && b.action.type === "clip" ? () => keep(b.id) : null, menu: b.action.type === "folder" }));
  tiles(box, box, items, (d) => {
    if (d.action.type === "folder") return openFolder(d.id);
    if (editing) editTile(buttonById(d.id));
    else send({ t: "press", id: d.id });
  });
  // Beim Bearbeiten ist immer mindestens eine Reihe frei.
  const cols = columns();
  const end = editing ? Math.max(cols * 3, (Math.floor((slots.length - 1) / cols) + 2) * cols) : shown.length;
  for (const n of box.children) n.dataset.slot = shown.findIndex((b) => b?.id === n.key);
  for (let i = 0; i < end; i++) {
    if (shown[i]) continue;
    const gap = el("button", "slot");
    gap.type = "button";
    gap.dataset.slot = i;
    if (editing && S.hello.local) {
      gap.textContent = "+";
      gap.setAttribute("aria-label", t("Neue Taste"));
      gap.onclick = () => openEditor(null, i);
    } else gap.tabIndex = -1;
    box.insertBefore(gap, box.children[i] || null);
  }
  renderSettings();
}
/** Verschiebt sofort, der PC speichert und meldet es allen Geräten. */
function arrange(places) {
  S.deck = S.deck.map((b) => ({ ...b, ...places.find((p) => p.id === b.id) }));
  renderDeck();
  send({ t: "arrange", places });
}
const placeOf = (b) => ({ id: b.id, folder: folderOf(b), page: b.page, slot: b.slot ?? null });
/** Die Tasten der Ansicht mit dem Platz, auf dem sie gerade liegen. */
const placed = () => layout(S.deck.filter(inView)).flatMap((b, slot) => (b ? [{ ...placeOf(b), slot }] : []));

/* Ziehen: auf einen Platz (tauschen), in einen Ordner, auf eine Seite oder eine Ebene zurück. */
let drag = null, dragDone = false;
function dropTarget(x, y) {
  return document.elementFromPoint(x, y)?.closest("#tiles [data-slot], #pages [data-drop], #folderfoot [data-drop]") || null;
}
function drop(id, target) {
  const moving = buttonById(id);
  if (!moving || !target) return;
  const places = placed();
  const me = places.find((p) => p.id === id);
  if (!me) return;
  if (target.dataset.drop === "page") {
    if (target.dataset.page === me.page) return;
    Object.assign(me, { page: target.dataset.page, slot: null });
  } else if (target.dataset.drop === "back") {
    const here = buttonById(folder);
    Object.assign(me, { folder: folderOf(here), page: here.page, slot: null });
  } else {
    const other = places.find((p) => p.slot === +target.dataset.slot);
    if (other === me) return;
    const onto = other && buttonById(other.id);
    if (onto?.action.type === "folder") Object.assign(me, { folder: onto.id, page: onto.page, slot: null });
    else {
      if (other) other.slot = me.slot;
      me.slot = +target.dataset.slot;
    }
  }
  haptic(true);
  arrange(places);
}
function endDrag(e) {
  if (!drag || e.pointerId !== drag.pointer) return;
  const { id, ghost } = drag;
  drag = null;
  if (!ghost) return;
  ghost.remove();
  dragDone = true; // der folgende Klick gehört noch zum Ziehen
  for (const n of document.querySelectorAll(".over, .dragging")) n.classList.remove("over", "dragging");
  if (e.type === "pointerup") drop(id, dropTarget(e.clientX, e.clientY));
}
/* Rechtsklick am PC: direkt bearbeiten, ohne erst in den Bearbeiten-Modus zu wechseln. */
$("tiles").addEventListener("contextmenu", (e) => {
  const n = e.target.closest(".tile");
  const b = n && buttonById(n.key);
  if (!b || !S.hello.local) return;
  e.preventDefault();
  openEditor(b);
});
$("tiles").addEventListener("pointerdown", (e) => {
  dragDone = false;
  const n = e.target.closest(".tile");
  if (!editing || e.button || drag || !n) return;
  drag = { id: n.key, pointer: e.pointerId, x: e.clientX, y: e.clientY, node: n, ghost: null };
});
document.addEventListener("pointermove", (e) => {
  if (!drag || e.pointerId !== drag.pointer) return;
  const dx = e.clientX - drag.x, dy = e.clientY - drag.y;
  if (!drag.ghost) {
    if (Math.hypot(dx, dy) < 8) return;
    const r = drag.node.getBoundingClientRect();
    const ghost = drag.ghost = drag.node.cloneNode(true);
    ghost.classList.remove("down");
    ghost.classList.add("ghost");
    Object.assign(ghost.style, { left: `${r.left}px`, top: `${r.top}px`, width: `${r.width}px`, height: `${r.height}px` });
    document.body.append(ghost);
    drag.node.classList.add("dragging");
  }
  drag.ghost.style.translate = `${dx}px ${dy}px`;
  const box = $("tiles").getBoundingClientRect();
  if (e.clientY < box.top + 40) $("tiles").scrollTop -= 14;
  else if (e.clientY > box.bottom - 40) $("tiles").scrollTop += 14;
  const target = dropTarget(e.clientX, e.clientY);
  for (const n of document.querySelectorAll(".over")) if (n !== target) n.classList.remove("over");
  target?.classList.add("over");
});
document.addEventListener("pointerup", endDrag);
document.addEventListener("pointercancel", endDrag);
$("tiles").addEventListener("click", (e) => {
  if (!dragDone) return;
  dragDone = false;
  e.stopPropagation();
  e.preventDefault();
}, true);
/** Am PC öffnet sich der Editor, am Tablet blendet ein Tipp die Taste aus oder ein. */
const editTile = (b) => (S.hello.local ? openEditor(b) : hide(b, !b.hidden));
/** Leuchtet die Taste? null = Aktion ohne Zustand. */
function isActive(a) {
  const find = (list, key, v) => (list || []).find((x) => x[key] === v);
  switch (a.type) {
    case "app_mute": return !!find(S.mixer, "id", a.id)?.m;
    case "censor": return holding.size > 0 || !!S.censor.active;
    case "monitor": return !!S.monitor.on;
    case "obs_scene": return !!S.obs.connected && S.obs.scene === a.scene;
    case "obs_stream": return !!S.obs.streaming;
    case "obs_record": return !!S.obs.recording;
    case "obs_virtualcam": return !!S.obs.virtualcam;
    case "obs_mute": return !!find(S.obs.inputs, "name", a.input)?.muted;
    case "eq_solo": case "eq_toggle": return !!find(S.eq.presets, "name", a.preset)?.on;
    default: return null;
  }
}
function renderPressed() {
  for (const n of $("tiles").children) {
    const b = S.deck.find((x) => x.id === n.key);
    const active = b && isActive(b.action);
    if (active != null) n.setAttribute("aria-pressed", active);
  }
}

/* ---------- Editor (nur am PC) ---------- */
const MIXER = () => S.mixer.map((s) => [s.id, stripName(s)]);
const same = (list) => (list || []).map((x) => [x, x]);
const PRESETS = () => same((S.eq.presets || []).map((p) => p.name));
const SHAREX = [
  ["RectangleRegion", t("Bereich aufnehmen")], ["PrintScreen", t("Ganzen Bildschirm aufnehmen")], ["ActiveWindow", t("Aktives Fenster aufnehmen")],
  ["ScreenRecorder", t("Video aufnehmen (Start/Stopp)")], ["ScreenRecorderGIF", t("GIF aufnehmen (Start/Stopp)")],
  ["StopScreenRecording", t("Aufnahme beenden")], ["OCR", t("Text aus Bild erkennen")], ["ScreenColorPicker", t("Farbe vom Bildschirm holen")],
  ["ClipboardUpload", t("Zwischenablage hochladen")], ["OpenScreenshotsFolder", t("Bilderordner öffnen")],
];
const SHAREX_ICONS = {
  RectangleRegion: "shot_region", PrintScreen: "shot_screen", ActiveWindow: "shot_window", ScrollingCapture: "shot_scroll",
  ScreenRecorder: "shot_video", ScreenRecorderGIF: "shot_gif", StopScreenRecording: "shot_stop", OCR: "shot_ocr",
  ScreenColorPicker: "picker", PinToScreen: "pin", ClipboardUpload: "cloud", OpenHistory: "history", OpenScreenshotsFolder: "gallery",
};
/** Die erste Fassung des ShareX-Ordners nahm allgemeine Symbole; die werden beim Anzeigen ersetzt. */
const EARLIER = { RectangleRegion: "crop", PrintScreen: "monitor", ActiveWindow: "app", ScreenRecorder: "record", ScreenRecorderGIF: "camera", OCR: "text", ClipboardUpload: "upload", OpenHistory: "clock", OpenScreenshotsFolder: "folder" };
const CLIP_ICONS = ["clip_1", "clip_2", "clip_3", "clip_4", "clip_5", "paste_text", "clip_history", "clipboard"];
function iconOf(b) {
  const a = b.action;
  if (a.type === "sharex" && b.icon === EARLIER[a.task]) return SHAREX_ICONS[a.task];
  // Ebenso der erste Zwischenablage-Ordner: Die Nummer steckt am Ende der Kennung.
  const place = /-([0-4])$/.exec(b.id);
  if (a.type === "clip" && b.icon === "clipboard" && place) return `clip_${+place[1] + 1}`;
  if (a.type === "hotkey" && a.keys === "win+v" && b.icon === "clock") return "clip_history";
  return b.icon;
}
const ACTIONS = {
  hotkey: [t("Tastenkombination"), { keys: [t("Tasten, z. B. strg+shift+m oder f13")] }],
  media: [t("Mediensteuerung"), { key: [t("Taste"), () => [["play", t("Play / Pause")], ["next", t("Nächster Titel")], ["prev", t("Voriger Titel")], ["stop", t("Stopp")]]] }],
  open: [t("Programm, Ordner oder Webseite öffnen"), { target: [t("Pfad oder Adresse")], args: [t("Startparameter (optional)"), null, true] }],
  app_mute: [t("Kanal stummschalten"), { id: [t("Kanal"), MIXER] }],
  sound: [t("Sound abspielen"), { file: [t("Datei"), () => same(S.sounds)] }],
  // Nur noch für alte Tasten aus der Windows-Fassung, siehe hiddenActions().
  soundpad_sound: [t("Sound aus Soundpad abspielen"), { url: [t("Sound")] }],
  sound_stop: [t("Alle Sounds stoppen"), {}],
  censor: [t("Auspiepen (gedrückt halten)"), {}],
  monitor: [t("Mich selbst hören an/aus"), {}],
  folder: [t("Ordner (eigenes Menü)"), {}],
  paste: [t("Text einfügen"), { text: [t("Text"), null, false, true] }],
  clip: [t("Merkplatz (halten: merken, tippen: einfügen)"), {}],
  sharex: [t("Aufnahme"), { task: [t("Aufgabe"), () => SHAREX] }],
  eq_solo: [t("EQ-Preset allein aktivieren"), { preset: [t("Preset"), PRESETS] }],
  eq_toggle: [t("EQ-Preset an/aus"), { preset: [t("Preset"), PRESETS] }],
  obs_scene: [t("OBS-Szene wechseln"), { scene: [t("Szene"), () => same(S.obs.scenes)] }],
  obs_stream: [t("OBS-Stream starten/stoppen"), {}],
  obs_record: [t("OBS-Aufnahme starten/stoppen"), {}],
  obs_virtualcam: [t("OBS-Virtual-Cam an/aus"), {}],
  obs_clip: [t("OBS-Clip speichern"), { seconds: [t("Länge"), () => [["15", t("15 Sekunden")], ["30", t("30 Sekunden")], ["60", t("1 Minute")], ["180", t("3 Minuten")]]] }],
  obs_mute: [t("OBS-Quelle stummschalten"), { input: [t("Quelle"), () => same((S.obs.inputs || []).map((i) => i.name))] }],
};
const COLORS = { ash: t("Weiß"), teal: t("Türkis"), cobalt: t("Blau"), copper: t("Orange"), red: t("Rot"), moss: t("Grün"), plum: t("Violett"), soot: t("Gelb") };
const form = $("editform");
let current = null, color = "ash", symbol = "";

/* Aktionen nach Gruppen, mit Suche. Passt die gewählte Aktion nicht zur Suche, wird der erste Treffer gewählt. */
const ACTION_GROUPS = [
  [t("Audio"), ["app_mute", "media", "monitor", "censor"]],
  [t("Sounds"), ["sound", "sound_stop"]],
  [t("OBS"), ["obs_scene", "obs_stream", "obs_record", "obs_virtualcam", "obs_mute", "obs_clip"]],
  [t("Equalizer"), ["eq_solo", "eq_toggle"]],
  [t("PC"), ["hotkey", "open", "sharex"]],
  [t("Zwischenablage"), ["paste", "clip"]],
  [t("Deck"), ["folder"]],
];
/** Aktionen, die es hier nicht gibt; alte Tasten damit laden trotzdem. */
const hiddenActions = () => new Set(["soundpad_sound", ...(S.hello.eq ? [] : ["eq_solo", "eq_toggle"])]);
function fillActions(query = "") {
  const q = query.trim().toLocaleLowerCase(LANG);
  const was = form.type.value;
  const hidden = hiddenActions();
  const rest = Object.keys(ACTIONS).filter((k) => !hidden.has(k) && !ACTION_GROUPS.some(([, keys]) => keys.includes(k)));
  const shown = ACTION_GROUPS.map(([name, keys]) => [name, keys.filter((k) => !hidden.has(k))]);
  const groups = [...shown, [t("Weitere"), rest]].map(([name, keys]) => {
    const g = el("optgroup");
    g.label = name;
    for (const k of keys) {
      const label = ACTIONS[k]?.[0];
      if (label && (!q || `${label} ${name}`.toLocaleLowerCase(LANG).includes(q))) g.append(new Option(label, k));
    }
    return g;
  }).filter((g) => g.children.length);
  if (!groups.length) return; // nichts gefunden: Liste bleibt, wie sie ist
  form.type.replaceChildren(...groups);
  form.type.value = was;
  if (was && form.type.value !== was) {
    form.type.selectedIndex = 0;
    form.type.onchange();
  }
}
fillActions();
$("actionsearch").oninput = () => fillActions($("actionsearch").value);
for (const [k, name] of Object.entries(COLORS)) {
  const b = el("button", `g-${k}`);
  b.type = "button";
  b.title = name;
  b.setAttribute("aria-label", name);
  b.onclick = () => { color = k; paintColors(); };
  b.dataset.k = k;
  $("colors").append(b);
}
for (const k of ["", ...Object.keys(ICONS)]) {
  const b = el("button", "", k ? null : "–");
  b.type = "button";
  b.title = k || t("Kein Symbol");
  b.setAttribute("aria-label", b.title);
  if (k) b.append(icon(k));
  b.dataset.k = k;
  b.onclick = () => { symbol = k; paintColors(); };
  $("icons").append(b);
}
/** Suchwörter zu den Symbolen; der Name des Symbols zählt immer mit. */
const ICON_WORDS = {
  playpause: "play pause abspielen", prev: "zurück voriger", next: "weiter nächster", mic: "mikrofon", micoff: "mikrofon stumm aus",
  volume: "lautstärke ton", mute: "stumm ton aus", headset: "kopfhörer", record: "aufnahme clip", stream: "stream live sendung",
  scene: "szene", camera: "kamera foto webcam virtual cam", monitor: "bildschirm", sliders: "regler equalizer", music: "musik sound", horn: "hupe sound",
  chat: "chat nachricht", keyboard: "tastatur hotkey", gamepad: "spiel controller", globe: "web internet", folder: "ordner",
  app: "programm", bolt: "blitz", power: "aus herunterfahren", lock: "sperren schloss", cloud: "wolke hochladen", history: "verlauf",
  gallery: "bilder galerie", clipboard: "zwischenablage", paste_text: "einfügen text", star: "stern", heart: "herz", clock: "uhr zeit timer",
  pencil: "stift bearbeiten", search: "suche lupe", bleep: "piep zensur", gear: "zahnrad einstellungen", smile: "lächeln emoji",
};
$("iconsearch").oninput = () => {
  const q = $("iconsearch").value.trim().toLocaleLowerCase(LANG);
  for (const b of $("icons").children) b.hidden = !!q && !`${b.dataset.k} ${ICON_WORDS[b.dataset.k] || ""}`.includes(q);
};
function paintColors() {
  for (const b of $("icons").children) b.setAttribute("aria-pressed", b.dataset.k === symbol);
  for (const b of $("colors").children) b.setAttribute("aria-pressed", b.dataset.k === color);
  paintPreview();
}

/* Bild der Taste: Standbilder werden hier zugeschnitten, GIFs gehen unverändert zum PC. */
const MAX_IMAGE = 4 * 1024 * 1024;
const uploads = new Map(); // offene Uploads: Kennung -> Antwort
let image = "", upload = null, session = 0, uploadId = 0;
const preview = makeTile(null);
preview.type = "button";
$("preview").append(preview);

function paintPreview() {
  paintTile(preview, { label: form.label.value.trim(), icon: symbol, image, color });
  form.label.required = !image && !upload;
  $("dropimage").hidden = !image;
  $("pickimage").textContent = image ? t("Anderes Bild") : t("Bild wählen");
}
function imageNote(text, bad) {
  $("imagenote").textContent = text || t("Bild wählen, hierher ziehen oder mit Strg+V einfügen. GIFs bis 4 MB bleiben animiert.");
  $("imagenote").classList.toggle("bad", !!bad);
}
async function prepareImage(file) {
  if (/^GIF8[79]a/.test(await file.slice(0, 6).text().catch(() => ""))) {
    if (file.size <= MAX_IMAGE) return file;
    throw new Error(t("Das GIF ist {x} MB groß. Erlaubt sind höchstens 4 MB.", (file.size / 1024 / 1024).toLocaleString(LANG, { maximumFractionDigits: 1, roundingMode: "ceil" })));
  }
  const pic = await createImageBitmap(file).catch(() => { throw new Error(t("Diese Datei ist kein lesbares Bild. Nimm PNG, JPEG, WebP oder GIF.")); });
  const side = Math.min(pic.width, pic.height), size = Math.min(512, side);
  const canvas = el("canvas");
  canvas.width = canvas.height = size;
  const ctx = canvas.getContext("2d");
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(pic, (pic.width - side) / 2, (pic.height - side) / 2, side, side, 0, 0, size, size);
  pic.close();
  // Browser ohne WebP liefern hier von selbst PNG.
  return new Promise((ok, fail) => canvas.toBlob((b) => (b ? ok(b) : fail(new Error(t("Das Bild ließ sich nicht umwandeln.")))), "image/webp", 0.9));
}
async function sendImage(blob, background = false) {
  const data = await new Promise((ok, fail) => {
    const r = new FileReader();
    r.onload = () => ok(r.result.slice(r.result.indexOf(",") + 1));
    r.onerror = () => fail(new Error(t("Die Datei ließ sich nicht lesen.")));
    r.readAsDataURL(blob);
  });
  const id = String(++uploadId);
  const answer = await new Promise((ok) => {
    uploads.set(id, ok);
    setTimeout(ok, background ? 90000 : 15000, { error: t("Raku Deck hat das Bild nicht angenommen. Versuch es noch einmal.") });
    send({ t: "image_upload", id, data, background });
  });
  uploads.delete(id);
  if (answer.error) throw new Error(tServer(answer.error));
  return answer.name;
}
/** `upload` ergibt true, sobald das Bild auf dem PC liegt. Ein neueres Bild verdrängt das alte. */
function takeImage(file) {
  if (!file) return;
  imageNote(t("Bild wird übernommen …"));
  const job = upload = prepareImage(file).then(sendImage).then(
    (name) => { if (job === upload) { broken.delete(name); image = name; imageNote(); } return true; },
    (e) => { if (job === upload) imageNote(e.message, true); return false; },
  ).then((ok) => {
    if (job === upload) { upload = null; paintPreview(); }
    return ok;
  });
  paintPreview();
}
$("pickimage").onclick = () => $("imagefile").click();
$("imagefile").onchange = (e) => { takeImage(e.target.files[0]); e.target.value = ""; };
$("dropimage").onclick = () => { image = ""; upload = null; imageNote(); paintPreview(); $("pickimage").focus(); };
form.label.addEventListener("input", paintPreview);
$("editor").addEventListener("dragover", (e) => {
  if (!e.dataTransfer.types.includes("Files")) return;
  e.preventDefault();
  e.dataTransfer.dropEffect = "copy";
  $("editor").classList.add("drop");
});
$("editor").addEventListener("dragleave", (e) => { if (!$("editor").contains(e.relatedTarget)) $("editor").classList.remove("drop"); });
$("editor").addEventListener("drop", (e) => {
  $("editor").classList.remove("drop");
  if (!e.dataTransfer.types.includes("Files")) return;
  e.preventDefault();
  takeImage(e.dataTransfer.files[0]);
});
document.addEventListener("paste", (e) => {
  const file = e.clipboardData?.files[0];
  if (!$("editor").open || !file) return;
  // Office legt Text und Bild zugleich ab; im Textfeld ist dann der Text gemeint.
  if (e.target.closest?.("input") && e.clipboardData.types.includes("text/plain")) return;
  e.preventDefault();
  takeImage(file);
});
function renderFields(values = {}) {
  $("fields").replaceChildren(...Object.entries(ACTIONS[form.type.value][1]).map(([key, [label, options, optional, long]]) => {
    const box = el("label", "field", label);
    let input;
    const list = options?.();
    if (list?.length) {
      input = el("select");
      // Gespeicherte Auswahl behalten, auch wenn App oder OBS gerade nicht läuft.
      const saved = values[key] == null ? "" : String(values[key]);
      if (saved && !list.some(([v]) => v === saved)) list.unshift([saved, saved]);
      for (const [v, text] of list) input.append(new Option(text, v));
    } else input = el(long ? "textarea" : "input");
    if (long) Object.assign(input, { rows: 4, maxLength: 100000 });
    input.dataset.key = key;
    input.required = !optional;
    if (values[key] != null) input.value = values[key];
    box.append(input);
    if (form.type.value === "hotkey" && key === "keys") box.append(recorder(input));
    return box;
  }));
}
/* Tastenkombination aufnehmen: Feld wählen, Kombination drücken. Esc allein bricht ab. */
const KEY_NAMES = {
  Enter: "enter", NumpadEnter: "enter", Space: "space", Tab: "tab", Backspace: "backspace", Delete: "delete", Insert: "insert",
  Home: "home", End: "end", PageUp: "pageup", PageDown: "pagedown", ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left",
  ArrowRight: "right", PrintScreen: "print", Pause: "pause", Comma: "comma", Period: "period",
};
function keyName(e) {
  const c = e.code;
  if (/^Key[A-Z]$/.test(c)) return c.slice(3).toLowerCase();
  if (/^Digit\d$/.test(c)) return c.slice(5);
  if (/^F\d{1,2}$/.test(c)) return c.toLowerCase();
  if (/^Numpad\d$/.test(c)) return `num${c.slice(6)}`;
  if (e.key === "+") return "plus";
  if (e.key === "-") return "minus";
  return KEY_NAMES[c] || null;
}
function recorder(input) {
  const b = el("button", "", t("Aufnehmen"));
  b.type = "button";
  let on = null;
  const stop = () => {
    removeEventListener("keydown", on, true);
    on = null;
    b.textContent = t("Aufnehmen");
    b.setAttribute("aria-pressed", "false");
  };
  b.onclick = () => {
    if (on) return stop();
    b.textContent = t("Drück die Tasten …");
    b.setAttribute("aria-pressed", "true");
    on = (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (["Control", "Shift", "Alt", "Meta", "AltGraph", "OS"].includes(e.key)) return;
      const plain = !(e.ctrlKey || e.shiftKey || e.altKey || e.metaKey);
      if (e.key === "Escape" && plain) return stop();
      const name = e.key === "Escape" ? "esc" : keyName(e);
      if (!name) return toast(t("Diese Taste kann Raku Deck nicht senden."));
      const ctrl = LANG === "de" ? "strg" : "ctrl";
      input.value = [e.ctrlKey && ctrl, e.shiftKey && "shift", e.altKey && "alt", e.metaKey && "win", name].filter(Boolean).join("+");
      stop();
    };
    addEventListener("keydown", on, true);
  };
  b.addEventListener("blur", () => on && stop());
  return b;
}
form.type.onchange = () => {
  if (form.type.value === "folder" && symbol === "bolt") { symbol = "folder"; paintColors(); }
  renderFields();
  suggestIcon();
};
/** Schlägt das passende Symbol vor, solange niemand selbst ein anderes genommen hat. */
function suggestIcon() {
  if (!(symbol === "bolt" || CLIP_ICONS.includes(symbol) || Object.values(SHAREX_ICONS).includes(symbol))) return;
  const type = form.type.value;
  // Der wievielte Merkplatz wird das?
  const n = S.deck.filter((b) => b.action.type === "clip" && b.id !== current?.id).length + 1;
  const next = type === "sharex" ? SHAREX_ICONS[$("fields").querySelector("[data-key=task]")?.value]
    : type === "clip" ? (n <= 5 ? `clip_${n}` : "clipboard")
    : type === "paste" ? "paste_text"
    : type === "obs_virtualcam" ? "camera" : null;
  if (!next) return;
  symbol = next;
  paintColors();
}
$("fields").addEventListener("change", suggestIcon);
let newSlot = null;

function openEditor(b, slot = null) {
  current = b;
  newSlot = slot;
  form.label.value = b ? buttonName(b) : "";
  form.visible.checked = !b?.hidden;
  form.page.value = b?.page ?? (folder ? buttonById(folder).page : page);
  // Im Ordner bestimmt der Ordner die Seite.
  form.page.closest("label").hidden = !!(b ? folderOf(b) : folder);
  $("actionsearch").value = "";
  fillActions();
  form.type.value = b?.action.type ?? "hotkey";
  color = b?.color || "ash";
  symbol = b ? OLD[b.icon] || iconOf(b) : "bolt";
  image = b?.image || "";
  upload = null;
  session++;
  imageNote();
  paintColors();
  renderFields(b?.action);
  $("remove").hidden = $("duplicate").hidden = !b;
  $("pagelist").replaceChildren(...pagesOf().filter(Boolean).map((p) => new Option(p)));
  $("iconsearch").value = "";
  $("iconsearch").oninput();
  // Verschieben geht nur für Tasten, die in der Ansicht liegen.
  for (const id of ["left", "right"]) $(id).hidden = !b || !inView(b);
  $("editor").showModal();
}
const saveDeck = (buttons) => { send({ t: "deck_save", buttons }); $("editor").close(); };
form.onsubmit = async (e) => {
  e.preventDefault();
  const mine = session;
  while (upload) if (!(await upload) && !upload) return;
  if (mine !== session || !$("editor").open || !form.reportValidity()) return;
  const action = { type: form.type.value };
  for (const i of $("fields").querySelectorAll("[data-key]")) action[i.dataset.key] = i.tagName === "TEXTAREA" ? i.value : i.value.trim();
  if (action.type === "obs_clip") action.seconds = Number(action.seconds);
  const b = {
    id: current?.id ?? `b${Date.now().toString(36)}`,
    folder: current ? folderOf(current) : folder,
    // Wer die Seite wechselt, sucht sich dort den ersten freien Platz.
    slot: current ? (current.page === form.page.value.trim() ? current.slot : null) : newSlot,
    // Unverändert heißt: Original behalten, damit es auf anderen Geräten übersetzbar bleibt.
    label: current && form.label.value.trim() === buttonName(current) ? current.label : form.label.value.trim(), icon: symbol, page: form.page.value.trim(), color, image, hidden: !form.visible.checked, action,
  };
  let list = current ? S.deck.map((x) => (x.id === b.id ? b : x)) : [...S.deck, b];
  if (current?.action.type === "folder" && action.type !== "folder") list = emptyFolder(list, current);
  saveDeck(list);
};
/** Ein Ordner verschwindet: Seine Tasten wandern eine Ebene nach oben, nichts geht verloren. */
function emptyFolder(list, gone) {
  if (list.some((x) => x.folder === gone.id)) toast(t("Die Tasten aus dem Ordner liegen jetzt eine Ebene höher."));
  return list.map((x) => (x.folder === gone.id ? { ...x, folder: folderOf(gone), page: gone.page, slot: null } : x));
}
$("cancel").onclick = () => $("editor").close();
/** Legt eine Kopie der gespeicherten Taste auf den nächsten freien Platz. */
$("duplicate").onclick = () => {
  const copy = { ...current, id: `b${Date.now().toString(36)}`, slot: null };
  saveDeck([...S.deck, copy]);
  toast(t("Kopie angelegt"));
};
$("remove").onclick = () => {
  const rest = S.deck.filter((x) => x.id !== current.id);
  saveDeck(current.action.type === "folder" ? emptyFolder(rest, current) : rest);
};
const shift = (dir) => {
  const places = placed();
  const me = places.find((p) => p.id === current.id);
  const to = (me?.slot ?? -1) + dir;
  if (!me || to < 0) return;
  const other = places.find((p) => p.slot === to);
  if (other) other.slot = me.slot;
  me.slot = to;
  arrange(places);
};
$("left").onclick = () => shift(-1);
$("right").onclick = () => shift(1);
$("edit").onclick = () => {
  editing = !editing;
  $("settings").close();
  $("editdone").hidden = !editing;
  letGo();
  show("live");
  renderDeck();
  if (editing) toast(t("Zieh die Tasten dorthin, wo du sie haben willst. Auf einen Ordner gezogen, wandern sie hinein."));
};

$("editdone").onclick = () => $("edit").onclick();

/* ---------- Equalizer ---------- */
const DB = 30;
const toDb = (v) => Math.round((v * 2 * DB - DB) * 2) / 2;
// Erst beim Loslassen schreiben: Jede Änderung lädt in APO alle VST-Plugins neu.
const preamp = makeFader({
  name: t("Preamp"),
  unit: "dB",
  label: (v) => toDb(v).toLocaleString(LANG),
  onend: (v) => send({ t: "eq_preamp", db: toDb(v) }),
  step: 1 / (4 * DB),
});
preamp.badge.append(icon("volume"));
$("preamp").append(preamp.root);
$("solo").checked = store.get("solo", true);
$("solo").onchange = () => store.set("solo", $("solo").checked);

function renderEq() {
  const presets = S.eq.presets || [];
  preamp.sync(((S.eq.preamp ?? 0) + DB) / (2 * DB));
  const show = (box, list) => tiles(box, document.querySelector(".eqlist"), list.map((p) => {
    const loud = p.boost >= 20;
    return {
      ...p, key: p.name, label: p.name.replace(/\.txt$/i, ""), color: loud ? "copper" : "teal", warn: loud || p.missing, pressed: p.on,
      note: p.missing ? t("Datei fehlt") : loud ? t("Sehr laut: +{x} dB", p.boost) : "",
    };
  }), (p) => act($("solo").checked ? { type: "eq_solo", preset: p.name } : { type: "eq_toggle", preset: p.name, on: !p.on }));
  show($("presets"), presets.filter((p) => p.listed));
  show($("more"), presets.filter((p) => !p.listed));
  $("moretitle").hidden = !$("more").children.length;
  $("eqinfo").textContent = S.eq.installed === false ? t("Equalizer APO wurde auf diesem PC nicht gefunden.") : "";
}

/* ---------- OBS ---------- */
function renderObs() {
  const o = S.obs;
  $("obsbody").hidden = !o.connected;
  const off = o.problem === "disabled" || o.problem === "no_config" || (!o.problem && !o.enabled);
  $("obsinfo").textContent = o.connected ? "" : o.problem === "auth"
    ? t("OBS hat das Passwort abgelehnt. Starte OBS neu, damit es seine gespeicherten WebSocket-Einstellungen übernimmt.")
    : off
      ? t("Der WebSocket-Server in OBS ist ausgeschaltet. Öffne in OBS „Werkzeuge“ > „WebSocket-Servereinstellungen“, setze den Haken bei „WebSocket-Server aktivieren“ und klicke auf OK. Mehr ist nicht nötig.")
      : t("OBS ist nicht offen. Sobald du es startest, verbindet sich Raku Deck von selbst.");
  // Einschalten schreibt in die OBS-Einstellungen: nur am PC.
  $("obsenable").hidden = o.connected || !off || !S.hello.local;
  const live = [o.streaming && t("Live"), o.recording && t("Aufnahme")].filter(Boolean).join(" + ");
  $("onair").lastElementChild.textContent = live;
  $("onair").hidden = !live;
  if (!o.connected) return;
  const box = $("obs");
  tiles($("outputs"), box, [
    { key: "s", type: "obs_stream", icon: "stream", label: o.streaming ? t("Stream beenden") : t("Stream starten"), color: "red", pressed: o.streaming },
    { key: "r", type: "obs_record", icon: "record", label: o.recording ? t("Aufnahme beenden") : t("Aufnahme starten"), color: "red", pressed: o.recording },
    { key: "v", type: "obs_virtualcam", icon: "camera", label: o.virtualcam ? t("Virtual Cam beenden") : t("Virtual Cam starten"), color: "cobalt", pressed: o.virtualcam },
  ], (d) => act({ type: d.type }));
  tiles($("scenes"), box, o.scenes.map((s) => ({ key: s, label: s, color: "teal", pressed: s === o.scene })), (d) => act({ type: "obs_scene", scene: d.key }));
  tiles($("inputs"), box, o.inputs.map((i) => ({ key: i.name, label: i.name, color: "red", icon: i.muted ? "mute" : "volume", note: i.muted ? t("Stumm") : t("An"), pressed: i.muted })), (d) => act({ type: "obs_mute", input: d.key }));
}

/* ---------- Sounds ---------- */
const hues = ["teal", "copper", "cobalt", "moss", "plum", "red"];
function renderSounds() {
  $("soundinfo").textContent = S.sounds.length ? ""
    : t("Noch keine Sounds. Lege am PC Dateien (mp3, wav, ogg, flac, m4a) in den Sounds-Ordner, sie erscheinen hier von selbst.");
  tiles($("soundgrid"), $("sounds"), S.sounds.map((f, i) => ({ key: f, label: f.replace(/\.[^.]+$/, ""), color: hues[i % hues.length] })), (d) => act({ type: "sound", file: d.key }));
}
function renderSoundOptions() {
  const { soundMic, soundMonitor } = S.hello;
  $("tomic").checked = !!soundMic;
  $("monitor").checked = !!soundMonitor;
  // Ohne Mikrofon hört man sich immer selbst.
  $("monitorbox").hidden = !soundMic;
}
$("tomic").onchange = $("monitor").onchange = () => {
  S.hello = { ...S.hello, soundMic: $("tomic").checked, soundMonitor: $("monitor").checked };
  renderSoundOptions();
  send({ t: "sound_mic", mic: $("tomic").checked, monitor: $("monitor").checked });
};
$("obsenable").onclick = () => send({ t: "obs_enable" });
$("setupload").onchange = (e) => send({ t: "upload_command", cmd: e.target.value });

/* Nextcloud: nur am PC. Das Passwort kennt die Seite nie. */
function renderCloud() {
  const c = S.cloud;
  $("cloudlogin").hidden = !!c;
  $("cloudopts").hidden = !c;
  $("cloudinfo").textContent = c ? t("Verbunden als {x}", `${c.user} @ ${c.server.replace(/^https?:\/\//, "")}`) : "";
  if (c && document.activeElement !== $("cloudfolder")) $("cloudfolder").value = c.folder;
}
$("cloudconnect").onclick = () => {
  const server = $("cloudserver").value.trim();
  if (!server) return toast(t("Bitte die Adresse deiner Nextcloud eingeben, z. B. cloud.example.org"));
  send({ t: "nextcloud_connect", server });
};
$("cloudfolder").onchange = (e) => send({ t: "nextcloud_folder", folder: e.target.value });
$("clouddisconnect").onclick = () => send({ t: "nextcloud_disconnect" });
function renderDevices() {
  const { soundDevice, soundDevices } = S.hello;
  $("device").replaceChildren(new Option(t("Nichts, nur Standardausgabe"), ""), ...soundDevices.map((d) => new Option(d, d)));
  if (soundDevice && !soundDevices.includes(soundDevice)) $("device").append(new Option(t("{x} (fehlt)", soundDevice), soundDevice));
  $("device").value = soundDevice || "";
}
$("device").onchange = (e) => send({ t: "sound_device", name: e.target.value || null });
$("stopsounds").onclick = () => act({ type: "sound_stop" });
$("opensounds").onclick = () => send({ t: "open_sounds" });

/* ---------- Einstellungen ---------- */
const change = (d) => { S.settings = { ...S.settings, ...d }; renderSettings(); send({ t: "settings", d: S.settings }); };
function renderSettings() {
  if (!$("settings").open || !S.settings) return;
  const s = S.settings;
  const devices = (box, list = [], value) => {
    // Offene Auswahl nicht unter dem Finger austauschen.
    if (document.activeElement === box && box.value === (value || "") && box.options.length === list.length + 1) return;
    box.replaceChildren(new Option(t("Standardgerät"), ""), ...list.map((d) => new Option(d.name, d.id)));
    if (value && !list.some((d) => d.id === value)) box.append(new Option(t("Gewähltes Gerät (nicht angeschlossen)"), value));
    box.value = value || "";
  };
  // Das Raku-Mikrofon ist das Ziel, nie die Quelle; der Server lässt es schon weg.
  devices($("setmic"), S.devices.mics, s.mic);
  devices($("setout"), S.devices.outs, s.out);
  devices($("setselfout"), S.devices.outs, s.monitor_out);
  $("setcensor").checked = s.censor;
  $("censoropts").hidden = !s.censor;
  $("templates").hidden = $("cliptemplate").hidden = !S.hello.local;
  $("settone").value = s.censor_tone;
  $("pitchbox").hidden = s.censor_tone !== "beep";
  $("levelbox").hidden = s.censor_tone === "silence";
  for (const [id, v] of [["setdelay", s.censor_delay], ["setpitch", s.censor_pitch], ["setlevel", Math.round(s.censor_level * 100)], ["setselflevel", Math.round(s.monitor_level * 100)], ["setdim", s.background_dim], ["setblur", s.background_blur]]) if (document.activeElement !== $(id)) $(id).value = v;
  sliderText();
  $("setautostart").checked = s.autostart;
  $("setcolumns").value = s.columns;
  $("sizebox").hidden = s.columns !== 0;
  $("setbrowser").checked = s.open_browser;
  $("seteditor").checked = s.eq_editor_restart;
  $("setclipupload").checked = s.clip_upload;
  $("settiles").replaceChildren(...S.deck.map((b) => toggle(buttonName(b) || t("Taste ohne Namen"), !b.hidden, (on) => hide(b, !on))));
  $("setstrips").replaceChildren(...S.mixer.map((m) => toggle(stripName(m), !hiddenStrips.has(m.id), (on) => hideStrip(m.id, !on))));
  $("setmonitor").checked = s.censor_monitor;
  const local = !!S.hello.local;
  $("bgpick").hidden = !local;
  $("bgdrop").hidden = $("bgopts").hidden = !s.background;
  $("bgpick").textContent = s.background ? t("Anderes Bild") : t("Bild wählen");
  $("movebox").hidden = !s.background.endsWith(".mp4");
  $("blurbox").hidden = s.background.endsWith(".mp4");
  if (!bgBusy) bgNote(local ? "" : t("Das Bild wählst du am PC aus. Es erscheint auf allen Geräten."));
  renderSelf();
  renderCensor();
}
function toggle(name, on, change) {
  const row = el("label", "switch");
  const box = el("input");
  box.type = "checkbox";
  box.checked = on;
  box.onchange = () => change(box.checked);
  row.append(box, el("i"), name);
  return row;
}
function sliderText() {
  $("delayout").textContent = `${(+$("setdelay").value / 1000).toLocaleString(LANG, { minimumFractionDigits: 1 })} s`;
  $("pitchout").textContent = `${$("setpitch").value} Hz`;
  $("selfout").textContent = `${$("setselflevel").value} %`;
  $("dimout").textContent = `${$("setdim").value} %`;
  $("blurout").textContent = `${$("setblur").value} px`;
  $("levelout").textContent = `${$("setlevel").value} %`;
}
function renderCensor() {
  const text = {
    running: t("Das Raku-Mikrofon läuft."),
    no_cable: t("Das Raku-Mikrofon ließ sich nicht anlegen. Läuft PipeWire?"),
    no_mic: t("Kein Mikrofon gefunden. Wähle oben dein echtes Mikrofon aus."),
    busy: t("Ein anderes Programm belegt das virtuelle Mikrofon."),
    error: t("Das Raku-Mikrofon konnte nicht starten. Raku Deck versucht es weiter."),
  }[S.censor.status];
  $("censorinfo").textContent = text || t("Das Raku-Mikrofon startet …");
  $("censorinfo").classList.toggle("bad", !!text && S.censor.status !== "running");
  const who = S.devices.listeners || [];
  $("listeners").hidden = S.censor.status !== "running";
  $("listeners").textContent = who.length ? t("Hören gerade zu: {x}", who.join(", ")) : t("Gerade hört kein Programm am Raku-Mikrofon zu. So bekommt niemand den Piep mit.");
  $("listeners").classList.toggle("bad", !who.length);
}
/* Bereiche der Einstellungen. Am PC stehen Liste und Bereich nebeneinander,
   auf schmalen Geräten zeigt `.inpart` den Bereich statt der Liste. */
const SETTINGS_PARTS = [...$("setnav").children].map((b) => b.dataset.set);
let setPart = store.get("setpart", "audio");
if (!SETTINGS_PARTS.includes(setPart)) setPart = "audio";
function openPart(name, into = true) {
  setPart = name;
  store.set("setpart", name);
  $("setsearch").value = "";
  search("");
  for (const b of $("setnav").children) b.setAttribute("aria-pressed", b.dataset.set === name);
  $("settings").classList.toggle("inpart", into);
  $("setmain").scrollTop = 0;
}
for (const b of $("setnav").children) {
  b.prepend(icon(b.dataset.icon));
  b.onclick = () => openPart(b.dataset.set);
}
$("setback").onclick = () => $("settings").classList.remove("inpart");
$("setdone").onclick = () => $("settings").close();
$("setclose").onclick = () => $("settings").close();
/** Zeigt nur die Karten, deren Text passt; ohne Suchwort den gewählten Bereich. */
function search(text) {
  const q = text.trim().toLocaleLowerCase(LANG);
  let found = 0;
  for (const sec of $("setmain").querySelectorAll("section")) {
    let any = false;
    for (const card of sec.querySelectorAll(".card")) {
      const hit = !q || card.textContent.toLocaleLowerCase(LANG).includes(q);
      card.classList.toggle("miss", !hit);
      any ||= hit && !card.hidden;
    }
    sec.hidden = q ? !any : sec.dataset.set !== setPart;
    if (q && any) found++;
  }
  $("setnone").hidden = !q || found > 0;
  $("settings").classList.toggle("searching", !!q);
}
$("setsearch").oninput = () => {
  search($("setsearch").value);
  if ($("setsearch").value.trim()) $("settings").classList.add("inpart");
};
$("opensettings").append(icon("gear"));
$("opensettings").setAttribute("aria-label", t("Einstellungen"));
$("opensettings").onclick = () => {
  $("settings").showModal();
  // Auf schmalen Geräten beginnt man bei der Liste, am PC gleich im zuletzt offenen Bereich.
  openPart(setPart, false);
  renderSettings();
};

/* Sprache */
for (const [code, name] of Object.entries(LANGS)) {
  const b = el("button", "", name);
  b.type = "button";
  b.lang = code;
  b.setAttribute("aria-pressed", code === LANG);
  b.onclick = () => {
    if (code === LANG) return;
    localStorage.setItem("lang", JSON.stringify(code));
    location.reload();
  };
  $("langs").append(b);
}

/* Sich selbst hören */
function renderSelf() {
  const { on, status } = S.monitor;
  $("setself").checked = !!on;
  const problem = {
    no_mic: t("Das Mikrofon lässt sich nicht öffnen."),
    no_out: t("Die Kopfhörer lassen sich nicht öffnen."),
    waiting: t("Wartet auf das Raku-Mikrofon."),
  }[status];
  $("selfinfo").textContent = !on ? "" : problem || (S.settings?.censor ? t("Du hörst dich so wie die anderen.") : t("Du hörst dich direkt."));
  $("selfinfo").classList.toggle("bad", !!problem);
}
$("setself").onchange = (e) => send({ t: "monitor", on: e.target.checked });
$("setselfout").onchange = (e) => change({ monitor_out: e.target.value || null });
$("setselflevel").oninput = sliderText;
$("setselflevel").onchange = (e) => change({ monitor_level: e.target.value / 100 });

/* Hintergrundbild */
let bgBusy = false;
function bgNote(text, bad) {
  $("bgnote").textContent = text;
  $("bgnote").classList.toggle("bad", !!bad);
}
/** Einmal herunterladen und auf dem Gerät behalten. Danach läuft nichts mehr übers WLAN. */
const shelf = new Promise((ok) => {
  try {
    const r = indexedDB.open("raku", 1);
    r.onupgradeneeded = () => r.result.createObjectStore("files");
    r.onsuccess = () => ok(r.result);
    r.onerror = r.onblocked = () => ok(null);
  } catch { ok(null); }
});
const shelved = async (mode, work) => {
  const db = await shelf;
  return db && new Promise((ok) => {
    const r = work(db.transaction("files", mode).objectStore("files"));
    r.onsuccess = () => ok(r.result);
    r.onerror = () => ok(null);
  });
};
async function download(name) {
  const kept = await shelved("readonly", (s) => s.get("background")).catch(() => null);
  if (kept?.name === name) return kept.blob;
  const res = await fetch(`http://${link.host}/images/${name}`);
  if (!res.ok) throw new Error(`HTTP ${res.status}`);
  const blob = await res.blob();
  // Ein Eintrag: Das neue Bild ersetzt das alte.
  shelved("readwrite", (s) => s.put({ name, blob }, "background")).catch(() => {});
  return blob;
}
const video = $("bgvideo");
let bgName = "", bgUrl = "";
function paintBackground() {
  const s = S.settings;
  const show = LOOK.bg && !!s?.background && !broken.has(s.background);
  $("bg").hidden = !show;
  document.documentElement.classList.toggle("hasbg", show);
  if (show) {
    $("bg").style.setProperty("--dim", s.background_dim / 100);
    $("bg").style.setProperty("--blur", `${s.background_blur}px`);
  }
  const name = show ? s.background : "";
  if (name !== bgName) { bgName = name; loadBackground(name); }
  else playBackground();
}
async function loadBackground(name) {
  let url = "";
  const moving = name.endsWith(".mp4");
  if (name) {
    try {
      let blob = await download(name);
      // GIF, das der PC nicht umwandeln konnte: nur das erste Bild, sonst ruckelt das Tablet.
      if (name.endsWith(".gif")) blob = await firstFrame(blob);
      url = URL.createObjectURL(blob);
    } catch {
      if (name !== bgName) return;
      broken.add(name);
      bgName = "";
      $("bg").hidden = true;
      document.documentElement.classList.remove("hasbg");
    }
    if (name !== bgName) return url && URL.revokeObjectURL(url);
  }
  if (bgUrl) URL.revokeObjectURL(bgUrl);
  bgUrl = url;
  video.hidden = !url || !moving;
  $("bgimg").hidden = !url || moving;
  if (url && moving) video.src = url;
  else { video.removeAttribute("src"); video.load(); }
  if (url && !moving) $("bgimg").src = url;
  else $("bgimg").removeAttribute("src");
  playBackground();
}
async function firstFrame(blob) {
  const pic = await createImageBitmap(blob);
  const canvas = el("canvas");
  canvas.width = pic.width;
  canvas.height = pic.height;
  canvas.getContext("2d").drawImage(pic, 0, 0);
  return new Promise((ok, fail) => canvas.toBlob((b) => (b ? ok(b) : fail(new Error("leer"))), "image/webp", 0.86));
}
/** Steht still, wenn niemand hinsieht oder Bewegung aus ist. */
function playBackground() {
  if (video.hidden) return;
  if (LOOK.bg && LOOK.bgmove && LOOK.motion && !calm.matches && !document.hidden) video.play().catch(() => {});
  else video.pause();
}
document.addEventListener("visibilitychange", playBackground);
/** Ganzes Bild behalten, nur auf Bildschirmgröße verkleinern. */
async function prepareBackground(file) {
  if (/^GIF8[79]a/.test(await file.slice(0, 6).text().catch(() => ""))) {
    if (file.size <= 20 * 1024 * 1024) return file;
    throw new Error(t("Das GIF ist zu groß. Als Hintergrund sind höchstens 20 MB erlaubt."));
  }
  const pic = await createImageBitmap(file).catch(() => { throw new Error(t("Diese Datei ist kein lesbares Bild. Nimm PNG, JPEG, WebP oder GIF.")); });
  const scale = Math.min(1, 2560 / pic.width, 2560 / pic.height);
  const canvas = el("canvas");
  canvas.width = Math.max(1, Math.round(pic.width * scale));
  canvas.height = Math.max(1, Math.round(pic.height * scale));
  const ctx = canvas.getContext("2d");
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(pic, 0, 0, canvas.width, canvas.height);
  pic.close();
  for (const quality of [0.86, 0.7, 0.5]) {
    const blob = await new Promise((ok) => canvas.toBlob(ok, "image/webp", quality));
    if (blob && blob.size <= MAX_IMAGE) return blob;
  }
  throw new Error(t("Das Bild ließ sich nicht umwandeln."));
}
$("bgpick").onclick = () => $("bgfile").click();
$("bgfile").onchange = async (e) => {
  const file = e.target.files[0];
  e.target.value = "";
  if (!file || bgBusy) return;
  bgBusy = true;
  bgNote(t("Bild wird übernommen …"));
  try {
    const name = await sendImage(await prepareBackground(file), true);
    broken.delete(name);
    bgNote("");
    change({ background: name });
    paintBackground();
  } catch (err) {
    bgNote(err.message, true);
  }
  bgBusy = false;
};
$("bgdrop").onclick = () => { change({ background: "" }); paintBackground(); };
for (const [id, key] of [["setdim", "background_dim"], ["setblur", "background_blur"]]) {
  $(id).oninput = () => { sliderText(); S.settings[key] = +$(id).value; paintBackground(); };
  $(id).onchange = () => change({ [key]: +$(id).value });
}
$("setcolumns").onchange = (e) => { change({ columns: +e.target.value }); renderDeck(); };
$("setmic").onchange = (e) => change({ mic: e.target.value || null });
$("setout").onchange = (e) => change({ out: e.target.value || null });
$("setcensor").onchange = (e) => change({ censor: e.target.checked });
$("settone").onchange = (e) => change({ censor_tone: e.target.value });
$("setmonitor").onchange = (e) => change({ censor_monitor: e.target.checked });
$("setbrowser").onchange = (e) => change({ open_browser: e.target.checked });
$("seteditor").onchange = (e) => change({ eq_editor_restart: e.target.checked });
$("setclipupload").onchange = (e) => change({ clip_upload: e.target.checked });
$("setautostart").onchange = (e) => send({ t: "autostart", on: e.target.checked });
for (const id of ["setdelay", "setpitch", "setlevel"]) {
  $(id).oninput = sliderText;
  $(id).onchange = () => change({ censor_delay: +$("setdelay").value, censor_pitch: +$("setpitch").value, censor_level: $("setlevel").value / 100 });
}
$("quit").onclick = () => { if (confirm(t("Raku Deck beenden? Das Tablet verliert dann die Verbindung."))) send({ t: "quit" }); };

/* App aktualisieren: Das APK steckt in der exe auf dem PC, installiert wird über Android. */
function offerUpdate() {
  const next = S.hello.app;
  $("appbox").hidden = !APP?.version;
  if (!APP?.version) return;
  const fresh = !!next && next.code > APP.version();
  $("update").hidden = $("update2").hidden = !fresh;
  $("appinfo").textContent = fresh ? t("Version {x} liegt auf dem PC bereit.", next.name) : t("Die App ist aktuell.");
}
$("update").onclick = $("update2").onclick = () => { updateState("loading", "0"); APP.update(link.host); };
/** Meldungen der Android-Hülle */
function updateState(state, detail) {
  const busy = state === "loading";
  $("update").disabled = $("update2").disabled = busy;
  const text = {
    loading: t("Update wird geladen … {x} %", detail),
    confirm: t("Tippe jetzt auf „Aktualisieren“. Danach startest du die App neu."),
    cancelled: t("Update abgebrochen."),
    permission: t("Erlaube Raku Deck in den Android-Einstellungen, Apps zu installieren, und versuch es noch einmal."),
    failed: detail ? t("Das Update hat nicht geklappt: {x}", detail) : t("Das Update hat nicht geklappt."),
  }[state];
  $("appinfo").textContent = text;
  toast(text);
}

/* Nur für dieses Gerät */
const ACCENTS = { "": "#f6f6f4", teal: "#2fd6c8", cobalt: "#6d98ff", copper: "#ff8a4c", red: "#ff5a5a", moss: "#a4d843", plum: "#dc7dff", soot: "#ffd84a" };
for (const [k, value] of Object.entries(ACCENTS)) {
  const b = el("button");
  b.type = "button";
  b.dataset.k = k;
  b.title = COLORS[k || "ash"];
  b.setAttribute("aria-label", b.title);
  b.style.setProperty("--a", value);
  b.onclick = () => { LOOK.accent = k; store.set("look", LOOK); applyLook(); };
  $("accents").append(b);
}
function applyLook() {
  const c = document.documentElement.classList;
  for (const k of ["size", "text", "fader"]) {
    c.remove(...["small", "normal", "large", "slim", "wide"].map((v) => `${k}-${v}`));
    c.add(`${k}-${LOOK[k]}`);
  }
  c.toggle("nopercent", !LOOK.percent);
  c.toggle("nolabels", !LOOK.labels);
  const accent = ACCENTS[LOOK.accent];
  if (accent) document.documentElement.style.setProperty("--acc", accent);
  else document.documentElement.style.removeProperty("--acc");
  for (const b of $("accents").children) b.setAttribute("aria-pressed", b.dataset.k === LOOK.accent);
  APP?.awake?.(LOOK.awake);
  paintBackground();
  c.toggle("nomixer", !LOOK.mixer);
  $("setstrips").hidden = !LOOK.mixer;
  c.toggle("nowave", !LOOK.wave);
  c.toggle("noclock", !LOOK.clock);
  c.toggle("still", !LOOK.motion);
}
for (const k of ["size", "fader", "text", "start"]) {
  $(`set${k}`).value = LOOK[k];
  $(`set${k}`).onchange = (e) => { LOOK[k] = e.target.value; store.set("look", LOOK); applyLook(); };
}
$("awakebox").hidden = !APP?.awake;
$("resetlook").onclick = () => {
  store.set("look", {});
  store.set("hidden", []);
  location.reload();
};
for (const k of ["percent", "fine", "labels", "bg", "bgmove", "awake", "mixer", "wave", "clock", "motion", "haptic"]) {
  $(`set${k}`).checked = LOOK[k];
  $(`set${k}`).onchange = (e) => { LOOK[k] = e.target.checked; store.set("look", LOOK); applyLook(); };
}
$("hapticbox").hidden = !APP;
applyLook();

/* ---------- System-Monitor ---------- */
const HISTORY = 60;
const gauges = new Map();
/** Kachel mit großem Wert und dem Verlauf der letzten Minute. */
function gauge(id, name, { value, unit, note, level, max = 100 }) {
  let g = gauges.get(id);
  if (!g) {
    g = { root: el("div", "gauge"), big: el("div", "big"), note: el("p"), canvas: el("canvas"), past: [] };
    g.number = document.createTextNode("");
    g.unit = el("small");
    g.big.append(g.number, " ", g.unit);
    g.canvas.setAttribute("role", "img");
    g.root.append(el("h3", "", name), g.big, g.note, g.canvas);
    $("gauges").append(g.root);
    gauges.set(id, g);
  }
  g.number.data = value;
  g.unit.textContent = unit;
  g.note.textContent = note;
  g.note.title = note;
  g.past.push(level);
  if (g.past.length > HISTORY) g.past.shift();
  g.canvas.setAttribute("aria-label", t("{x}: Verlauf der letzten 60 Sekunden", name));
  drawPast(g, max);
}
function drawPast(g, max) {
  const w = g.canvas.clientWidth, h = g.canvas.clientHeight, dpr = devicePixelRatio > 1.4 ? 2 : 1;
  if (!w) return;
  g.canvas.width = w * dpr;
  g.canvas.height = h * dpr;
  const ctx = g.canvas.getContext("2d");
  ctx.scale(dpr, dpr);
  // Ohne feste Obergrenze zählt der höchste Wert der Minute, mindestens 100 KB/s.
  const top = max || Math.max(100e3, ...g.past);
  const x = (i) => w - (g.past.length - 1 - i) * (w / (HISTORY - 1)), y = (v) => h - 2 - clamp(v / top) * (h - 6);
  const color = getComputedStyle(document.documentElement).getPropertyValue("--acc").trim() || "#f6f6f4";
  ctx.beginPath();
  g.past.forEach((v, i) => ctx.lineTo(x(i), y(v)));
  ctx.strokeStyle = ctx.fillStyle = color.startsWith("#") ? color : "#f6f6f4";
  ctx.lineWidth = 2;
  ctx.lineJoin = ctx.lineCap = "round";
  ctx.stroke();
  ctx.lineTo(w, h);
  ctx.lineTo(x(0), h);
  ctx.globalAlpha = 0.1;
  ctx.fill();
}
const num = (v, digits = 0) => v.toLocaleString(LANG, { minimumFractionDigits: digits, maximumFractionDigits: digits });
const GB = 1024 ** 3;
const speed = (v) => (v >= 1e6 ? [num(v / 1e6, 1), "MB/s"] : [num(v / 1e3), "KB/s"]);
function renderSystem(d) {
  if (view !== "system") return;
  gauge("cpu", t("Prozessor"), { value: num(d.cpu.load), unit: "%", note: d.cpu.name, level: d.cpu.load });
  if (d.gpu) {
    const extra = [d.gpu.temp != null && `${d.gpu.temp} °C`, d.gpu.watts != null && `${d.gpu.watts} W`, d.gpu.name].filter(Boolean).join(" · ");
    gauge("gpu", t("Grafikkarte"), { value: num(d.gpu.load), unit: "%", note: extra, level: d.gpu.load });
  }
  const memory = (id, name, [used, total]) => gauge(id, name, { value: num(used / GB, 1), unit: "GB", note: t("von {x} GB", num(total / GB)), level: used / total * 100 });
  memory("ram", t("Arbeitsspeicher"), d.ram);
  if (d.gpu?.ram) memory("vram", t("Grafikspeicher"), d.gpu.ram);
  for (const [i, id, name] of [[0, "down", t("Download")], [1, "up", t("Upload")]]) {
    const [value, unit] = speed(d.net[i]);
    gauge(id, name, { value, unit, note: "", level: d.net[i], max: 0 });
  }
  $("drives").replaceChildren(...d.disks.map((x) => {
    const share = x.used / x.total;
    const row = el("div", `meter${share > 0.95 ? " full" : share > 0.85 ? " tight" : ""}`);
    const bar = el("i"), fill = el("b");
    fill.style.transform = `scaleX(${share})`;
    bar.append(fill);
    row.append(el("span", "", x.name), el("span", "", t("{x} GB frei", num((x.total - x.used) / GB))), bar);
    return row;
  }));
  $("programs").tBodies[0].replaceChildren(...d.top.map((p) => {
    const row = el("tr");
    row.append(el("td", "", p.name), el("td", "", `${num(p.cpu, 1)} %`), el("td", "", p.ram >= GB ? `${num(p.ram / GB, 1)} GB` : `${num(p.ram / 1024 ** 2)} MB`));
    return row;
  }));
  const h = Math.floor(d.uptime / 3600), m = Math.floor(d.uptime / 60) % 60;
  $("uptime").textContent = t("PC läuft seit {x}", `${h} h ${m} min`);
}
/** Der PC misst nur, solange jemand hinsieht. */
const watchSystem = () => { if (view === "system" && !document.hidden) send({ t: "watch_system" }); };
setInterval(watchSystem, 2000);

/* ---------- Kopfzeile ---------- */
const TABS = [...document.querySelectorAll("nav button")];
let view = "live";
function movePill() {
  const b = TABS.find((x) => x.dataset.view === view);
  $("pill").style.width = `${b.offsetWidth}px`;
  $("pill").style.transform = `translateX(${b.offsetLeft}px)`;
}
new ResizeObserver(movePill).observe(document.querySelector("nav"));
function show(name) {
  if (name === view) return;
  const at = (v) => TABS.findIndex((b) => b.dataset.view === v);
  const dir = Math.sign(at(name) - at(view));
  view = name;
  for (const s of document.querySelectorAll(".view")) s.hidden = s.id !== name;
  for (const b of TABS) b.setAttribute("aria-selected", b.dataset.view === name);
  movePill();
  animate($(name), [{ opacity: 0, transform: `translateX(${dir * 64}px)` }, { opacity: 1, transform: "none" }], { duration: 420 });
  wakeMeters();
  watchSystem();
}
/** Der erste Auftritt: Kanäle fahren hoch, Tasten springen auf. */
function entrance() {
  cascade($("strips").children, "translateY(90px)");
  cascade($("tiles").children, "scale(.6)");
}
const tick = () => { $("clock").textContent = new Date().toLocaleTimeString(LANG, { hour: "2-digit", minute: "2-digit" }); };
tick();
setInterval(tick, 5000);
for (const b of document.querySelectorAll("nav button")) b.onclick = () => show(b.dataset.view);

let pairRequest = null;
const answerPair = (allow) => { if (pairRequest) send({ t: "pair_answer", id: pairRequest.id, allow }); $("pairbox").close(); };
$("pairallow").onclick = () => answerPair(true);
$("pairdeny").onclick = () => answerPair(false);
// Esc heißt ablehnen.
$("pairbox").addEventListener("cancel", () => answerPair(false));
$("connect").onclick = () => {
  $("settings").close();
  const links = S.hello.links || [];
  const pick = (l) => {
    // SVGs vom eigenen Server erzeugt
    $("qrlink").innerHTML = l.svg;
    $("qrapk").innerHTML = l.apkSvg;
    $("linkurl").textContent = l.url;
    $("apkurl").textContent = l.apk;
    [...$("ips").children].forEach((b) => b.setAttribute("aria-pressed", b.textContent === l.ip));
  };
  $("ips").replaceChildren(...(links.length > 1 ? links : []).map((l) => {
    const b = el("button", "", l.ip);
    b.onclick = () => pick(l);
    return b;
  }));
  if (links[0]) pick(links[0]);
  else $("linkurl").textContent = t("Keine Netzwerkverbindung gefunden.");
  $("connectbox").showModal();
};
// iOS-Safari kennt das nicht überall; dort geht es über „Zum Home-Bildschirm“.
$("fullscreen").hidden = APP || !document.documentElement.requestFullscreen || navigator.standalone === true;
$("fullscreen").onclick = () => {
  if (document.fullscreenElement) document.exitFullscreen();
  else document.documentElement.requestFullscreen().catch(() => toast("Vollbild ist hier nicht möglich"));
};
document.addEventListener("contextmenu", (e) => { if (!e.target.closest("input, textarea, .url")) e.preventDefault(); });
if (TABS.some((b) => b.dataset.view === LOOK.start)) show(LOOK.start);
connect();
