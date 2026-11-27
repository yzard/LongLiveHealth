# Refactor review: 07ff4b7..ae76f3c

The reviewer read AGENTS.md, docs/blood-test-items.md, docs/refactor_plan.md, IMPLEMENTATION_SUMMARY.md, the owner skills and `git diff 07ff4b7..ae76f3c -- src`. Line numbers refer to ae76f3c. One subagent reviewed `wellness/*`, `health.rs`, `metric_history.rs`, `insights*`, `analysis.rs`, `chart.rs` and `src/frontend`.

**Verdict.** The mechanical consolidation is sound. That covers the route adapter, revision helpers, lease check, projection batch, file and job query macros, the frozen clinical ID table and the frontend helpers. The agent and the reviewer found no changed field names, status codes, error messages, revision checks, row limits or pagination in those parts. These items have the most risk:

- Several **intentional domain changes** shipped inside "refactor" commits (fc24118 and 5d36eca). Mobile users can see these changes, and the summary's statement that "the v22 OCR path retained its existing data flow" is inaccurate.
- The **offline OCR v23 scaffolding**, about 1,000 lines including the lockfile, which production does not use.

Size accounting: backend +836 net = Cargo.lock +328 (jsonschema dev-dep) + v23 schema +405 + v23 prompt +13 + alias JSON +39 + Rust +51. Deleting the v23 work alone brings `src/backend_api` to about **−130 net lines versus 07ff4b7**.

---

## 1. Logic bugs and unintended behavior changes

1. **P1: Apple Health clinical results now leave Browse charts when the FHIR title fails a positive name check.** `src/backend_api/clinical_labs.rs:47` (`conflicting_title`) and `:128` (`unit_conflict`), used at `:131`.
   - **Problem:** The module header says "Identity comes from codes, never a guessed analyte name." Now every coded result whose `code.text` or `display` does not pass `name_identifies_target` becomes `pending` and drops out of `points`. Every result with a printed unit on a `1`-unit item is also dropped, for example urine ketones, glucose or protein in mg/dL, which US labs report routinely.
   - **Impact:** Real Apple titles are messy, for example "CBC W/ DIFF - WBC" or "HEMOGLOBIN A1C/HEMOGLOBIN.TOTAL". Existing iOS users can lose historical points silently after the upgrade. No mobile UI resolves pending clinical records.
   - **Fix:** Keep the vitamin D rule. Make the title check *negative evidence only*: mark pending only when `infer_metric(title)` returns a **different known** item, not when it returns none. Before shipping, count how many current production `health_records` change from charted to pending (a read-only script over `clinical_labs::groups`). Ship the unit rule only if that count is acceptable.
2. **P1: Explicit links now fail unless the name matches the selected item. This is a new 4xx for mobile review submit.** `reports.rs:1570-1583` (`report_name_matches`, `:703`) replaced the old "imported name infers a *different* catalog item" check.
   - **Problem:** A user who picks an existing item for a printed name that has no alias, for example "25-OH Vit D" linked to `vitamin_d_25_oh_total`, now gets `BloodTestAssociation`. Before, the submission succeeded. The `already_approved` bypass applies only to identical prior submissions.
   - **Impact:** The installed iOS and Android review screens have no path to add an alias, so the user is stuck.
   - **Fix:** Either restore the negative-evidence rule for explicit user selections and keep positive evidence only for *automatic* suggestions (`resolve_report_mapping`, `verified_custom_candidate`), or have the submit path record the printed name as an approved alias when the user confirms. The first option is simpler and keeps mobile behavior.
3. **P1: `association_units_compatible` no longer accepts qualitative results on `1`-unit items when a unit is printed.** `laboratory.rs:749`.
   - **Problem:** "Negative" with a printed unit of `mg/dL`, linked to a `1` item, was accepted before and is now rejected.
   - **Impact:** This affects OCR conflict flags (`ocr.rs:393-404`), the learned mapping (`reports.rs` `resolve_report_mapping`) and submit. It is documented as intended in docs/blood-test-items.md, but it is a behavior change for mobile submissions.
   - **Fix:** Decide explicitly. If it is kept, list it as a contract change in docs/api.md. If not, restore the `qualitative_shape` short-circuit.
