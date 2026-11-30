// The toolbar popup (the same in Chrome, Safari on the Mac and Safari on
// the iPhone): what Tells found on this page, and its options. Settings
// come from the background script, which keeps them with the Tells app
// (Mac, Windows) or the iPhone app, so the app and the browser match:
//   {type: "settings"}             -> {sensitivity, drafts, paused, family?,
//                                      look: {color, style, hover},
//                                      device, error?, canOpen?}
//   {type: "settings", set: {...}} -> the same, after the change
// Only "Tells on this site" is the browser's own (browser storage).
const api = globalThis.browser || globalThis.chrome;
const COLORS = { r: "#E63340", o: "#F59E0B", b: "#408CF2", x: "#555a70" };
const PURPLE = "#6D3FC0";

// The Tells robot (the app icon's head): visor and LED show the verdict;
// idle keeps the red visor with the LED off.
function robot(led) {
  const v = { r: "vr", o: "vo", b: "vb", x: "vr" }[led];
  const dark = matchMedia("(prefers-color-scheme: dark)").matches;
  const grille = [69.5, 73, 76.5]
    .map((y) => `<rect x="42" y="${y}" width="16" height="1.9" rx=".95" fill="#08071A" opacity=".75"/><rect x="42.5" y="${y + 1.9}" width="15" height=".5" fill="#fff" opacity=".14"/>`)
    .join("");
  document.getElementById("robot").innerHTML = `<svg width="52" height="51" viewBox="8 6 84 82" aria-hidden="true">
 <rect x="48.2" y="17" width="3.6" height="13" fill="url(#mG)"/><circle cx="50" cy="15" r="5" fill="url(#${v})"/>
 <path d="M18.4 46H15.5a3.5 3.5 0 0 0-3.5 3.5V58.5a3.5 3.5 0 0 0 3.5 3.5H18.4Z" fill="url(#${v})"/>
 <path d="M81.6 46H84.5a3.5 3.5 0 0 1 3.5 3.5V58.5a3.5 3.5 0 0 1-3.5 3.5H81.6Z" fill="url(#${v})"/>
 <rect x="18" y="28" width="64" height="55" rx="18" fill="url(#${dark ? "hD" : "hL"})"/>
 <g clip-path="url(#hc)"><rect x="10" y="28" width="80" height="20" fill="#fff" opacity="${dark ? 0.12 : 0.2}"/><rect x="10" y="46" width="80" height="16" fill="url(#${v})"/></g>
 <circle cx="50" cy="54" r="13.5" fill="url(#mG)"/><circle cx="50" cy="54" r="10.9" fill="#000"/><circle cx="50" cy="54" r="10.2" fill="url(#gG)"/>
 <circle cx="50" cy="54" r="7.4" fill="none" stroke="#5a6488" stroke-width=".6" stroke-dasharray="3 2"/><circle cx="50" cy="54" r="5.6" fill="none" stroke="#3a4262" stroke-width=".6"/>
 ${led !== "x" ? `<circle cx="50" cy="54" r="7" fill="${COLORS[led]}" opacity=".28"/>` : ""}
 <circle cx="50" cy="54" r="3.3" fill="url(#l${led})"/>
 <ellipse cx="46" cy="50.5" rx="2.6" ry="1.5" fill="#fff" opacity=".55" transform="rotate(-30 46 50.5)"/>${grille}</svg>`;
}

const ask = (msg) => api.runtime.sendMessage(msg).catch(() => null);
const toTab = (tab, msg) => (tab ? api.tabs.sendMessage(tab.id, msg).catch(() => null) : Promise.resolve(null));

