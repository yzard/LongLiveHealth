# OCR v23 production rescan and reconciliation plan

Status: proposed, 2026-11-27. Production runs OCR v23 (`laboratory-page-v23`).

## Goal

Rescan every stored laboratory report with the production v23 code path. Then submit the results again so that the final state is as follows:

- Each result the user already reviewed keeps its reviewed value and item ID. These results are the gold standard: the submitted rows plus the verified corrections.
- Each newly extracted result that passes the app's own checks is submitted with an existing item ID.
- Each other row stays pending for review in the app. The tool reports each of these rows.

A model value never replaces a reviewed value without a record. When v23 and the gold standard disagree, the gold value wins and the tool logs the difference.

The private analysis and the per-row decisions file stay outside the repository. This document has no report IDs, names or values.

## Constraints

- `reports/rescan` deletes all results of a report, including submitted rows. It then publishes new pending rows. Old results are not restored if the job fails.
- There is no user session. Do not mint a session, and do not reset the password.
- Use no raw SQL writes. Every write goes through the same `Database` methods that the API routes use.
- Report IDs and item IDs do not change. Observation IDs change, because rescan creates new rows. This is the normal rescan behavior.
- Revision checks, export invalidation and analysis invalidation work as they do for the API.
- No schema change. No change to the mobile/API contract.

## Tool: `reconcile-report` operator subcommand

Add one file, `src/backend_api/cli/reconcile.rs`, next to `cli/ocr_extract.rs`, and one `Command` variant. Like `audit-browse`, the command resolves the account with `database.credentials(username)`. It needs no session.

```
longlivehealth --data-dir /data reconcile-report \
  --username <account> --decisions <file> --report-id <id> \
  --phase preflight|rescan|plan|apply|verify [--restore-only]
```

The phases are separate, so that the operator can inspect the output between steps. `preflight`, `plan` and `verify` are read-only, and they are the dry run. Each phase prints one JSON summary and exits non-zero on any refusal.

After the command selects a report, `sequence_index` gives its zero-based position in the decisions file. The operator controls the processing order.

| phase | reused code path | behavior |
|---|---|---|
| preflight | `report_summary`, `observations`, `custom_metrics`, `lab_metric_metadata::clinical_groups` | Refuse in each of these conditions:<br>- the report has an active job;<br>- the set of submitted rows differs from the decisions snapshot (same observation IDs and `sha256(payload_json)`);<br>- a pending draft has user edits;<br>- a decided `metric_id` is not available to the account.<br>Print the number of rows that the rescan will delete. |
| rescan | `Database::rescan_report(user, report, current revision)`, then poll `Database::job` | Repeat the preflight first. Enqueue the job. The running server's worker extracts the report (2 s poll). Wait for a terminal state, with a 60 min limit. If the job fails, print the job and stop. A second `rescan` call on a failed job uses `Database::retry_job`. |
| plan | `Database::observations` | Match the pending rows to the decisions file and print the action for each row. Print the gold/v23 differences. Write nothing. Exit non-zero if a key is ambiguous. |
| apply | `Database::submit_report_changes(user, submission, analysis_enabled, None)` | Execute the plan, as described below. |
| verify | `observations`, `submitted_observations` | Check the postconditions below. |

A timeout ends the command after 60 minutes. The worker continues the job. Wait for the job to finish. If it succeeds, continue with `plan`. If it fails and the report is empty, run `rescan` again to retry the job.

The read-only check for edited drafts needs one new query constant. It uses the condition that `RESCAN_OVERLAPS` already uses: `candidate_key IS NULL OR ocr_revision != current_revision`. This query is not a schema change.

### Matching

A key has these parts: `page`, the normalized printed name, the LOINC, and the local lab code.

- The normalized printed name is the lowercase alphanumeric characters of `raw_name`, without the trailing `(LOINC)`.
- The LOINC is the name suffix, or else `raw_lab_code` when it has LOINC format.

These are the same rules as in `ocr_live_eval.identity`. The unit is compared only if the decisions file marks it as a disambiguator, for example for count and percent rows with the same name.

A decision matches only when exactly one pending row has its key. In all other conditions, the row is unmatched.

### `apply`

1. **Gold rows.** One request, in one transaction:
   - For each matched gold row: send `observation_id` and `expected_revision` with `status=submitted`. The payload is the rescanned candidate, with the reviewed fields copied from the decisions file: `raw_name`, `raw_lab_code`, `raw_result`, `raw_unit`, `reference_range`, `report_flag`, `sampled_at`, `metric_id` and `notes`. The fresh `source` evidence is kept. Log each field where the model value differed.
   - For each gold row without a match: send a new observation (`observation_id=null`) with the full reviewed payload. This covers model misses. It also covers rows that `rescan_unique_candidates` drops because another report of the same source holds the same result. History already removes these duplicates when it reads them, so the final state is the same as the state before the rescan.
   - If the request fails (400 or 409), nothing changes. Stop.
2. **New rows (`submit_if_ready`).** For each row, use separate requests:
   1. Refuse the row unless the candidate fields equal the `expect` values in the decisions file exactly.
   2. Save the row as `pending` with the decided `metric_id`.
   3. Read the row again. Continue only if `resolved_metric_id` equals the decided ID and `browse_issues` is empty. This is the same rule as the Ready to Submit button.
   4. Submit the row.
   5. If step 3 fails or the submit returns 400 (for example `loinc_mapping_unverified`), save the original candidate payload again as pending, and report the row.
      Staging and reverting advance the row revision. The row keeps its original payload and now counts as a user-edited draft.
      Future OCR refreshes skip edited drafts. A later rescan of another report from the same source can suppress an identical candidate.
      The apply summary lists the observation IDs of all successfully reverted drafts in `reverted_rows_marked_edited`.
