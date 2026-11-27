# OCR v23 cutover: slimming review

Branch `ocr-v23-cutover` (`623538a`) against `main`. Scope: `src/backend_api` OCR path. Judged against `general-coding`, `refactoring`, `naming-conventions` and `docs/ocr_v23_plan.md` (§2.4, §2.6, §3.1, §5.3, §6.3.3).

## Where the +621 comes from

| File | +/− | Net |
|---|---|---|
| `ocr/page.rs` (new decoder) | 477/0 | +477 |
| `cli/ocr_extract.rs` (new) | 285/0 | +285 |
| `prompts/laboratory.schema.json` + `laboratory.txt` | 84/18 | +66 |
| `documents.rs` (MDLand parser removed) | 0/97 | −97 |
| `ocr.rs` | 109/203 | −94 |
| `worker.rs` | 144/178 | −34 |
| other (`cli.rs`, `config.rs`, `queries.rs`, `reports.rs`, `laboratory.rs`) | 47/29 | +18 |

The Rust code alone is +555. The prompt and schema text add +66. Most of the growth is the evaluation CLI (+285, plus `Config::load_path`). The rest is the strict v23 decoder.

## Prioritized deletions and merges

Each estimate counts lines saved in `src/backend_api` after rustfmt. Test and `tests/docker` changes are listed with the item. They do not count toward the target, but they must land in the same commit.

### 1. Reduce `ocr-extract` to a minimal JSONL dumper (−220)

`src/backend_api/cli/ocr_extract.rs:1-285`, `src/backend_api/config.rs:73-80`

The plan says the CLI "can be minimal". At the moment it rebuilds a private artifact store inside the production binary:
- `outside_repo` (58-94) walks symlinks and guesses the repo root from `CARGO_MANIFEST_DIR`.
- `private_dir`/`write_private` (96-117) manage file permissions.
- It has a `run-<k>/page-<n>.json` layout, `--runs`, a `--pages` parser (36-56), `--username` (142-150) and `--config` (125-128).

Keep `ocr-extract --input <file>`, with `Config::load(data_dir)`, the built-in catalog (`database_metrics(&db, "")`), all pages and one run. For each page, print one JSON line to stdout: `{page, status, elapsed_ms, report_collection_date, candidates (with resolved_metric_id), warnings, diagnostics, response: <DecodedCompletion as serialized>}`. `DecodedCompletion` already serializes `content`, `raw_response_body`, `error` and `model`, so the hand-built `record` object (198) and the `usage`/`finish_reason` extraction (252-258) go away. The scorer reads both from `raw_response_body`. The remaining code is `ReportPages::evidence` → `render_page` → `ocr::extract` → `accept` → print, about 60–65 lines.

- **`--config` / `Config::load_path` breaks general-coding** ("Do not create a second configuration path"). Delete both. `tests/docker/collection_dates.py:48` and `ocr_chinese_page.py:94` copy the private `config.toml` (0600) into their scratch `--data-dir`, as plan §3.1 already allows.
- Remove `--runs`, `--pages` and `--username`. The runbook and scorer loop over runs in the shell: `for k in 1 2 3; do … > $OUT/run-$k.jsonl; done`. `--pages` also has a fidelity bug (L2 below).
- The repo-output guard goes away because there is no `--output`. The runbook says to redirect into the private eval directory. That is the same trust level as the current `--output` argument.
- Tests: `tests/backend_api/cli.rs:91-239` shrinks to one scripted-provider run. It asserts the JSONL fields and that `candidates` equal what the worker accepts. `tests/docker/ocr_live_eval.py:299-315` reads `*/run-*.jsonl` in place of `run-*/page-*.json`. Update `docs/runbooks/ocr.md:31-34`.

### 2. Stop sending unused catalog data to the model (−38)

`src/backend_api/ocr.rs:33, 97-127, 132, 270, 275`

The v23 prompt never mentions `browse_metric_index` or `report_collection_date` (grep `prompts/laboratory.txt`: 0 hits for each). `database_metrics` still builds `browse_metric_index` on every extraction from `browse_catalog::get` (one full Browse catalog build per job) and ships it in every page message. Delete the field, its construction loop and the two JSON keys. The server-side date fill uses `PageEvidence.report_collection_date`, which is unchanged (and is what `save_input` archives). This changes the model input, so run one live re-check on `04c9ffac` (plan §6.3.7) before merging. It should also lower prompt tokens. Two test references (`grep -rn browse_metric_index tests/`) need updating.

### 3. Persist decode diagnostics; do not re-decode archived v23 content (−30)

`src/backend_api/ocr.rs:355-370` (`page_validation_issues`), `ocr/page.rs:467-477` (`validation_issues`), `database/queries.rs:879-884`, `reports.rs:503-509, 1082-1092`

