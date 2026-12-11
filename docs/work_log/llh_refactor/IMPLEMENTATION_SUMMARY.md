# Long Live Health refactor

The work is local on main. The mobile contract tests cover 61 shipped operations. The production database versions remain main 9 and draft 3. The current worker uses OCR prompt v22.

## Changes by stage

| Stage | Commit | Result |
| --- | --- | --- |
| 1 | `016ad86` | Added router and mobile decoding fixtures before changing behavior. Covered sessions, pagination, upload replay, binary downloads, conflicts and review. The portable Swift test package declares Crypto on Linux. |
| 2 | `45cb0b3` | Connected browser navigation to one view registry. Repaired Device trends, initial password rotation and stale reads after sign-out. Shared blob downloads. |
| 3 | `fc24118` | Required positive analyte evidence for new links. Preserved blank standard units, historical qualitative charts, conflicting clinical evidence and each observation’s interval. Shared the FHIR decoder and component walker. |
| 4 | `5d36eca` | Centralized transactional lease checks. Protected automatic naming and downloads during relocation. Removed the first image encode/decode cycle and bounded reads before decoding. Preserved repeated printed results during rescan. Shared XML import handling and consumed bounded POST bodies. |
| 5 | `aeb3a2f` | Added the offline v23 prompt, closed schema, Rust decoder, fixture scorer and paired replay. The current worker now discards invalid optional names while preserving the provider text. |
| 6 | `b34dd85` | Checked both database versions before initialization. Export v2 retains named definitions, draft edit provenance and verified processing JPEGs. Restore accepts v1 and v2 in a fresh directory. |
| 7 (Linux) | `410ae67` | Verified the release APK, packaged server, Chromium, delayed request through Caddy, restart and rollback on a synthetic copy. Added an explicit clinical dimensionless-unit regression. |

## Scope and line counts

Against `07ff4b7`, the working change covers approximately 64 files, 3,840 additions and 470 deletions. This includes the existing 445-line refactor plan. The implementation after `649f7a6` adds approximately 3,400 lines and removes 470. Tests account for roughly 1,470 additions. The candidate schema, prompt and decoder add 635 lines. The Rust lockfile adds about 350 lines.

The worker removes 90 lines and adds 47. Clinical history removes 24 and adds 10. Analysis preparation removes five duplicate lines. The web frontend adds about 71 lines and removes 31 while restoring the missing workflow. The project grew overall, primarily from contract coverage, archive recovery and the offline evaluation.

## OCR evidence

The baseline and candidate each recovered all three collection-date fixture rows. Both preserved the name, result, unit and date for all three rows. In the fault case, a Boolean replaced one printed result. The baseline returned zero rows. The candidate reported the invalid row index and recovered both readable siblings.

These scores describe scripted response decoding. No recorded v23 model replies or paired held-out worker outputs were available. The offline driver compared captured projections and Rust decoders. This stage used scripted responses. The Claude review pass below closed the experiment.

## Validation boundaries

Every committed implementation stage passed release formatting, Clippy with warnings denied, release Rust tests, Node tests, JavaScript syntax and the two Python inventories. The two ignored Rust cases are opt-in benchmarks. The Apple catalog suite skips one SDK test on Linux. The Stage 2 tagged container passed Chromium and Caddy, restart persistence and stopped-copy recovery.

The restore suite exercised schema-8 and schema-9 v1 archives, a current v2 archive, named definitions without source rows, draft ownership and a JPEG-backed HEIC rescan. The startup tests compared closed file bytes and directory contents before and after rejecting unsupported versions. Existing DDL and storage migrations were left intact.

Production Swift, device testing, native Xcode, HealthKit, Health Connect, NAS operations and production rollout were outside this run. Repository templates and synthetic test accounts supported the isolated tests. No operator inference credentials were used.

## Remaining work

Clinical grouping and exclusion reporting share the FHIR decoder and component iterator. They still make separate passes to preserve their distinct record IDs and exclusion reasons. The active OCR path still contains its v22 date, threshold, optional-hint and candidate heuristics. The later review removed the offline v23 adapter and closed the proposed live comparison.

No schema rebuild or fresh-install DDL consolidation took place. Mobile device execution and native Apple SDK verification require separate hardware. The portable review fixture and synthetic HTTP requests cover part of those client contracts.


## Final Linux acceptance

