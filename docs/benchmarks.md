# Tells benchmarks

Tested December 27, 2026, on public test sets that other groups made. Tells ran as shipped in 0.2.0, at its Normal setting.

**In short, at the same false-alarm rate.** With every detector set to flag at most 0.5% of the human texts in each set, this is the AI text caught:

| Test set | Tells 0.2.0 | Tells 0.1.x | Pangram (paid) | Pangram (open) | desklib | fakespot |
|---|---|---|---|---|---|---|
| Chicago audit, all | 93.4% | 43.3% | 99.8% | 99.2% | 86.8% | 94.8% |
| Chicago audit, short reviews | 96.3% | 80.0% | 99.5% | 98.0% | 73.6% | 88.4% |
| Zhao, paragraphs | 47.6% | 32.5% | – | 55.2% | 27.8% | 24.8% |
| RAID, paragraphs | 49.8% | 51.4% | – | 31.8% | 58.5% | 50.9% |
| DetectRL, paragraphs | 13.1% | 20.2% | – | 26.0% | 37.1% | 39.2% |
| MAGE, paragraphs | 12.6% | 11.7% | – | 1.7% | 44.7% | 26.6% |

Pangram, the strongest detector here, catches more on the two sets with the newest AI models (the audit and Zhao). Tells is weak on AI models from 2023 and earlier (DetectRL and MAGE).

**Out of the box.** At normal settings, Tells flagged fewer human-written texts than each of the six other downloadable detectors on all six test sets, including 0 of 1,983 human passages in the audit and 0 of 91 essays by non-native English writers. Pangram's paid service also flagged 0 of the 1,983. The cost is that Tells misses more AI text than several of them: it caught 74% in the audit, and Pangram's paid service caught 98%. On RAID, DetectRL and MAGE, 0.2.0 catches less than 0.1.x did at its Normal setting, in exchange for far fewer false alarms.

A mark is a hint, not proof.

## Sources