At the moment the report view re-parses the archived v23 content. It also re-reads the text layer from `input_json` through a version-gated SQL subquery, then reruns the date guards to rebuild the same `diagnostics` that `page::decode` already computed. Remove `#[serde(skip)]` from `ExtractedPage.diagnostics` (`ocr.rs:23`), so the stored response body carries them. Then `EXTRACTION_VALIDATION_CONTENT` selects `json_extract(response_body,'$.diagnostics')`. `reports.rs` uses them when present and otherwise calls the legacy `ocr::validation_issues` (archived v22 rows, which must stay readable per §2.6). Delete `page::validation_issues`, `page_validation_issues`, the `prompt_version`/`page_text` subquery and two `ValidationEvidence` fields.
- Owner decision: v23 rows written before this change have no stored diagnostics and fall back to the legacy check, which has no date-evidence guard. If production already holds v23 runs, rescan them or accept the weaker check.
- Tests: `tests/backend_api/reports.rs:1532` keeps the v22 half. The v23 half stores a body with `diagnostics` and asserts the passthrough.

### 4. Delete checks in `ocr/page.rs` that `ImportedBloodTestItem::validate` already does (−40)

- **4a (−14), page.rs:25-70.** Drop the 14 `#[serde(deserialize_with = "Deserialize::deserialize")]` attributes. They only make a nullable key mandatory. A missing nullable key then decodes as `None`. `deny_unknown_fields` stays, and so does the test that schema `required` equals the serde names (it compares names). Adjust `tests/backend_api/ocr.rs:636` so it no longer expects a 422 for a missing nullable key. The plan's 422 list (§2.4 item 1) does not include key presence.
- **4b (−13), page.rs:254-270.** `project` re-checks lengths that `validate` (`reports.rs:95-134`) applies a few lines later (`page.rs:315`). Keep only `self.quote.trim().is_empty() → Err`. `validate` does not check this. The `metric_id` length check is redundant because `known_ocr_metric` rejects unknown IDs. The tighter unit, flag and `review_note` caps are prompt guidance, not the stored contract.
- **4c (−7), page.rs:137-149.** Replace the hand-written digit grammar in `Threshold::valid` with `value.bytes().all(|b| b.is_ascii_digit() || b == b'.')`. The `Decimal` parse and `> 0` check in `append` (157-160) already enforce the rest.
- **4d (−3), page.rs:196-197.** Write the conflict test as `[metric_id.is_some(), new_item.is_some(), review_note.is_some()].into_iter().filter(|x| *x).count() > 1`.
- **4e (−3), page.rs:440-455.** `report_date` falls back to `evidence.report_collection_date`, but the worker reads it only on page 1 (`worker.rs:456`). Use `(page == 1 && …).then(|| ReportCollectionDate{…})`. The CLI record then shows the page-1 value only, which is correct.

### 5. Reduce `worker.rs` `ReportPages` to the date-fill step (−15)

`src/backend_api/worker.rs:422-487`
- `accept` calls `row.validate(page)` again (468-473). `page::decode` already validated every non-administrative row. The only change since then is `sampled_at` filled from `page_date`, which `iso_date` has already accepted, so that branch is dead. Delete it (−7).
- Drop administrative rows in `page::decode`, after the thresholds are applied and before `subcount_warnings`, in place of skipping `validate` there (`page.rs:314`) and filtering them again in `accept` (462-464) (−4). The worker drops these rows today, so the stored drafts do not change.
- `ReportPages { pdf, collection }` + `new` (422-433): pass `pdf` to `evidence` and store only `Option<ReportCollectionDate>` (−4). The date-fill rule itself stays as it is (plan §6.3.3 item 5; `worker_dates.rs` covers it).

### 6. Small items (−6)

- `laboratory.rs:741-771`: `printed_units_compatible` has one caller left (`association_units_compatible`, 738), and its comment ("An unverified OCR candidate…") is out of date. Inline it, or make it private and fix the comment (−4).
- `ocr.rs:163-164`: `extract` clones the full `PageEvidence`, including the text layer, twice. Move one `Arc<PageEvidence>` into both closures (0 lines; less copying).
- `worker.rs:587`: `ok_or(AppError::ProviderUnavailable)` also covers a 422 `invalid_structured_output`. Use `AppError::Invalid("OCR service returned invalid structured output")` as `main` did (0 lines; correct error).
- `queries.rs` / `reports.rs`: if item 3 is not taken, the `CASE WHEN o.prompt_version = ?3` around `page_text` is redundant, because `page_validation_issues` already checks the version (−2).

### Naming (0 lines)

According to naming-conventions, `ExtractedPage.report_date` and `page_date` (`ocr.rs:25-27`) should be `report_collection_date` and `page_collection_date`. The same concept is `report_collection_date` in `PageEvidence`, `input_json`, the SQL and the CLI record.

## Total and the gap to net ≤ 0

| Item | Saved |
|---|---|
| 1 Minimal CLI + remove `--config` | ~220 |
| 2 Remove `browse_metric_index` / unused model input | ~38 |
| 3 Persist diagnostics | ~30 |
| 4 page.rs redundancy | ~40 |
| 5 worker `ReportPages` | ~15 |
| 6 small | ~6 |
| **Total** | **~350** |