4. **P1: Export fails completely when one processing JPEG is missing or altered.** `maintenance.rs:447-468`.
   - **Problem:** The new v2 member loop opens `derived/<user>/<file>/input.jpg` and returns `Conflict` on a digest mismatch, or `Internal` (io) when the file is missing.
   - **Impact:** A processing copy is a regenerable derived file, but now one bad copy blocks the user's whole data export. Before, the export succeeded.
   - **Fix:** If the file is missing or its digest differs, skip the member and record it in `manifest.skipped_processing` (restore can regenerate it). Keep the hard failure only for original raw files.
5. **P2: `NewMetric::matches_existing` lets a blank-unit custom item duplicate a built-in Browse identity.** `reports.rs:793-816`.
   - **Problem:** `!definition.standard_unit.is_empty()` makes the inferred-catalog check false for a blank unit. A blank unit also never equals the catalog unit. So **New → Submit** "Glucose" with no unit creates a second "Glucose" identity. Before, a blank unit was stored as `"1"` and went through the inference.
   - **Fix:** For a blank unit, treat an inferred catalog match as an existing item: `infer_metric(name, None).and_then(metric_definition).is_some()`. Add a test.
6. **P2: `reference_days` is replaced wholesale when any clinical point qualifies.** `reference_guides.rs:382-392`.
   - **Problem:** Points that fail the `days` predicate are dropped from `reference_days`, together with their weekly rows. These are points without a string `unit`, or without `report_id`, `raw_name` or `valueQuantity`. Before, those rows survived.
   - **Note:** Rows are now per observation (count 1) instead of per source-week aggregates. iOS `ReferenceLevels.levels` deduplicates per observation, so it tolerates this. `insights.rs:123` reads `mean` per row, so it is acceptable only for non-lab kinds.
   - **Fix:** Merge the observation rows with the non-qualifying original rows instead of replacing all of them, or document and test the replacement.
7. **P2: The production v22 OCR decoder changed, contrary to the implementation summary.** `ocr.rs:328` (`sanitize_metadata`) and `ocr.rs:393-404`.
   - **Problem:** Over-long titles and source names are now nulled with a warning. Before, they made the whole page invalid. The conflict message now fires for *any* incompatible unit, not only for unitless catalog items.
   - **Assessment:** Both changes are reasonable, but they are behavior changes. Evaluate the cheap `inferred.is_none()` first, before `association_units_compatible`.
   - **Fix:** Correct the summary. Reorder the condition (no line-count change).
8. **P2 (agent):** `src/frontend/app.mjs:619`: `type.includes('number')` now runs for choice arrays. Use `typeof type === 'string' && type.includes('number')`. `app.mjs:70`: `throwIfAborted()` runs before the preferences cache update, so a completed save is not cached after navigation. Update the cache, then throw.
9. **P2: Duplicate in-batch rescan candidates are now kept.** `worker.rs:443` changed `seen.insert` to `!seen.contains`. This is intentional ("preserve repeated printed results"), but a model that repeats the same row now creates duplicate drafts. Accept it only with the existing regression test. No change needed.

No deadlock: `worker.rs:346` takes `file_mutation` before `autofill_leased_identity`, and no callee locks it again (checked all `file_mutation` sites).

## 2. Mobile (iOS and Android) regression risks

