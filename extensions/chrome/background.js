// Relays page text from content scripts to the Tells app's native host
// (tells-host) and the spans back. Nothing is stored; nothing leaves the
// machine: native messaging is a local pipe to a process Chrome starts.

const HOST = "com.rscott.tells";
let port = null;
let nextId = 1;
const pending = new Map();

function connect() {
  port = chrome.runtime.connectNative(HOST);
  port.onMessage.addListener((msg) => {
    checkVersions(msg);
    const reply = pending.get(msg.id);
    if (reply) {
      pending.delete(msg.id);
      reply(msg);
    }
  });
  port.onDisconnect.addListener(() => {
    const error = chrome.runtime.lastError ? chrome.runtime.lastError.message : "disconnected";
    port = null;
    for (const reply of pending.values()) reply({ error });
    pending.clear();
  });
}

importScripts("robot.js");

// Toolbar icon: the menu bar's robot, in Chrome's toolbar gray with the
// visor, ears and lens LED in the marks' color (the one picked in the Tells
// settings, else purple). Service workers can't see the color scheme, so an
// offscreen page (theme.html) watches it and reports it, as pages do too.
// The icon is set for every tab. Theme and color are kept in session
// storage, since the worker is restarted often and the icon outlives it.
const INK = { light: "#474747", dark: "#E8E8E8" };
const VISOR = { light: "#6D3FC0", dark: "#B990F0" };
const iconState = { dark: null, color: "", drawn: "" };
const iconReady = chrome.storage.session
  .get(["iconDark", "iconColor", "iconDrawn"])
  .then((s) => {
    if (typeof s.iconDark === "boolean") iconState.dark = s.iconDark;
    if (typeof s.iconColor === "string") iconState.color = s.iconColor;
    if (typeof s.iconDrawn === "string") iconState.drawn = s.iconDrawn;
  })
  .catch(() => {});

/** A color mixed toward white by `t`, as "#rrggbb". */
function lighten(hex, t) {
  const c = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
  return "#" + c.map((v) => Math.round(v + (255 - v) * t).toString(16).padStart(2, "0")).join("");
}

/** Redraw the robot; `dark` or `picked` left undefined keep what was known. */
async function robotIcon(dark, picked) {
  await iconReady;
  if (typeof dark === "boolean") iconState.dark = dark;
  if (picked !== undefined) {
    iconState.color = typeof picked === "string" && /^#[0-9a-f]{6}$/i.test(picked) ? picked.toLowerCase() : "";
  }
  if (iconState.dark === null) return; // the manifest's light icon stands
  const theme = iconState.dark ? "dark" : "light";
  const key = theme + "|" + iconState.color;
  chrome.storage.session.set({ iconDark: iconState.dark, iconColor: iconState.color }).catch(() => {});
  if (key === iconState.drawn) return;
  iconState.drawn = key;
  chrome.storage.session.set({ iconDrawn: key }).catch(() => {});
  // A picked color is lifted on a dark toolbar, as the default purple is.
  const visor = iconState.color ? (iconState.dark ? lighten(iconState.color, 0.35) : iconState.color) : VISOR[theme];
  const imageData = {};
  for (const px of [16, 32]) imageData[px] = new ImageData(tellsRobot(px, INK[theme], visor), px, px);
  chrome.action.setIcon({ imageData }, () => void chrome.runtime.lastError);
}

/** Keep the offscreen theme watcher open (one per profile). */
async function watchTheme() {
  try {
    if (await chrome.offscreen.hasDocument()) return;
    await chrome.offscreen.createDocument({
      url: "theme.html",
      reasons: ["MATCH_MEDIA"],
      justification: "Draw the toolbar icon for Chrome's light or dark mode.",
    });
  } catch (_) {}
}
watchTheme();
chrome.runtime.onStartup.addListener(watchTheme);
chrome.runtime.onInstalled.addListener(watchTheme);

// Toolbar badge: how many paragraphs are flagged, in the marks' color (the
// one picked in the Tells settings, else purple; blank when nothing is
// flagged, "off" when Tells is paused or not reachable); hover text has the
// counts. No score.
const PURPLE = "#6D3FC0";
function badge(tabId, { paragraphs, marked, likely, verdict, flagged, off, color: picked, dark }) {
  if (tabId == null) return;
  const color = typeof picked === "string" && /^#[0-9a-f]{6}$/i.test(picked) ? picked : PURPLE;
  robotIcon(dark, picked);
  const text = off ? "off" : marked > 0 ? String(marked) : "";
  chrome.action.setBadgeText({ tabId, text });
  chrome.action.setBadgeBackgroundColor({ tabId, color: off ? "#888" : color });
  const n = Math.max(paragraphs, marked);
  const ps = `paragraph${n === 1 ? "" : "s"}`;
  const title = off
    ? "Tells: " + (off === "paused" ? "paused in the Tells menu" : "can't reach the Tells app (is it running?)")
    : marked > 0
      ? `Tells: ${marked} of ${n} ${ps} flagged` +
        (likely ? `, ${likely} likely` : "") +
        (flagged ? ` · ${flagged} AI-typical phrase${flagged === 1 ? "" : "s"}` : "")
      : `Tells: Reads human. ${paragraphs} paragraph${paragraphs === 1 ? "" : "s"} checked, none flagged`;
  chrome.action.setTitle({ tabId, title: updateNote ? `${title}\n${updateNote}` : title });
}

// One request to tells-host; resolves with its reply.
function toHost(payload) {
  return new Promise((resolve) => {
    if (!port) connect();
    const id = nextId++;
    pending.set(id, resolve);
    try {
      port.postMessage({ id, ...payload });
    } catch (e) {
      pending.delete(id);
      resolve({ error: String(e) });
    }
  });
}

