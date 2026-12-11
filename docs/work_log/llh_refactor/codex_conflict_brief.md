# Codex brief: operator restore of snapshot-identical gold rows, and a whole-run `validate` phase

Repository: `~/dev/longlivehealth`, base HEAD `9ff1a77`. Read `AGENTS.md`, `docs/blood-test-items.md` and `docs/ocr_reconcile_plan.md` first.
Private evidence (read it, but never copy values, IDs or names into the repository): `~/llh_refactor/ocr_eval/reconcile/conflicts.md`.

## Problem

`reports/rescan` deletes the submitted rows of a report. `apply` then sends the reviewed rows again as new observations, or as an overlay on a fresh candidate. The submit path checks these rows as new associations. Some rows were accepted before the current rules existed. In the backup, 8 of 714 rows fail today, plus up to 4 rows with clinical items that cannot be checked offline:

- 3× `LoincCodeConflict` (`link_submitted`, `src/backend_api/reports.rs:1555`). The row's LOINC is already linked to another account item.
- 5× `BloodTestAssociation` "Units are incompatible" (`reports.rs:1521`).

The submit path already exempts an *unchanged submitted row* from the name check (`already_approved`, `reports.rs:1529-1547`) and from LOINC re-linking (`previous` check, `reports.rs:1555-1560`). The exemption is keyed on `previous`, which is `None` for a row that the rescan deleted (`reports.rs:1416`). The unit check has no such exemption.

## Design decision

Add an **operator restore** input to the submit path. It is not on the wire, and only the CLI can reach it. For each gold row, the CLI passes the hash-verified snapshot payload of the deleted submitted row. A row is **restored** when all of these are true:

- `status == submitted`;
- `unmapped_choice` is not `New`;
- a snapshot exists for the row;
- `snapshot.metric_id == Some(resolved id)`;
- `raw_name`, `raw_lab_code`, `raw_unit` and `raw_result` are each equal to the snapshot value.

For a restored row, skip exactly these 3 association checks:

1. the unit compatibility check (`reports.rs:1521-1528`);
2. the name-mismatch check: treat the row like `already_approved` (`reports.rs:1544-1553`);
3. `link_submitted`: do not link or check the LOINC (`reports.rs:1555`).

All other checks still run. These are: `payload.validate`, duplicate and revision rules, `REPORT_ACTIVE_RESCAN`, item availability (custom, reported, clinical, built-in, at `reports.rs:1381-1398` and `1515-1520`), and the report revision. A gold row whose identity fields differ from the snapshot gets the full normal checks.

Why this is the minimal principled option:
- It extends the API's own rule ("an unchanged submitted row is not re-associated") to the one case where the server deleted the prior row itself. The data stays exactly as the user reviewed it. The link table is unchanged, and the result does not depend on report order.
- The behavior for normal users does not change. `submit_report_changes` keeps its signature and behavior. Every route and every caller passes no restore input. `ReportResultChange` and `ReportSubmission` (`reports.rs:762-777`, `deny_unknown_fields`) get no new field, so the wire cannot request the exemption. The new entry point is `pub(crate)`. Its only caller is `cli/reconcile.rs`, and it requires `context == None` and `lease == None`.
- The snapshot is bound to the database by hash. Preflight checks `sha256(stored payload_json)` against the decisions file before the rescan deletes the rows. Apply checks that the decisions snapshot JSON hashes to that same value.
- The rejected alternatives are listed in `conflicts.md`. They are: skip only the LOINC step (that does not fix the units), reorder the reports (the links predate this session), remap the rows (that changes reviewed data), and leave the rows pending (data loss).

## Changes

### 1. `src/backend_api/reports.rs`

- Add the following:
  ```rust
  pub(crate) struct OperatorRestore<'a> {
      /// One entry per `request.observations` entry. `Some` holds the hash-verified payload
      /// of the submitted row that the rescan deleted.
      pub snapshots: &'a [Option<ImportedBloodTestItem>],
      /// false: run every check and render the response, then roll back.
      pub commit: bool,
  }
  ```
- Rename the body of `submit_report_changes` (`reports.rs:1186`) to a private `write_report_changes(&self, user_id, request, analysis_enabled, lease, restore: Option<OperatorRestore<'_>>)`. `submit_report_changes` keeps its signature and calls it with `None`.
- Add `pub(crate) async fn restore_report_changes(&self, user_id, request, analysis_enabled, restore: OperatorRestore<'_>) -> Result<Value, AppError>`. It returns `Invalid` in these conditions:
  - `snapshots.len() != request.observations.len()`;
  - `request.context.is_some()`;
  - `!restore.commit && analysis_enabled`.
  It calls `write_report_changes(.., None, Some(restore))`.
- In the loop (`reports.rs:1380`), use `enumerate()` and take `snapshot = restore.and_then(|r| r.snapshots[index].as_ref())`. After `id` is resolved (`reports.rs:1507`), compute `restored` as defined above. Then:
  - unit check: `if !restored && !association_units_compatible(..)`;
  - name check: add `&& !restored`;
  - link step: add `&& !restored` to the condition at `reports.rs:1555`.