3. **All other rows.** Rows marked `leave_pending` or `never_submit`, and pending rows that no decision matches, stay pending. The tool reports them.
4. Pass the configured `analysis_enabled` on the gold request and each new-row submission. Staging and reverting leave analysis off.
   Each successful submission with analysis enabled replaces the account's queued request. The worker discards superseded requests when it prepares analysis.
   The summary sets `analysis_queued` to true if any submission queued analysis, even if a later row fails.
   The `loinc_links` array records each committed request's `updated_metric_loinc` map, with the resulting LOINC entries for each changed item ID.
5. `--restore-only` is for a rescan that failed. A failed rescan publishes no rows. This option restores all gold rows as new submitted observations and does nothing else.

The tool never sends `context`. It changes no report metadata, moves no files and creates no items. It refuses a decision that would create a new item.

### Coexistence with the running server

The tool runs inside the container while `serve` runs. This is the same as the existing operator commands (`audit-browse`, `create-user`):

- It opens SQLite in WAL mode, with a 5 s busy timeout and `BEGIN IMMEDIATE` writes.
- It does not take `server.lock`. Only `serve` and the archive migrator take that lock.
- The server's worker must keep running, because the worker executes the rescan job with the server's LLM configuration.
- The API's in-process `file_mutation` lock is not shared with the tool. This is safe because the tool's calls do not touch files: `rescan_report` changes only the database, and every submission has `context=None`.
- Concurrent edits in the app cause a revision conflict (409), and the tool stops. During the session, do not use the app for these reports.

## Decisions file contract (private)

The private decisions file is JSON with `version`, `sequence` and `reports[]`. Each report has `report_id`, the expected counts, and `rows[]`. Each row has:

- `key`
- `action`: `submit_gold`, `submit_if_ready`, `leave_pending` or `never_submit`
- `class`
- for `submit_gold`: `fields`, `restore_payload`, `gold_observation_id` and `snapshot_payload_sha256`
- for `submit_if_ready`: `metric_id` and `expect`
- optional: `conflicts`, `alt_key`, `expected_absent_after_rescan`, `owner_question`, `default`, `alternative_fields`

The tool reads only these fields and rejects unknown actions. A row with an unresolved owner question uses its `default` value.

## Procedure

1. Add a behavioral test with a temporary database and a stub OCR job outcome. It must cover these cases: gold overlay, gold restore, ambiguous key, an `expect` mismatch, stage/verify/revert, refusal for a snapshot mismatch, and `--restore-only`. Run fmt, Clippy and the backend tests in Docker. Build and deploy the image. The image change adds only the subcommand.

   1b. Rehearse gold restoration before the first production rescan.

   - Restore a backup to a separate scratch `--data-dir`. Use that directory for every rehearsal command.
   - In the scratch configuration, set `llm.base_url` to an unreachable address. Set `server.listen` to an unused local port on the loopback address.
   - Start a separate `serve` process with the scratch configuration.
   - For each report in `sequence`, run `preflight`, then `rescan`. Wait for the job to reach `failed`.
   - Run `apply --restore-only`, then `verify` for that report. This exercises the same submission checks as the gold overlay.
   - Require all 10 reports to pass `verify` before proceeding to production. Stop the scratch server and delete the scratch copy after the rehearsal.

2. Take a fresh backup immediately before you start. The backup from earlier today is from before the session, but a restore also discards any later activity in the app.
3. For each report, in the order of the decisions `sequence`, run the phases below. Start with the smallest report as a canary. Process the two reports of the same source that share reprinted results last, one after the other.
   ```
   docker exec --user 1002:1003 longlivehealth /app/longlivehealth --data-dir /data \
     reconcile-report --username <account> --decisions /data/tmp/decisions.json \
     --report-id <id> --phase preflight
   ```
   Then run `rescan`, `plan`, `apply` and `verify`. Stop at the first non-zero exit, and examine the JSON output before you continue.
4. Delete the decisions file from `/data/tmp` after the last report.

## Verification

`verify` checks these postconditions for each report:

- Each gold row is submitted, and its reviewed fields equal the decisions values.
- The submitted count equals the gold count plus the number of accepted new rows.
- No row has `never_submit` with the status submitted.
- Each remaining pending row is reported.

After all reports:

- Run `audit-browse --catalog-only`. The item count must not decrease, and the catalog must have no duplicate names.
- Run `audit-browse --date <today>`. The laboratory history must have no new errors.
- `exports/list`: the old snapshots are stale, as expected after a rescan. Create one new export.
- In the app, open each report. Make sure that the Needs Review rows are the reported pending rows.

## Rollback

After `apply --restore-only`, the extraction job stays failed and the app shows Retry. Do not use Retry for that report. A retry adds new v23 pending rows alongside the restored gold rows.

Do this only when a report cannot be repaired with `--restore-only`:

1. Stop the container.
2. Move the current `/data/database.sqlite*` and `/data/draft.sqlite*` aside. Copy both databases from the backup into the host directory that is mounted at `/data`. Remove any leftover `-wal` and `-shm` files.
3. Start the container, and run `check-config`.

Rescan writes no raw originals, so the archive needs no restore. Rollback discards all changes after the backup, including changes in the app.

## Lifecycle

The subcommand is a one-time tool. Remove it and its direct `unicase` and `unicode-normalization` dependencies in the commit after verification. Keep this document as the record.

The tool only works around a product gap: rescan discards reviewed results. A permanent operator path that writes user results without a session would increase the admin surface. The durable fix is in the product: a rescan that keeps submitted rows and offers the new extraction for review. That fix is not in the scope of this plan.