The tagged build produced `longlivehealth-backend-api:refactor-acceptance` and the signed release APK at `dist/android/longlivehealth.apk`. The final release suite passed 312 Rust tests, with two optional benchmarks ignored. All 13 Node tests, the JavaScript syntax checks, the mobile inventory, 18 archive tests and 86 portable Swift tests passed. The Apple catalog SDK case requires macOS.

Chromium exercised the embedded web UI against the packaged server. Caddy returned the complete large metrics list after a delayed POST body. The fixture downloaded original bytes, exported a synthetic account, restarted the server, and reopened its stopped copy. Both the acceptance image and the earlier `refactor-web` image read the copied report. All commits are local. The working tree was clean after the stage commit.

## Simplification pass

The pass starts at `410ae67` and ends at `ae76f3c`. All 17 commits are local. PROGRESS.md lists the changes and tests for each commit.

| Comparison | Directory | Added | Removed | Net lines |
|---|---|---:|---:|---:|
| `410ae67` to `ae76f3c` | `src/backend_api` | 824 | 1,328 | -504 |
| `410ae67` to `ae76f3c` | `src/frontend` | 72 | 98 | -26 |
| `07ff4b7` to `ae76f3c` | `src/backend_api` | 2,448 | 1,612 | +836 |
| `07ff4b7` to `ae76f3c` | `src/frontend` | 143 | 129 | +14 |

This pass removed 530 net lines under `src/`. The directory counts include the backend manifest, lockfile, and historical ID table.
Rust source accounts for 522 net lines removed. JavaScript accounts for 5 and CSS accounts for 21.

### Backend and browser changes

- Thirteen wellness routes use one adapter for authenticated JSON reads. Eight internal views read entry rows directly. Manual logs, preferences, and activity imports share the single-record sync path.
- Clinical history uses grouped chart points and one set of readers for Apple Health laboratory results. History and daily aggregates move result arrays directly into the response. The exclusions still use the original rules. A frozen lookup retains all 37 historical clinical ID mappings.
- Report review and submission share the linked-code lookup. Rendering uses one lookup for display names from the account.
- Projection updates, report revision checks, export invalidation, and file cleanup share the existing database operations. File and job lookups share their column lists and account filters.
- Aggregate and sleep reads share the health record range query and its row limit. Eighteen wellness and health reads use one account revision check. GPX and TCX imports share XML validation and parser limits.
- The backend no longer depends on `statrs`. Its unused transitive dependency also left the lockfile.

The browser shares parsers for named fields, report evidence controls, and authenticated downloads. It uses standard table and select controls. The cleanup removed unused CSS rules and repeated embedded asset handlers.

The shared backend test fixture replaced 53 copies of platform connection setup. This removed 518 net lines under `tests/`. All 167 test functions in the edited test files retained their assertions.

Every commit passed the requested Rust formatting, release Clippy, and release tests with the official LOINC archive. The Rust suite passed 312 tests and ignored two benchmarks.

The 13 Node tests, syntax checks for every JavaScript module, mobile route inventory, and 18 archive tests passed. The Apple catalog suite passed its portable case and skipped its macOS SDK case on Linux.

A local Chromium fixture compared the original and final forms, coverage table, and report evidence controls. All 13 snapshots and three request payloads matched. All 224 parser comparisons matched.

All six compiled file and job queries matched the original SQL after trimming outer whitespace. The mobile contract tests, Swift sources, SQLite schema, and OCR v22 prompt match the starting commit. The decoder changed.

Earlier stages already shared the worker lease check, removed the duplicate analysis cleanup, and consolidated the browser action list. The v22 decoder drops invalid optional titles and source names and emits a warning. It also flags incompatible printed units for unverified candidates beyond dimensionless items. Python archive tools load the standalone schema directly. Existing databases also use the separate setup scripts. Substituting one for the other requires changing those callers.

### Source diff

