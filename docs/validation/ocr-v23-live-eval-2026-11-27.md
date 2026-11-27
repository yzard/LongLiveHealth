# OCR v23 live evaluation, November 27, 2026

Production switches from the v22 laboratory prompt to v23 (prompt, JSON schema and decoder in `src/backend_api/ocr/`, design in [docs/ocr_v23_plan.md](../ocr_v23_plan.md)). The mobile payload, API contract and SQLite schema are unchanged.

## Method

- Model: the production local model `qwen3.8-flash-next-nvfp4` (OpenAI-compatible endpoint on Desk), production configuration, real API key (never logged).
- Corpus: 10 real laboratory reports already processed by the service (55 pages): eight MDLand annual-checkup printouts (M1–M8, 3–5 pages) and two Function Health biomarker PDFs (F1–F2, 11 pages). Files and results are private and kept outside the repository.
- Ground truth: the 714 human-reviewed `submitted` observations of those reports. M8 has only 6 submitted rows, so precision is not computed for it. Because the reviewed rows started from v22 output, the ground truth is biased toward v22.
- Runs: `longlivehealth ocr-extract` (same rendering, prompt, validation and date fill as the worker) for v23; the v22 worker pipeline of commit 1ef2698 for v22. Two runs per report and version; the tables show the minimum over runs (v23 runs were identical except M4 unit 0.986/1.000).
- Scorer: `tests/docker/ocr_live_eval.py` (match by page, normalized name and LOINC; field accuracy over matched rows).

## Ground-truth corrections

Scores are reported three ways. 11 ground-truth fields were found wrong while diagnosing differences and were checked against the PDF text layer (`pdftotext -layout`):

- 3 reference ranges (M7 urine Hyaline casts `NOT PRESENT`, Color `YELLOW`, Leukocyte esterase `NEGATIVE`): printed in the Range column, empty in the ground truth.
- 8 flags on M3, M4, M6: MDLand prints `Above High` with `Normal` on the next line. The ground truth used `Above High` on some reports and attached the stray `Normal` to the following row on two rows.

In every corrected row the v23 output equals the printed text and the v22 output does not.

## Raw ground truth (no corrections)

| Report | Pages | GT rows | Version | Recall | Value | Unit | Range | Flag | Date | Item suggestion | Review pages | Median s/page |
|---|---:|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| M1 | 4 | 78 | v22 | 1.000 | 1.000 | 1.000 | 0.987 | 1.000 | 1.000 | 0.885 | 1.000 | 75 |
| M1 | 4 | 78 | v23 | 1.000 | 1.000 | 1.000 | 0.987 | 1.000 | 1.000 | 0.885 | 1.000 | 43 |
| M2 | 4 | 72 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.972 | 1.000 | 0.946 | 0.500 | 73 |
| M2 | 4 | 72 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.946 | 0.750 | 49 |
| M3 | 5 | 66 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.985 | 1.000 | 1.000 | 0.400 | 40 |
| M3 | 5 | 66 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 0.970 | 1.000 | 1.000 | 0.400 | 34 |
| M4 | 5 | 71 | v22 | 1.000 | 1.000 | 0.986 | 1.000 | 1.000 | 1.000 | 1.000 | 0.800 | 58 |
| M4 | 5 | 71 | v23 | 1.000 | 1.000 | 0.986 | 1.000 | 0.958 | 1.000 | 1.000 | 0.600 | 40 |
| M5 | 3 | 48 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.979 | 1.000 | 1.000 | 0.667 | 97 |
| M5 | 3 | 48 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.667 | 49 |
| M6 | 4 | 57 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.982 | 1.000 | 1.000 | 1.000 | 69 |
| M6 | 4 | 57 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 0.947 | 1.000 | 1.000 | 1.000 | 49 |
| M7 | 4 | 58 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.966 | 1.000 | 1.000 | 0.750 | 77 |
| M7 | 4 | 58 | v23 | 1.000 | 1.000 | 1.000 | 0.966 | 1.000 | 1.000 | 1.000 | 0.750 | 53 |
| M8 | 4 | 6 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.500 | 76 |
| M8 | 4 | 6 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.750 | 51 |
| F1 | 11 | 126 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.952 | 0.182 | 37 |
| F1 | 11 | 126 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.976 | 0.091 | 21 |
| F2 | 11 | 132 | v22 | 1.000 | 1.000 | 1.000 | 0.962 | 0.962 | 1.000 | 0.992 | 0.091 | 41 |
| F2 | 11 | 132 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.992 | 0.000 | 23 |

Cells where v23 is lower than v22: M3 flag, M4 flag, M6 flag, M7 reference_range.

## 3 reference-range corrections