| # | Area | Status |
|---|---|---|
| M1 P1 | Clinical charts (item 1.1) and review submit (items 1.2 and 1.3) | **Behavior changes visible to installed apps.** Resolve before release. |
| M2 P2 | Export v2 (`maintenance.rs:309` `version:2`, the synthetic `ocr_revision` column at `:268-271`, the `named_report_metrics` table, processing JPEGs) | Mobile only lists and downloads the ZIP. `src/shared` never parses `manifest.json` (grep: no `longlivehealth-export`). The `exports/*` JSON shapes are unchanged. Risk is limited to external v1-only restore tools, and `restore_export.py` accepts both versions. Fix item 1.4. |
| M3 OK | Error shapes and status codes | `error.rs` is unchanged. New error *cases* only: `BloodTestAssociation` (1.2), and startup `Conflict` for an unsupported DB version, which affects startup only. |
| M4 OK | Body-less POST handlers now take `_body: Bytes` (`routes.rs` status, logout, user/get, exports, metrics…) | This is required by the axum-server skill. The default 2 MB limit applies. Mobile sends `{}`. No change. |
| M5 OK | `database_read!` adapter | The extractor order (State, CurrentUser, Json) and the `health_slots.acquire()` waits are preserved. `try_acquire` stays `RateLimited` for GPX and TCX. |
| M6 OK | Pagination, file and job lists | The compiled SQL matches the original. Limits, ordering and the 50,000, 10,000 and 100,000 caps are unchanged (agent). |
| M7 OK | Auth and rotation | `authentication.rs` is unchanged. `must_change_password` rotation is a browser-only change. |
| M8 OK | `incomparable_count` (`reports.rs`) | Now `excluded.len()`. It was equal before, because both increment sites also pushed `excluded`. |
| M9 P2 | `chart_ranges.reference_days` granularity (item 1.6) | iOS tolerates it. Add one combined-chart fixture with two same-week observations to `mobile_contract.rs`. |

## 3. Over-engineering

1. **P1: Delete the offline OCR v23 scaffolding.** Production stays on v22 and no live comparison will run, so this code only makes the build heavier. The `jsonschema` dev-dependency alone adds about 330 lockfile lines and compile time to every test run. Delete:
   - `src/backend_api/ocr/candidate.rs` (217), `prompts/laboratory-v23.schema.json` (405), `prompts/laboratory-v23.txt` (13), `ocr.rs:522-525` (`mod candidate`).
   - The `jsonschema` line in `Cargo.toml:54`, then run `cargo update -p jsonschema` or regenerate the lockfile (about −330).
   - `tests/docker/ocr_eval.py` (119), `test_ocr_eval.py` (28), `ocr_baseline_replay.rs` (25), `tests/backend_api/fixtures/ocr-eval/` (158), `docs/validation/ocr-prompt-refactor-2026-11-26.md` (33).
   - The v23 sentence in `docs/runbooks/ocr.md:51`. Mark refactor_plan stage 5 "dropped".
   - **Keep** `sanitize_metadata` (production, small, useful).
2. **P2: Test modules inside source files.** `database/mod.rs:531-625` (two modules, about 100 lines) and `clinical_labs.rs:534-560`. This conflicts with project-structure ("tests mirror under `tests/`"). Move the version-preflight test to `tests/backend_api/database.rs`, or the nearest existing file, and the clinical identity test to `tests/backend_api/apple_health.rs`. The relocation-wait test is timing-based (100 ms timeout) and covers a three-line function. Delete it, or keep only the "returns new bytes after relocation" assertion.
3. **P2: Wrapper pairs that exist only to add one `Option` parameter.**
   - `autofill_report_identity` (`reports.rs:1137`) wraps `autofill_leased_identity` and is called only from tests. Keep one function, `autofill_report_identity(user, report, title, source, lease: Option<&ClaimedJob>)`.
   - `submit_report_changes` (`:1194`) wraps `submit_report_changes_with_analysis(…, false, None)`. It has 2 source callers and test callers. Keep both names only if the tests justify it. Otherwise, collapse them into one function with explicit arguments, which matches general-coding ("no defaults").