```text
 src/backend_api/Cargo.lock                    |  20 ----
 src/backend_api/Cargo.toml                    |   1 -
 src/backend_api/analysis.rs                   |  12 +--
 src/backend_api/app.rs                        |   9 ++
 src/backend_api/clinical_history_aliases.json |  39 ++++++++
 src/backend_api/clinical_labs.rs              | 114 ++++++++++++----------
 src/backend_api/database/mod.rs               |  34 +++++--
 src/backend_api/database/queries.rs           |  96 +++++++------------
 src/backend_api/health.rs                     |  92 +++++++++++-------
 src/backend_api/insights.rs                   |   4 +-
 src/backend_api/insights/history.rs           |  34 ++-----
 src/backend_api/lab_metric_metadata.rs        |   8 +-
 src/backend_api/laboratory.rs                 | 100 ++-----------------
 src/backend_api/maintenance.rs                | 242 ++++++++++++++++++++++------------------------
 src/backend_api/metric_history.rs             | 221 +++++++++++++-----------------------------
 src/backend_api/reports.rs                    | 128 +++++++++++--------------
 src/backend_api/routes.rs                     | 292 +++++++++++++-------------------------------------------
 src/backend_api/webgui.rs                     |  72 ++++++--------
 src/backend_api/wellness/clinical.rs          |   5 +-
 src/backend_api/wellness/coach.rs             |  11 +--
 src/backend_api/wellness/combined_chart.rs    |   5 +-
 src/backend_api/wellness/diet.rs              |  25 +++--
 src/backend_api/wellness/entries.rs           | 149 +++++++++++++++--------------
 src/backend_api/wellness/fit.rs               |   4 +-
 src/backend_api/wellness/food.rs              |  24 ++---
 src/backend_api/wellness/history.rs           |  15 +--
 src/backend_api/wellness/import.rs            | 148 +++++++++++++---------------
 src/backend_api/wellness/materialized.rs      |   7 +-
 src/backend_api/wellness/meal_glucose.rs      |  23 +----
 src/backend_api/wellness/meals.rs             |  19 +---
 src/backend_api/wellness/measurement_chart.rs |  10 +-
 src/backend_api/wellness/mod.rs               |  12 +--
 src/backend_api/wellness/planning.rs          |   5 +-
 src/backend_api/wellness/preferences.rs       |  28 +++---
 src/backend_api/wellness/records.rs           |   5 +-
 src/backend_api/wellness/regularity.rs        |  25 +----
 src/backend_api/wellness/review.rs            |  21 ++--
 src/backend_api/wellness/series.rs            |  16 +---
 src/backend_api/wellness/sleep.rs             |  47 +++------
 src/backend_api/wellness/timeline.rs          |   5 +-
 src/backend_api/worker.rs                     |  25 +----
 src/frontend/app.css                          |  21 ----
 src/frontend/app.mjs                          | 118 ++++++++++++-----------
 src/frontend/client.mjs                       |  15 ++-
 src/frontend/presentation.mjs                 |  16 +---
 45 files changed, 896 insertions(+), 1426 deletions(-)
```

## Claude review pass

The pass covers accepted items 1 through 14 on local `main`, from `ae76f3c` through `ee7984a`. PROGRESS.md records each commit and its gates.

The startup cleanup now checks each raw path with four indexed lookups. A synthetic database query plan confirmed that SQLite used the existing indexes.

Explicit mobile selections accept unfamiliar printed names. Automatic suggestions require positive name evidence. Qualitative results can link to a dimensionless item with a printed physical unit. Blank-unit definitions cannot duplicate an inferred built-in item. Coded clinical results keep their history unless the title identifies a different known item. The vitamin D exception still applies.

Reference history keeps each lab observation’s interval alongside the original rows for other sources. Export v2 lists missing or mismatched processing JPEGs in `skipped_processing`. Restore retains the originals and clears the corresponding JPEG references.

The worker still uses the v22 prompt. Its decoder changed since `07ff4b7`. It drops invalid optional report titles and source names with a warning and keeps the valid results. It also flags incompatible printed units for unverified OCR candidates beyond dimensionless items. The offline v23 experiment used scripted responses. The review removed its code, schema, fixtures and dependency. No live comparison took place.

The release gate passed 315 Rust tests. Two pre-existing benchmarks remained ignored. All 13 Node tests, every frontend syntax check and all 18 archive tests passed. The mobile tests exercised all 61 shipped operations. Both Python inventories passed their available checks. The installed Apple SDK check requires macOS and skipped on Linux. This pass used local fixtures and did not query production, run device tests, push commits or deploy.

The following counts come from `git diff --shortstat <base> ee7984a -- <directory>`.

| Base | Directory | Git shortstat | Net lines |
| --- | --- | --- | ---: |
| `07ff4b7` | `src/backend_api` | 47 files changed, 1488 insertions(+), 1637 deletions(-) | -149 |
| `07ff4b7` | `src/frontend` | 4 files changed, 145 insertions(+), 130 deletions(-) | +15 |
| `ae76f3c` | `src/backend_api` | 22 files changed, 327 insertions(+), 1312 deletions(-) | -985 |
| `ae76f3c` | `src/frontend` | 1 file changed, 4 insertions(+), 3 deletions(-) | +1 |
