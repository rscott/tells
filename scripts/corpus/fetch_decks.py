#!/usr/bin/env python3
"""Fetch human business slides written before 2023, one file per slide:

    python3 scripts/corpus/fetch_decks.py consult   # consulting decks listed by slideworks.io (PDF, needs pypdf)
    python3 scripts/corpus/fetch_decks.py pdfs --list urls.txt --name academic   # any list of slide PDFs
    python3 scripts/corpus/fetch_decks.py zenodo --decks 500   # real .pptx files from Zenodo10K (needs python-pptx)
    TELLS_SEC_UA="Name contact@example.com" python3 scripts/corpus/fetch_decks.py sec   # SEC investor decks

Output: <dir>/text/slides/human-consult/ and <dir>/text/slides/human-sec/.

SEC asks automated tools to send a User-Agent naming who is asking, with a
contact email, and to stay under 10 requests a second; set TELLS_SEC_UA.
Investor decks come from 8-K exhibits (EX-99) found with EDGAR full-text
search, filed 2015 to October 2022, at most two per company. Pages that
are only legal disclaimers are skipped.

For measuring only; nothing here is committed.
"""
import argparse, hashlib, html, io, json, os, re, sys, time, urllib.parse, urllib.request
from pathlib import Path

UA = "tells-corpus-builder/0.1 research"