(async () => {
  const [tab] = await api.tabs.query({ active: true, currentWindow: true });
  // The page's own report has its site, for browsers that don't show the
  // popup the tab's address (Chrome without the "tabs" permission).
  let counts = await toTab(tab, { type: "getCounts" });
  let site = "";
  try {
    site = new URL(tab.url).hostname;
  } catch (_) {
    site = (counts && counts.site) || "";
  }
  document.getElementById("site").textContent = site;

  let st = (await ask({ type: "settings" })) || { error: "unreachable" };
  const offSites = ((await api.storage.local.get("offSites")).offSites || []).slice();
  document.getElementById("privacy").textContent = `Runs on this ${st.device || "computer"}. Page text never leaves it.`;

  const rescan = async () => {
    await toTab(tab, { type: "rescan" });
    setTimeout(showCounts, 1200);
  };
  const change = async (patch) => {
    st = (await ask({ type: "settings", set: patch })) || { ...st, ...patch };
    paint();
    rescan();
  };

  const siteOn = document.getElementById("site-on");
  siteOn.checked = !offSites.includes(site);
  siteOn.disabled = !site;
  siteOn.addEventListener("change", async () => {
    const i = offSites.indexOf(site);
    if (siteOn.checked && i >= 0) offSites.splice(i, 1);
    if (!siteOn.checked && i < 0) offSites.push(site);
    await api.storage.local.set({ offSites });
    rescan();
  });
  const drafts = document.getElementById("drafts");
  drafts.addEventListener("change", () => change({ drafts: drafts.checked }));
  const sens = document.querySelectorAll(".seg.sens button");
  sens.forEach((b) => b.addEventListener("click", () => change({ sensitivity: b.dataset.s })));

  // Marks: one color for every mark, and the model's flag as a line under
  // the text or a bar beside the paragraph: the app's own settings.
  const look = () => (st && st.look) || { color: null, style: "bar", hover: true };
  const markColor = () => look().color || PURPLE;
  const setLook = (patch) => change({ look: { ...look(), ...patch } });
  const swatches = document.querySelectorAll(".swatches button[data-c]");
  const custom = document.getElementById("mark-custom");
  swatches.forEach((b) => b.addEventListener("click", () => setLook({ color: b.dataset.c || null })));
  custom.addEventListener("change", () => {
    const c = /^#[0-9a-f]{6}$/i.test(custom.value) ? custom.value.toLowerCase() : null;
    setLook({ color: c === PURPLE.toLowerCase() ? null : c });
  });
  const styleSeg = document.querySelectorAll(".seg.style button");
  styleSeg.forEach((b) => b.addEventListener("click", () => setLook({ style: b.dataset.m })));
  // The "why" card on hover; off, a click on a mark (or its bar) opens it.
  const hoverCards = document.getElementById("hover-cards");
  hoverCards.addEventListener("change", () => setLook({ hover: hoverCards.checked }));
  // Experimental: name the AI family on the why card. Only apps that can
  // (Mac and Windows) send "family", so the row stays hidden elsewhere.
  const familyRow = document.getElementById("family-row");
  const familyNames = document.getElementById("family-names");
  familyNames.addEventListener("change", () => change({ family: familyNames.checked }));

  function paint() {
    const off = !!(st && st.error);
    for (const el of document.querySelectorAll(".app-setting")) el.classList.toggle("disabled", off);
    drafts.checked = !!(st && st.drafts !== false);
    drafts.disabled = off;
    hoverCards.checked = look().hover !== false;
    hoverCards.disabled = off;
    familyRow.hidden = !(st && typeof st.family === "boolean");
    familyNames.checked = !!(st && st.family);
    familyNames.disabled = off;
    sens.forEach((b) => {
      b.setAttribute("aria-checked", String(b.dataset.s === ((st && st.sensitivity) || "normal")));
      b.disabled = off;
    });
    const c = (look().color || "").toLowerCase();
    let preset = false;
    swatches.forEach((b) => {
      const on = (b.dataset.c || "") === c;
      preset ||= on;
      b.setAttribute("aria-checked", String(on));
      b.disabled = off;
    });
    custom.parentElement.setAttribute("aria-checked", String(!preset));
    custom.value = markColor().toLowerCase();
    custom.disabled = off;
    styleSeg.forEach((b) => {
      b.setAttribute("aria-checked", String(b.dataset.m === look().style));
      b.disabled = off;
    });
  }
  paint();

  const openApp = document.getElementById("open-app");
  const getApp = document.getElementById("get-app");
  openApp.addEventListener("click", async () => {
    await ask({ type: "openApp" });
    setTimeout(async () => {
      st = (await ask({ type: "settings" })) || st;
      paint();
      rescan();
    }, 1500);
  });

  async function showCounts() {
    const c = (await toTab(tab, { type: "getCounts" })) || (tab && (await ask({ type: "tabCounts", tabId: tab.id })));
    const head = document.getElementById("headline");
    const detail = document.getElementById("detail");
    detail.textContent = "";
    openApp.hidden = true;
    getApp.hidden = true;
    robot("x");
    showItems([]);
    if (st && st.error) {
      head.textContent = "Can't reach the Tells app";
      // Chrome can't start the app; without it (a store install on a
      // computer that never had Tells) the extension does nothing, so
      // point to the download.
      const desktop = !st.canOpen && st.device !== "iPhone";
      detail.textContent = st.canOpen
        ? "Open Tells to check this page."
        : desktop
          ? "This extension needs the free Tells app for Mac or Windows. Is it installed and running?"
          : "Is Tells running?";
      openApp.hidden = !st.canOpen;
      getApp.hidden = !desktop;
      return;
    }
    if (!siteOn.checked) {
      head.textContent = "Tells is off on this site";
      return;
    }
    if (st && st.paused) {
      head.textContent = "Tells is paused";
      detail.textContent = "Resume it from the Tells menu.";
      return;
    }
    if (!c) {
      head.textContent = site ? "Nothing checked on this page yet" : "Tells can't read this page";
      return;
    }
    if (c.off) {
      head.textContent = c.off === "paused" ? "Tells is paused here" : "Can't reach the Tells app";
      return;
    }
    const paras = c.paragraphs || 0;
    const styled = c.styled || 0;
    const models = c.models || 0;
    const marks = c.flagged || 0;
    const v = paras === 0 ? "x" : models > 0 ? "r" : styled > 0 || marks > 0 ? "o" : "b";
    robot(v);
    head.textContent =
      paras === 0 ? "No readable text on this page" : { r: "Likely AI on this page", o: "Some tells on this page", b: "Reads human" }[v];
    const marked = c.marked != null ? c.marked : Math.max(styled, models);
    // One count people can read: paragraphs flagged (and how many likely),
    // then phrases only if any. No score.
    const parts = [];
    if (paras > 0) parts.push(`${marked} of ${paras} paragraph${paras === 1 ? "" : "s"} flagged` + (models > 0 ? `, ${models} likely` : ""));
    if (marks > 0) parts.push(`${marks} AI-typical phrase${marks === 1 ? "" : "s"}`);
    detail.textContent = parts.join(" · ");
    showItems(c.items || []);
  }

  // Each flagged paragraph or phrase, with what tipped it. Click one to
  // jump to it on the page with its card open.
  function showItems(items) {
    const list = document.getElementById("flagged");
    const cap = document.getElementById("flagged-cap");
    list.textContent = "";
    list.hidden = cap.hidden = items.length === 0;
    // One family, as the marks: the model and strong phrases in the marks'
    // color, medium phrases a softer one, mild phrases and style gray.
    const col = (l) => (l === "model" || l === "high" ? markColor() : l === "medium" ? (look().color ? look().color + "99" : "#B094E2") : "#8A8799");
    for (const it of items) {
      const row = document.createElement("div");
      row.className = "item";
      row.style.setProperty("--c", col(it.level));
      const led = document.createElement("span");
      led.className = "led";
      const body = document.createElement("div");
      body.className = "body";
      const q = document.createElement("div");
      q.className = "quote";
      q.textContent = it.text;
      const t = document.createElement("span");
      t.className = "title";
      t.textContent = it.title;
      const ul = document.createElement("ul");
      for (const r of it.reasons || []) {
        const li = document.createElement("li");
        const lab = document.createElement("span");
        lab.textContent = r.label;
        li.append(lab);
        if (r.pct != null) {
          const p = document.createElement("em");
          p.textContent = r.pct + "%";
          li.append(p);
        }
        ul.append(li);
      }
      body.append(q, t, ul);
      const go = document.createElement("span");
      go.className = "go";
      go.textContent = "›";
      row.append(led, body, go);
      row.addEventListener("click", async () => {
        await toTab(tab, { type: "reveal", kind: it.kind, i: it.i });
        window.close();
      });
      list.append(row);
    }
  }

  showCounts();
})();