- Count the restored rows, and set `document["operator_restored"] = n` only when `restore.is_some()`. The CLI summary uses this value. The mobile wire is unchanged, because routes never take this path.
- At `reports.rs:1643`: if `restore` is present and `commit == false`, drop the transaction (rollback), skip `reconcile_report_drafts`, and return the document. A non-committing call has no side effect outside SQLite. The context is `None`, so no file is linked or moved. Each call holds `BEGIN IMMEDIATE` only for one request.

### 2. `src/backend_api/cli/reconcile.rs`

- `Gold` (`:95`): add the required `snapshot_payload_json: String`, which holds the verbatim stored `payload_json`.
  In `select` (`:186-215`), refuse the decisions file if either of these is true:
  - `sha256(snapshot_payload_json.as_bytes())` is not equal to `snapshot_payload_sha256`;
  - the JSON does not parse as `ImportedBloodTestItem`.
  Keep the parsed snapshot on `Gold` (`#[serde(skip)] snapshot: Option<ImportedBloodTestItem>`, or an equivalent).
- `Plan.gold` (`:542-590`): put the snapshot next to each gold change, in a `Vec<Option<ImportedBloodTestItem>>` parallel to the changes. For both `overlay_gold` and `restore_gold`, the snapshot is `Some`. Add `"restore_exempt": <bool>` to each gold plan row: true when the identity fields of the planned payload equal the snapshot. In `plan`, compute it with the same predicate as the server. Put a small `pub(crate) fn restore_identity_matches(snapshot, payload, resolved_id)` in `reports.rs` and use it in both places, so that the plan and the server cannot drift.
- `Writer::save` (`:645`): add the parameter `snapshots: Option<&[Option<ImportedBloodTestItem>]>`. Use `restore_report_changes(.., OperatorRestore{snapshots, commit: true})` for the gold request (`apply`, `:676-679`). The `submit_if_ready` stage, submit and revert requests keep `submit_report_changes`, with no exemption. Record `operator_restored` in the summary as `gold_restored_without_reassociation`.
- **New phase `validate`.** Add `Phase::Validate` (`:41`). Make `--report-id` optional: it is required for every other phase. Without `--report-id`, `validate` checks every report in `sequence`. With it, `validate` checks that report only. `--restore-only` is rejected. For each report, `validate` does the following and records everything (it does not stop at the first failure):
  1. Run `select`, then `reconciliation_snapshot`, then classify `state` as one of these:
     - `snapshot_matches` (`check_snapshot` passes);
     - `restorable` (failed rescan, empty report);
     - `rescanned` (succeeded, no submitted rows);
     - `changed`.
     Also record `edited_draft: bool`, `active_job`, and the `check_items` result. Skip the write checks for a report that has an active job.
  2. For each gold row, make 2 non-committing calls, each with a one-row request: `observation_id = None`, payload = `restore_payload` with the overlay applied, `analysis = false`.
     - `today`: `snapshots = [None]`.
     - `restore`: `snapshots = [Some(snapshot)]`.
     Record `{key, class, gold_observation_id, restore_exempt, today: "ok" | error, restore: "ok" | error, would_link: updated_metric_loinc}`.
     For the error text, use `AppError` `Display`. For `LoincCodeConflict`, also include `existing` and `native`.
  3. Make one non-committing batch call with all gold rows and their snapshots. This is the same request that `apply --restore-only` sends. Record `batch: "ok" | error`.
  4. Validation runs while the old submitted rows still exist, or after a rescan. Neither state affects the checks: links, items and aliases do not depend on observations. Both states are valid. Pending candidates are not consulted.

  Output: one JSON summary with `reports[]`, `failures[]` (all `restore` failures, batch failures and `would_link` entries), `needs_restore_exemption[]` (rows that fail `today` but pass `restore`), and the totals. Exit non-zero if `failures` is not empty. `validate` must leave the database byte-for-byte unchanged, apart from the WAL. It never enqueues jobs or analysis.
- Update `verify` (`:779`) only if needed. A gold restore must not create links, so treat `loinc_links` non-empty after the gold request as a reportable warning in `apply`.

### 3. Private decisions file (operator; not in the repository)

Add the verbatim snapshot to each `submit_gold` row. In `~/llh_refactor/ocr_eval/reconcile/build.py`, line 78 area, add `'snapshot_payload_json': snap_payload` next to `snapshot_payload_sha256`, then regenerate `decisions.json`. The 714 hashes were checked offline against `reports/observations.json`, and all match.

### 4. `docs/ocr_reconcile_plan.md` (no IDs, names or values)

- **Phase table:** add a row for `validate`: read-only, using `restore_report_changes(commit=false)` per gold row and per report.
- **`apply` step 1:** state the operator-restore rule, its predicate, the 3 skipped checks, the checks that stay active, and that a gold request writes no LOINC links.
- **Decisions contract:** add `snapshot_payload_json` (required for `submit_gold`; its sha256 must equal `snapshot_payload_sha256`).
- **Procedure 1b:** start the rehearsal with a fresh copy of the backup, and run `validate` over all reports first. Require `failures == []`, then rehearse `preflight`/`rescan`/`apply --restore-only`/`verify`.
  Procedure step 2: after the fresh production backup, run `validate` once more before the first rescan.