- Audit: [Jabarian and Imas 2025](https://github.com/brianjabarian/DetectionAI), University of Chicago
- TOEFL essays: [Liang et al. 2023](https://github.com/Weixin-Liang/ChatGPT-Detector-Bias)
- [Zhao et al. 2026](https://github.com/YbinZhao/text-detector-evaluation), [DetectRL](https://github.com/NLP2CT/DetectRL), [RAID](https://arxiv.org/abs/2405.07940), [MAGE](https://huggingface.co/datasets/yaful/MAGE)

## How cutoffs work

'catch at x% false alarms' sets each detector's cutoff on the human texts of the same set, allowing at most x% flagged.
'Own cutoff' is Tells' Normal setting, and a score of 0.5 for the others. 95% CIs: 1,000 resamples of both sides (paragraphs by source text), cutoff refitted each time; where no human was flagged, the exact binomial range.

## Read this before quoting a number

- **Two ways to compare.** "Catch at 0.5% false alarms" resets every detector's cutoff on each test set, which nobody does in real use. "Own cutoff" is what a user gets. For Tells that is the packaged Normal setting; for the others it is a score of 0.5, which their makers may not recommend.
- **Test sets are samples.** Zhao: 4,000 texts from github.com/YbinZhao/text-detector-evaluation (GPT-5, Claude Sonnet 4.5, Llama 3.3 70B, Qwen3 32B). DetectRL: its varying-length test sets, 20 to 100 words (ChatGPT, Claude Instant, PaLM and Llama 2 70B; these files don't say which model wrote which text). RAID: 3,989 texts without attacks, sampled from its public training split because the test labels are private (GPT-2, GPT-3, ChatGPT, GPT-4, Cohere, Cohere Chat, Llama Chat, Mistral, Mistral Chat, MPT, MPT Chat). MAGE: 3,890 texts from its test split, 27 generators, all from 2023 or earlier (GPT-3.5, text-davinci-002 and -003, LLaMA 7B to 65B, GLM-130B, FLAN-T5, OPT, T0, BLOOM 7B, GPT-J, GPT-NeoX). Audit: GPT-4.1, Claude Opus 4, Claude Sonnet 4, Gemini 2.0 Flash.
- **Training overlap.** Tells trained on a small sample of RAID's training split (about 3% of Base 3's training text). No RAID text tested here shares 30% or more of its wording with that sample, but the generators and domains are the same, so RAID flatters Tells. desklib and SuperAnnotate also list RAID as training data. Base 3 also trained on human and AI text in the same genres as Zhao (news, reviews, stories, opinion columns), with Zhao's own sources left out.
- **Development use.** Zhao guided the choice between Base 3 versions, and audit results were seen during development. Neither was trained on or used to set cutoffs.
- **The audit is small on humans.** 0.5% of 1,983 human passages is 9; of 292 short reviews it is 1, so the short-review ranges are wide. "0 of 1,983 flagged" means the true rate is probably below about 0.2%, not zero. The audit's human novels are damaged scrapes and its AI "resumes" are stories.
- **Licenses.** Pangram's EditLens models are CC BY-NC-SA (non-commercial). The audit and TOEFL files are MIT.


## University of Chicago audit (Jabarian and Imas 2025)

Unit: one passage. Each was cut into pieces of up to 120 words, every detector scored the same pieces, and the passage's score is their word-weighted mean. Rows marked 'whole passage' give the other detectors the full passage up to their own length limit instead. Pangram's scores are the ones published with the audit, for whole passages; its own cutoff here is 0.5. 53 of 10,051 passages had no scorable text or no Pangram score and are left out for everyone.

### Short reviews (292 human, 1,166 AI)

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 96.3% (95.1–97.7) | 96.7% (95.3–98.0) | 0.00% (0.00–1.26) | 89.4% (87.6–91.1) |
| Tells Base 1 (0.1.x) | 80.0% (56.2–89.0) | 86.4% (57.2–90.2) | 2.05% (0.68–3.77) | 88.3% (86.2–90.0) |
| Pangram (commercial service) | 99.5% (91.0–99.9) | 99.6% (91.5–99.9) | 0.00% (0.00–1.26) | 91.9% (90.5–93.4) |
| Pangram EditLens RoBERTa-large (open) | 98.0% (97.1–99.6) | 98.0% (97.2–99.7) | 1.37% (0.34–2.74) | 99.0% (98.4–99.5) |
| Pangram EditLens RoBERTa-large (open), whole passage | 97.8% (96.6–99.6) | 97.8% (96.8–99.7) | 1.37% (0.34–2.74) | 98.9% (98.2–99.4) |
| desklib v1.01 | 73.6% (68.1–78.9) | 73.8% (69.6–80.3) | 22.60% (17.81–27.40) | 97.2% (96.1–98.0) |
| desklib v1.01, whole passage | 76.3% (71.0–81.2) | 76.5% (72.2–82.2) | 21.92% (17.12–26.71) | 97.2% (96.1–98.0) |
| fakespot RoBERTa | 88.4% (86.5–91.3) | 88.5% (86.8–92.0) | 11.64% (8.22–15.42) | 95.2% (93.9–96.4) |
| fakespot RoBERTa, whole passage | 88.5% (86.6–91.8) | 88.6% (86.9–93.2) | 9.59% (6.16–13.01) | 95.2% (93.9–96.4) |
| SuperAnnotate | 14.4% (5.2–32.4) | 16.1% (5.9–51.3) | 24.66% (19.86–29.79) | 99.2% (98.6–99.7) |
| SuperAnnotate, whole passage | 14.5% (10.8–29.3) | 21.6% (11.7–51.0) | 26.03% (21.58–31.16) | 99.2% (98.6–99.7) |
| Hello-SimpleAI RoBERTa | 4.5% (1.0–8.6) | 4.5% (1.4–9.3) | 9.93% (6.85–13.36) | 30.7% (28.0–33.2) |
| Hello-SimpleAI RoBERTa, whole passage | 4.9% (1.0–8.8) | 5.1% (1.4–9.6) | 9.25% (5.82–12.67) | 29.2% (26.4–31.6) |
| OpenAI RoBERTa (2019) | 0.0% (0.0–0.0) | 0.0% (0.0–0.0) | 16.78% (12.67–20.89) | 3.3% (2.4–4.5) |
| OpenAI RoBERTa (2019), whole passage | 0.0% (0.0–0.2) | 0.0% (0.0–0.3) | 16.78% (12.67–21.23) | 3.3% (2.3–4.3) |

### News and blogs (500 human, 1,993 AI)

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 91.7% (86.6–95.3) | 94.2% (91.4–96.3) | 0.00% (0.00–0.74) | 85.1% (83.6–86.7) |
| Tells Base 1 (0.1.x) | 52.6% (30.7–70.8) | 69.2% (51.4–73.3) | 2.60% (1.40–4.00) | 73.6% (71.6–75.6) |
| Pangram (commercial service) | 99.7% (99.3–99.9) | 99.9% (99.5–100.0) | 0.00% (0.00–0.74) | 98.1% (97.5–98.7) |
| Pangram EditLens RoBERTa-large (open) | 84.1% (52.0–97.7) | 93.9% (83.5–99.2) | 2.40% (1.20–3.80) | 99.1% (98.6–99.5) |
| Pangram EditLens RoBERTa-large (open), whole passage | 86.4% (68.4–93.7) | 91.7% (85.5–98.3) | 2.80% (1.40–4.40) | 98.7% (98.2–99.2) |
| desklib v1.01 | 86.4% (69.8–88.6) | 87.2% (75.5–90.4) | 39.60% (35.20–43.80) | 98.4% (97.8–98.9) |
| desklib v1.01, whole passage | 82.6% (79.1–90.4) | 89.9% (81.9–91.5) | 31.80% (27.40–36.00) | 98.4% (97.8–98.9) |
| fakespot RoBERTa | 90.1% (80.2–94.4) | 93.2% (89.4–95.1) | 25.40% (21.80–29.20) | 99.0% (98.5–99.4) |
| fakespot RoBERTa, whole passage | 93.2% (89.0–95.4) | 94.3% (92.5–96.1) | 17.60% (14.40–21.00) | 99.0% (98.5–99.4) |
| SuperAnnotate | 10.4% (3.1–19.9) | 15.4% (9.6–26.9) | 47.20% (43.00–51.60) | 99.2% (98.8–99.6) |
| SuperAnnotate, whole passage | 2.8% (1.6–3.8) | 3.1% (2.2–8.3) | 55.40% (51.00–60.00) | 99.6% (99.3–99.8) |
| Hello-SimpleAI RoBERTa | 2.6% (1.9–3.8) | 3.1% (2.2–5.9) | 35.20% (31.20–39.60) | 39.3% (37.3–41.3) |
| Hello-SimpleAI RoBERTa, whole passage | 3.3% (2.5–5.1) | 4.5% (3.1–6.0) | 23.20% (19.60–26.80) | 28.0% (26.1–30.2) |
| OpenAI RoBERTa (2019) | 0.0% (0.0–0.2) | 0.1% (0.0–0.3) | 7.20% (5.00–9.60) | 1.5% (1.0–2.0) |
| OpenAI RoBERTa (2019), whole passage | 0.0% (0.0–0.1) | 0.0% (0.0–0.3) | 6.60% (4.40–9.00) | 1.0% (0.6–1.5) |

### Novels and resumes (1,191 human, 4,765 AI)

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 99.8% (99.5–99.9) | 99.9% (99.7–100.0) | 0.00% (0.00–0.31) | 65.2% (63.9–66.6) |
| Tells Base 1 (0.1.x) | 68.7% (55.8–82.3) | 82.5% (70.1–86.7) | 0.00% (0.00–0.31) | 26.6% (25.3–27.8) |
| Pangram (commercial service) | 100.0% (100.0–100.0) | 100.0% (100.0–100.0) | 0.00% (0.00–0.31) | 100.0% (100.0–100.0) |
| Pangram EditLens RoBERTa-large (open) | 100.0% (100.0–100.0) | 100.0% (100.0–100.0) | 0.00% (0.00–0.31) | 100.0% (99.9–100.0) |
| Pangram EditLens RoBERTa-large (open), whole passage | 100.0% (100.0–100.0) | 100.0% (100.0–100.0) | 0.00% (0.00–0.31) | 98.3% (97.9–98.6) |
| desklib v1.01 | 100.0% (99.9–100.0) | 100.0% (99.9–100.0) | 0.25% (0.00–0.59) | 100.0% (99.9–100.0) |
| desklib v1.01, whole passage | 99.9% (99.6–100.0) | 100.0% (99.9–100.0) | 0.59% (0.17–1.01) | 100.0% (99.9–100.0) |
| fakespot RoBERTa | 99.6% (99.2–99.9) | 99.8% (99.7–100.0) | 28.88% (26.53–31.40) | 100.0% (100.0–100.0) |
| fakespot RoBERTa, whole passage | 99.9% (99.6–100.0) | 99.9% (99.8–100.0) | 1.51% (0.84–2.27) | 100.0% (99.9–100.0) |
| SuperAnnotate | 88.0% (85.0–96.1) | 95.9% (89.9–98.6) | 1.93% (1.18–2.77) | 98.9% (98.6–99.1) |
| SuperAnnotate, whole passage | 86.9% (62.9–98.8) | 98.8% (94.2–99.5) | 6.05% (4.70–7.39) | 99.9% (99.8–100.0) |
| Hello-SimpleAI RoBERTa | 24.9% (17.4–33.5) | 33.3% (26.0–38.6) | 0.42% (0.08–0.84) | 24.3% (23.2–25.6) |
| Hello-SimpleAI RoBERTa, whole passage | 2.7% (1.4–5.1) | 5.1% (3.0–8.1) | 0.08% (0.00–0.25) | 1.0% (0.7–1.3) |
| OpenAI RoBERTa (2019) | 5.3% (3.5–8.3) | 7.9% (5.5–10.3) | 0.08% (0.00–0.25) | 2.5% (2.1–3.0) |
| OpenAI RoBERTa (2019), whole passage | 0.1% (0.0–0.3) | 0.2% (0.0–0.3) | 0.50% (0.17–0.92) | 0.1% (0.0–0.2) |

### All six kinds (1,983 human, 7,924 AI)

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 93.4% (89.5–95.4) | 96.2% (93.9–97.8) | 0.00% (0.00–0.19) | 73.8% (72.7–74.7) |
| Tells Base 1 (0.1.x) | 43.3% (33.0–47.1) | 48.0% (44.3–54.1) | 0.96% (0.55–1.41) | 47.5% (46.4–48.5) |
| Pangram (commercial service) | 99.8% (99.6–99.9) | 99.9% (99.8–100.0) | 0.00% (0.00–0.19) | 98.3% (98.1–98.6) |
| Pangram EditLens RoBERTa-large (open) | 99.2% (81.1–99.7) | 99.8% (99.2–99.9) | 0.81% (0.40–1.26) | 99.6% (99.5–99.7) |
| Pangram EditLens RoBERTa-large (open), whole passage | 94.6% (83.9–97.8) | 99.3% (96.2–99.8) | 0.91% (0.50–1.36) | 98.5% (98.2–98.8) |
| desklib v1.01 | 86.8% (83.7–89.1) | 90.1% (87.3–93.8) | 13.46% (11.95–14.93) | 99.2% (99.0–99.3) |
| desklib v1.01, whole passage | 91.9% (87.7–93.1) | 93.0% (92.2–94.7) | 11.60% (10.13–12.96) | 99.2% (99.0–99.3) |
| fakespot RoBERTa | 94.8% (91.7–96.0) | 96.3% (95.2–97.0) | 25.47% (23.45–27.33) | 99.0% (98.8–99.2) |
| fakespot RoBERTa, whole passage | 96.0% (94.4–96.6) | 96.8% (95.9–97.4) | 6.76% (5.65–7.77) | 99.0% (98.8–99.2) |
| SuperAnnotate | 9.6% (6.0–15.6) | 18.8% (11.5–36.8) | 16.69% (15.03–18.21) | 99.0% (98.8–99.2) |
| SuperAnnotate, whole passage | 2.6% (1.0–5.2) | 5.5% (3.2–15.5) | 21.43% (19.62–23.25) | 99.7% (99.6–99.8) |
| Hello-SimpleAI RoBERTa | 1.8% (1.1–2.5) | 2.6% (1.8–3.6) | 10.59% (9.23–11.95) | 29.1% (28.1–30.1) |
| Hello-SimpleAI RoBERTa, whole passage | 1.8% (1.4–2.6) | 2.7% (2.0–3.6) | 7.26% (6.10–8.37) | 12.0% (11.2–12.6) |
| OpenAI RoBERTa (2019) | 0.0% (0.0–0.1) | 0.1% (0.0–0.2) | 4.34% (3.48–5.24) | 2.4% (2.0–2.7) |
| OpenAI RoBERTa (2019), whole passage | 0.0% (0.0–0.1) | 0.1% (0.0–0.1) | 4.44% (3.53–5.35) | 0.8% (0.6–1.0) |

### By AI model, all six kinds: catch at 0.5% false alarms

| detector | claude-opus-4-20250514 (1,980) | claude-sonnet-4-20250514 (1,982) | gemini-2.0-flash (1,979) | gpt-4.1-2025-04-14 (1,983) |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 91.4% (86.1–94.8) | 97.8% (95.7–98.9) | 86.8% (80.2–90.3) | 97.6% (95.6–98.6) |
| Tells Base 1 (0.1.x) | 42.0% (35.2–44.5) | 47.0% (37.9–51.4) | 37.5% (24.4–43.5) | 46.6% (33.4–51.5) |
| Pangram (commercial service) | 99.7% (99.4–100.0) | 99.9% (99.7–100.0) | 99.8% (99.3–99.9) | 99.9% (99.7–100.0) |
| Pangram EditLens RoBERTa-large (open) | 98.9% (67.4–99.8) | 99.7% (89.5–100.0) | 98.2% (76.0–99.2) | 99.8% (92.5–100.0) |
| desklib v1.01 | 75.5% (69.4–79.1) | 95.8% (93.7–97.0) | 87.0% (84.4–88.9) | 88.9% (85.3–91.6) |
| fakespot RoBERTa | 91.4% (84.8–94.6) | 97.8% (96.7–98.4) | 93.0% (90.8–94.6) | 96.8% (94.5–98.0) |
| SuperAnnotate | 5.6% (3.7–9.2) | 10.2% (6.5–18.0) | 9.2% (4.7–19.3) | 13.2% (7.8–21.2) |
| Hello-SimpleAI RoBERTa | 0.7% (0.2–1.3) | 1.2% (0.6–1.9) | 1.0% (0.2–1.6) | 4.3% (3.0–5.8) |
| OpenAI RoBERTa (2019) | 0.0% (0.0–0.0) | 0.0% (0.0–0.0) | 0.0% (0.0–0.0) | 0.1% (0.0–0.2) |

## TOEFL essays by non-native writers (Liang et al. 2023), 91 human essays

Essays wrongly flagged at each detector's own cutoff. Pangram's audit scores don't include these essays.

| detector | scored in pieces | whole essay |
|---|---|---|
| **Tells Base 3** (0.2.0) | 0 of 91 (0.0–4.0%) | – |
| Tells Base 1 (0.1.x) | 1 of 91 (0.0–3.3%) | – |
| Pangram EditLens RoBERTa-large (open) | 4 of 91 (1.1–8.8%) | 5 of 91 (1.1–11.0%) |
| desklib v1.01 | 47 of 91 (40.7–61.5%) | 48 of 91 (42.9–63.7%) |
| fakespot RoBERTa | 65 of 91 (61.5–81.3%) | 63 of 91 (59.3–79.1%) |
| SuperAnnotate | 58 of 91 (52.7–73.6%) | 58 of 91 (52.7–73.6%) |
| Hello-SimpleAI RoBERTa | 39 of 91 (33.0–53.8%) | 39 of 91 (33.0–53.8%) |
| OpenAI RoBERTa (2019) | 51 of 91 (45.1–65.9%) | 53 of 91 (48.4–69.2%) |

## Zhao et al. 2026

### Whole texts (2,000 human, 2,000 AI)

Each detector reads up to its own limit: Tells 256 tokens, desklib 768, the others 512.

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 68.6% (64.3–74.8) | 76.0% (69.6–79.3) | 0.05% (0.00–0.15) | 55.5% (53.2–57.6) |
| Tells Base 1 (0.1.x) | 35.8% (32.1–41.7) | 42.5% (37.4–45.5) | 1.45% (0.95–1.95) | 44.4% (42.2–46.5) |
| Pangram EditLens RoBERTa-large (open) | 88.8% (80.1–92.0) | 91.9% (89.4–94.2) | 0.15% (0.00–0.30) | 76.7% (74.8–78.5) |
| desklib v1.01 | 49.8% (44.9–56.9) | 57.1% (52.3–60.6) | 11.05% (9.70–12.45) | 81.3% (79.6–83.2) |
| fakespot RoBERTa | 48.8% (46.1–54.8) | 54.7% (50.0–57.8) | 26.95% (25.00–28.95) | 83.0% (81.3–84.7) |
| SuperAnnotate | 20.9% (15.4–29.5) | 31.1% (21.8–42.1) | 32.75% (30.80–34.90) | 89.7% (88.3–91.0) |
| Hello-SimpleAI RoBERTa | 2.1% (0.9–3.8) | 3.5% (2.6–5.3) | 15.70% (14.15–17.40) | 20.2% (18.6–22.1) |
| OpenAI RoBERTa (2019) | 3.5% (1.8–5.0) | 4.7% (3.6–5.8) | 5.70% (4.70–6.70) | 8.8% (7.6–10.1) |

### Paragraphs of 15–120 words (3,753 human, 4,575 AI)

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 47.6% (44.2–53.7) | 59.2% (53.1–63.0) | 0.59% (0.38–0.83) | 49.9% (48.1–51.6) |
| Tells Base 1 (0.1.x) | 32.5% (28.2–36.6) | 38.3% (35.2–41.7) | 2.40% (1.90–2.95) | 48.5% (46.7–50.2) |
| Pangram EditLens RoBERTa-large (open) | 55.2% (49.0–61.7) | 65.1% (59.4–72.7) | 1.17% (0.80–1.58) | 68.8% (67.1–70.4) |
| desklib v1.01 | 27.8% (21.2–32.4) | 33.9% (30.7–37.3) | 30.59% (28.99–32.22) | 74.8% (73.2–76.5) |
| fakespot RoBERTa | 24.8% (22.6–28.3) | 29.4% (26.7–33.7) | 52.65% (50.76–54.76) | 81.4% (80.0–82.8) |
| SuperAnnotate | 5.6% (4.2–8.8) | 11.3% (7.7–17.5) | 41.91% (39.87–44.06) | 85.7% (84.2–87.1) |
| Hello-SimpleAI RoBERTa | 2.1% (1.4–2.9) | 3.3% (2.3–4.3) | 29.26% (27.63–31.11) | 30.3% (28.3–32.2) |
| OpenAI RoBERTa (2019) | 1.9% (1.4–3.0) | 3.2% (2.4–4.2) | 12.34% (11.34–13.39) | 13.1% (11.8–14.3) |

### By AI model, whole texts: catch at 0.5% false alarms

| detector | claude-sonnet-4.5 (500) | gpt-5 (500) | llama-3.3-70b (500) | qwen3-32b (500) |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 57.4% (52.8–63.0) | 77.0% (71.6–81.6) | 70.0% (62.6–79.2) | 70.0% (64.6–77.8) |
| Tells Base 1 (0.1.x) | 31.6% (26.8–38.2) | 29.0% (24.8–34.8) | 42.6% (36.2–52.2) | 40.0% (34.4–46.8) |
| Pangram EditLens RoBERTa-large (open) | 82.8% (71.8–87.6) | 81.0% (68.4–87.4) | 94.8% (87.4–96.8) | 96.4% (92.4–98.8) |
| desklib v1.01 | 50.4% (44.4–59.2) | 13.4% (8.2–19.2) | 80.2% (75.8–86.8) | 55.0% (48.8–64.8) |
| fakespot RoBERTa | 40.8% (36.2–49.6) | 7.8% (5.4–12.8) | 87.2% (84.2–91.0) | 59.4% (54.2–68.6) |
| SuperAnnotate | 18.6% (13.2–24.2) | 6.0% (3.4–9.4) | 40.0% (28.8–57.0) | 19.2% (13.4–28.8) |
| Hello-SimpleAI RoBERTa | 0.4% (0.0–1.6) | 0.0% (0.0–0.6) | 7.6% (3.4–14.0) | 0.4% (0.0–1.0) |
| OpenAI RoBERTa (2019) | 0.2% (0.0–0.8) | 0.0% (0.0–0.0) | 13.8% (7.6–19.6) | 0.0% (0.0–0.4) |

## DetectRL, 20–100 words

### Whole texts (2,250 human, 2,250 AI)

Each detector reads up to its own limit: Tells 256 tokens, desklib 768, the others 512.

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 13.0% (9.6–18.8) | 19.0% (15.2–24.7) | 1.07% (0.67–1.51) | 20.8% (19.2–22.5) |
| Tells Base 1 (0.1.x) | 19.7% (14.1–24.3) | 25.1% (21.6–30.6) | 3.60% (2.84–4.36) | 42.2% (40.2–44.2) |
| Pangram EditLens RoBERTa-large (open) | 22.1% (16.6–28.3) | 29.2% (24.3–36.9) | 2.44% (1.78–3.07) | 44.8% (42.7–46.8) |
| desklib v1.01 | 33.3% (28.9–38.1) | 39.2% (34.3–43.8) | 35.33% (33.29–37.42) | 85.8% (84.4–87.2) |
| fakespot RoBERTa | 35.0% (27.4–38.2) | 38.8% (34.9–41.5) | 44.00% (42.00–46.13) | 86.5% (85.2–87.9) |
| SuperAnnotate | 2.4% (0.9–6.4) | 7.5% (2.7–11.6) | 33.56% (31.55–35.51) | 85.6% (84.2–87.1) |
| Hello-SimpleAI RoBERTa | 8.1% (4.5–10.2) | 11.4% (8.4–14.3) | 19.33% (17.87–21.02) | 52.5% (50.4–54.6) |
| OpenAI RoBERTa (2019) | 6.5% (4.7–8.8) | 9.0% (6.9–11.5) | 20.58% (19.02–22.27) | 38.9% (36.9–40.8) |

### Paragraphs of 15–120 words (1,949 human, 1,993 AI)

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 13.1% (10.1–19.9) | 20.4% (15.1–25.9) | 1.23% (0.77–1.74) | 23.4% (21.6–25.3) |
| Tells Base 1 (0.1.x) | 20.2% (14.2–26.3) | 26.8% (22.1–32.9) | 3.75% (2.92–4.67) | 46.3% (44.1–48.5) |
| Pangram EditLens RoBERTa-large (open) | 26.0% (18.7–31.5) | 36.2% (27.5–41.2) | 1.74% (1.23–2.36) | 45.7% (43.7–47.9) |
| desklib v1.01 | 37.1% (31.8–41.5) | 42.2% (37.5–49.6) | 28.17% (26.27–30.17) | 85.5% (84.0–87.1) |
| fakespot RoBERTa | 39.2% (24.1–42.1) | 43.2% (39.0–45.8) | 45.51% (43.30–47.67) | 90.1% (88.8–91.4) |
| SuperAnnotate | 2.4% (1.0–6.9) | 7.7% (2.7–11.7) | 30.02% (28.06–32.02) | 86.6% (85.0–88.1) |
| Hello-SimpleAI RoBERTa | 9.3% (5.0–12.1) | 12.8% (9.5–15.2) | 19.39% (17.65–21.40) | 52.8% (50.6–54.9) |
| OpenAI RoBERTa (2019) | 10.5% (9.0–13.2) | 13.5% (11.1–17.9) | 15.55% (13.85–17.09) | 37.4% (35.3–39.5) |

## RAID sample

### Whole texts (2,000 human, 1,989 AI)

Each detector reads up to its own limit: Tells 256 tokens, desklib 768, the others 512.

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 74.7% (72.6–78.7) | 79.2% (75.7–81.1) | 0.00% (0.00–0.18) | 63.5% (61.2–65.7) |
| Tells Base 1 (0.1.x) | 72.4% (67.3–76.9) | 77.4% (73.5–80.2) | 1.30% (0.80–1.80) | 78.0% (76.2–79.8) |
| Pangram EditLens RoBERTa-large (open) | 42.6% (39.3–45.2) | 44.0% (41.8–47.1) | 0.40% (0.15–0.70) | 41.8% (39.8–44.1) |
| desklib v1.01 | 90.8% (88.9–92.7) | 92.1% (90.6–93.8) | 3.80% (3.00–4.70) | 95.5% (94.6–96.4) |
| fakespot RoBERTa | 97.4% (95.6–98.1) | 97.9% (97.2–98.5) | 6.65% (5.55–7.80) | 99.2% (98.8–99.5) |
| SuperAnnotate | 8.2% (3.2–22.4) | 29.8% (10.6–40.4) | 35.00% (33.05–37.05) | 90.7% (89.5–92.0) |
| Hello-SimpleAI RoBERTa | 23.6% (20.4–28.0) | 28.6% (23.8–30.7) | 13.50% (11.95–15.00) | 50.5% (48.3–52.6) |
| OpenAI RoBERTa (2019) | 39.2% (9.9–44.0) | 43.3% (39.8–47.4) | 6.90% (5.70–8.00) | 60.0% (57.8–62.2) |

### Paragraphs of 15–120 words (6,955 human, 8,240 AI)

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 49.8% (45.2–54.5) | 55.8% (53.2–59.3) | 0.23% (0.12–0.36) | 41.4% (39.3–43.6) |
| Tells Base 1 (0.1.x) | 51.4% (48.2–56.9) | 61.5% (57.5–65.4) | 2.72% (2.31–3.18) | 74.9% (73.1–76.8) |
| Pangram EditLens RoBERTa-large (open) | 31.8% (28.8–35.2) | 36.8% (34.4–39.5) | 2.66% (2.22–3.11) | 44.7% (42.7–47.0) |
| desklib v1.01 | 58.5% (55.3–61.8) | 64.1% (61.4–67.9) | 13.01% (11.94–14.15) | 95.3% (94.6–95.8) |
| fakespot RoBERTa | 50.9% (47.9–54.3) | 55.3% (52.5–58.2) | 51.92% (50.09–53.69) | 97.3% (96.9–97.8) |
| SuperAnnotate | 5.7% (3.9–7.4) | 11.8% (8.2–16.5) | 37.21% (34.89–39.44) | 91.5% (90.6–92.4) |
| Hello-SimpleAI RoBERTa | 20.3% (18.1–23.9) | 25.2% (23.0–28.2) | 26.97% (24.86–28.97) | 68.7% (66.8–70.5) |
| OpenAI RoBERTa (2019) | 7.8% (6.2–10.5) | 12.4% (10.1–15.9) | 12.62% (11.76–13.61) | 61.0% (59.3–62.8) |

## MAGE test sample

### Whole texts (2,000 human, 1,890 AI)

Each detector reads up to its own limit: Tells 256 tokens, desklib 768, the others 512.

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 12.4% (9.6–16.2) | 16.1% (13.2–21.0) | 0.15% (0.00–0.35) | 7.4% (6.2–8.5) |
| Tells Base 1 (0.1.x) | 7.7% (4.8–10.9) | 11.9% (8.1–14.2) | 5.70% (4.75–6.75) | 26.5% (24.4–28.7) |
| Pangram EditLens RoBERTa-large (open) | 2.7% (2.0–3.4) | 3.1% (2.3–4.1) | 5.25% (4.25–6.20) | 6.8% (5.8–7.9) |
| desklib v1.01 | 48.3% (42.6–54.3) | 54.5% (48.5–58.1) | 30.00% (28.00–32.10) | 92.0% (90.7–93.2) |
| fakespot RoBERTa | 31.4% (25.3–33.9) | 33.1% (30.7–37.0) | 40.90% (38.90–43.05) | 79.2% (77.4–80.9) |
| SuperAnnotate | 0.4% (0.1–1.2) | 1.1% (0.6–2.0) | 44.05% (42.05–46.20) | 60.5% (58.5–62.6) |
| Hello-SimpleAI RoBERTa | 2.2% (0.7–3.1) | 3.1% (2.0–5.5) | 31.35% (29.50–33.35) | 34.3% (32.3–36.6) |
| OpenAI RoBERTa (2019) | 17.0% (12.7–19.0) | 18.2% (16.4–22.1) | 16.50% (14.90–18.05) | 43.9% (41.8–46.1) |

### Paragraphs of 15–120 words (4,486 human, 4,877 AI)

| detector | catch at 0.5% false alarms | catch at 1% | own cutoff: human flagged | own cutoff: AI caught |
|---|---|---|---|---|
| **Tells Base 3** (0.2.0) | 12.6% (9.8–15.0) | 16.6% (13.8–19.7) | 0.31% (0.16–0.49) | 10.1% (8.8–11.3) |
| Tells Base 1 (0.1.x) | 11.7% (9.4–16.9) | 18.5% (15.7–20.5) | 4.37% (3.73–5.02) | 32.9% (31.0–34.8) |
| Pangram EditLens RoBERTa-large (open) | 1.7% (1.3–2.2) | 2.4% (1.7–3.4) | 4.30% (3.71–4.99) | 9.0% (8.0–10.0) |
| desklib v1.01 | 44.7% (41.6–49.3) | 51.5% (48.3–55.7) | 31.30% (29.56–33.11) | 93.5% (92.8–94.4) |
| fakespot RoBERTa | 26.6% (22.0–29.5) | 31.0% (28.2–33.8) | 48.97% (46.82–51.10) | 86.8% (85.6–87.9) |
| SuperAnnotate | 1.4% (1.0–2.2) | 2.4% (1.9–3.0) | 39.37% (37.01–41.53) | 65.9% (64.1–67.8) |
| Hello-SimpleAI RoBERTa | 3.7% (2.6–4.8) | 5.6% (4.1–7.0) | 34.35% (32.20–36.38) | 43.0% (40.6–45.3) |
| OpenAI RoBERTa (2019) | 20.4% (18.4–23.0) | 24.6% (21.6–27.1) | 15.40% (14.29–16.50) | 50.3% (48.0–52.7) |
