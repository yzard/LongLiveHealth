# Review: commit 6b2642c, `reconcile-report` (plan: docs/ocr_reconcile_plan.md)

Reviewer: Claude. Scope: data loss and wrong writes, deviations from the plan, shared code paths, dependencies, tests, and a dry run against the private decisions file. I did not edit the repository. This file contains no private values.

## Dry run against the real decisions file (done, not only in my head)

In a temporary detached worktree that I have since removed, I added a test that used the real `DecisionsFile::select`, `Key::from_payload`, `Decision::matches`, `Gold::overlay` and `differences` on:
- `/home/zyin/llh_refactor/ocr_eval/reconcile/decisions.json`. It has 10 reports, 714 gold rows, 108 `submit_if_ready` rows, 38 `leave_pending` rows and 2 `never_submit` rows.
- The stored v23 run-1 and run-2 candidates (`iter3/runs/v23/<id>/run-{1,2}.jsonl`). I removed `resolved_metric_id` from them, because that is a response-only field.

Results for both runs and all 10 reports:
- `select()` succeeds on all 10 reports. Serde accepts the extra fields (`adjudicated_fields`, `v23_printed_name`, `runs`, `pdftotext_verified`, `precedent_loinc`, `expect` on `leave_pending`, the top-level `match`/`owner_questions`, and so on). The `restore_payload` objects pass `ImportedBloodTestItem`'s `deny_unknown_fields`. The one owner question has `default=keep_gold` and is accepted.
- Every gold decision matches exactly one candidate. Every `submit_if_ready` decision matches exactly one candidate. No two decisions claim the same row, and no candidate is left unclaimed.
- There is one expected miss: a `leave_pending` row marked `nondeterministic` is absent in run 1.
- Rust and Python keys are the same on the real data: NFKC, the LOINC suffix, the `raw_lab_code` LOINC fallback, and the casefolded unit.
- `overlay()` followed by `differences()` returns no differences for any gold row, so the round-trip is lossless. No candidate has `unmapped_choice`.
- `expect` equals the candidate fields for every `submit_if_ready` row in both runs.
- The production rescan is a third run, so it can differ. The code handles that safely: an ambiguous key stops the tool before any write, a gold row with no match becomes `restore_gold`, and an `expect` mismatch leaves the row pending.
- The 21+21 `expected_absent_after_rescan` rows in the two 11-page reports are present in the offline runs. In production, `rescan_unique_candidates` removes them, and they go through `restore_gold`, as the plan intends. The `sequence` puts those two reports last.

## Data-loss and wrong-write analysis (no blockers found)

- **Gold restore is all-or-nothing.** All gold rows go in one `submit_report_changes` call, which is one `BEGIN IMMEDIATE` transaction (`cli/reconcile.rs:658-663`). The test at `tests/backend_api/cli/reconcile.rs:216-222` shows that a failure leaves the report unchanged. After a failed gold request, `apply` can run again, because no rows are submitted yet (`reconcile.rs:464`).
- **A second destructive rescan cannot happen.** After a rescan, or after `--restore-only`, the observation IDs and hashes no longer match the snapshot, so `rescan` refuses (`reconcile.rs:439-441`). A retry is possible only for a failed rescan job with an empty report.
- **Model values never override gold.** The overlay writes all 9 reviewed fields from the decisions file. `fields` must contain exactly those 9 keys (`reconcile.rs:196-197`). The only part of the candidate that stays is `source` plus the `ocr_*` hints, as the plan specifies.
- **Wrong-row matching.** A match needs page + name + LOINC + local code, plus the unit where it disambiguates. A key with more than one match, or a row claimed by two decisions, stops the tool before any write (`reconcile.rs:553-562`). Even if a gold row lands on the wrong candidate, the stored values are still the gold values. Only the bounding box and quote would come from the other candidate.
- **Revisions, exports and analysis.** Every write uses `submit_report_changes` with `expected_revision`. The tool never sends `context`, so no files move. Projections are invalidated on each call. Analysis: see S3.
- **Hash parity.** The hash covers the stored `payload_json` bytes (`REPORT_CANDIDATES`), which is the same source `build.py` used (`observations.json` `payload_json`).

## BLOCKER

None.

## SHOULD

**S1. Before production, rehearse gold validation on a copy of the backup.** (Procedure. Update the plan doc, `docs/ocr_reconcile_plan.md` "Procedure".)

Gold rows go through the full submit checks again: the name-mismatch check (`reports.rs` `already_approved` is false, because the previous row is a pending candidate or absent), unit compatibility, and `link_submitted` LOINC conflicts. 70+ gold rows have `metric_differs_from_suggestion`. If one gold row fails in production, the report keeps only v23 pending rows until someone fixes the decisions or rolls back the database.

The rehearsal costs no LLM calls:
1. Restore the backup into a scratch `--data-dir`.
2. Start `serve` with an unreachable `llm.base_url`.
3. For each report in `sequence`, run `preflight`, then `rescan`. The job fails.
4. Run `apply --restore-only`, then `verify`.

`--restore-only` sends every gold row through the same checks that the overlay path uses. Add this as procedure step 1b, and require all 10 reports to pass `verify`. Delete the scratch copy afterwards.

**S2. Log LOINC-link mutations.** (`cli/reconcile.rs:639-646`, `Writer::save`.)

