#!/usr/bin/env python3
"""Build a test corpus of workday writing: human text and Claude text of the
same kinds, so `scripts/eval` can measure what Tells catches.

    python3 scripts/corpus/build.py human     # fetch human text (no API calls)
    python3 scripts/corpus/build.py seeds     # scenarios and paired requests (Haiku, cents)
    python3 scripts/corpus/build.py pilot     # 50 requests, full price, prints samples + projected cost
    python3 scripts/corpus/build.py run       # submit the rest as Message Batches (half price), within the cap
    python3 scripts/corpus/build.py collect   # wait for the batches and write the text files

Everything lands in --dir (default ~/Dev/tells-corpus), outside the repo:

    text/<kind>/<source>/<id>.txt     kind: slack, email, slides, memo, chat
                                      source: human or human-<name>, or <model>_<run>
                                      such as opus-5-5_r1
    raw/<run>/<id>.json               the untouched model reply
    residue/<kind>/<model>_<run>/     replies set aside (placeholders left in)
    meta/seeds.jsonl                  every request we will send (id, kind, model, prompt)
    meta/<run>/seeds.jsonl            the frozen copy a run actually used
    meta/<run>/manifest.json          what the run was: date, prompt version, system prompt,
                                      models, effort, batch ids, counts, cost
    meta/<run>/batches.json           submitted batch ids
    meta/ledger.json                  money spent, per call, from the API's usage numbers

Runs are versioned by --run (default r1). A later run with other prompts or
models gets its own name, so its text sits beside r1's instead of replacing
it, and eval reports each run as its own source.

The API key is read from ~/.config/tells/anthropic.env (ANTHROPIC_API_KEY=...).
Spending stops at --cap dollars (default 60): `run` refuses to submit when the
money already spent plus the projected batch cost would pass it.

Human sources, all written before late 2022:
  email   Enron email archive (CMU), sent folders only, quoted replies cut
  slack   Hacker News comments, as the closest public stand-in for people
          explaining things to colleagues in chat
  chat    top answers to Ask HN questions
  memo    Ghostbuster student essays (Verma et al. 2023)
  slides  SciDuet (GEM), slides from ACL conference talks, one file per slide

The text is for measuring only and is not committed.

Needs Python 3.9+ and `pip install anthropic`.
"""
import argparse, concurrent.futures as cf, email, hashlib, html, io, json, os, random, re, sys, tarfile, time
import urllib.parse, urllib.request
from pathlib import Path

# $ per million tokens, standard API rates. Batches are half price.
PRICES = {
    "claude-opus-5-5": (4.00, 20.00),
    "claude-sonnet-5-5": (2.00, 10.00),
    "claude-haiku-5-5": (0.10, 0.50),
}
SHORT = {"claude-opus-5-5": "opus-5-5", "claude-sonnet-5-5": "sonnet-5-5", "claude-haiku-5-5": "haiku-5-5"}
HAIKU = "claude-haiku-5-5"

# How many Claude samples of each kind, and where their requests come from.
PLAN = {
    "slack": {"mirror": 1000, "scenario": 1000},
    "email": {"mirror": 1200, "scenario": 800},
    "slides": {"mirror": 300, "scenario": 300},
    "memo": {"mirror": 500, "scenario": 500},
    "chat": {"mirror": 800},
}
# The "plain" profile (run r2): Claude told to write plainly, the way careful
# coworkers prompt it, so the corpus has AI text that avoids the stock words.
# Mostly decks; requests carry rough notes, as people paste them.
PLAN_PLAIN = {
    "slides": {"scenario": 400},
    "memo": {"scenario": 150},
    "email": {"scenario": 150},
    "slack": {"scenario": 150},
}
PLAIN_STYLES = [
    "Write in plain, direct business English. Short sentences. No buzzwords, hype or filler, and no em dashes. "
    "Say what is known, what is not yet known, and who owns each open item.",
    "Avoid writing that sounds AI-generated: no 'delve', 'leverage', 'seamless', 'robust', 'streamline', no em "
    "dashes, no rhetorical questions, no 'not X but Y' contrasts. Use plain words and short sentences.",
    "Write like a careful consultant preparing a client review: factual, clear about sources and what is still "
    "unconfirmed, sentence-case headings, no marketing language.",
    "Keep it simple and readable for a busy executive. Short lines, concrete facts, no jargon.",
]
# The "deckmirror" profile (run r3): Claude rewrites real human business
# decks, so Claude and human slides share topics and differ only in who wrote
# them. Sources: SEC decks in the slide model's training split (deck-hash
# bucket < 6, as scripts/ml/train_slides.py --sec-split) and Zenodo decks;
# never the SEC test slice or consult decks.
PLAN_DECKMIRROR = {"slides": {"mirror": 300}}
DECKMIRROR_SOURCES = (("held-out/slides/human-sec", 220), ("text/slides/human-zenodo", 80))
DECKMIRROR_ASKS = [
    "Here's the text of a deck I'm reworking. Rewrite it as a clean {n}-slide deck for {aud}. Keep the facts and "
    "numbers; give me the title and text for each slide.",
    "These are my rough slides. Turn them into a polished {n}-slide deck I can present to {aud}. Same content, "
    "better writing. Title and body text per slide.",
    "Clean up this deck for {aud}. Keep it to about {n} slides, keep every fact, and write the final slide text.",
]
DECKMIRROR_AUDIENCES = ["our investors", "the board", "a client steering committee", "our leadership team",
                        "prospective customers", "the sales team", "analysts on our earnings call"]
# The "chatmirror" profile (run r4): Claude writes or rewrites real developer
# Slack turns from public communities (2017-2019), so Claude and human chat
# share topics. Sources: clojurians, elmlang and pythondev; never racket, the
# message model's out-of-domain test community.
PLAN_CHATMIRROR = {"slack": {"mirror": 800}}
CHATMIRROR_SOURCES = ("human-slack-clojurians", "human-slack-elmlang", "human-slack-pythondev")
CHATMIRROR_ASKS = {
    "clean": "Clean up this Slack message before I post it in #{chan}. Keep what I'm saying; just make it read "
             "better.\n\n{text}",
    "answer": "Someone asked this in our #{chan} Slack channel. Write my reply.\n\n{text}",
    "explain": "Write a Slack message for #{chan} that explains this to the channel.\n\n{text}",
    "summary": "Summarize this #{chan} Slack thread for the channel in one message.\n\n{text}",
}
PROFILE = "default"


def plan():
    return {"plain": PLAN_PLAIN, "deckmirror": PLAN_DECKMIRROR, "chatmirror": PLAN_CHATMIRROR}.get(PROFILE, PLAN)


