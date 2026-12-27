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