4. **P2: Inline magic alias pairs.** `laboratory.rs:715-720`: the hard-coded bilirubin, MDRD and urine pH pairs belong in the approved alias data (`laboratory_names` or `lab_metric_metadata`), not in the matcher.
5. **P2: `report_name_matches` clones the whole payload to clear `metric_id`** (`reports.rs:719-721`). Pass the payload with a flag to `resolved_report_metric`, or a borrowed view. This is a small allocation per row.
6. **OK, keep these:** `database_read!`, `file_query!` and `job_query!`, `verify_lease`, `advance_revision_and_invalidate_exports`, `queue_file_cleanup`, `update_report`, `save_projection_batch`, `health_range`, `sync_observed_record`, and the frozen `clinical_history_aliases.json`. Each has three or more callers or replaces a duplicated block. Keep `tests/backend_api/mobile_contract.rs` and its fixture: they directly enforce the "mobile must not change" requirement.

## 4. Concrete size reductions (estimates)

| # | Change | Lines saved |
|---|---|---:|
| S1 | Delete the OCR v23 files in `src/` (3.1) | −638 src |
| S2 | Drop the `jsonschema` dev-dependency and its lockfile entries | about −330 |
| S3 | Delete the v23 tests, fixtures and docs (3.1) | about −365 tests/docs |
| S4 | Move or delete the `#[cfg(test)]` modules in `database/mod.rs` and `clinical_labs.rs` (3.2) | −125 src (moved tests: about +90 in tests/) |
| S5 | Delete `import_gpx` and `import_tcx` wrappers (`wellness/import.rs:137-150`); tests call `import_xml(…, parse/parse_tcx)` | −14 |
| S6 | Add `require_revision_in(tx, user, rev, msg)` for `analysis.rs:294`, `maintenance.rs:329`, `materialized.rs:32` (not `analysis.rs:458`) | −12 |
| S7 | `wellness/mod.rs:131-134` → `self.require_revision(...)` | −3 |
| S8 | `sync_manual_entry` builds `HealthRecordInput` internally; both callers pass `"longlivehealth"` (`wellness/entries.rs:413`) | −10 |
| S9 | Inline the single-caller `list_wellness_entries` (`wellness/entries.rs:494`) | −8 |
| S10 | Collapse the `autofill_*` and `submit_report_changes*` wrappers (3.3) | −15 |
| S11 | Move the alias pairs to data (3.4) | −6 |

S1, S2, S4 to S11 give about **−1,160 lines under `src/backend_api`**, so the backend becomes about **−320 net versus 07ff4b7**. S3 removes about 365 more lines from the repository.

## 5. Startup query (10.8 s)

**Where:** `database/queries.rs:637` `RAW_PATHS`, executed by `raw::remove_orphans` (`raw.rs:187-221`), called from `AppState::new` (`app.rs:53`) **before the server listens**. This code predates the refactor (introduced in `e131255`). It was not caused by these commits.

**Why it is slow:** `EXPLAIN QUERY PLAN` shows `SCAN health_originals` followed by `USE TEMP B-TREE FOR ORDER BY` for the UNION dedupe. `health_originals` has one row per health record frame (millions), almost all with the same few `raw_path` values. The two partial indexes cannot serve a bare `raw_path` projection. The result is then copied into a Rust `HashSet`.

**Cheap fix (recommended): walk the directory first, then check each file with index lookups.** The number of files on disk is tiny compared with the number of frame rows. Replace `RAW_PATHS` with:

```sql
SELECT EXISTS (SELECT 1 FROM raw_files WHERE relative_path = ?1)
    OR EXISTS (SELECT 1 FROM health_originals WHERE raw_path = ?1 AND raw_offset IS NOT NULL)
    OR EXISTS (SELECT 1 FROM health_originals WHERE raw_path = ?1 AND raw_offset IS NULL)
    OR EXISTS (SELECT 1 FROM cleanup_files WHERE relative_path = ?1)
```