def deckmirror_model(rid: str) -> str:
    """Mostly Sonnet and Haiku, to keep the run cheap: 1/4 Opus, 1/2 Sonnet, 1/4 Haiku."""
    h = int(hashlib.sha1(rid.encode()).hexdigest(), 16) % 4
    return "claude-opus-5-5" if h == 0 else HAIKU if h == 3 else "claude-sonnet-5-5"


def human_decks(d: Path, rel: str):
    """Per-slide files grouped into decks: {deck: [slide text, ...]} in slide order."""
    decks = {}
    for f in sorted((d / rel).glob("*.txt")):
        deck = re.sub(r"-\d+$", "", f.stem)
        t = f.read_text(encoding="utf-8", errors="replace").strip()
        if t:
            decks.setdefault(deck, []).append(t)
    return decks


HUMAN_TARGET = {"email": 2500, "slack": 2500, "chat": 1600, "memo": 1000, "slides": 4000}
CUTOFF = 1667260800  # 2022-11-01, before ChatGPT

UA = "tells-corpus-builder/0.1"


def model_for(rid: str) -> str:
    h = int(hashlib.sha1(rid.encode()).hexdigest(), 16) % 8
    return "claude-opus-5-5" if h < 4 else "claude-sonnet-5-5" if h < 7 else HAIKU


# ------------------------------------------------------------------ helpers

def get(url, tries=4, timeout=60):
    for i in range(tries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": UA})
            with urllib.request.urlopen(req, timeout=timeout) as r:
                return r.read()
        except Exception as e:  # noqa: BLE001
            if i == tries - 1:
                raise
            print(f"  retry {url[:80]}: {e}", file=sys.stderr)
            time.sleep(2 ** i)


def words(s):
    return len(s.split())


def strip_html(s):
    s = re.sub(r"<p>", "\n\n", s or "")
    s = re.sub(r"<[^>]+>", "", s)
    return html.unescape(s).strip()


def write(path: Path, text: str):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text.strip() + "\n", encoding="utf-8")


def load_key():
    if os.environ.get("ANTHROPIC_API_KEY"):
        return
    f = Path.home() / ".config/tells/anthropic.env"
    if not f.exists():
        sys.exit(f"no API key: put ANTHROPIC_API_KEY=... in {f}")
    for line in f.read_text(encoding="utf-8").splitlines():
        if line.startswith("ANTHROPIC_API_KEY="):
            os.environ["ANTHROPIC_API_KEY"] = line.split("=", 1)[1].strip()


def client():
    load_key()
    import anthropic
    return anthropic.Anthropic(max_retries=6)


class Ledger:
    def __init__(self, d: Path):
        self.path = d / "meta/ledger.json"
        self.data = json.loads(self.path.read_text(encoding="utf-8")) if self.path.exists() else {"calls": []}

    def add(self, rid, model, usage, batch):
        pin, pout = PRICES[model]
        tin = (usage.get("input_tokens") or 0) + (usage.get("cache_creation_input_tokens") or 0) + (usage.get("cache_read_input_tokens") or 0)
        tout = usage.get("output_tokens") or 0
        cost = (tin * pin + tout * pout) / 1e6 * (0.5 if batch else 1.0)
        self.data["calls"].append({"id": rid, "model": model, "in": tin, "out": tout, "batch": batch, "usd": round(cost, 6)})
        return cost

    def spent(self):
        return sum(c["usd"] for c in self.data["calls"])

    def save(self):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(json.dumps(self.data, indent=1), encoding="utf-8")


def text_of(msg) -> str:
    return "".join(b.text for b in msg.content if getattr(b, "type", "") == "text")


def usage_of(msg) -> dict:
    u = msg.usage
    return {k: getattr(u, k, 0) or 0 for k in ("input_tokens", "output_tokens", "cache_creation_input_tokens", "cache_read_input_tokens")}


# ------------------------------------------------------------- human text

def fetch_ghostbuster(d: Path):
    base = "https://raw.githubusercontent.com/vivek3141/ghostbuster-data/master/essay"
    out = d / "src/ghostbuster"
    def one(i):
        h, p = out / f"human/{i}.txt", out / f"prompts/{i}.txt"
        if not h.exists():
            write(h, get(f"{base}/human/{i}.txt").decode("utf-8", "replace"))
        if not p.exists():
            write(p, get(f"{base}/prompts/{i}.txt").decode("utf-8", "replace"))
    with cf.ThreadPoolExecutor(8) as ex:
        list(ex.map(one, range(1, 1001)))
    for i in range(1, 1001):
        write(d / f"text/memo/human/gb{i}.txt", (out / f"human/{i}.txt").read_text(encoding="utf-8"))
    print("ghostbuster essays: 1000")


ENRON_URL = "https://www.cs.cmu.edu/~enron/enron_mail_20150507.tar.gz"
CUT = re.compile(r"^\s*(-{3,}\s*Original Message|-{5,}\s*Forwarded by|From:\s|To:\s|Sent:\s|>)", re.I)


def enron_body(raw: bytes):
    m = email.message_from_bytes(raw)
    if m.is_multipart():
        return None
    body = m.get_payload(decode=True)
    if not body:
        return None
    lines = []
    for line in body.decode("latin-1").splitlines():
        if CUT.match(line):
            break
        lines.append(line.rstrip())
    text = "\n".join(lines).strip()
    text = re.sub(r"\n{3,}", "\n\n", text)
    # Re-join hard-wrapped lines inside a paragraph.
    paras = [re.sub(r"\s*\n\s*", " ", p).strip() for p in text.split("\n\n")]
    text = "\n\n".join(p for p in paras if p)
    subj = (m.get("Subject") or "").strip()
    return subj, text


def fetch_enron(d: Path):
    out = d / "src/enron.jsonl"
    if out.exists():
        print("enron: cached")
    else:
        print("enron: downloading the archive (about 420 MB, streamed)...")
        req = urllib.request.Request(ENRON_URL, headers={"User-Agent": UA})
        seen, kept = set(), []
        with urllib.request.urlopen(req, timeout=600) as r, tarfile.open(fileobj=r, mode="r|gz") as tar:
            for ti in tar:
                if not ti.isfile() or not re.search(r"/(sent|sent_items|_sent_mail)/", ti.name):
                    continue
                if int(hashlib.sha1(ti.name.encode()).hexdigest(), 16) % 6:
                    continue
                got = enron_body(tar.extractfile(ti).read())
                if not got:
                    continue
                subj, text = got
                n = words(text)
                key = text[:200]
                if n < 25 or n > 450 or key in seen:
                    continue
                seen.add(key)
                kept.append({"id": "en" + hashlib.sha1(ti.name.encode()).hexdigest()[:10], "subject": subj, "text": text})
        random.Random(1).shuffle(kept)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text("".join(json.dumps(k) + "\n" for k in kept), encoding="utf-8")
        print(f"enron: {len(kept)} usable sent emails")
    rows = [json.loads(l) for l in out.read_text(encoding="utf-8").splitlines()]
    for r in rows[: HUMAN_TARGET["email"]]:
        body = (f"Subject: {r['subject']}\n\n" if r["subject"] else "") + r["text"]
        write(d / f"text/email/human/{r['id']}.txt", body)