def get(url, ua=UA, tries=3, timeout=60):
    url = urllib.parse.quote(url, safe=":/?&=%#+,;@~")  # Zenodo file names have spaces
    for i in range(tries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": ua, "Accept-Encoding": "identity"})
            with urllib.request.urlopen(req, timeout=timeout) as r:
                return r.read(), r.headers.get("Content-Type", "")
        except Exception as e:  # noqa: BLE001
            if i == tries - 1:
                raise
            time.sleep(2 ** i)


def words(s):
    return len(s.split())


def tidy(lines):
    out = []
    for l in lines:
        l = re.sub(r"[ \t ]+", " ", l).strip()
        if l and not re.fullmatch(r"[\d\s|•·.\-–—]+", l):
            out.append(l)
    return out


LEGAL = re.compile(r"forward[- ]looking statements|safe harbor|non-gaap (?:financial )?measures?|reconciliation of", re.I)


def write_slide(path: Path, lines):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("\n".join(lines) + "\n")


# ---------------------------------------------------------------- zenodo

def pptx_slides(body: bytes, out: Path, prefix: str, max_pages: int) -> int:
    from pptx import Presentation
    try:
        prs = Presentation(io.BytesIO(body))
    except Exception as e:  # noqa: BLE001
        print(f"  bad pptx: {e}", file=sys.stderr)
        return 0
    n = 0
    for i, slide in enumerate(list(prs.slides)[:max_pages]):
        lines = []
        for shape in slide.shapes:
            if getattr(shape, "has_text_frame", False) and shape.has_text_frame:
                lines += [p.text for p in shape.text_frame.paragraphs]
            if getattr(shape, "has_table", False) and shape.has_table:
                for row in shape.table.rows:
                    lines.append(" | ".join(c.text for c in row.cells))
        lines = tidy(lines)
        text = " ".join(lines)
        if 8 <= words(text) <= 400 and not LEGAL.search(text):
            write_slide(out / f"{prefix}-{i:03d}.txt", lines)
            n += 1
        if slide.has_notes_slide:
            notes = tidy(slide.notes_slide.notes_text_frame.text.splitlines()) if slide.notes_slide.notes_text_frame else []
            if words(" ".join(notes)) >= 15:
                write_slide(out.parent.parent / "notes" / out.name / f"{prefix}-{i:03d}.txt", notes)
    return n


def zenodo(d: Path, want: int, max_pages: int):
    try:
        import pptx  # noqa: F401
    except ImportError:
        sys.exit("pip install python-pptx first")
    rows, off = [], 0
    while True:
        url = ("https://datasets-server.huggingface.co/rows?" +
               urllib.parse.urlencode({"dataset": "Forceless/Zenodo10K", "config": "default", "split": "pptx", "offset": off, "length": 100}))
        try:
            page = json.loads(get(url)[0])
        except Exception as e:  # noqa: BLE001
            print(f"  zenodo rows at {off}: {e}", file=sys.stderr)
            break
        batch = [r["row"] for r in page.get("rows", [])]
        if not batch:
            break
        if off == 0:
            print("  zenodo fields:", sorted(batch[0].keys()))
        rows += batch
        off += len(batch)
    def ok(r):
        lic = str(r.get("license") or "").lower()
        created = str(r.get("created") or "")
        size = int(r.get("size") or 0)
        return lic.startswith("cc") and created[:4].isdigit() and created[:10] < "2022-11-01" and 0 < size < 15_000_000
    pool = [r for r in rows if ok(r)]
    pool.sort(key=lambda r: hashlib.sha1(str(r.get("doi") or r.get("url")).encode()).hexdigest())
    print(f"  zenodo: {len(rows)} listed, {len(pool)} CC-licensed, before Nov 2022, under 15 MB")
    out = d / "text/slides/human-zenodo"
    kept = 0
    for r in pool:
        if kept >= want:
            break
        try:
            body, _ = get(r["url"], timeout=180)
        except Exception as e:  # noqa: BLE001
            print(f"  skip {r.get('title', '')[:50]}: {e}", file=sys.stderr)
            continue
        n = pptx_slides(body, out, "zn" + hashlib.sha1(str(r["url"]).encode()).hexdigest()[:8], max_pages)
        if n >= 3:
            kept += 1
            print(f"  {str(r.get('created'))[:10]} {str(r.get('title'))[:60]}: {n} slides ({kept}/{want})")
        time.sleep(0.3)
    print(f"zenodo decks with text: {kept}")


# ------------------------------------------------------------ consulting

def pdf_slides(body: bytes, out: Path, prefix: str, max_pages: int) -> int:
    from pypdf import PdfReader
    try:
        pdf = PdfReader(io.BytesIO(body))
    except Exception as e:  # noqa: BLE001
        print(f"  bad PDF: {e}", file=sys.stderr)
        return 0
    n = 0
    for i, pg in enumerate(pdf.pages[:max_pages]):
        try:
            lines = tidy((pg.extract_text() or "").splitlines())
        except Exception:  # noqa: BLE001
            continue
        text = " ".join(lines)
        if words(text) < 8 or words(text) > 400 or LEGAL.search(text):
            continue
        write_slide(out / f"{prefix}-{i:03d}.txt", lines)
        n += 1
    return n


def pdfs(d: Path, listfile: Path, name: str, max_pages: int):
    out = d / f"text/slides/human-{name}"
    kept = 0
    for url in [l.strip() for l in listfile.read_text().splitlines() if l.strip().startswith("http")]:
        try:
            body, _ = get(url, timeout=120)
        except Exception as e:  # noqa: BLE001
            print(f"  skip {url[:70]}: {e}", file=sys.stderr)
            continue
        if body[:5] != b"%PDF-":
            continue
        n = pdf_slides(body, out, "pd" + hashlib.sha1(url.encode()).hexdigest()[:8], max_pages)
        kept += n > 0
        time.sleep(0.5)
    print(f"{name}: {kept} decks with text")


CONSULT_INDEXES = [
    "https://slideworks.io/resources/47-real-mckinsey-presentations",
    "https://slideworks.io/resources/54-real-bcg-presentations",
    "https://slideworks.io/resources/30-real-bain-presentations",
    "https://slideworks.io/resources/750-real-consulting-presentations-from-mckinsey-deloitte-ey-and-more",
]
# theanalystacademy.com/consulting-presentations answers automated requests
# with 403, so it is not used.
SKIP_HOSTS = ("slideshare", "scribd", "slideworks")
# A deck, not a report: most pages landscape and few words per page.
DECK_LANDSCAPE = 0.7  # share of pages wider than tall
DECK_WORDS = 150  # median words per page


def deck_shape(body: bytes):
    """(landscape share, median words per page) of a PDF, or None."""
    from pypdf import PdfReader
    try:
        pdf = PdfReader(io.BytesIO(body))
        pages = pdf.pages[:40]
        wide = sum(1 for p in pages if float(p.mediabox.width) > float(p.mediabox.height))
        counts = sorted(words(p.extract_text() or "") for p in pages)
    except Exception:  # noqa: BLE001
        return None
    if not pages:
        return None
    return wide / len(pages), counts[len(counts) // 2]


def firm_of(url: str, label: str = "") -> str:
    host = urllib.parse.urlparse(url).netloc.lower() + " " + label.lower()
    for f in ("mckinsey", "bcg", "bain", "deloitte", "pwc", "strategyand", "kpmg", "ey.com", "ey -", "accenture",
              "oliverwyman", "lek", "rolandberger", "kearney", "capgemini"):
        if f in host:
            return {"strategyand": "pwc", "ey.com": "ey", "ey -": "ey"}.get(f, f)
    return "other"


def consult(d: Path, max_pages: int):
    try:
        import pypdf  # noqa: F401
    except ImportError:
        sys.exit("pip install pypdf first")
    decks, seen = [], set()
    for index in CONSULT_INDEXES:
        try:
            page, _ = get(index)
        except Exception as e:  # noqa: BLE001
            print(f"  index {index}: {e}", file=sys.stderr)
            continue
        s = page.decode("utf-8", "replace")
        for m in re.finditer(r'<a[^>]+href="(https?://[^"]+)"[^>]*>(.*?)</a>', s, re.S):
            url, label = m.group(1), re.sub(r"<[^>]+>", " ", m.group(2))
            if url in seen or any(h in url.lower() for h in SKIP_HOSTS):
                continue
            seen.add(url)
            ctx = re.sub(r"<[^>]+>", " ", s[max(0, m.start() - 600): m.end() + 200])
            years = [int(y) for y in re.findall(r"\b(20[0-2]\d)\b", ctx + " " + url)]
            decks.append((url, " ".join(label.split()), years))
        time.sleep(1)
    out = d / "text/slides/human-consult"
    kept = skipped = notdeck = 0
    tally = {}
    for url, label, years in decks:
        if not years or max(years) > 2022:
            skipped += 1
            continue
        try:
            body, ctype = get(url, tries=1, timeout=30)
        except Exception as e:  # noqa: BLE001
            print(f"  skip {url[:70]}: {e}", file=sys.stderr)
            continue
        finally:
            time.sleep(1)
        if not (body[:5] == b"%PDF-" or "pdf" in ctype):
            continue
        shape = deck_shape(body)
        if not shape or shape[0] < DECK_LANDSCAPE or shape[1] > DECK_WORDS:
            notdeck += 1
            print(f"  not deck-shaped {shape}: {url[:70]}", file=sys.stderr)
            continue
        n = pdf_slides(body, out, "mk" + hashlib.sha1(url.encode()).hexdigest()[:8], max_pages)
        if n:
            kept += 1
            firm = firm_of(url, label)
            tally.setdefault(firm, []).append(max(years))
            print(f"  {firm} {max(years)} {label[:50]}: {n} slides")
    print(f"consulting decks with text: {kept}; skipped {skipped} dated 2023 or later or undated; "
          f"{notdeck} not deck-shaped (landscape < {DECK_LANDSCAPE:.0%} or median words/page > {DECK_WORDS})")
    for firm, ys in sorted(tally.items(), key=lambda x: -len(x[1])):
        print(f"  {firm}: {len(ys)} decks, {min(ys)}-{max(ys)}")


# ------------------------------------------------------------------- SEC

def sec(d: Path, want: int):
    ua = os.environ.get("TELLS_SEC_UA")
    if not ua or "@" not in ua:
        sys.exit("set TELLS_SEC_UA to a name and contact email; SEC requires it")
    out = d / "text/slides/human-sec"
    per_company, decks, frm = {}, 0, 0
    while decks < want:
        q = urllib.parse.urlencode({"q": '"investor presentation"', "forms": "8-K", "dateRange": "custom",
                                    "startdt": "2015-01-01", "enddt": "2022-10-31", "from": frm})
        res = json.loads(get("https://efts.sec.gov/LATEST/search-index?" + q, ua)[0])
        hits = res.get("hits", {}).get("hits", [])
        if not hits:
            break
        frm += len(hits)
        for h in hits:
            src = h.get("_source", {})
            if not str(src.get("file_type", "")).upper().startswith("EX-99"):
                continue
            cik = (src.get("ciks") or [""])[0].lstrip("0")
            if per_company.get(cik, 0) >= 2:
                continue
            adsh, fname = h["_id"].split(":", 1)
            url = f"https://www.sec.gov/Archives/edgar/data/{cik}/{adsh.replace('-', '')}/{fname}"
            time.sleep(0.25)
            try:
                body = get(url, ua)[0].decode("utf-8", "replace")
            except Exception as e:  # noqa: BLE001
                print(f"  skip {url}: {e}", file=sys.stderr)
                continue
            pages = re.split(r"page-break-(?:before|after)\s*:\s*always|<hr[^>]*>", body, flags=re.I)
            did = hashlib.sha1(url.encode()).hexdigest()[:8]
            n = 0
            for i, p in enumerate(pages):
                p = re.sub(r"(?is)<(script|style)[^>]*>.*?</\1>", " ", p)
                p = re.sub(r"(?i)<br\s*/?>|</(p|div|tr|li|h\d)>", "\n", p)
                lines = tidy(html.unescape(re.sub(r"<[^>]+>", " ", p)).splitlines())
                text = " ".join(lines)
                if words(text) < 8 or words(text) > 400 or LEGAL.search(text):
                    continue
                write_slide(out / f"sec{did}-{i:03d}.txt", lines)
                n += 1
            if n >= 4:  # fewer and the deck was probably images
                per_company[cik] = per_company.get(cik, 0) + 1
                decks += 1
                print(f"  {src.get('file_date')} {src.get('display_names', [''])[0][:50]}: {n} slides  ({decks}/{want})")
            else:
                for f in out.glob(f"sec{did}-*.txt"):
                    f.unlink()
    print(f"SEC decks with text: {decks}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("source", choices=["consult", "sec", "pdfs", "zenodo"])
    ap.add_argument("--list", type=Path, help="pdfs: file of PDF URLs, one per line")
    ap.add_argument("--name", default="pdfs", help="pdfs: output folder is slides/human-<name>")
    ap.add_argument("--dir", type=Path, default=Path.home() / "Dev/tells-corpus")
    ap.add_argument("--decks", type=int, default=300, help="decks to collect (sec, zenodo)")
    ap.add_argument("--max-pages", type=int, default=60)
    a = ap.parse_args()
    if a.source == "zenodo":
        zenodo(a.dir.expanduser(), a.decks, a.max_pages)
    elif a.source == "pdfs":
        pdfs(a.dir.expanduser(), a.list.expanduser(), a.name, a.max_pages)
    elif a.source == "consult":
        consult(a.dir.expanduser(), a.max_pages)
    else:
        sec(a.dir.expanduser(), a.decks)


if __name__ == "__main__":
    main()