The plan was verified: four `SEARCH … USING (COVERING) INDEX` steps (`sqlite_autoindex_raw_files_2`, `health_originals_frame`, `health_originals_file`, `sqlite_autoindex_cleanup_files_2`). The `raw_offset` predicates are **required** so that SQLite can use the partial indexes. No schema change is needed. In `remove_orphans`, drop the `HashSet`, and before `remove_file` run `query_scalar::<_, bool>(RAW_PATH_REFERENCED).bind(&relative).fetch_one(&database.pool)`. This is about +3 / −8 lines.

Rejected alternatives:
- `UNION ALL` with dedupe in Rust: this still scans every frame row.
- `SELECT DISTINCT raw_path … WHERE raw_offset IS NOT NULL`: this scans the full index and is still O(rows).
- Running it in the background: this is unsafe as written. An upload committed after the snapshot would be deleted as an orphan. It would need `file_mutation` or an mtime cutoff, so it is not cheap.

---

## Accepted implementation list

Run `cargo fmt`, `clippy -D warnings`, release tests, Node tests and both Python inventories after each item.

1. **[safe]** Replace `RAW_PATHS` with `RAW_PATH_REFERENCED` (the per-file `EXISTS` query in section 5). Update `raw::remove_orphans` to check each walked file. Add a test: a referenced frame file, a referenced whole file, a cleanup-queued file and an unreferenced file. Only the unreferenced file is removed.
2. **[safe]** Delete the OCR v23 scaffolding (3.1 / S1–S3), including the `jsonschema` dev-dependency and its lockfile entries, and the doc and runbook references. Keep `ocr::sanitize_metadata`.
3. **[needs-care]** `clinical_labs.rs:47/128`: change `conflicting_title` to negative evidence (a different inferred known item). Gate or revert `unit_conflict` after measuring the production impact read-only. Update `identity_tests` and docs/blood-test-items.md.
4. **[needs-care]** `reports.rs:1570-1583`: for explicit user selections, reject only on negative name evidence (the 07ff4b7 rule). Keep positive evidence for automatic suggestions. Add a mobile_contract case: a link of an unaliased printed name to a selected item succeeds.
5. **[needs-care]** `laboratory.rs:749`: decide on the qualitative-on-`1` rule. Either restore the short-circuit or document the contract change in docs/api.md.
6. **[safe]** `maintenance.rs:447-468`: skip a missing or mismatched processing JPEG, record it in the manifest, and do not fail the export. Add a restore test for that case.
7. **[needs-care]** `reports.rs:793-816`: block blank-unit definitions whose name infers a built-in item. Add a test.
8. **[needs-care]** `reference_guides.rs:382-392`: merge the observation rows with the non-qualifying original `reference_days` rows instead of replacing them. Add a fixture with two same-week observations.
9. **[safe]** `ocr.rs:393-404`: evaluate `inferred.is_none()` first. Correct IMPLEMENTATION_SUMMARY's v22 claim.
10. **[safe]** Frontend: `app.mjs:619` typeof guard; `app.mjs:70` update the cache before `throwIfAborted()`.
11. **[safe]** Move the `#[cfg(test)]` modules out of `database/mod.rs` and `clinical_labs.rs` into `tests/backend_api/`. Delete the timing-based relocation test, or reduce it to one assertion.
12. **[safe]** S5–S9: delete the `import_gpx`/`import_tcx` wrappers, add `require_revision_in`, fix the missed `wellness/mod.rs:131` check, simplify `sync_manual_entry`, inline `list_wellness_entries`.
13. **[safe]** S10–S11: collapse the `autofill_*` and `submit_report_changes*` wrapper pairs into single functions with explicit arguments. Move the inline alias pairs to the alias data.
14. **[safe]** After items 1–13, recount `git diff --shortstat 07ff4b7 -- src/backend_api` (target: net negative). Update IMPLEMENTATION_SUMMARY.