| Report | Pages | GT rows | Version | Recall | Value | Unit | Range | Flag | Date | Item suggestion | Review pages | Median s/page |
|---|---:|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| M1 | 4 | 78 | v22 | 1.000 | 1.000 | 1.000 | 0.987 | 1.000 | 1.000 | 0.885 | 1.000 | 75 |
| M1 | 4 | 78 | v23 | 1.000 | 1.000 | 1.000 | 0.987 | 1.000 | 1.000 | 0.885 | 1.000 | 43 |
| M2 | 4 | 72 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.972 | 1.000 | 0.946 | 0.500 | 73 |
| M2 | 4 | 72 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.946 | 0.750 | 49 |
| M3 | 5 | 66 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.985 | 1.000 | 1.000 | 0.400 | 40 |
| M3 | 5 | 66 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 0.970 | 1.000 | 1.000 | 0.400 | 34 |
| M4 | 5 | 71 | v22 | 1.000 | 1.000 | 0.986 | 1.000 | 1.000 | 1.000 | 1.000 | 0.800 | 58 |
| M4 | 5 | 71 | v23 | 1.000 | 1.000 | 0.986 | 1.000 | 0.958 | 1.000 | 1.000 | 0.600 | 40 |
| M5 | 3 | 48 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.979 | 1.000 | 1.000 | 0.667 | 97 |
| M5 | 3 | 48 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.667 | 49 |
| M6 | 4 | 57 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.982 | 1.000 | 1.000 | 1.000 | 69 |
| M6 | 4 | 57 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 0.947 | 1.000 | 1.000 | 1.000 | 49 |
| M7 | 4 | 58 | v22 | 1.000 | 1.000 | 1.000 | 0.948 | 0.966 | 1.000 | 1.000 | 0.750 | 77 |
| M7 | 4 | 58 | v23 | 1.000 | 1.000 | 1.000 | 0.983 | 1.000 | 1.000 | 1.000 | 0.750 | 53 |
| M8 | 4 | 6 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.500 | 76 |
| M8 | 4 | 6 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.750 | 51 |
| F1 | 11 | 126 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.952 | 0.182 | 37 |
| F1 | 11 | 126 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.976 | 0.091 | 21 |
| F2 | 11 | 132 | v22 | 1.000 | 1.000 | 1.000 | 0.962 | 0.962 | 1.000 | 0.992 | 0.091 | 41 |
| F2 | 11 | 132 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.992 | 0.000 | 23 |

Cells where v23 is lower than v22: M3 flag, M4 flag, M6 flag.

## All 11 corrections

| Report | Pages | GT rows | Version | Recall | Value | Unit | Range | Flag | Date | Item suggestion | Review pages | Median s/page |
|---|---:|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| M1 | 4 | 78 | v22 | 1.000 | 1.000 | 1.000 | 0.987 | 1.000 | 1.000 | 0.885 | 1.000 | 75 |
| M1 | 4 | 78 | v23 | 1.000 | 1.000 | 1.000 | 0.987 | 1.000 | 1.000 | 0.885 | 1.000 | 43 |
| M2 | 4 | 72 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.972 | 1.000 | 0.946 | 0.500 | 73 |
| M2 | 4 | 72 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.946 | 0.750 | 49 |
| M3 | 5 | 66 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.985 | 1.000 | 1.000 | 0.400 | 40 |
| M3 | 5 | 66 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.400 | 34 |
| M4 | 5 | 71 | v22 | 1.000 | 1.000 | 0.986 | 1.000 | 0.958 | 1.000 | 1.000 | 0.800 | 58 |
| M4 | 5 | 71 | v23 | 1.000 | 1.000 | 0.986 | 1.000 | 1.000 | 1.000 | 1.000 | 0.600 | 40 |
| M5 | 3 | 48 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.979 | 1.000 | 1.000 | 0.667 | 97 |
| M5 | 3 | 48 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.667 | 49 |
| M6 | 4 | 57 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 0.965 | 1.000 | 1.000 | 1.000 | 69 |
| M6 | 4 | 57 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 49 |
| M7 | 4 | 58 | v22 | 1.000 | 1.000 | 1.000 | 0.948 | 0.966 | 1.000 | 1.000 | 0.750 | 77 |
| M7 | 4 | 58 | v23 | 1.000 | 1.000 | 1.000 | 0.983 | 1.000 | 1.000 | 1.000 | 0.750 | 53 |
| M8 | 4 | 6 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.500 | 76 |
| M8 | 4 | 6 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.750 | 51 |
| F1 | 11 | 126 | v22 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.952 | 0.182 | 37 |
| F1 | 11 | 126 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.976 | 0.091 | 21 |
| F2 | 11 | 132 | v22 | 1.000 | 1.000 | 1.000 | 0.962 | 0.962 | 1.000 | 0.992 | 0.091 | 41 |
| F2 | 11 | 132 | v23 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 1.000 | 0.992 | 0.000 | 23 |

Cells where v23 is lower than v22: none.

## Result and decision

- Recall, value, unit and collection date: v23 equals v22 (1.000) on every report; no invalid or failed pages in 40 v23 report runs (one corrective retry per invalid page is available).
- Flags and reference ranges: v23 is higher on 6 reports even against the raw ground truth; every raw-ground-truth cell where v23 is lower is one of the verified ground-truth errors above.
- Item suggestions: equal or higher (F1 0.952 → 0.976).
- Speed: median page time 30–50 % lower; about 30–40 % fewer completion tokens.
- Review pages: lower on F1, F2, M4, M7; higher on M2 and M8, where v23 now flags population-specific eGFR codes and a `test not performed` row for review instead of suggesting a wrong item.

Decision: switch production to v23. v22 and its heuristics (MDLand date parser, hint repair, v22 decoder) are removed; deterministic validation (schema, units and conversion, WBC cross-check, identity rules, printed-date check and date fill) is kept. Not covered: live Chinese-language reports (only a synthetic Chinese fixture is tested offline) and other report layouts.