// Sites where the toolbar popup turned Tells off (this browser only).
async function offSite(url) {
  let site = "";
  try {
    site = new URL(url).hostname;
  } catch (_) {
    return false;
  }
  const { offSites } = await chrome.storage.local.get("offSites");
  return (offSites || []).includes(site);
}

// What the toolbar popup shows for each tab, while this worker is alive
// (the popup asks the page first).
const tabCounts = new Map();
chrome.tabs.onRemoved.addListener((id) => tabCounts.delete(id));

// The popup's settings are the Tells app's: tells-host reads them and
// hands changes to the app.
const DEVICE = /Mac/.test(navigator.platform || navigator.userAgent) ? "Mac" : "computer";
async function settings(set) {
  const r = await toHost(set ? { setSettings: set } : { getSettings: true });
  if (!r || r.error || !r.settings) return { error: (r && r.error) || "no reply", device: DEVICE };
  return { ...r.settings, device: DEVICE };
}

chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (!msg) return false;
  if (msg.type === "counts") {
    const tabId = sender.tab && sender.tab.id;
    if (tabId != null) tabCounts.set(tabId, msg);
    badge(tabId, msg);
    return false;
  }
  if (msg.type === "theme") {
    robotIcon(msg.dark, msg.color);
    return false;
  }
  if (msg.type === "tabCounts") {
    sendResponse(tabCounts.get(msg.tabId) || null);
    return false;
  }
  if (msg.type === "settings") {
    settings(msg.set).then(sendResponse);
    return true;
  }
  if (msg.type !== "scan" && msg.type !== "ping" && msg.type !== "draft") return false;
  (async () => {
    if (msg.type !== "ping" && (await offSite(sender.url || (sender.tab && sender.tab.url)))) {
      return { paused: true, results: [], paragraphs: [], cards: [], draft: null };
    }
    if (msg.type === "draft") return toHost({ draft: String(msg.text || "") });
    return toHost({ texts: msg.type === "scan" ? msg.texts : [] });
  })().then(sendResponse);
  return true; // reply asynchronously
});


// ------------------------------------------------------------- updates
//
// The app and this extension each carry a protocol number (the app's is
// PROTOCOL in crates/tells/src/host_core.rs); raise both together when the
// messages between them change. Every host reply carries the app's.
// - App newer: a store install asks Chrome for its update now, and reloads
//   as soon as it is downloaded.
// - App older: the hover text asks for the Tells app to be updated.
// - Unpacked (development) installs reload themselves when the files on
//   disk change, e.g. after the Tells app copies in a new version.
// After any reload or update, open tabs get the new content script.

const PROTOCOL = 1;
let updateNote = "";
let askedForUpdate = 0;

function checkVersions(msg) {
  if (!msg || msg.id === undefined) return;
  const app = Number.isInteger(msg.protocol) ? msg.protocol : 0;
  updateNote = app < PROTOCOL ? "Update the Tells app: it's older than this extension." : "";
  if (app > PROTOCOL && Date.now() - askedForUpdate > 60 * 60 * 1000) {
    askedForUpdate = Date.now();
    chrome.runtime.requestUpdateCheck?.().catch(() => {});
  }
  watchFiles();
}

// A downloaded update waits for Chrome to restart unless it's applied now.
chrome.runtime.onUpdateAvailable.addListener(() => chrome.runtime.reload());

// Unpacked installs: Chrome serves the extension's files from disk, so a
// fingerprint of them shows when they were replaced. The one taken when
// this copy loaded is kept in session storage (cleared by a reload), since
// the worker itself restarts often.
const WATCHED = ["manifest.json", "background.js", "content.js", "content.css", "robot.js", "theme.js", "theme.html", "popup.html", "popup.css", "popup.js"];
let isUnpacked = null;
let lastWatch = 0;

async function fingerprint() {
  let h = 5381;
  for (const f of WATCHED) {
    let text = "";
    try {
      const r = await fetch(chrome.runtime.getURL(f), { cache: "no-store" });
      text = r.ok ? await r.text() : "";
    } catch (_) {}
    const t = f + "\0" + text + "\0";
    for (let i = 0; i < t.length; i++) h = (h * 33 + t.charCodeAt(i)) >>> 0;
  }
  return h;
}

async function watchFiles() {
  if (Date.now() - lastWatch < 3000) return;
  lastWatch = Date.now();
  try {
    if (isUnpacked === null) isUnpacked = (await chrome.management.getSelf()).installType === "development";
    if (!isUnpacked) return;
    const now = await fingerprint();
    const { loadedFiles } = await chrome.storage.session.get("loadedFiles");
    if (loadedFiles === undefined) return void chrome.storage.session.set({ loadedFiles: now });
    if (now === loadedFiles) return;
    // Wait until the copy has settled before reloading.
    await new Promise((r) => setTimeout(r, 1500));
    if ((await fingerprint()) === now) chrome.runtime.reload();
  } catch (_) {}
}
watchFiles();

// Put the current content script into tabs that are already open, so a
// reload or update doesn't leave them without marks until refreshed. The
// old copy in each tab retires itself (see content.js).
chrome.runtime.onInstalled.addListener(async () => {
  try {
    const { content_scripts: [cs] } = chrome.runtime.getManifest();
    const tabs = await chrome.tabs.query({ url: cs.matches });
    for (const tab of tabs) {
      const url = tab.url || "";
      if ((cs.exclude_matches || []).some((m) => url.startsWith(m.replace(/\*$/, "")))) continue;
      const target = { tabId: tab.id };
      chrome.scripting.insertCSS({ target, files: cs.css }).catch(() => {});
      chrome.scripting.executeScript({ target, files: cs.js }).catch(() => {});
    }
  } catch (_) {}
});