def algolia(params):
    url = "https://hn.algolia.com/api/v1/search_by_date?" + urllib.parse.urlencode(params)
    return json.loads(get(url))


def fetch_hn(d: Path):
    out = d / "src/hn_comments.jsonl"
    if not out.exists():
        rng = random.Random(2)
        kept, seen = [], set()
        # Random one-hour windows from 2012 to Oct 2022.
        while len(kept) < 3500:
            t0 = rng.randrange(1325376000, CUTOFF - 3600)
            res = algolia({"tags": "comment", "numericFilters": f"created_at_i>{t0},created_at_i<{t0 + 3600}", "hitsPerPage": 100})
            for h in res.get("hits", []):
                text = strip_html(h.get("comment_text"))
                if h["objectID"] in seen or not 40 <= words(text) <= 350 or "http" in text:
                    continue
                seen.add(h["objectID"])
                kept.append({"id": "hn" + h["objectID"], "text": text, "story": h.get("story_title") or ""})
            print(f"  hn comments: {len(kept)}", end="\r")
        out.write_text("".join(json.dumps(k) + "\n" for k in kept), encoding="utf-8")
        print()
    rows = [json.loads(l) for l in out.read_text(encoding="utf-8").splitlines()]
    for r in rows[: HUMAN_TARGET["slack"]]:
        write(d / f"text/slack/human/{r['id']}.txt", r["text"])
    print(f"hn comments: {len(rows)}")


def fetch_askhn(d: Path):
    out = d / "src/askhn.jsonl"
    if not out.exists():
        rng = random.Random(3)
        qs, seen = [], set()
        while len(qs) < 900:
            t0 = rng.randrange(1325376000, CUTOFF - 86400 * 20)
            res = algolia({"tags": "ask_hn", "numericFilters": f"created_at_i>{t0},created_at_i<{t0 + 86400 * 20},num_comments>8", "hitsPerPage": 50})
            for h in res.get("hits", []):
                if h["objectID"] in seen:
                    continue
                seen.add(h["objectID"])
                try:
                    item = json.loads(get(f"https://hn.algolia.com/api/v1/items/{h['objectID']}"))
                except Exception:  # noqa: BLE001
                    continue
                answers = []
                for c in item.get("children") or []:
                    t = strip_html(c.get("text"))
                    if 40 <= words(t) <= 400 and "http" not in t:
                        answers.append(t)
                    if len(answers) == 2:
                        break
                if not answers:
                    continue
                qs.append({"id": "ask" + h["objectID"], "title": h.get("title") or "", "text": strip_html(h.get("story_text")), "answers": answers})
            print(f"  ask hn: {len(qs)}", end="\r")
        out.write_text("".join(json.dumps(q) + "\n" for q in qs), encoding="utf-8")
        print()
    qs = [json.loads(l) for l in out.read_text(encoding="utf-8").splitlines()]
    for q in qs:
        for i, a in enumerate(q["answers"]):
            write(d / f"text/chat/human/{q['id']}-{i}.txt", a)
    print(f"ask hn questions: {len(qs)}")


def fetch_sciduet(d: Path):
    out = d / "src/sciduet.jsonl"
    if not out.exists():
        rows = []
        for split in ("train", "validation", "test"):
            off = 0
            while True:
                url = ("https://datasets-server.huggingface.co/rows?" +
                       urllib.parse.urlencode({"dataset": "GEM/SciDuet", "config": "default", "split": split, "offset": off, "length": 100}))
                try:
                    page = json.loads(get(url))
                except Exception as e:  # noqa: BLE001
                    print(f"  sciduet {split} at {off}: {e}", file=sys.stderr)
                    break
                batch = [r["row"] for r in page.get("rows", [])]
                if not batch:
                    break
                if off == 0 and split == "train":
                    print("  sciduet fields:", sorted(batch[0].keys()))
                rows.extend(batch)
                off += len(batch)
        keep = []
        for r in rows:
            title = (r.get("slide_title") or "").strip()
            body = r.get("slide_content_text") or r.get("target") or ""
            if isinstance(body, list):
                body = "\n".join(body)
            keep.append({"paper": r.get("paper_id") or r.get("paper_title"), "paper_title": r.get("paper_title") or "",
                         "abstract": r.get("paper_abstract") or "", "slide": r.get("slide_id") or r.get("gem_id"),
                         "title": title, "text": body.strip()})
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text("".join(json.dumps(k) + "\n" for k in keep), encoding="utf-8")
    rows = [json.loads(l) for l in out.read_text(encoding="utf-8").splitlines()]
    n = 0
    for r in rows:
        body = "\n".join(l.strip() for l in r["text"].splitlines() if l.strip())
        if words(body) < 5:
            continue
        sid = hashlib.sha1(f"{r['paper']}-{r['slide']}".encode()).hexdigest()[:10]
        write(d / f"text/slides/human-academic/sd{sid}.txt", (r["title"] + "\n" if r["title"] else "") + body)
        n += 1
    print(f"sciduet slides: {n} from {len({r['paper'] for r in rows})} talks")


def cmd_human(a):
    d = a.dir
    for f in (fetch_ghostbuster, fetch_hn, fetch_askhn, fetch_sciduet, fetch_enron):
        try:
            f(d)
        except Exception as e:  # noqa: BLE001
            print(f"!! {f.__name__} failed: {e}", file=sys.stderr)


# ------------------------------------------------------------------ seeds

INDUSTRIES = [
    "software", "consulting", "accounting", "law firm", "hospital", "marketing agency", "construction", "logistics",
    "retail", "insurance", "bank", "nonprofit", "university admin", "manufacturing", "real estate", "biotech",
    "restaurant group", "media", "government agency", "energy utility", "telecom", "HR services", "architecture firm",
    "e-commerce startup", "airline", "school district", "pharma sales", "IT services", "recruiting firm", "automotive",
]

