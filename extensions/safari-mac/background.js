// Tells for Safari on the Mac: relays page text from the content script to
// the Tells app (through this extension's native handler, which passes it
// to the app's socket) and the marks back, and draws the toolbar robot and
// badge as the Chrome extension does. Nothing is stored except the sites
// the popup turned off; nothing leaves the Mac.

const APP = "com.rscott.tells";

function native(payload) {
  return browser.runtime.sendNativeMessage(APP, payload).then(
    (r) => r || { error: "no reply" },
    (e) => ({ error: String(e) }),
  );
}

// Sites where the toolbar popup turned Tells off.
async function offSite(url) {
  let site = "";
  try {
    site = new URL(url).hostname;
  } catch (_) {
    return false;
  }
  const { offSites } = await browser.storage.local.get("offSites");
  return (offSites || []).includes(site);
}

// Toolbar icon: the menu bar's robot in Safari's toolbar gray, with the
// visor, ears and lens LED in the marks' color (the one picked in the Tells
// settings, else purple). Pages report the color scheme.
const INK = { light: "#474747", dark: "#E3E3E3" };
const VISOR = { light: "#6D3FC0", dark: "#B990F0" };
let drawn = "";
function robotIcon(dark, picked) {
  if (typeof dark !== "boolean") dark = matchMedia("(prefers-color-scheme: dark)").matches;
  const theme = dark ? "dark" : "light";
  const color = typeof picked === "string" && /^#[0-9a-f]{6}$/i.test(picked) ? picked.toLowerCase() : "";
  const key = theme + "|" + color;
  if (key === drawn) return;
  drawn = key;
  const imageData = {};
  for (const px of [16, 32]) imageData[px] = new ImageData(tellsRobot(px, INK[theme], color || VISOR[theme]), px, px);
  browser.action.setIcon({ imageData }).catch(() => {});
}
robotIcon();

// Badge: how many paragraphs are flagged, in the marks' color (blank when
// nothing is, "off" when Tells is paused or not running); the hover text
// has the counts. No score.
const PURPLE = "#6D3FC0";
function badge(tabId, { paragraphs, marked, likely, flagged, off, color: picked, dark }) {
  if (tabId == null) return;
  const color = typeof picked === "string" && /^#[0-9a-f]{6}$/i.test(picked) ? picked : PURPLE;
  robotIcon(dark, picked);
  const text = off ? "off" : marked > 0 ? String(marked) : "";
  browser.action.setBadgeText({ tabId, text });
  if (browser.action.setBadgeBackgroundColor) browser.action.setBadgeBackgroundColor({ tabId, color: off ? "#888" : color });
  const n = Math.max(paragraphs, marked);
  const ps = `paragraph${n === 1 ? "" : "s"}`;
  const title = off
    ? "Tells: " + (off === "paused" ? "paused in the Tells menu" : "can't reach the Tells app (is it running?)")
    : marked > 0
      ? `Tells: ${marked} of ${n} ${ps} flagged` +
        (likely ? `, ${likely} likely` : "") +
        (flagged ? ` · ${flagged} AI-typical phrase${flagged === 1 ? "" : "s"}` : "")
      : `Tells: Reads human. ${paragraphs} paragraph${paragraphs === 1 ? "" : "s"} checked, none flagged`;
  browser.action.setTitle({ tabId, title });
}

// What the toolbar popup shows for each tab (it asks the page first).
const tabCounts = new Map();
browser.tabs.onRemoved.addListener((id) => tabCounts.delete(id));

// The popup's settings are the Tells app's.
async function settings(set) {
  const r = await native(set ? { setSettings: set } : { getSettings: true });
  if (!r || r.error || !r.settings) return { error: (r && r.error) || "no reply", canOpen: !!(r && r.canOpen), device: "Mac" };
  return { ...r.settings, device: "Mac" };
}

browser.runtime.onMessage.addListener((msg, sender, sendResponse) => {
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
  if (msg.type === "openApp") {
    native({ openApp: true }).then(sendResponse);
    return true;
  }
  if (msg.type !== "scan" && msg.type !== "ping" && msg.type !== "draft") return false;
  (async () => {
    if (msg.type !== "ping" && (await offSite(sender.url || (sender.tab && sender.tab.url)))) {
      return { paused: true, results: [], paragraphs: [], cards: [], draft: null };
    }
    if (msg.type === "draft") return native({ draft: String(msg.text || "") });
    return native({ texts: msg.type === "scan" ? msg.texts : [] });
  })().then(sendResponse);
  return true; // reply asynchronously
});
