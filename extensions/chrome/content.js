// Tells content script: finds the text on screen (plus a screen above and
// below), asks the Tells app (via background.js and native messaging) which
// phrases are flagged, and underlines them with the CSS Custom Highlight
// API, so the underlines are part of the page's own rendering and scroll,
// wrap and reflow with the text. Text fields get a mirrored overlay.
// Paragraphs the model flags get a purple line under their text (solid:
// likely AI, dotted: possibly), or a bar beside them when the Tells
// settings say "Bar on the left"; the color picked there is used for every
// mark (the host sends both with each reply). Style signals have no mark of their own: the
// app lists them on the card. Hovering lists the reasons.
// Page text only ever goes to the local Tells host; nothing is stored.

(() => {
  if (window.top !== window || !("highlights" in CSS)) return;

  // An older copy of this script may still be here: the extension was
  // reloaded or updated and the new one injected into open tabs. Retire it
  // (and anything it left on the page) so this one takes over.
  try {
    if (typeof window.__tellsRetire === "function") window.__tellsRetire();
  } catch (_) {}
  for (const id of ["tells-ui-host", "tells-look"]) document.getElementById(id)?.remove();
  window.__tellsRetire = retire;

  const SEVERITIES = ["low", "medium", "high"];
  // BEGIN shared reader (extensions/shared/reader.js, copied by scripts/sync-extensions.mjs)
  // How Tells reads a web page into texts: one per block (a paragraph, a
  // list item, a cell, a message), as the person sees them. The browser
  // extensions (content.js) and the iPhone's "Check with Tells" on a page
  // (ios/Action/Preprocess.js) both read pages with this, so the same page
  // gives the same texts, and the same verdicts, everywhere.
  // Edit it here, then run node scripts/sync-extensions.mjs, which copies
  // it into both.
  var TellsReader = (function () {
    var SKIP_SELECTOR =
      "script,style,noscript,textarea,input,select,option,svg,canvas,template,code,pre,[aria-hidden='true'],[contenteditable='false'] *";
    var BLOCK_TAGS = new Set([
      "P", "DIV", "LI", "TD", "TH", "H1", "H2", "H3", "H4", "H5", "H6", "BLOCKQUOTE", "SECTION",
      "ARTICLE", "DD", "DT", "FIGCAPTION", "SUMMARY", "LABEL", "MAIN", "ASIDE", "HEADER", "FOOTER",
      "NAV", "BODY", "UL", "OL", "FORM", "DETAILS", "DIALOG", "CAPTION", "ADDRESS", "TABLE", "TR",
    ]);

    function blockOf(node) {
      var e = node.parentElement;
      while (e && !BLOCK_TAGS.has(e.tagName)) {
        // The root of an editable region is its own paragraph container.
        if (e.isContentEditable && !(e.parentElement && e.parentElement.isContentEditable)) break;
        e = e.parentElement;
      }
      return e || document.body;
    }

    /** Whether two neighboring text nodes (in different elements, with no
     *  space between their text) are drawn apart: a name and a time in
     *  separate boxes, a bold label spaced off by CSS. Then the text gets a
     *  space there, as a person reads it. */
    function drawnApart(a, b) {
      try {
        var r = document.createRange();
        r.setStart(a, a.nodeValue.length - 1);
        r.setEnd(a, a.nodeValue.length);
        var ra = r.getBoundingClientRect();
        r.setStart(b, 0);
        r.setEnd(b, 1);
        var rb = r.getBoundingClientRect();
        if (!ra.height || !rb.height) return false;
        var sameLine = rb.top < ra.bottom - ra.height / 2 && rb.bottom > ra.top + ra.height / 2;
        // Another line with no break between the words: separate boxes.
        if (!sameLine) return true;
        return rb.left - ra.right > Math.max(1.5, Math.min(ra.height, rb.height) * 0.1);
      } catch (_) {
        return false;
      }
    }

    /** Blocks of text under `root`, in page order: [{el, text, parts}],
     *  where parts are the text nodes and their offsets in `text`. A line
     *  break (<br>) is a newline, as the person sees it; other line breaks
     *  in the HTML source are spaces unless the block keeps them.
     *  `keep(textNode)` leaves a node out when false; `skip` is a selector
     *  of more parts to leave out; reading stops after `maxNodes` text
     *  nodes or `maxChars` characters. */
    function read(root, keep, opts) {
      opts = opts || {};
      var skip = SKIP_SELECTOR + (opts.skip ? "," + opts.skip : "");
      var maxNodes = opts.maxNodes || 6000;
      var maxChars = opts.maxChars || 300000;
      var blocks = new Map();
      var total = 0;
      var count = 0;
      var walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT, {
        acceptNode: function (n) {
          if (n.nodeType === 1) {
            if (n.closest(skip)) return NodeFilter.FILTER_REJECT;
            return n.tagName === "BR" ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP;
          }
          var p = n.parentElement;
          if (!p || p.closest(skip)) return NodeFilter.FILTER_REJECT;
          return n.nodeValue.trim() ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP;
        },
      });
      var entryOf = function (n) {
        var b = blockOf(n);
        var entry = blocks.get(b);
        if (!entry) {
          entry = { el: b, text: "", parts: [], pre: null, last: null };
          blocks.set(b, entry);
        }
        return entry;
      };
      var n;
      while ((n = walker.nextNode()) && count < maxNodes && total < maxChars) {
        if (n.nodeType === 1) {
          // A line break ends a line of the block it's in.
          var e = blocks.get(blockOf(n));
          if (e && e.text) {
            e.text += "\n";
            e.last = null;
          }
          continue;
        }
        count++;
        if (!keep(n)) continue;
        var entry = entryOf(n);
        var v = n.nodeValue;
        // Source line breaks are spaces (same length, so offsets line up).
        if (/[\r\n]/.test(v)) {
          if (entry.pre === null) entry.pre = getComputedStyle(entry.el).whiteSpace.startsWith("pre");
          if (!entry.pre) v = v.replace(/[\r\n]/g, " ");
        }
        if (entry.last && /\S$/.test(entry.text) && /^\S/.test(v) && entry.last.parentElement !== n.parentElement && drawnApart(entry.last, n)) {
          entry.text += " ";
        }
        entry.parts.push({ node: n, start: entry.text.length });
        entry.text += v;
        entry.last = n;
        total += v.length;
      }
      var out = [];
      blocks.forEach(function (b) {
        // Trailing line breaks (a <br> at the end) say nothing.
        b.text = b.text.replace(/\n+$/, "");
        if (!b.text.trim()) return;
        out.push({ el: b.el, text: b.text, parts: b.parts });
      });
      return out;
    }

    return { read: read, blockOf: blockOf, SKIP_SELECTOR: SKIP_SELECTOR, BLOCK_TAGS: BLOCK_TAGS };
  })();
  // END shared reader

  const highlights = {};
  for (const s of SEVERITIES) {
    highlights[s] = new Highlight();
    CSS.highlights.set("tells-" + s, highlights[s]);
  }
  // The model's line under a whole paragraph, below any phrase underline.
  const modelLines = { solid: new Highlight(), dotted: new Highlight() };
  for (const k of ["solid", "dotted"]) {
    modelLines[k].priority = -1;
    CSS.highlights.set("tells-model-" + k, modelLines[k]);
  }

  // ---------------------------------------------------------------- look

  /** The marks' look from the Tells settings: color (null: the purple,
   *  lighter in dark mode), style ("bar", the default, or "underline"), and whether the
   *  "why" card opens on hover (off: a click on the mark opens it). */
  let look = { color: null, style: "bar", hover: true };
  const darkScheme = matchMedia("(prefers-color-scheme: dark)");
  /** No hover at all (Safari on the iPhone): a tap opens a mark's card. */
  const touchOnly = matchMedia("(hover: none)");
  let lookKey = "";

  /** A color mixed toward `to` (0..255) by `t`, as "#rrggbb". */
  function mix(hex, to, t) {
    const n = parseInt(hex.slice(1), 16);
    const ch = (v) => Math.round(v + (to - v) * t).toString(16).padStart(2, "0");
    return "#" + ch(n >> 16) + ch((n >> 8) & 255) + ch(n & 255);
  }

  /** Follow the look a host reply carries: recolor every mark and card,
   *  and redraw the model's flags in the new style. */
  function setLook(l) {
    if (!l) return;
    const color = typeof l.color === "string" && /^#[0-9a-f]{6}$/i.test(l.color) ? l.color.toLowerCase() : null;
    const next = { color, style: l.style === "underline" ? "underline" : "bar", hover: l.hover !== false };
    const key = next.color + "|" + next.style + "|" + next.hover;
    if (key === lookKey) return;
    if (!next.hover && look.hover) hideTip();
    const restyle = next.style !== look.style;
    look = next;
    lookKey = key;
    // Page highlights: their default colors are in content.css.
    let el = document.getElementById("tells-look");
    if (color) {
      if (!el) {
        el = document.createElement("style");
        el.id = "tells-look";
        // Outside <body>: the page-change observer doesn't see it.
        document.documentElement.append(el);
      }
      el.textContent =
        "::highlight(tells-high),::highlight(tells-medium),::highlight(tells-model-solid),::highlight(tells-model-dotted)" +
        `{text-decoration-color:${color} !important}`;
    } else if (el) {
      el.remove();
    }
    applyLookToUi();
    // Redraw the model's flags on any change, color too: fresh bars pick
    // up the new color (and the new style) for sure.
    showModelMarks();
  }

  /** Card, chip, bar and mirror colors follow the look through CSS
   *  variables, set by a style sheet of their own in the UI's shadow root
   *  (after the defaults, so it wins). A sheet and not the host element's
   *  inline style: Safari doesn't pass a host's changed inline variables
   *  on to the shadow root's elements, so on the iPhone the bars kept their
   *  old color. Changing a sheet restyles the whole shadow root. */
  function applyLookToUi() {
    if (!shadow) return;
    let el = shadow.getElementById("tells-look-vars");
    if (!el) {
      el = document.createElement("style");
      el.id = "tells-look-vars";
      shadow.append(el);
    }
    const c = look.color;
    el.textContent = c
      ? `:host{--tm:${c};--tc:${c};--tm-soft:${mix(c, 255, 0.45)}}` +
        `@media (prefers-color-scheme: dark){:host{--tm-soft:${mix(c, 0x2b, 0.43)}}}`
      : "";
  }

  /** Flagged spans currently shown: {range, name, why, severity}. */
  let spans = [];
  /** Style-flagged paragraphs currently shown: {range, name, why, el}. */
  let bars = [];
  let generation = 0;

  // ---------------------------------------------------------------- reading

  /** Paragraphs of visible text (plus a screen of margin): [{text, parts}]
   *  where parts are the text nodes and their offsets in `text`. */
  function collect() {
    const top = -innerHeight;
    const bottom = innerHeight * 2;
    const rectCache = new Map();
    const shown = (n) => {
      const parent = n.parentElement;
      let r = rectCache.get(parent);
      if (!r) {
        r = parent.getBoundingClientRect();
        rectCache.set(parent, r);
      }
      if (r.bottom < top || r.top > bottom || (r.width === 0 && r.height === 0)) return false;
      // Screen-reader-only text (a 1x1 box with its overflow hidden) is
      // never drawn: don't score it or count it.
      return r.width > 1.5 && r.height > 1.5;
    };
    return TellsReader.read(document.body, shown, { skip: "#tells-ui-host" });
  }

  /** (node, offset) for a UTF-16 offset into a paragraph's text. */
  function locate(parts, offset, isEnd) {
    let lo = 0;
    let hi = parts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      const p = parts[mid];
      if (p.start < offset || (!isEnd && p.start === offset)) lo = mid;
      else hi = mid - 1;
    }
    const p = parts[lo];
    return { node: p.node, offset: Math.min(offset - p.start, p.node.nodeValue.length) };
  }

  // ---------------------------------------------------------------- scanning

  function ask(texts) {
    return new Promise((resolve) => {
      try {
        chrome.runtime.sendMessage({ type: "scan", texts }, (reply) => {
          if (chrome.runtime.lastError) return resolve({ error: chrome.runtime.lastError.message });
          if (reply && reply.look) setLook(reply.look);
          resolve(reply || { error: "no reply" });
        });
      } catch (e) {
        resolve({ error: String(e) }); // extension reloaded underneath us
      }
    });
  }

  async function scan() {
    const gen = ++generation;
    const blocks = collect();
    const reply = blocks.length ? await ask(blocks.map((b) => b.text)) : { results: [] };
    if (gen !== generation) return; // a newer scan started meanwhile
    const next = [];
    const nextBars = [];
    if (!reply.error && !reply.paused) {
      const cards = reply.cards || [];
      (reply.paragraphs || []).forEach((found, i) => {
        const b = blocks[i];
        for (const p of found || []) {
          try {
            const a = locate(b.parts, p.start, false);
            const z = locate(b.parts, p.end, true);
            const range = new Range();
            range.setStart(a.node, a.offset);
            range.setEnd(z.node, z.offset);
            nextBars.push({ range, name: p.name, why: p.why, kind: p.kind, severity: p.severity, line: p.line, el: null, card: cards[i] || null });
          } catch (_) {}
        }
      });
      (reply.results || []).forEach((found, i) => {
        const b = blocks[i];
        for (const s of found || []) {
          try {
            const a = locate(b.parts, s.start, false);
            const z = locate(b.parts, s.end, true);
            const range = new Range();
            range.setStart(a.node, a.offset);
            range.setEnd(z.node, z.offset);
            next.push({ range, name: s.name, why: s.why, severity: s.severity, card: cards[i] || null });
          } catch (_) {
            // Text changed between reading and the reply; next scan fixes it.
          }
        }
      });
    }
    // The box the draft chip checks gets no underlines or bars: the chip
    // covers it. As in the Tells app.
    const inChip = (x) => chipChecks(x.range.startContainer);
    spans = next.filter((x) => !inChip(x));
    bars = nextBars.filter((x) => !inChip(x));
    // Counts, as on the iPhone: flagged paragraphs (each text's card once),
    // how many the model calls likely, and the worst verdict. No score.
    const flaggedCards = (reply.cards || []).filter(Boolean);
    const RANK = { human: 0, tells: 1, ai: 2 };
    let verdict = "human";
    for (const c of flaggedCards) if ((RANK[c.verdict] || 0) > RANK[verdict]) verdict = c.verdict;
    const off = reply.error || reply.paused;
    report({
      paragraphs: blocks.length,
      marked: off ? 0 : flaggedCards.length,
      likely: off ? 0 : flaggedCards.filter((c) => c.line === "solid").length,
      verdict,
      flagged: spans.length,
      styled: bars.length,
      models: bars.filter((b) => b.kind === "model" && b.line === "solid").length,
      items: flaggedItems(),
      color: look.color,
      dark: darkScheme.matches,
      off: reply.error ? "unreachable" : reply.paused ? "paused" : "",
    });
    showModelMarks();
    for (const s of SEVERITIES) highlights[s].clear();
    for (const s of spans) (highlights[s.severity] || highlights.medium).add(s.range);
    updateField();
  }

  let lastReport = null;
  function report(counts) {
    lastReport = counts;
    try {
      chrome.runtime.sendMessage({ type: "counts", ...counts }, () => void chrome.runtime.lastError);
    } catch (_) {}
  }

  let timer = 0;
  function scheduleScan(ms) {
    if (orphaned()) return;
    clearTimeout(timer);
    timer = setTimeout(scan, ms);
  }

  // ---------------------------------------------------------------- margin bars

  /** The model's flags in the current style: lines under the text
   *  (highlights), or bars beside the paragraphs. */
  function showModelMarks() {
    for (const k in modelLines) modelLines[k].clear();
    if (look.style !== "bar") {
      for (const b of bars) if (b.kind === "model") modelLines[b.line === "solid" ? "solid" : "dotted"].add(b.range);
    }
    drawBars();
  }

  /** In the "Bar on the left" style, one bar per paragraph the model flags,
   *  left of its text, at page coordinates so it scrolls with the page
   *  (solid when likely AI, dotted when possibly). Style signals have no
   *  bar: they are reasons on the card. */
  function drawBars() {
    if (!bars.length && !barLayer) return;
    ensureUi();
    barLayer.textContent = "";
    barLayer.hidden = false;
    for (const b of bars) {
      b.el = null;
      if (b.kind !== "model" || look.style !== "bar") continue;
      let left = Infinity;
      let top = Infinity;
      let bottom = -Infinity;
      for (const r of b.range.getClientRects()) {
        if (r.width === 0 || r.height === 0) continue;
        left = Math.min(left, r.left);
        top = Math.min(top, r.top);
        bottom = Math.max(bottom, r.bottom);
      }
      // Keep the bar inside any scrolling box the paragraph is in.
      let box = b.range.commonAncestorContainer;
      for (box = box.nodeType === 1 ? box : box.parentElement; box && box !== document.body; box = box.parentElement) {
        if (getComputedStyle(box).overflowY === "visible") continue;
        const r = box.getBoundingClientRect();
        top = Math.max(top, r.top);
        bottom = Math.min(bottom, r.bottom);
      }
      if (!isFinite(left) || bottom <= top) continue;
      const el = document.createElement("div");
      el.className = "bar " + (b.line === "solid" ? "solid" : "dotted");
      el.style.left = Math.max(1, left - 9) + scrollX + "px";
      el.style.top = top + scrollY + "px";
      el.style.height = bottom - top + "px";
      barLayer.append(el);
      b.el = el;
    }
  }

  /** The bar under a point. A finger gets a wider target, mostly on the
   *  margin side, that still stops short of the paragraph's text. */
  function barAt(x, y) {
    const out = touchOnly.matches ? 12 : 6;
    const inward = touchOnly.matches ? 5 : 6;
    const pad = touchOnly.matches ? 4 : 0;
    for (const b of bars) {
      if (!b.el) continue;
      const r = b.el.getBoundingClientRect();
      if (x >= r.left - out && x <= r.right + inward && y >= r.top - pad && y <= r.bottom + pad) return b;
    }
    return null;
  }

  // Bars are placed on the page, so they follow page scrolling by
  // themselves. Text inside a scrolling box moves without them: hide the
  // bars until the rescan puts them back.
  addEventListener(
    "scroll",
    (e) => {
      if (barLayer && e.target !== document && bars.length) barLayer.hidden = true;
    },
    { passive: true, capture: true },
  );

  // Page edits, typing, scrolling new text into the margin.
  const pageWatch = new MutationObserver((records) => {
    if (records.every((r) => uiHost && uiHost.contains(r.target))) return;
    scheduleScan(400);
  });
  pageWatch.observe(document.body, { childList: true, characterData: true, subtree: true });
  addEventListener("input", () => scheduleScan(300), true);
  addEventListener("scroll", () => scheduleScan(300), { passive: true, capture: true });
  addEventListener("resize", () => scheduleScan(300));
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") scheduleScan(50);
  });

  // The toolbar robot follows the color scheme (light or dark ink); the
  // background script can't see it, so tell it when it flips.
  darkScheme.addEventListener("change", () => {
    try {
      chrome.runtime.sendMessage({ type: "theme", dark: darkScheme.matches, color: look.color }, () => void chrome.runtime.lastError);
    } catch (_) {}
  });

  // While visible, keep the host alive so the Tells app knows the
  // extension is covering this browser (it then draws nothing over it).
  const pinger = setInterval(() => {
    if (orphaned() || document.visibilityState !== "visible") return;
    try {
      chrome.runtime.sendMessage({ type: "ping" }, () => void chrome.runtime.lastError);
    } catch (_) {}
  }, 5000);

  // ---------------------------------------------------------------- retiring

  /** This copy lost its extension (reloaded or updated): stop and clean up.
   *  A fresh copy is injected into open tabs by the background script. */
  let retired = false;
  function orphaned() {
    let gone = retired;
    try {
      gone = gone || !chrome.runtime || !chrome.runtime.id;
    } catch (_) {
      gone = true;
    }
    if (gone) retire();
    return gone;
  }
  function retire() {
    if (retired) return;
    retired = true;
    if (window.__tellsRetire === retire) window.__tellsRetire = null;
    try {
      clearTimeout(timer);
      clearTimeout(draftTimer);
      clearInterval(pinger);
      pageWatch.disconnect();
      for (const h of [...Object.values(highlights), ...Object.values(modelLines)]) h.clear();
      if (uiHost) uiHost.remove();
      document.getElementById("tells-look")?.remove();
    } catch (_) {}
  }

  // What was flagged, for the toolbar sheet's list: each flagged paragraph,
  // then phrases outside them, with the reasons its card gives. Kept in
  // the extension's memory only, for this tab.
  function flaggedItems() {
    const excerpt = (r) => {
      const t = r.toString().replace(/\s+/g, " ").trim();
      return t.length > 140 ? t.slice(0, 139) + "…" : t;
    };
    const reasons = (x) =>
      x.card && x.card.items && x.card.items.length
        ? x.card.items.slice(0, 3).map((it) => ({ label: it.label, pct: x.card.items.length > 1 ? it.pct : null, color: it.color }))
        : [{ label: x.why, pct: null, color: x.severity || "medium" }];
    const out = bars.map((b, i) => ({
      kind: "bar",
      i,
      text: excerpt(b.range),
      level: b.kind === "model" ? "model" : "style",
      line: b.kind === "model" ? b.line || "dotted" : null,
      title: (b.card && b.card.title) || b.name,
      reasons: reasons(b),
    }));
    spans.forEach((s, i) => {
      if (bars.some((b) => b.range.intersectsNode(s.range.startContainer))) return;
      out.push({ kind: "span", i, text: excerpt(s.range), level: s.severity, title: s.name, reasons: reasons(s) });
    });
    return out.slice(0, 30);
  }

  // The sheet asked to show one: scroll to it and open its card.
  function reveal(kind, i) {
    const x = (kind === "bar" ? bars : spans)[i];
    if (!x) return;
    const el = x.range.startContainer.nodeType === 1 ? x.range.startContainer : x.range.startContainer.parentElement;
    if (el) el.scrollIntoView({ block: "center" });
    setTimeout(() => {
      const r = x.range.getBoundingClientRect();
      if (!x.card) return;
      showCard(x.card, r.left + 12, r.bottom);
      opened = x;
    }, 200);
  }
  try {
    chrome.runtime.onMessage.addListener((msg) => {
      if (msg && msg.type === "reveal") reveal(msg.kind, msg.i);
    });
    // The toolbar sheet asks the page itself, since the background page
    // may have been unloaded and lost its copy.
    chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
      if (msg && msg.type === "getCounts") {
        sendResponse(lastReport && { ...lastReport, site: location.hostname });
        return false;
      }
    });
    // The toolbar sheet changed a setting: check the page again.
    chrome.runtime.onMessage.addListener((msg) => {
      if (msg && msg.type === "rescan") {
        askDraft("").then(noteDrafts);
        scheduleScan(0);
        scheduleDraft(0);
      }
    });
  } catch (_) {}

  // ---------------------------------------------------------------- text fields

  // Highlights can't reach inside <textarea>/<input>, so the focused field
  // gets a transparent mirror with the same text and layout, laid over it,
  // in which flagged phrases carry the underline.
  let uiHost = null;
  let shadow = null;
  let mirror = null;
  let tip = null;
  let barLayer = null;
  let chip = null;
  let dcard = null; // the draft chip's card
  let card = null; // the hover "why" card
  let cardTimer = 0;

  function ensureUi() {
    if (uiHost) return;
    uiHost = document.createElement("div");
    uiHost.id = "tells-ui-host";
    uiHost.style.cssText = "position:absolute;top:0;left:0;width:0;height:0;z-index:2147483647;pointer-events:none;";
    shadow = uiHost.attachShadow({ mode: "closed" });
    shadow.innerHTML = `<style>
      .mirror{position:absolute;overflow:hidden;color:transparent;pointer-events:none;white-space:pre-wrap;word-wrap:break-word;box-sizing:border-box;}
      :host{--tm:#6D3FC0;--tm-soft:#B094E2;color-scheme:light dark} @media (prefers-color-scheme: dark){:host{--tm:#B990F0;--tm-soft:#7C63A6}}
      .mirror span{text-decoration:underline wavy;text-decoration-thickness:1.5px;text-underline-offset:3px;text-decoration-color:var(--tm)}
      .mirror span.medium{text-decoration-style:dotted;text-decoration-thickness:2px} .mirror span.low{text-decoration:none}
      .tip{position:fixed;max-width:300px;padding:8px 10px;border-radius:8px;background:Canvas;color:CanvasText;
           font:12px/1.4 -apple-system,system-ui,sans-serif;box-shadow:0 4px 16px rgb(0 0 0 / .25);border:0.5px solid rgb(128 128 128 / .4);}
      .tip b{display:block;margin-bottom:2px} .tip span{opacity:.75;white-space:pre-line}
      .chip[hidden],.dcard[hidden],.card[hidden],.tip[hidden]{display:none}
      :host{--tc:#6D3FC0}
      .chip{position:absolute;display:flex;align-items:center;justify-content:center;gap:4px;height:20px;min-width:20px;box-sizing:border-box;padding:0 7px;border-radius:10px;border:0.5px solid currentColor;transition:opacity .18s ease;touch-action:none;
            font:600 12px/1 -apple-system,system-ui,sans-serif;white-space:nowrap;cursor:grab;pointer-events:auto;user-select:none;box-shadow:0 2px 8px rgb(0 0 0 / .18);}
      .chip i{width:8px;height:8px;border-radius:4px;background:currentColor;flex:none}
      .chip.dot{padding:0;width:20px} .chip.faded{opacity:.3} .chip.dragging{cursor:grabbing;transition:none;box-shadow:0 6px 18px rgb(0 0 0 / .25)}
      .chip.clean,.chip.low{background:#E0F7F2;color:#0D8C80}
      .chip.medium{background:color-mix(in srgb,var(--tc) 8%,white);color:color-mix(in srgb,var(--tc) 90%,black)}
      .chip.high{background:color-mix(in srgb,var(--tc) 15%,white);color:color-mix(in srgb,var(--tc) 70%,black)}
      .dcard{position:absolute;width:340px;box-sizing:border-box;padding:12px;border-radius:10px;background:Canvas;color:CanvasText;pointer-events:auto;
            font:12px/1.35 -apple-system,system-ui,sans-serif;box-shadow:0 8px 28px rgb(0 0 0 / .25);border:0.5px solid rgb(128 128 128 / .4);}
      .dcard h4{margin:0;font-size:13px;font-weight:700} .dcard .whole{opacity:.7;margin-top:4px}
      .dcard .ln{position:relative;padding-left:16px;margin-top:8px} .dcard .ln i{position:absolute;left:0;top:4px;width:8px;height:8px;border-radius:4px}
      .dcard .ln i.low{background:rgb(138 135 153)} .dcard .ln i.medium{background:var(--tm-soft)} .dcard .ln i.high{background:var(--tm)}
      .dcard .hint{opacity:.7;margin-top:1px} .dcard .foot{opacity:.45;font-size:11px;margin-top:10px}
      .card{position:fixed;width:min(330px,calc(100vw - 16px));box-sizing:border-box;padding:14px;border-radius:10px;background:Canvas;color:CanvasText;pointer-events:auto;
            font:12px/1.35 -apple-system,system-ui,sans-serif;box-shadow:0 8px 28px rgb(0 0 0 / .25);border:0.5px solid rgb(128 128 128 / .4);}
      .card h4{margin:0 0 6px;font-size:14px;font-weight:600}
      .card .track{height:8px;border-radius:4px;background:rgb(128 128 128 / .2);overflow:hidden} .card .track i{display:block;height:100%;border-radius:4px}
      .card .odds{opacity:.7;margin:0 0 8px} .card .family{font-weight:500;margin:0 0 8px} .card h4 .line{display:inline-block;width:28px;height:0;margin-left:10px;vertical-align:middle;border-bottom:2.5px solid var(--tm)}
      .card h4 .line.dotted{border-bottom:2px dotted var(--tm)}
      .card h4 .line.upright{width:3px;height:14px;border:0;background:var(--tm)} .card h4 .line.upright.dotted{background:repeating-linear-gradient(to bottom,var(--tm) 0 3px,transparent 3px 6px)}
      .card h5{margin:0 0 4px;font-size:12px;font-weight:600}
      .card .row{display:flex;align-items:center;gap:8px;margin-bottom:3px} .card .row b{width:8px;height:8px;border-radius:4px;flex:none}
      .card .row span{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap} .card .row em{font-style:normal;opacity:.7}
      .card .note{opacity:.7;font-size:11px;margin-top:4px} .card .pills{display:flex;flex-wrap:wrap;gap:6px;margin-top:10px}
      .card .pills span{font-size:11px;opacity:.75;background:rgb(128 128 128 / .18);border-radius:999px;padding:2px 8px}
      .c-low{background:rgb(138 135 153)} .c-medium{background:var(--tm-soft)} .c-high{background:var(--tm)} .c-style{background:rgb(138 135 153)} .c-model{background:var(--tm)}
      .bar{position:absolute;width:3px;background:var(--tm);pointer-events:none;} .bar.dotted{background:repeating-linear-gradient(to bottom,var(--tm) 0 3px,transparent 3px 6px)}
      @media (hover:none){.bar{pointer-events:auto;cursor:pointer;-webkit-tap-highlight-color:transparent}.bar::before{content:"";position:absolute;top:-4px;bottom:-4px;left:-12px;right:-5px}}
    </style><div class="bars"></div><div class="mirror" hidden></div><div class="tip" hidden><b></b><span></span></div><div class="chip" hidden><i></i><span></span></div><div class="dcard" hidden></div><div class="card" hidden></div>`;
    barLayer = shadow.querySelector(".bars");
    applyLookToUi();
    mirror = shadow.querySelector(".mirror");
    tip = shadow.querySelector(".tip");
    chip = shadow.querySelector(".chip");
    dcard = shadow.querySelector(".dcard");
    // Keep the caret in the box: the chip never takes focus.
    chip.addEventListener("mousedown", (e) => e.preventDefault());
    dcard.addEventListener("mousedown", (e) => e.preventDefault());
    chip.addEventListener("pointerdown", chipDown);
    chip.addEventListener("pointermove", chipMove);
    chip.addEventListener("pointerup", chipUp);
    chip.addEventListener("pointercancel", chipUp);
    chip.addEventListener("mouseenter", () => {
      chipHover = true;
      drawChip();
    });
    chip.addEventListener("mouseleave", () => {
      chipHover = false;
      drawChip();
    });
    card = shadow.querySelector(".card");
    card.addEventListener("mouseenter", () => clearTimeout(cardTimer));
    // A card opened by a click stays until the next click or a scroll.
    card.addEventListener("mouseleave", () => {
      if (look.hover && !touchOnly.matches) hideCardSoon();
    });
    document.documentElement.appendChild(uiHost);
  }

  function fieldAllowed(el) {
    if (!el) return false;
    if (el.tagName === "TEXTAREA") return !el.readOnly;
    if (el.tagName !== "INPUT") return false;
    const type = (el.type || "text").toLowerCase();
    if (!["text", "search", "email", "url", ""].includes(type)) return false; // never passwords
    const ac = (el.autocomplete || "").toLowerCase();
    return !(ac.startsWith("cc-") || ac === "one-time-code");
  }

  let fieldGen = 0;
  async function updateField() {
    const el = document.activeElement;
    if (!fieldAllowed(el) || !el.value.trim() || chipChecks(el)) {
      if (mirror) mirror.hidden = true;
      return;
    }
    const gen = ++fieldGen;
    const reply = await ask([el.value]);
    if (gen !== fieldGen || document.activeElement !== el || chipChecks(el)) return;
    ensureUi();
    const found = reply.error || reply.paused ? [] : (reply.results && reply.results[0]) || [];
    const fieldCard = (reply.cards && reply.cards[0]) || null;
    if (!found.length) {
      mirror.hidden = true;
      return;
    }
    const cs = getComputedStyle(el);
    for (const p of [
      "font", "letterSpacing", "wordSpacing", "lineHeight", "textTransform", "textIndent", "textAlign",
      "paddingTop", "paddingRight", "paddingBottom", "paddingLeft",
      "borderTopWidth", "borderRightWidth", "borderBottomWidth", "borderLeftWidth", "borderStyle", "tabSize",
    ]) mirror.style[p] = cs[p];
    mirror.style.borderColor = "transparent";
    mirror.style.whiteSpace = el.tagName === "INPUT" ? "pre" : "pre-wrap";
    // Rebuild the mirror text with flagged phrases wrapped.
    mirror.textContent = "";
    let at = 0;
    const v = el.value;
    for (const s of found.slice().sort((a, b) => a.start - b.start)) {
      if (s.start < at) continue;
      mirror.append(v.slice(at, s.start));
      const span = document.createElement("span");
      span.className = s.severity;
      span.textContent = v.slice(s.start, s.end);
      span.dataset.name = s.name;
      span.dataset.why = s.why;
      span._card = fieldCard;
      mirror.append(span);
      at = s.end;
    }
    mirror.append(v.slice(at) + "\n");
    mirror.hidden = false;
    placeMirror(el);
  }

  function placeMirror(el) {
    if (!mirror || mirror.hidden) return;
    const r = el.getBoundingClientRect();
    Object.assign(mirror.style, {
      left: r.left + scrollX + "px",
      top: r.top + scrollY + "px",
      width: r.width + "px",
      height: r.height + "px",
    });
    mirror.scrollTop = el.scrollTop;
    mirror.scrollLeft = el.scrollLeft;
  }

  document.addEventListener("focusin", () => updateField(), true);
  document.addEventListener("focusout", () => mirror && (mirror.hidden = true), true);
  document.addEventListener(
    "scroll",
    (e) => {
      if (e.target === document.activeElement) placeMirror(e.target);
    },
    true,
  );
  addEventListener("resize", () => placeMirror(document.activeElement));

  // ---------------------------------------------------------------- draft check

  // "Check my drafts": the box being typed in gets a small chip on a
  // corner with the draft's verdict from the Tells app: an aqua dot while
  // it reads as the person's own, the mark color with a count once lines
  // read as AI. Clicking it lists the lines, each
  // with a hint. It fades while keys are going, moves off the caret, and
  // can be dragged; the spot is remembered per site. Same look, wording
  // and placement rules (chip_spot.rs) as the chip Tells draws over native
  // apps. The draft is only read: nothing here changes it or touches the
  // page's Send button.

  let draft = null; // {el, verdict}
  let draftTimer = 0;
  let draftGen = 0;

  function draftBox() {
    let el = document.activeElement;
    if (!el || (uiHost && uiHost.contains(el))) return null;
    if (fieldAllowed(el)) {
      if (el.tagName === "INPUT" && (el.type || "").toLowerCase() === "search") return null;
      return { el, text: el.value };
    }
    if (!el.isContentEditable) return null;
    while (el.parentElement && el.parentElement.isContentEditable) el = el.parentElement;
    return { el, text: el.innerText || "" };
  }

  function askDraft(text) {
    return new Promise((resolve) => {
      try {
        chrome.runtime.sendMessage({ type: "draft", text }, (reply) => {
          if (chrome.runtime.lastError) return resolve({ error: chrome.runtime.lastError.message });
          if (reply && reply.look) setLook(reply.look);
          resolve(reply || { error: "no reply" });
        });
      } catch (e) {
        resolve({ error: String(e) });
      }
    });
  }

  function hideDraft() {
    draft = null;
    if (chip) chip.hidden = true;
    if (dcard) dcard.hidden = true;
  }

  // Only once the person types in the box: a box that merely has focus (an
  // editor's hidden input over a slide nobody is editing, or a reply box
  // clicked into) gets no chip. As in the Tells app.
  let typedIn = null;
  // "Check my drafts" is on in Tells (from its replies; null until one).
  let draftsOn = null;

  /** The draft chip checks the box this node is in: drafts on and the
   *  person typed in it (even while it's too short for the chip to show). */
  function chipChecks(node) {
    return !!(draftsOn && typedIn && typedIn.isConnected && (node === typedIn || typedIn.contains(node)));
  }

  function noteDrafts(reply) {
    if (reply.error) return;
    const on = reply.drafts === true && !reply.paused;
    if (on === draftsOn) return;
    draftsOn = on;
    // Marks in the box come or go with it.
    scheduleScan(0);
    updateField();
  }

  async function checkDraft() {
    const box = draftBox();
    if (!box || box.el !== typedIn || box.text.split(/\s+/).filter(Boolean).length < 8) {
      // Short draft: still learn whether the chip checks it.
      if (box && box.el === typedIn && draftsOn === null) noteDrafts(await askDraft(""));
      return hideDraft();
    }
    const gen = ++draftGen;
    const reply = await askDraft(box.text);
    noteDrafts(reply);
    if (gen !== draftGen) return;
    const b = draftBox();
    if (!b || b.el !== box.el || reply.error || reply.paused || !reply.draft) return hideDraft();
    ensureUi();
    draft = { el: box.el, verdict: reply.draft };
    chip.hidden = false;
    drawChip();
    if (!dcard.hidden) fillCard();
  }

  function scheduleDraft(ms) {
    if (orphaned()) return;
    clearTimeout(draftTimer);
    draftTimer = setTimeout(checkDraft, ms);
  }

  // ---- placement: the same rules as crates/slop-platform/src/chip_spot.rs
  const CHIP_H = 20, INSET = 6, INSIDE_MIN_H = 44, SNAP = 10;
  const defaultSpot = (b) =>
    b.h >= INSIDE_MIN_H ? { right: true, bottom: true, dx: INSET, dy: INSET } : { right: true, bottom: true, dx: 0, dy: -(CHIP_H + 4) };
  function spotOrigin(b, w, s) {
    let x = s.right ? b.x + b.w - s.dx - w : b.x + s.dx;
    let y = s.bottom ? b.y + b.h - s.dy - CHIP_H : b.y + s.dy;
    x = Math.min(Math.max(x, b.x - w - INSET), Math.max(b.x + b.w + INSET, b.x - w - INSET));
    y = Math.min(Math.max(y, b.y - CHIP_H - INSET), Math.max(b.y + b.h + INSET, b.y - CHIP_H - INSET));
    return [x, y];
  }
  const coversCaret = (x, y, w, c) =>
    x < c.x + Math.max(c.w, 1) + 4 && x + w > c.x - 4 && y < c.y + Math.max(c.h, 1) + 4 && y + CHIP_H > c.y - 4;
  function chipPlace(b, w, spot, caret) {
    const s = spot || defaultSpot(b);
    const at = spotOrigin(b, w, s);
    if (!caret || !coversCaret(at[0], at[1], w, caret)) return at;
    for (const alt of [{ ...s, bottom: !s.bottom }, { ...s, right: !s.right }, { ...s, right: !s.right, bottom: !s.bottom }]) {
      const p = spotOrigin(b, w, alt);
      if (!coversCaret(p[0], p[1], w, caret)) return p;
    }
    return at;
  }
  function spotFromDrop(b, r) {
    const right = r.x + r.w / 2 > b.x + b.w / 2, bottom = r.y + r.h / 2 > b.y + b.h / 2;
    let dx = right ? b.x + b.w - (r.x + r.w) : r.x - b.x;
    let dy = bottom ? b.y + b.h - (r.y + r.h) : r.y - b.y;
    const d = defaultSpot(b);
    if (right === d.right && bottom === d.bottom && Math.abs(dx - d.dx) <= SNAP && Math.abs(dy - d.dy) <= SNAP) return null;
    if (Math.abs(dx - INSET) <= SNAP) dx = INSET;
    if (Math.abs(dy - INSET) <= SNAP) dy = INSET;
    return { right, bottom, dx: Math.round(dx * 10) / 10, dy: Math.round(dy * 10) / 10 };
  }

  // Where the chip was dragged to on this site (chrome.storage, this
  // browser only): a corner of the box and an offset in from it.
  const SPOTS_KEY = "chipSpots";
  let chipSpot = null;
  try {
    chrome.storage.local.get(SPOTS_KEY, (r) => {
      chipSpot = ((r && r[SPOTS_KEY]) || {})[location.hostname] || null;
      drawChip();
    });
  } catch (e) {}
  function saveSpot(spot) {
    chipSpot = spot;
    try {
      chrome.storage.local.get(SPOTS_KEY, (r) => {
        const all = (r && r[SPOTS_KEY]) || {};
        if (spot) all[location.hostname] = spot;
        else delete all[location.hostname];
        const keys = Object.keys(all);
        if (keys.length > 200) delete all[keys[0]];
        chrome.storage.local.set({ [SPOTS_KEY]: all });
      });
    } catch (e) {}
  }

  let chipHover = false;
  let chipTyping = false;
  let typingTimer = 0;
  let chipDrag = null; // {sx, sy, x, y, moved}

  /** The caret in the draft box (viewport coordinates), when the page has
   *  a selection there. Text boxes (textarea, input) don't say. */
  function caretRect() {
    if (!draft || !draft.el.isContentEditable) return null;
    const sel = getSelection();
    if (!sel || !sel.rangeCount || !draft.el.contains(sel.focusNode)) return null;
    const r = document.createRange();
    try {
      r.setStart(sel.focusNode, sel.focusOffset);
    } catch (e) {
      return null;
    }
    const b = r.getClientRects()[0] || (sel.focusNode.nodeType === 1 ? sel.focusNode.getBoundingClientRect() : null);
    return b && b.height ? { x: b.left, y: b.top, w: b.width, h: b.height } : null;
  }

  function chipContent() {
    const v = draft.verdict;
    const ai = v.level === "medium" || v.level === "high";
    const text = ai && v.lines.length ? String(v.lines.length) : "";
    chip.className = "chip " + (v.level || "clean") + (text ? "" : " dot");
    const span = chip.querySelector("span");
    span.textContent = text;
    span.hidden = !text;
  }

  /** Content, opacity and place of the chip for the current state. */
  function drawChip() {
    if (!draft || !chip || chip.hidden) return;
    const dragging = !!(chipDrag && chipDrag.moved);
    // Always the dot (and count): the card, on click, says the rest.
    chipContent();
    chip.classList.toggle("faded", chipTyping && !chipHover && !chipDrag);
    chip.classList.toggle("dragging", dragging);
    if (chipDrag) return;
    placeChip();
  }

  function placeChip() {
    if (!draft || !chip || chip.hidden) return;
    // Placed in page coordinates under the UI host rather than fixed: on
    // phones the keyboard moves the visual viewport away from the layout
    // viewport, and fixed elements would land off the box.
    const r = draft.el.getBoundingClientRect();
    const vv = window.visualViewport;
    const vw = vv ? vv.width : innerWidth;
    const vh = vv ? vv.height : innerHeight;
    const top0 = Math.max(r.top, 0), left0 = Math.max(r.left, 0);
    const bottom = Math.min(r.bottom, vh);
    const right = Math.min(r.right, vw);
    if (bottom <= top0 || right <= left0) {
      chip.style.visibility = dcard.style.visibility = "hidden";
      return;
    }
    chip.style.visibility = dcard.style.visibility = "";
    const box = { x: left0, y: top0, w: right - left0, h: bottom - top0 };
    const w = chip.offsetWidth;
    let [left, top] = chipPlace(box, w, chipSpot, caretRect());
    left = Math.max(4, Math.min(left, vw - w - 4));
    top = Math.max(4, Math.min(top, vh - CHIP_H - 4));
    const o = uiHost.getBoundingClientRect();
    chip.style.left = left - o.left + "px";
    chip.style.top = top - o.top + "px";
    placeCard(left, top, w);
  }

  function placeCard(left, top, w) {
    if (dcard.hidden) return;
    const vv = window.visualViewport;
    const vw = vv ? vv.width : innerWidth;
    const o = uiHost.getBoundingClientRect();
    const h = dcard.offsetHeight;
    const cw = Math.min(340, vw - 8);
    dcard.style.width = cw + "px";
    dcard.style.left = Math.max(4, Math.min(left + w - cw, vw - cw - 4)) - o.left + "px";
    dcard.style.top = (top - 6 - h >= 4 ? top - 6 - h : top + CHIP_H + 6) - o.top + "px";
  }

  // A press on the chip: a click opens the card; past a few pixels it's a
  // drag, and where it lands is remembered for the site.
  function chipDown(e) {
    if (e.button !== 0) return;
    const r = chip.getBoundingClientRect();
    chipDrag = { sx: e.clientX, sy: e.clientY, x: r.left, y: r.top, moved: false };
    chip.setPointerCapture(e.pointerId);
  }
  function chipMove(e) {
    if (!chipDrag) return;
    const dx = e.clientX - chipDrag.sx, dy = e.clientY - chipDrag.sy;
    if (!chipDrag.moved && Math.hypot(dx, dy) < 4) return;
    if (!chipDrag.moved) {
      chipDrag.moved = true;
      dcard.hidden = true;
      drawChip();
    }
    const o = uiHost.getBoundingClientRect();
    chip.style.left = chipDrag.x + dx - o.left + "px";
    chip.style.top = chipDrag.y + dy - o.top + "px";
  }
  function chipUp(e) {
    if (!chipDrag) return;
    const moved = chipDrag.moved;
    chipDrag = null;
    if (moved && draft) {
      const r = draft.el.getBoundingClientRect();
      const vv = window.visualViewport;
      const vw = vv ? vv.width : innerWidth, vh = vv ? vv.height : innerHeight;
      const top0 = Math.max(r.top, 0), left0 = Math.max(r.left, 0);
      const box = { x: left0, y: top0, w: Math.min(r.right, vw) - left0, h: Math.min(r.bottom, vh) - top0 };
      const c = chip.getBoundingClientRect();
      saveSpot(spotFromDrop(box, { x: c.left, y: c.top, w: c.width, h: c.height }));
    } else if (e.type === "pointerup") {
      dcard.hidden = !dcard.hidden;
      if (!dcard.hidden) fillCard();
    }
    drawChip();
  }

  function fillCard() {
    if (!draft) return;
    const v = draft.verdict;
    dcard.textContent = "";
    const add = (tag, cls, text, parent = dcard) => {
      const e = document.createElement(tag);
      if (cls) e.className = cls;
      if (text != null) e.textContent = text;
      parent.append(e);
      return e;
    };
    add("h4", "", v.lines.length || v.whole ? "Before you send" : "Nothing here reads as AI");
    if (v.whole) add("div", "whole", "The draft as a whole reads like AI writing. " + v.whole);
    for (const l of v.lines) {
      const ln = add("div", "ln");
      add("i", l.severity, null, ln);
      add("div", "", "\u201c" + l.quote + "\u201d", ln);
      add("div", "hint", l.hint, ln);
    }
    add("div", "foot", "Tells only reads your draft. It never changes it.");
    dcard.hidden = false;
    drawChip();
  }

  document.addEventListener(
    "focusin",
    () => {
      const b = draftBox();
      if (!b || b.el !== typedIn) typedIn = null;
      scheduleDraft(150);
    },
    true,
  );
  document.addEventListener("focusout", () => scheduleDraft(150), true);
  addEventListener(
    "input",
    (e) => {
      // Typed by the person, not set by the page's script.
      const b = e.isTrusted ? draftBox() : null;
      if (b) {
        typedIn = b.el;
        // Fade the chip while keys are going.
        chipTyping = true;
        clearTimeout(typingTimer);
        typingTimer = setTimeout(() => {
          chipTyping = false;
          drawChip();
        }, 1000);
        drawChip();
      }
      scheduleDraft(400);
    },
    true,
  );
  addEventListener("scroll", () => drawChip(), { passive: true, capture: true });
  addEventListener("resize", () => drawChip());
  // The caret moving under the chip moves the chip.
  document.addEventListener("selectionchange", () => {
    if (draft && document.activeElement && draft.el.contains(document.activeElement)) drawChip();
  });
  // A click anywhere else closes the dcard.
  document.addEventListener(
    "mousedown",
    (e) => {
      if (dcard && !dcard.hidden && !(uiHost && e.composedPath().includes(uiHost))) dcard.hidden = true;
    },
    true,
  );

  // ---------------------------------------------------------------- tooltip

  let hoverTimer = 0;
  let hovered = null;

  /** The mark under a point. `strict` (taps and clicks): in the bar style
   *  only the bar itself counts, not the paragraph's text beside it. */
  function spanAt(x, y, strict = false) {
    for (const s of spans) {
      for (const r of s.range.getClientRects()) {
        if (x >= r.left && x <= r.right && y >= r.top - 2 && y <= r.bottom + 4) return s;
      }
    }
    for (const b of bars) {
      if (b.kind !== "model" || (strict && look.style === "bar")) continue;
      for (const r of b.range.getClientRects()) {
        if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom + 7) return b;
      }
    }
    if (mirror && !mirror.hidden) {
      for (const el of mirror.querySelectorAll("span")) {
        for (const r of el.getClientRects()) {
          if (x >= r.left && x <= r.right && y >= r.top - 2 && y <= r.bottom + 4) {
            return { name: el.dataset.name, why: el.dataset.why, card: el._card || null };
          }
        }
      }
    }
    return barLayer && !barLayer.hidden ? barAt(x, y) : null;
  }

  function hideTip() {
    hovered = null;
    clearTimeout(hoverTimer);
    if (tip) tip.hidden = true;
    hideCardSoon();
  }

  /** The mark whose card or tip a tap or click opened, so a second tap on
   *  it closes it. */
  let opened = null;
  const sameMark = (a, b) => !!a && !!b && a.name === b.name && a.why === b.why && a.card === b.card;

  /** Close the card and tip at once (scrolling: no fade-out delay). */
  function hideNow() {
    hovered = null;
    opened = null;
    clearTimeout(hoverTimer);
    clearTimeout(cardTimer);
    if (tip) tip.hidden = true;
    if (card) card.hidden = true;
  }
  const uiShown = () => (card && !card.hidden) || (tip && !tip.hidden);

  // The hover "why" card: same parts, wording and order as the card the
  // Tells app draws over native apps.
  function hideCardSoon() {
    clearTimeout(cardTimer);
    cardTimer = setTimeout(() => {
      if (card) card.hidden = true;
    }, 350);
  }

  function showCard(c, x, y) {
    ensureUi();
    clearTimeout(cardTimer);
    card.textContent = "";
    const add = (tag, cls, text, parent = card) => {
      const e = document.createElement(tag);
      if (cls) e.className = cls;
      if (text != null) e.textContent = text;
      parent.append(e);
      return e;
    };
    const h4 = add("h4", "", c.title);
    // A sample of the model's line beside the title, as under the text.
    if (c.line) add("i", "line " + c.line + (look.style === "bar" ? " upright" : ""), null, h4);
    if (c.odds) add("div", "odds", c.odds);
    // Experimental family naming, when turned on in the Tells app.
    if (c.family) add("div", "family", c.family);
    if (c.items && c.items.length) {
      add("h5", "", "What tipped it");
      // One reason is the whole score: no share to show.
      const shares = c.items.length > 1;
      for (const it of c.items) {
        const row = add("div", "row");
        add("b", "c-" + it.color, null, row);
        add("span", "", it.label, row);
        if (shares) add("em", "", it.pct + "%", row);
      }
    }
    if (c.note) add("div", "note", c.note);
    if (c.hint) add("div", "note", c.hint);
    const pills = add("div", "pills");
    for (const p of c.pills || []) add("span", "", p, pills);
    card.hidden = false;
    const w = card.offsetWidth;
    const h = card.offsetHeight;
    card.style.left = Math.max(4, Math.min(x + 10, innerWidth - w - 4)) + "px";
    card.style.top = (y + 14 + h > innerHeight ? Math.max(4, y - h - 10) : y + 14) + "px";
  }

  // What the last press came from. A touch (or pen) press acts as a tap
  // even where the screen also has a mouse, so a tap behaves the same on
  // every page, mark style and device.
  let lastPointer = touchOnly.matches ? "touch" : "mouse";
  addEventListener("pointerdown", (e) => (lastPointer = e.pointerType || "mouse"), { passive: true, capture: true });

  let lastMove = 0;
  addEventListener(
    "pointermove",
    (e) => {
      // Hover cards off (in the Tells settings or the popup): a click on
      // the mark opens its card instead.
      if (!look.hover) return;
      // Hover is a mouse thing. A tap's made-up mouse events (Safari on
      // the iPhone sends them) must not start a hover card: in the bar
      // style the paragraph's text would open one, and the tap's click
      // would close it again a moment later.
      if (e.pointerType !== "mouse" || touchOnly.matches) return;
      const now = performance.now();
      if (now - lastMove < 50) return;
      lastMove = now;
      if (!spans.length && !bars.length && (!mirror || mirror.hidden)) return;
      if (card && !card.hidden) {
        const r = card.getBoundingClientRect();
        if (e.clientX >= r.left - 6 && e.clientX <= r.right + 6 && e.clientY >= r.top - 6 && e.clientY <= r.bottom + 6) return;
      }
      const s = spanAt(e.clientX, e.clientY);
      if (!s) return hideTip();
      if (hovered && hovered.name === s.name && hovered.why === s.why && hovered.card === s.card) return;
      hideTip();
      hovered = s;
      const { clientX: x, clientY: y } = e;
      hoverTimer = setTimeout(() => {
        ensureUi();
        if (s.card) {
          tip.hidden = true;
          showCard(s.card, x, y);
          return;
        }
        card.hidden = true;
        tip.querySelector("b").textContent = s.name;
        tip.querySelector("span").textContent = s.why;
        tip.hidden = false;
        const w = tip.offsetWidth;
        const h = tip.offsetHeight;
        tip.style.left = Math.min(x + 12, innerWidth - w - 8) + "px";
        tip.style.top = (y + 18 + h > innerHeight ? y - h - 12 : y + 18) + "px";
      }, 300);
    },
    { passive: true },
  );
  addEventListener("scroll", hideNow, { passive: true, capture: true });

  // On a touch screen the card goes on the first scroll movement of the
  // finger, before the page's scroll events arrive. A small wobble during
  // a tap doesn't count.
  let touchStart = null;
  addEventListener(
    "touchstart",
    (e) => {
      const t = e.touches[0];
      touchStart = e.touches.length === 1 && uiShown() && !(uiHost && e.composedPath().includes(uiHost)) ? { x: t.clientX, y: t.clientY } : null;
    },
    { passive: true, capture: true },
  );
  addEventListener(
    "touchmove",
    (e) => {
      if (!touchStart) return;
      const t = e.touches[0];
      if (e.touches.length > 1 || Math.hypot(t.clientX - touchStart.x, t.clientY - touchStart.y) > 8) {
        touchStart = null;
        hideNow();
      }
    },
    { passive: true, capture: true },
  );

  // Touch screens (Safari on the iPhone) have no hover, and hover cards
  // can be turned off: then a tap or click on a mark opens its card, and
  // one anywhere else closes it. Clicks still reach the page (links work).
  // With hover on and a mouse, hover does this and clicks are left alone.
  addEventListener(
    "click",
    (e) => {
      if (!touchOnly.matches && look.hover && lastPointer === "mouse") return;
      // Taps on Tells' own card, tip or chip leave the page's marks alone.
      // A bar is the one part of it that is a mark. (Its shadow root is
      // closed, so the event's path out here stops at the host: ask the
      // shadow root what is under the finger.)
      if (uiHost && e.composedPath().includes(uiHost)) {
        const hit = shadow && shadow.elementFromPoint ? shadow.elementFromPoint(e.clientX, e.clientY) : null;
        if (!hit || !barLayer || !barLayer.contains(hit)) return;
      }
      // Only the mark itself opens a card: the underlined words, or in
      // the bar style the bar. A second tap on the same mark closes it.
      const s = spans.length || bars.length || (mirror && !mirror.hidden) ? spanAt(e.clientX, e.clientY, true) : null;
      const again = uiShown() && sameMark(s, opened);
      hideNow();
      if (!s || again) return;
      opened = s;
      ensureUi();
      if (s.card) {
        showCard(s.card, e.clientX, e.clientY);
      } else {
        tip.querySelector("b").textContent = s.name;
        tip.querySelector("span").textContent = s.why;
        tip.hidden = false;
        const w = tip.offsetWidth;
        const h = tip.offsetHeight;
        tip.style.left = Math.max(4, Math.min(e.clientX - w / 2, innerWidth - w - 4)) + "px";
        tip.style.top = (e.clientY + 18 + h > innerHeight ? e.clientY - h - 12 : e.clientY + 18) + "px";
      }
    },
    true,
  );

  scheduleScan(100);
})();