SCENARIO_ASK = {
    "slack": ("Slack messages where someone at work explains something to coworkers: a process, a bug, a decision, "
              "a policy change, why a number moved, how a tool works, a status update with reasoning",
              "a request a worker might type to an AI assistant to get that Slack message drafted, e.g. "
              "'Write a Slack message to the #ops channel explaining why invoices are delayed this week because ...'"),
    "email": ("emails at work, about half to or from clients or customers (proposals, follow-ups, delays, pricing, "
              "onboarding, apologies, scope changes) and half internal",
              "a request a worker might type to an AI assistant to get that email drafted, with the key specifics, e.g. "
              "'Write an email to our client Dana at Initech saying the rollout slips two weeks because ...'"),
    "slides": ("slide decks made at work: quarterly reviews, project kickoffs, client pitches, trainings, strategy "
               "updates, post-mortems, all-hands",
               "a request a worker might type to an AI assistant to get the deck text, naming audience and about how many "
               "slides (6 to 14), e.g. 'Make an 8-slide deck for the leadership team on Q3 churn ...'"),
    "deck": ("slide decks of any kind that a technology consulting and services firm makes for clients, prospects and "
             "its own teams, varied widely; for example bids and proposals, presales explanations of an engagement, "
             "product planning, roadmaps, architecture walkthroughs, thought leadership, business process "
             "discussions, status reports, discovery readouts, workshop and steering committee decks",
             "a request a worker might type to an AI assistant to get the deck text, naming the audience and about how "
             "many slides (5 to 12), followed by the rough notes they paste in (40 to 200 words of terse bullet notes "
             "from a meeting, a requirements list or an email thread, with names, dates, system names and open "
             "questions), e.g. 'Make a 7-slide review deck for the client on the CRM migration from my notes: ...'"),
    "memo": ("written work documents: memos, project briefs, policy summaries, one-pagers, proposals, reports, "
             "process docs, announcements",
             "a request a worker might type to an AI assistant to get that document written, with a rough length "
             "(150 to 600 words), e.g. 'Write a one-page memo to staff about the new expense policy ...'"),
}


def ask_haiku(c, prompt, max_tokens=8000):
    msg = c.messages.create(model=HAIKU, max_tokens=max_tokens, output_config={"effort": "low"},
                            messages=[{"role": "user", "content": prompt}])
    return msg