`submit_report_changes` can attach a LOINC code to an existing item (`link_submitted`). This applies especially to the 14 `extra_link_loinc_variant` rows, which carry `precedent_loinc`, and to any gold row whose code is not yet bound. This is normal app behavior, but it changes the item definition. Add `document["updated_metric_loinc"]` (when present) to the row's `action`, or to a `summary["loinc_links"]` array, so that the operator sees each change.

**S3. Analysis queuing.** (`cli/reconcile.rs:655-697`.)

`QUEUE_REPORT_ANALYSIS` is an upsert keyed on `user_id`, and `CURRENT_REPORT_ANALYSIS` discards a run that a newer `request_id` has replaced. So passing `analysis` on every request that contains a submitted row still gives one effective request. The current design has two problems:
- **(a)** If `apply` stops with an error after the gold commit (for example a 409 during a new row), no analysis is queued, even though `rescan_report` invalidated the analyses.
- **(b)** The fallback re-submits an arbitrary gold row, `rows.find(status == submitted)`, from the rendered document. That is an extra write and revision bump on a reviewed row. The payload is currently unchanged, because only pending rows get suggestion enrichment, but this is fragile.

Fix: pass `analysis` to the gold request and to every successful new-row submit, delete the fallback block at lines 676-696, and set `analysis_queued` when any of those requests succeeds. Update plan step 4 to say this, and update the test at `tests/backend_api/cli/reconcile.rs:235`.

**S4. Reverted rows now look user-edited.** (`cli/reconcile.rs:758-765`.)

The stage/revert step bumps `current_revision` without `ocr_revision`, so `ocr_revision != current_revision`. These rows then:
- count as "edited" in `REPORT_RECONCILE_STATE`, `REPORT_CANDIDATES.editable` and `RESCAN_OVERLAPS`;
- are no longer refreshed by future rescans;
- for reports of the same source processed later in the sequence, hide identical candidates. Without the bump, this happens only for older reports.

The payload is the same as the original. Either accept this and document it in the plan's `apply` step 2.5 and in the final summary, or tell the owner that these rows will behave as edited drafts. Do not add a raw SQL fix.

**S5. Test gaps.** (`tests/backend_api/cli/reconcile.rs`.)

Add synthetic cases for these, in a test that is not private:
- **(a)** Decision rows with the extra fields that the real file uses: `runs` and `pdftotext_verified` on all actions, `expect` on `leave_pending`/`never_submit`, `adjudicated_fields`/`v23_printed_name` on gold, and the top-level `match`/`owner_questions`.
- **(b)** A key parity case: a name with a `(NNNN-N)` suffix, a LOINC in `raw_lab_code` with no suffix, a NFKC-sensitive name, and a `µg/dL` unit with `unit_disambiguates=true` (casefold maps µ to μ).
- **(c)** A cross-report case: a second report of the same source holds the same submitted result, so the rescan removes the candidate and the gold row is restored with `restore_gold`. `verify` must pass, and `visible_in_history` must be less than or equal to `submitted`.

## NIT

- **N1.** `Gold::overlay` (`cli/reconcile.rs:228-239`): also set `unmapped_choice = None`. Gold always has a `metric_id`, and `validate()` rejects `metric_id` together with `unmapped_choice`. OCR never sets it today (`ocr/page.rs:350`), so this is only a safeguard.
- **N2.** After `--restore-only`, the failed job stays `failed`, and the app shows Retry. A retry publishes v23 pending rows next to the restored gold rows. State in the plan's Rollback/`--restore-only` text that the operator must not use Retry for that report.
- **N3.** `select()` accepts any report that is in `sequence`. It does not enforce the order, which is fine. Optionally, print `sequence_index` in the summary so that the operator can check it.
- **N4.** Dependencies. `unicode-normalization` was already in `Cargo.lock` as a transitive dependency, so only a manifest entry was added. `unicase` is a new small crate with no dependencies. It is justified, because Python `casefold` parity needs full Unicode case folding (µ→μ), and `str::to_lowercase` does not do that. Add a one-line comment at `cli/reconcile.rs:139` that gives this reason. Remove both entries in the commit that removes the tool (plan "Lifecycle").
- **N5.** Shared code. The `Database::open` refactor into `connect()`/`open_existing()` (`database/mod.rs:110-205`) keeps the same order and behavior: migrations, then `reconcile_report_drafts`, then alias registration. `retry_job(..., None)` binds NULL, so `RETRY_JOB` and its error text are unchanged for the API route (`routes.rs:679`). In `RETRY_JOB`, `?,?,?3` with three binds is correct. Logging to stderr (`main.rs`) affects only the new command. I see no change to API or mobile behavior. Revert these shared changes together with the tool, or keep `open_existing` if it is useful.
- **N6.** `wait_for_job` returns `Conflict` on a timeout but does not cancel the job. That is correct. Add a note to the plan that a timed-out `rescan` is resumed by running `rescan` again after the job finishes, or by going straight to `plan` once the job has succeeded.
- **N7.** Housekeeping from this review: my dry run built into `~/dev/longlivehealth/build/backend_api/target` (cache only). The temporary worktree is removed, and the repository is unchanged.

## Verdict

GO, on condition that S1 (the restore-only rehearsal on a backup copy) is done before the first production report. S2 to S5 are recommended but do not block the run. The code is safe if they are not done.