- **Procedure:** a report with an edited pending draft is deferred to the owner (preflight already refuses it). After the owner resolves the draft, regenerate that report's decisions entry.
- **New subsection "Why restored rows skip re-association":** a rescan deletes rows that the API would otherwise treat as unchanged submitted rows. The restore re-creates the reviewed association. It does not create a new one. The API, the routes and the mobile clients cannot reach this path.
- **Verification:** the gold request has `loinc_links == []`, and `gold_restored_without_reassociation` equals the number of gold rows whose identity matches the snapshot.

## Tests (synthetic data only, in `tests/backend_api/cli/reconcile.rs`)

Use the existing helpers (`fixture`, `add_user`, `archive`, `finish`, `phase`, `decisions`) and `seed_legacy_submitted_observation` (`tests/backend_api/lib.rs:116`). That helper inserts a legacy submitted row, the kind accepted before the current rules. Public LOINC codes are allowed. Use synthetic names, values and dates (e.g. 2040).

Update the `gold()` helper (`:31`): add `snapshot_payload_json` with the stored bytes. The server stores `serde_json::to_string(&payload)`. Read the row back if needed, so that the hash covers the exact stored bytes.

New tests:

1. `restore_keeps_legacy_rows_that_today_checks_reject`:
   - Report A: create an account item through the API with New → Submit, for example "Synthetic urine glucose" (mg/dL), from a row `Glucose (53328-1)`. This links 53328-1 to the custom item.
   - Report B: seed legacy rows:
     - `Glucose (53328-1)` Negative mg/dL → `glucose` (LOINC linked elsewhere);
     - `Red Blood Cells` 0-5 /hpf → `rbc` (incompatible unit);
     - one clean row.
   - Run preflight, then a rescan with a stub failure (`finish(&state, true)`), then `apply --restore-only`. The apply must succeed.
   - Assert all of the following: the restored rows keep `metric_id` and `raw_*`; `loinc_links == []`; the link table is unchanged (53328-1 still points to the custom item); `gold_restored_without_reassociation == 3`; `verify` passes.
2. `normal_submit_still_rejects_the_same_rows`. This is the negative control, and it proves the API is unchanged. Send the same two payloads as new submitted rows through the HTTP route (`/api/v1/reports/submit` via `crate::request`) and through `Database::submit_report_changes`. Assert both are rejected with HTTP 400: the LOINC conflict (`AppError::LoincCodeConflict`) and the unit error (`AppError::BloodTestAssociation`).
3. `restore_exemption_requires_snapshot_identity`. Use the same setup with 3 variants:
   - `fields.raw_unit` changed relative to the snapshot: apply fails with the unit error, and nothing changes.
   - `fields.metric_id` changed relative to the snapshot: the normal checks apply.
   - `snapshot_payload_json` altered (hash mismatch): `select` refuses before any database access.
4. `overlay_uses_the_snapshot_exemption`. Rescan succeeds, and the stub returns a candidate that matches the LOINC-conflict row. `apply` overlays it; assert that it is submitted with the gold `metric_id` and that no link is created. In the same report, a `submit_if_ready` row that collides with a link still stays pending, because new rows get no exemption.
5. `validate_reports_every_failure_across_reports_without_writing`:
   - Use 2 reports. Report 1 has a `today`-only failure, which must appear in `needs_restore_exemption`. Report 2 has a gold row whose `fields.raw_unit` was changed to an incompatible unit, so it fails under `restore`. Also give report 2 an edited pending draft (recorded as a flag).
   - Assert the following: all failures from both reports are listed; the exit code is non-zero; and these values are identical before and after: `Database::report` for both reports, the report revisions, `lab_metric_loinc_links`, `users.data_revision`, the jobs, and `report_analysis_requests`.
   - Then remove the invalid change and assert `failures == []` with exit code 0.
6. Keep the existing 4 reconcile tests passing, after updating them for the new required field. The `mobile_contract`, `reports`, `worker` and `documents` modules must pass unchanged.

Run: `cargo fmt`, Clippy (`-D warnings`), and `LONGLIVEHEALTH_LOINC_ARCHIVE=$HOME/dev/longlivehealth/dist/loinc/Loinc.zip cargo test --locked --release --all-targets`, as in the repository's Docker or `llh_cargo` workflow. Make one commit for the code, tests and plan doc. Do not commit anything from `~/llh_refactor`. Check `git status` before the commit.

## Operator follow-up (not Codex)

1. Regenerate `decisions.json` with `snapshot_payload_json` (§3).
2. Build the image, and restore a **fresh** backup copy to the NAS rehearsal directory. The current copy has d97553d1 already rescanned and emptied.
3. Run `validate` (all reports). Expected: 0 failures. The 8 rows listed in `conflicts.md` §A/§B should appear under `needs_restore_exemption`, along with any clinical rows that need it.
4. Rehearse 1b for the 9 reports, skipping 28c6e703 (owner Q6). Then start production per the plan.