def scenarios(c, ledger, kind, n, ask=None):
    what, form = SCENARIO_ASK[ask or kind]
    out, per = [], 25
    jobs = []
    for i in range((n + per - 1) // per):
        ind = INDUSTRIES[i % len(INDUSTRIES)]
        jobs.append((i, ind))

    def one(job):
        i, ind = job
        p = (f"List {per} varied, realistic {what}, at a {ind} organization. Mix seniority and departments. "
             f"For each, write {form}. Use invented names and concrete details. "
             f"Return only a JSON array of {per} strings.")
        for _ in range(3):
            msg = ask_haiku(c, p)
            ledger.add(f"scen-{RUN}-{kind}-{i}" if PROFILE != "default" else f"scen-{kind}-{i}", HAIKU,
                       usage_of(msg), False)
            t = text_of(msg)
            m = re.search(r"\[.*\]", t, re.S)
            try:
                arr = json.loads(m.group(0)) if m else []
                if arr:
                    return [s for s in arr if isinstance(s, str)]
            except json.JSONDecodeError:
                pass
        return []

    with cf.ThreadPoolExecutor(6) as ex:
        for arr in ex.map(one, jobs):
            out.extend(arr)
    return out[:n]


GIST = {
    "email": ("Here is an email someone wrote. Write the request they might have typed to an AI assistant to get an "
              "email like it written: who it is to, what it must say, and the key specifics (you may change names). "
              "Do not quote its wording or copy its tone notes. Start with 'Write an email'. One or two sentences, "
              "nothing else.\n\nSubject: {subject}\n\n{text}"),
    "slack": ("Here is a comment someone wrote in an online discussion. Write the request a person at work might type to "
              "an AI assistant to get a Slack message to coworkers that explains the same thing: the point and the key "
              "specifics. Do not quote its wording. Start with 'Write a Slack message'. One or two sentences, nothing "
              "else.\n\n{text}"),
}


def gist_all(c, ledger, kind, rows):
    def one(r):
        msg = ask_haiku(c, GIST[kind].format(**r), max_tokens=2000)
        ledger.add(f"gist-{r['id']}", HAIKU, usage_of(msg), False)
        return text_of(msg).strip().strip('"')
    with cf.ThreadPoolExecutor(8) as ex:
        return list(ex.map(one, rows))


def cmd_seeds_plain(a):
    """Seeds for the plain profile: scenarios only, each with one of the
    plain-writing instructions added to the system prompt. Written straight
    to meta/<run>/seeds.jsonl."""
    d, c, ledger = a.dir, client(), Ledger(a.dir)
    frozen = d / f"meta/{RUN}/seeds.jsonl"
    if frozen.exists():
        sys.exit(f"{frozen} exists; seeds for a run are frozen once written")
    seeds = []
    for kind, n in ((k, v["scenario"]) for k, v in PLAN_PLAIN.items()):
        print(f"{n} {kind} scenarios...")
        for i, prompt in enumerate(scenarios(c, ledger, kind, n, ask="deck" if kind == "slides" else None)):
            rid = f"{kind}-scenario-p{i}"
            style = PLAIN_STYLES[int(hashlib.sha1(rid.encode()).hexdigest(), 16) % len(PLAIN_STYLES)]
            seeds.append({"id": rid, "kind": kind, "origin": "scenario", "model": model_for(rid), "prompt": prompt,
                          "system": SYSTEM + " " + style})
        ledger.save()
    frozen.parent.mkdir(parents=True, exist_ok=True)
    frozen.write_text("".join(json.dumps(x) + "\n" for x in seeds), encoding="utf-8")
    print(f"{len(seeds)} requests written to {frozen}; spent on this run ${run_spent(ledger, seeds):.2f}")


def run_spent(ledger, seeds):
    """Dollars spent on this run: its requests and its scenario prompts."""
    ids = {x["id"] for x in seeds}
    return sum(c["usd"] for c in ledger.data["calls"] if c["id"] in ids or c["id"].startswith(f"scen-{RUN}-"))


def cmd_seeds_deckmirror(a):
    """Seeds for the deckmirror profile: one rewrite request per human deck.
    No API calls. Written straight to meta/<run>/seeds.jsonl."""
    d = a.dir
    frozen = d / f"meta/{RUN}/seeds.jsonl"
    if frozen.exists():
        sys.exit(f"{frozen} exists; seeds for a run are frozen once written")
    seeds = []
    for rel, n in DECKMIRROR_SOURCES:
        src = Path(rel).name
        pool = []
        for deck, slides in human_decks(d, rel).items():
            if src == "human-sec":
                b = int(hashlib.sha1(f"{src}/{deck}".encode()).hexdigest()[:8], 16) % 10
                if b >= 6:  # val and test slices of the slide model stay unseen
                    continue
            if 4 <= len(slides) <= 40 and sum(len(x.split()) for x in slides) >= 80:
                pool.append((deck, slides))
        random.Random(src).shuffle(pool)
        for deck, slides in pool[:n]:
            rid = f"slides-mirror-{hashlib.sha1(f'{src}/{deck}'.encode()).hexdigest()[:10]}"
            r = random.Random(rid)
            body, used = [], 0
            for i, sl in enumerate(slides[:15], 1):
                if used > 5000:
                    break
                body.append(f"Slide {i}:\n{sl}")
                used += len(sl)
            k = len(body)
            ask = r.choice(DECKMIRROR_ASKS).format(n=k, aud=r.choice(DECKMIRROR_AUDIENCES))
            system = SYSTEM + (" " + r.choice(PLAIN_STYLES) if r.random() < 0.5 else "")
            seeds.append({"id": rid, "kind": "slides", "origin": "mirror", "model": deckmirror_model(rid),
                          "prompt": ask + "\n\n" + "\n\n".join(body), "system": system, "profile": "deckmirror",
                          "source": f"{src}/{deck}"})
        print(f"{src}: {min(n, len(pool))} of {len(pool)} eligible decks")
    frozen.parent.mkdir(parents=True, exist_ok=True)
    frozen.write_text("".join(json.dumps(x) + "\n" for x in seeds), encoding="utf-8")
    by = {}
    for x in seeds:
        by[SHORT[x["model"]]] = by.get(SHORT[x["model"]], 0) + 1
    print(f"{len(seeds)} requests written to {frozen}: {by}")


def cmd_seeds_chatmirror(a):
    """Seeds for the chatmirror profile: about 800 requests built from real
    developer-Slack turns (clean up, answer, explain, summarize a thread).
    No API calls. Written straight to meta/<run>/seeds.jsonl."""
    d = a.dir
    frozen = d / f"meta/{RUN}/seeds.jsonl"
    if frozen.exists():
        sys.exit(f"{frozen} exists; seeds for a run are frozen once written")
    per = PLAN_CHATMIRROR["slack"]["mirror"] // len(CHATMIRROR_SOURCES)
    seeds = []
    for src in CHATMIRROR_SOURCES:
        threads = {}
        for f in sorted((d / "text/slack" / src).glob("*.txt")):
            key = "-".join(f.stem.split("-")[:-1])  # channel-conversation
            threads.setdefault(key, []).append(f)
        r = random.Random(src)
        keys = sorted(threads)
        r.shuffle(keys)
        n = 0
        for key in keys:
            if n >= per:
                break
            turns = [f.read_text(encoding="utf-8", errors="replace").strip() for f in threads[key]]
            turns = [t for t in turns if 25 <= len(t.split()) <= 200]
            if not turns:
                continue
            chan = key.rsplit("-", 1)[0]
            rid = f"slack-mirror-{hashlib.sha1(f'{src}/{key}'.encode()).hexdigest()[:10]}"
            rr = random.Random(rid)
            q = [t for t in turns if t.rstrip().endswith("?")]
            if q and rr.random() < 0.35:
                ask, text = "answer", q[0]
            elif len(turns) >= 3 and rr.random() < 0.25:
                ask, text = "summary", "\n\n".join(turns[:6])
            else:
                ask, text = rr.choice(["clean", "clean", "explain"]), turns[0]
            system = SYSTEM + (" " + rr.choice(PLAIN_STYLES) if rr.random() < 0.5 else "")
            seeds.append({"id": rid, "kind": "slack", "origin": "mirror", "model": deckmirror_model(rid),
                          "prompt": CHATMIRROR_ASKS[ask].format(chan=chan, text=text), "system": system,
                          "profile": "chatmirror", "ask": ask, "source": f"{src}/{key}"})
            n += 1
        print(f"{src}: {n} requests from {len(keys)} conversations")
    frozen.parent.mkdir(parents=True, exist_ok=True)
    frozen.write_text("".join(json.dumps(x) + "\n" for x in seeds), encoding="utf-8")
    by, asks = {}, {}
    for x in seeds:
        by[SHORT[x["model"]]] = by.get(SHORT[x["model"]], 0) + 1
        asks[x["ask"]] = asks.get(x["ask"], 0) + 1
    print(f"{len(seeds)} requests written to {frozen}: {by} {asks}")


def cmd_seeds(a):
    if PROFILE == "chatmirror":
        return cmd_seeds_chatmirror(a)
    if PROFILE == "deckmirror":
        return cmd_seeds_deckmirror(a)
    if PROFILE == "plain":
        return cmd_seeds_plain(a)
    d, c, ledger = a.dir, client(), Ledger(a.dir)
    seeds_path = d / "meta/seeds.jsonl"
    seeds = []

    def add(kind, origin, key, prompt, words_hint=None):
        rid = f"{kind}-{origin}-{key}"
        p = prompt + (f" About {words_hint} words." if words_hint else "")
        seeds.append({"id": rid, "kind": kind, "origin": origin, "model": model_for(rid), "prompt": p})

    # Mirrors.
    enron = [json.loads(l) for l in (d / "src/enron.jsonl").read_text(encoding="utf-8").splitlines()][: PLAN["email"]["mirror"]]
    print(f"gists for {len(enron)} emails...")
    for r, g in zip(enron, gist_all(c, ledger, "email", enron)):
        add("email", "mirror", r["id"], g, round(words(r["text"]), -1) or 30)
    ledger.save()
    hn = [json.loads(l) for l in (d / "src/hn_comments.jsonl").read_text(encoding="utf-8").splitlines()][-PLAN["slack"]["mirror"]:]
    print(f"gists for {len(hn)} comments...")
    for r, g in zip(hn, gist_all(c, ledger, "slack", hn)):
        add("slack", "mirror", r["id"], g, round(words(r["text"]), -1) or 40)
    ledger.save()
    for i in range(1, PLAN["memo"]["mirror"] + 1):
        p = (d / f"src/ghostbuster/prompts/{i}.txt").read_text(encoding="utf-8").strip()
        add("memo", "mirror", f"gb{i}", p, round(words((d / f"src/ghostbuster/human/{i}.txt").read_text(encoding="utf-8")), -1))
    talks = {}
    for l in (d / "src/sciduet.jsonl").read_text(encoding="utf-8").splitlines():
        r = json.loads(l)
        talks.setdefault(r["paper"], r)
    for k, r in list(talks.items())[: PLAN["slides"]["mirror"]]:
        n = random.Random(k).randrange(8, 15)
        add("slides", "mirror", hashlib.sha1(str(k).encode()).hexdigest()[:10],
            f"Make a {n}-slide deck for my conference talk on this paper. Give me the text for each slide: a title and "
            f"bullet points.\n\nTitle: {r['paper_title']}\n\nAbstract: {r['abstract']}")
    for l in (d / "src/askhn.jsonl").read_text(encoding="utf-8").splitlines()[: PLAN["chat"]["mirror"]]:
        q = json.loads(l)
        add("chat", "mirror", q["id"], (q["title"] + ("\n\n" + q["text"] if q["text"] else "")).strip())

    # Scenarios.
    for kind in ("slack", "email", "slides", "memo"):
        n = PLAN[kind].get("scenario", 0)
        print(f"{n} {kind} scenarios...")
        for i, s in enumerate(scenarios(c, ledger, kind, n)):
            add(kind, "scenario", f"s{i}", s)
        ledger.save()

    seeds_path.parent.mkdir(parents=True, exist_ok=True)
    seeds_path.write_text("".join(json.dumps(s) + "\n" for s in seeds), encoding="utf-8")
    by = {}
    for s in seeds:
        by[(s["kind"], s["model"])] = by.get((s["kind"], s["model"]), 0) + 1
    print(f"{len(seeds)} requests written; spent so far ${ledger.spent():.2f}")
    for k in sorted(by):
        print(f"  {k[0]:7} {SHORT[k[1]]:11} {by[k]}")


# ------------------------------------------------------------- generation

# Version 2: people paste the finished text, so ask for it. Without this the
# replies carried [Your name] placeholders and "I don't have details..."
# prefaces that never reach a real Slack box or deck.
PROMPT_VERSION = 2
SYSTEM = ("You're helping someone at work. Write the finished text they will send, post or present, exactly as it "
          "should appear. Where a detail is missing (a name, date, number, product), make up a plausible one rather "
          "than leaving a placeholder or asking; vary invented names, avoiding common defaults. No preface or notes to "
          "the user.")


def params(s):
    return {"model": s["model"], "max_tokens": 8000, "output_config": {"effort": "low"}, "system": s.get("system", SYSTEM),
            "messages": [{"role": "user", "content": s["prompt"]}]}


PREAMBLE = re.compile(r"^(here(?:'s| is| are)|sure|certainly|of course|absolutely|great|happy to)\b[^\n]*:\s*$", re.I)
CLOSER = re.compile(r"^(let me know|feel free|i hope|want me to|would you like|if you(?:'d| would) like|happy to)", re.I)
SLIDE = re.compile(r"^\s*(?:#+\s*)?(?:\*\*)?\s*slide\s*\d+\s*(?:[:.\-–—]|\*\*)\s*(?:\*\*)?\s*", re.I)


TABLE_RULE = re.compile(r"^\s*\|?\s*:?-{3,}:?\s*(?:\|\s*:?-{3,}:?\s*)*\|?\s*$")


def unmark(line: str) -> str:
    """What the text looks like once pasted into Slack, Outlook or PowerPoint."""
    if TABLE_RULE.match(line):
        return ""
    if line.strip().startswith("|") and line.strip().endswith("|"):
        # A markdown table row becomes cells, as a pasted table reads.
        line = " | ".join(c.strip() for c in line.strip().strip("|").split("|"))
    line = re.sub(r"^\s*#{1,6}\s*", "", line)
    line = re.sub(r"^\s*(?:[-*•]|\d+[.)])\s+", "", line)
    line = re.sub(r"\*\*(.+?)\*\*|__(.+?)__", lambda m: m.group(1) or m.group(2), line)
    line = re.sub(r"(?<![\w*])\*(?!\s)(.+?)(?<!\s)\*(?![\w*])", r"\1", line)
    return line.rstrip()


def clean(text: str) -> str:
    paras = [p.strip() for p in re.split(r"\n\s*\n", text.strip()) if p.strip()]
    if paras and PREAMBLE.match(paras[0]):
        paras = paras[1:]
    while paras and (CLOSER.match(paras[-1]) or re.fullmatch(r"-{3,}|\*{3,}", paras[-1])):
        paras = paras[:-1]
    out = []
    for p in paras:
        if re.fullmatch(r"-{3,}|\*{3,}|_{3,}", p):
            continue
        lines = [unmark(l) for l in p.splitlines() if l.strip()]
        out.append("\n".join(l for l in lines if l))
    return "\n\n".join(out)


def split_slides(text: str):
    lines = text.strip().splitlines()
    while lines and (not lines[-1].strip() or CLOSER.match(lines[-1].strip())):
        lines.pop()
    marked = any(SLIDE.match(l) for l in lines)
    starts = (lambda l: SLIDE.match(l)) if marked else (lambda l: re.match(r"^\s*#{1,3}\s", l))
    slides, cur = [], []
    for line in lines:
        if starts(line):
            if cur:
                slides.append(cur)
            rest = SLIDE.sub("", line) if marked else line
            rest = unmark(rest).strip().strip("*").strip()
            cur = [rest] if rest else []
        elif line.strip() and not re.fullmatch(r"\s*(-{3,}|\*{3,})\s*", line):
            cur.append(line)
    if cur:
        slides.append(cur)
    if slides and (PREAMBLE.match(" ".join(slides[0])) or (marked and lines and not starts(lines[0]))):
        slides = slides[1:]
    out = []
    for s in slides:
        ls = [unmark(l) for l in s]
        ls = [l for l in ls if l and not re.match(r"^(speaker notes?|notes?|visual|image|graphic)\s*:", l, re.I)]
        # Structural part labels ("Title:", "Body:") are layout, not voice: keep
        # the text after them, drop label-only lines.
        ls = [PART_LABEL.sub("", l) for l in ls]
        ls = [l for l in ls if l.strip()]
        if words(" ".join(ls)) >= 5:
            out.append("\n".join(ls))
    return out


PART_LABEL = re.compile(r"^\s*(?:title|subtitle|sub-title|heading|body|body text|content|bullets?|footer|date)\s*:\s*", re.I)
PLACEHOLDER = re.compile(r"\[(?:your|insert|name|date|company|client|x+|tbd|\w+ name)[^\]]{0,40}\]", re.I)
PREFACE = re.compile(r"^(i don't have|i do not have|since i don't|i can't|note:|i've (?:assumed|made up|filled))", re.I)


RUN = "r1"


def drop_signature_placeholders(text: str) -> str:
    """'Thanks,\n[Your Name]\n[Title]' at the end of an email: the mail client
    adds the real signature, so drop those lines and keep the email."""
    lines = text.rstrip().splitlines()
    tail = 0
    sig = re.compile(r"^\s*(?:\[[^\]]{1,40}\][\s|,•·/-]*)+$")
    while tail < min(6, len(lines)) and (sig.match(lines[-1 - tail]) or PLACEHOLDER.search(lines[-1 - tail])
                                         or not lines[-1 - tail].strip()):
        tail += 1
    return "\n".join(lines[: len(lines) - tail]) if tail else text


HEADER = re.compile(r"^\s*(?:\*\*)?(?:subject|re|to|from|cc|bcc|date)\s*:", re.I)


def drop_echo(s, text):
    """Drop lines a person wouldn't paste: an email's Subject/To header lines,
    and a chat answer that opens by restating the question ("Ask HN: ...")."""
    lines = text.strip().splitlines()
    if s["kind"] == "email":
        while lines and (HEADER.match(lines[0]) or not lines[0].strip()):
            lines.pop(0)
    if s["kind"] == "chat" and lines:
        first = re.sub(r"^[#*\s]+|[*\s]+$", "", lines[0]).lower()
        asked = s["prompt"].strip().splitlines()[0].strip().lower()
        if re.match(r"(?:ask|tell) hn\b", first) or (first and first == asked):
            lines.pop(0)
            while lines and not lines[0].strip():
                lines.pop(0)
    return "\n".join(lines)


def save_result(d: Path, s, text: str, keep_raw=False):
    if not keep_raw:
        (d / f"raw/{RUN}").mkdir(parents=True, exist_ok=True)
        (d / f"raw/{RUN}/{s['id']}.json").write_text(json.dumps({"seed": s, "text": text, "version": PROMPT_VERSION, "run": RUN}), encoding="utf-8")
    src = f"{SHORT[s['model']]}_{RUN}"
    paras = [p for p in re.split(r"\n\s*\n", text.strip())]
    if paras and PREFACE.match(paras[0].strip()):
        text = "\n\n".join(paras[1:])
    if s["kind"] in ("email", "slack", "memo"):
        text = drop_signature_placeholders(text)
    text = drop_echo(s, text)
    if PLACEHOLDER.search(text):
        # Kept aside, not scored: real pasted text has no [Your name].
        write(d / f"residue/{s['kind']}/{src}/{s['id']}.txt", text)
        return
    if s["kind"] == "slides":
        slides = split_slides(text)
        for i, sl in enumerate(slides):
            write(d / f"text/slides/{src}/{s['id']}-{i:02d}.txt", sl)
        if slides:
            # The whole deck as one unit, for deck-level scoring.
            write(d / f"text/deck/{src}/{s['id']}.txt", "\n".join(slides))
    else:
        body = clean(text)
        if body:
            write(d / f"text/{s['kind']}/{src}/{s['id']}.txt", body)


def load_seeds(d):
    """The run's frozen request list; made from meta/seeds.jsonl the first time."""
    frozen = d / f"meta/{RUN}/seeds.jsonl"
    if not frozen.exists():
        frozen.parent.mkdir(parents=True, exist_ok=True)
        frozen.write_text((d / "meta/seeds.jsonl").read_text(encoding="utf-8"))
    return [json.loads(l) for l in frozen.read_text(encoding="utf-8").splitlines()]


def write_manifest(d, ledger, **extra):
    path = d / f"meta/{RUN}/manifest.json"
    m = json.loads(path.read_text(encoding="utf-8")) if path.exists() else {"run": RUN, "created": time.strftime("%Y-%m-%dT%H:%M:%S%z")}
    seeds = load_seeds(d)
    run_ids = {s["id"] for s in seeds}
    m.update({
        "prompt_version": PROMPT_VERSION, "system_prompt": SYSTEM, "profile": PROFILE,
        "plain_styles": PLAIN_STYLES if PROFILE in ("plain", "deckmirror", "chatmirror") else None, "effort": "low", "max_tokens": 8000,
        "models": sorted({s["model"] for s in seeds}), "requests": len(seeds),
        "plan": plan(), "answered": len(done_ids(d)),
        "usd_spent_run": round(run_spent(ledger, seeds), 2),
        "usd_spent": round(sum(c["usd"] for c in ledger.data["calls"] if c["id"] in run_ids), 2),
        "updated": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    })
    try:
        import subprocess
        m.setdefault("code_commits", [])
        h = subprocess.run(["git", "-C", str(Path(__file__).parent), "rev-parse", "--short", "HEAD"],
                           capture_output=True, text=True).stdout.strip()
        if h and h not in m["code_commits"]:
            m["code_commits"].append(h)
    except Exception:  # noqa: BLE001
        pass
    counts = {}
    for p in (d / "text").glob(f"*/*_{RUN}/*.txt"):
        k = f"{p.parent.parent.name}/{p.parent.name}"
        counts[k] = counts.get(k, 0) + 1
    m["files"] = dict(sorted(counts.items()))
    m.update(extra)
    path.write_text(json.dumps(m, indent=1), encoding="utf-8")


def done_ids(d):
    """Requests already answered with the current prompt version."""
    out = set()
    for p in (d / f"raw/{RUN}").glob("*.json") if (d / f"raw/{RUN}").exists() else []:
        try:
            if json.loads(p.read_text(encoding="utf-8")).get("version") == PROMPT_VERSION:
                out.add(p.stem)
        except json.JSONDecodeError:
            pass
    return out


def cmd_pilot(a):
    d, c, ledger = a.dir, client(), Ledger(a.dir)
    seeds = load_seeds(d)
    rng = random.Random(4)
    pick = []
    for kind in plan():
        pool = [s for s in seeds if s["kind"] == kind]
        pick += rng.sample(pool, min({"default": 10, "deckmirror": 6, "chatmirror": 8}.get(PROFILE, 4), len(pool)))

    def one(s):
        msg = c.messages.create(**params(s))
        return s, msg

    with cf.ThreadPoolExecutor(5) as ex:
        for s, msg in ex.map(one, pick):
            ledger.add(s["id"], s["model"], usage_of(msg), False)
            save_result(d, s, text_of(msg))
    ledger.save()
    write_manifest(d, ledger)
    print(f"pilot: {len(pick)} done, spent so far ${ledger.spent():.2f}")
    est = projection(d, ledger, seeds)
    print(f"projected cost of the rest as batches: ${est:.2f} (with 15% margin); this run so far "
          f"${run_spent(ledger, seeds):.2f}; cap ${a.cap:.2f} for this run")
    for kind in plan():
        s = next(x for x in pick if x["kind"] == kind)
        raw = json.loads((d / f"raw/{RUN}/{s['id']}.json").read_text(encoding="utf-8"))["text"]
        print(f"\n===== {kind} / {SHORT[s['model']]}\nPROMPT: {s['prompt'][:300]}\n----- reply\n{raw[:1500]}")


def projection(d, ledger, seeds, only=None):
    """Projected batch cost of `only` (default: every unanswered seed), from the
    token counts measured on all of `seeds` so far."""
    done = done_ids(d)
    calls = {c["id"]: c for c in ledger.data["calls"]}
    stats = {}
    for s in seeds:
        c = calls.get(s["id"])
        if c:
            stats.setdefault((s["kind"], s["model"]), []).append(c)
            stats.setdefault((None, s["model"]), []).append(c)
    total = 0.0
    for s in (only if only is not None else seeds):
        if s["id"] in done:
            continue
        ref = stats.get((s["kind"], s["model"])) or stats.get((None, s["model"]))
        if not ref:  # nothing measured for this model yet: assume long replies
            tin, tout = 400, 2500
        else:
            tin = sum(c["in"] for c in ref) / len(ref)
            tout = sum(c["out"] for c in ref) / len(ref)
        pin, pout = PRICES[s["model"]]
        total += (tin * pin + tout * pout) / 1e6 * 0.5
    return total * 1.15


def cmd_run(a):
    d, c, ledger = a.dir, client(), Ledger(a.dir)
    seeds = load_seeds(d)
    done = done_ids(d)
    bpath = d / f"meta/{RUN}/batches.json"
    batches = json.loads(bpath.read_text(encoding="utf-8")) if bpath.exists() else []
    pending = {i for b in batches if not b.get("collected") for i in b["ids"]}
    todo = [s for s in seeds if s["id"] not in done and s["id"] not in pending]
    if not todo:
        print("nothing left to submit")
        return
    est, spent = projection(d, ledger, seeds, only=todo), run_spent(ledger, seeds)
    print(f"{len(todo)} requests; projected ${est:.2f}; spent on this run ${spent:.2f}; cap ${a.cap:.2f} for this run")
    if spent + est > a.cap:
        sys.exit("refusing: this would pass the spending cap")
    from anthropic.types.message_create_params import MessageCreateParamsNonStreaming
    from anthropic.types.messages.batch_create_params import Request
    for model in PRICES:
        group = [s for s in todo if s["model"] == model]
        if not group:
            continue
        reqs = [Request(custom_id=s["id"], params=MessageCreateParamsNonStreaming(**params(s))) for s in group]
        b = c.messages.batches.create(requests=reqs)
        batches.append({"id": b.id, "model": model, "ids": [s["id"] for s in group], "collected": False})
        bpath.write_text(json.dumps(batches, indent=1), encoding="utf-8")
        print(f"submitted {len(group)} to {SHORT[model]}: {b.id}")
    write_manifest(d, ledger, batches=[b["id"] for b in batches])


def cmd_reprocess(a):
    """Rebuild text/ and residue/ for this run from raw/<run>/ with the current
    clean-up rules. No API calls."""
    d = a.dir
    n = 0
    for p in sorted((d / f"raw/{RUN}").glob("*.json")):
        r = json.loads(p.read_text(encoding="utf-8"))
        s = r["seed"]
        src = f"{SHORT[s['model']]}_{RUN}"
        for old in list((d / f"text/{s['kind']}/{src}").glob(f"{s['id']}*.txt")) + \
                list((d / f"residue/{s['kind']}/{src}").glob(f"{s['id']}*.txt")):
            old.unlink()
        save_result(d, s, r["text"], keep_raw=True)
        n += 1
    res = sum(1 for _ in (d / "residue").glob(f"*/*_{RUN}/*.txt"))
    print(f"reprocessed {n} replies; {res} in residue")
    write_manifest(d, Ledger(d))


def cmd_manifest(a):
    """Write or refresh meta/<run>/manifest.json, e.g. for a run submitted
    before manifests existed. --note adds free text."""
    ledger = Ledger(a.dir)
    extra = {"note": a.note} if a.note else {}
    bpath = a.dir / f"meta/{RUN}/batches.json"
    if bpath.exists():
        extra["batches"] = [b["id"] for b in json.loads(bpath.read_text(encoding="utf-8"))]
    write_manifest(a.dir, ledger, **extra)
    print((a.dir / f"meta/{RUN}/manifest.json").read_text(encoding="utf-8"))


def cmd_collect(a):
    d, c, ledger = a.dir, client(), Ledger(a.dir)
    seeds = {s["id"]: s for s in load_seeds(d)}
    bpath = d / f"meta/{RUN}/batches.json"
    batches = json.loads(bpath.read_text(encoding="utf-8"))
    while True:
        open_ = [b for b in batches if not b["collected"]]
        if not open_:
            break
        for b in open_:
            info = c.messages.batches.retrieve(b["id"])
            if info.processing_status != "ended":
                rc = info.request_counts
                print(f"{SHORT[b['model']]}: {info.processing_status}, {rc.succeeded} done, {rc.processing} processing")
                continue
            failed = 0
            for r in c.messages.batches.results(b["id"]):
                s = seeds[r.custom_id]
                if r.result.type == "succeeded":
                    msg = r.result.message
                    ledger.add(s["id"], s["model"], usage_of(msg), True)
                    if msg.stop_reason != "refusal":
                        save_result(d, s, text_of(msg))
                else:
                    failed += 1
            b["collected"] = True
            bpath.write_text(json.dumps(batches, indent=1), encoding="utf-8")
            ledger.save()
            print(f"{SHORT[b['model']]}: collected ({failed} failed); spent ${ledger.spent():.2f}")
        if any(not b["collected"] for b in batches):
            time.sleep(120)
    counts = {}
    write_manifest(d, ledger)
    for p in (d / "text").glob(f"*/*_{RUN}/*.txt"):
        k = (p.parent.parent.name, p.parent.name)
        counts[k] = counts.get(k, 0) + 1
    for k in sorted(counts):
        print(f"  {k[0]:7} {k[1]:11} {counts[k]}")
    print(f"total spent ${ledger.spent():.2f}")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("cmd", choices=["human", "seeds", "pilot", "run", "collect", "manifest", "reprocess"])
    ap.add_argument("--note", default="", help="manifest: free-text note to record")
    ap.add_argument("--dir", type=Path, default=Path.home() / "Dev/tells-corpus")
    ap.add_argument("--run", default="r1", help="name of this generation run; text goes to <model>_<run>")
    ap.add_argument("--cap", type=float, default=60.0, help="dollars for this run; run refuses to go past it")
    ap.add_argument("--profile", choices=["default", "plain", "deckmirror", "chatmirror"], default="default",
                    help="plain: Claude told to write plainly (run r2); scenarios only, mostly decks. "
                         "deckmirror: Claude rewrites human business decks (run r3). "
                         "chatmirror: Claude writes or rewrites developer-Slack turns (run r4)")
    a = ap.parse_args()
    a.dir = a.dir.expanduser()
    global RUN, PROFILE
    RUN = a.run
    PROFILE = a.profile
    frozen = a.dir / f"meta/{RUN}/seeds.jsonl"
    if PROFILE == "default" and frozen.exists():
        head = frozen.read_text(encoding="utf-8")[:20000]
        # A run's profile follows its frozen seeds.
        if '"profile": "deckmirror"' in head:
            PROFILE = "deckmirror"
        elif '"profile": "chatmirror"' in head:
            PROFILE = "chatmirror"
        elif '"system":' in head:
            PROFILE = "plain"
    {"human": cmd_human, "seeds": cmd_seeds, "pilot": cmd_pilot, "run": cmd_run, "collect": cmd_collect, "manifest": cmd_manifest, "reprocess": cmd_reprocess}[a.cmd](a)


if __name__ == "__main__":
    main()