With all of these, the result is about **+270** against `main`: about +205 Rust and +66 prompt/schema text. **Net ≤ 0 is not reachable under the stated constraints.** The remaining lines are the strict v23 decoder that the plan requires (envelope and bare-array checks, row isolation, collection-date evidence, row date guards, thresholds, proposal gates) plus the minimal CLI. The only other large cuts would remove a protected requirement:
- Delete the legacy v22 `validation_issues` path (`ocr.rs:372-420`, about −45). Archived v22 reports would lose their review issues. This contradicts plan §2.6.
- Shorten the prompt or schema (≤ +66). This changes model behavior and needs a full §3.5 re-evaluation.
- Minifying the schema JSON or merging files only moves lines and is not real simplification. Do not do it.

Recommendation: accept about +270, measured against `main` before v23 existed, as the cost of moving OCR reasoning into a validated schema. The plan's own target was "net negative in Rust" measured from `ee7984a`. Check that with `git diff --shortstat ee7984a -- src/backend_api` after items 1–6.

## Logic bugs and risks found

- **L1 (low–medium) `page.rs:196-201`.** An invalid proposal combination returns before `test_code_conflicts` and `resolved_metric`. A row with a deterministic match (for example a printed LOINC) loses its candidate. A code-conflict row gets the generic note in place of the specific conflict note. Fix: in that case clear only the model proposals and continue with the deterministic path.
- **L2 (low, eval fidelity) `ocr_extract.rs:194` + `worker.rs:455-457`.** With `--pages 2-…`, page 1 is never accepted, so no report collection date is set and pages 2+ stay undated. Production would fill them. Item 1 removes `--pages`.
- **L3 (low) `worker.rs:587`.** A 422 decode failure is reported as `ProviderUnavailable` (see item 6). The `Err(_)` arm hides it today, but any later retry logic keyed on that error would retry bad model output.
- **L4 (low) `page.rs:271-281` then `315`.** A row whose date guard fails and that then fails `validate` gets two warnings. It is counted once in `diagnostics`. This is cosmetic.
- **L5 (known weakness, by plan) `page.rs:110`.** The year check `printed.contains(&date[2..4])` matches those two digits anywhere in the printed date. For example, `date` 2024-11-24 with printed "11/24/23" passes because the day is "24", although the printed year is 2023. It catches only gross mismatches. Keep it, and note it in the runbook as a cheap guard and not proof.
- **L6 (rule) `config.rs:77`, `ocr_extract.rs:26,125-128`.** `--config` is a second configuration path (general-coding). Item 1 removes it.

What I checked and found unchanged:
- The mobile payload shape (`ImportedBloodTestItem`, `ocr_normalization` absent).
- The stored response-body keys: `DecodedCompletion` serializes the same top-level keys as the v22 envelope.
- The threshold notes format.
- Row-index stability for thresholds (`rows` keeps `None` slots).
- The page fill rule against §6.3.3 item 5.

## Accepted list (for Codex)

Do these in order, one commit each. After each commit run the §5 checks, plus `cargo test --release --test lib mobile_contract` without changes to it.

1. **Minimal `ocr-extract`**: `--input` only. Write JSONL to stdout with `response` = serialized `DecodedCompletion`. Remove `--output/--runs/--pages/--username/--config`, `outside_repo`, `private_dir`, `write_private`, the `PageSelection` type and `Config::load_path`. Update `tests/backend_api/cli.rs`, `tests/docker/{ocr_live_eval,test_ocr_live_eval,collection_dates,ocr_chinese_page}.py` and `docs/runbooks/ocr.md`.
2. **Remove `browse_metric_index`** (field, builder, JSON key) and the `report_collection_date` key from the model message. Update the tests that reference them. Run one live check on `04c9ffac` with 2 runs. Expect the §6.3.7 metrics to hold.
3. **Persist `diagnostics`** in the stored response body. In reports, read the stored diagnostics, or fall back to legacy v22 `validation_issues`. Delete `page::validation_issues`, `ocr::page_validation_issues`, the version subquery and the unused `ValidationEvidence` fields. Update `tests/backend_api/reports.rs:1532`. Ask the owner about v23 rows already in production.
4. **page.rs redundancy**: 4a–4e. Adjust `tests/backend_api/ocr.rs:636` for 4a.
5. **Worker**: delete the second `validate` in `accept`, drop administrative rows in `page::decode`, and reduce `ReportPages` to the collection date.
6. **Small items**: inline `printed_units_compatible`, use one `Arc<PageEvidence>` in `extract`, use `AppError::Invalid` for a 422 decode failure, and fix L1 with a test: an invalid proposal combination on a printed-LOINC row keeps the deterministic candidate.
7. **Rename** `report_date` → `report_collection_date` and `page_date` → `page_collection_date` in `ExtractedPage` and its callers.
8. Recount with `git diff --shortstat main -- src/backend_api` and `ee7984a`. Report both numbers in the PR. Expect about +270 against `main`. Do not cut validation, the date fill or v22 archive validation to reach 0 without owner approval.
