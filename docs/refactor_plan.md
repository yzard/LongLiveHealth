# Long Live Health refactor plan

The baseline is commit `07ff4b7874b539790f3ff2ed9ddd9a94b3d31e86` from the November 26, 2026 checkout. Paths and line numbers refer to that revision. The prior audit at `/home/zyin/llh_refactor/codex_analysis.md` used the same revision. This plan uses its call-site inventory and adds implementation order, executable gates, and rollback boundaries.

Ship the backend to the currently installed iOS and Android apps. A user must be able to resume a saved session, upload queue, sync batch, draft, or chart after the upgrade. Stage 1 freezes these workflows. Stages 2–6 each have their own tests and can ship separately after their prerequisites pass. Stage 7 tests the combined release. Production Swift changes and a new SQLite schema are outside the proposed implementation.

## System boundaries

| Owner | Responsibilities to preserve |
|---|---|
| Mobile | `src/shared/Core` owns transport, review decisions, batch encoding, local archives and chart readers. `src/shared/Application` owns sessions, retries and cache invalidation. `src/shared/UI` calls the API. `src/ios` supplies HealthKit, imports and background transfers. Skip compiles shared Swift with `src/android/Swift` and the Android native bridges for Health Connect and local storage. |
| Web | `src/backend_api/webgui.rs:19` embeds the fixed files in `src/frontend`. The browser uses the same API with a memory-only session. Its current actions include wellness edits, activity imports, exports and analysis. Preserve those callers when older documents describe a narrower viewer. |
| API and storage | Axum constructs shared state, checks the LOINC package, locks one data root and bounds upload, compute and inference work. Protected routes derive the owner from the access token. SQLx manages SQLite transactions. The root contains the main and draft databases, original bytes, processing copies, temporary files and exports. See `src/backend_api/app.rs:9–93` and `database/mod.rs:35–120` under that crate. |
| Background work | File upload commits a report and durable job. The worker leases jobs, renders pages with Poppler, archives inputs and model replies, and saves reviewable rows. OCR and optional analytics share one provider slot. Health records retain original envelopes alongside query projections. Browse, charts, wellness, insights and exports consume those projections and their revisions. |
| Blood work | An `ImportedBloodTestItem` carries printed fields and evidence. A `LlhBloodTestItem` is the account's durable Browse identity. It can have zero or more LOINCs. Only human submission creates a new item or commits an association. Preserve approved IDs through renames, edits and source changes. See `AGENTS.md`, `docs/blood-test-items.md:5–29` and `docs/laboratory-units.md`. |

Apply the owner's skills at the changed boundary. `general-coding`, `refactoring`, `oop-code` and `add-modify-codebase` favor explicit inputs, specific failures, composition and one tested implementation for all callers. Use `naming-conventions` for imported versus owned items. Preserve the wire key `metric_id`.

Use `axum-server`, `restful-api-design` and `sql-coding` for typed state, bounded extractors, existing action-style routes, bound SQL parameters and explicit transaction ownership. LLH uses revocable, database-backed opaque bearer tokens. The service reads credentials from its operator-owned `config.toml`. Use `project-structure` and `docker-build` for existing source roots, mirrored tests, root scripts, cache mounts and output directories. Use `code-formatting` on touched Python files only. Run isort first, then Black with `-C --line-length 120 --skip-string-normalization`. Keep untouched files out of the formatting diff. Use `write-swift` for client tests, session isolation and cancellation. Keep the current compiler and Skip feature set.

## Mobile contract

The table covers 61 distinct Swift operations. Prefix each path with `/api/v1/`. S means `src/shared/`, I means `src/ios/`, A in a path means `src/android/Swift/`, and R means `src/backend_api/routes.rs`. In the auth column, U requires the account bearer token, A also requires administrator rights, P uses the login password, and F uses the body refresh secret.

The current success status is HTTP 200. Swift accepts 200–299, requires decodable JSON on POST, and takes binary bytes on GET. A 204 breaks a JSON caller even when it ignores the contents. All requests set `Accept-Language`. JSON uses snake_case and `Content-Type: application/json`. The receipt rows include fields returned by the server even when the screen only reloads on success. Identifiers are strings. Versions, offsets, limits, page numbers and epoch seconds are JSON numbers. Preserve booleans, arrays, nulls and omitted optional fields. See `src/shared/Core/APIClient.swift:39–93,113–182`.

| Method and path | Auth | Body sent (braces implicit for JSON) | Response fields used by mobile or returned as receipts | Swift call sites and route |
|---|---|---|---|---|
| `POST session/login` | P | username,password | token,expires_at,refresh_after,refresh_token,user.{user_id,username,must_change_password} | `S/Application/AppModel.swift:161`. R:121 |
| `POST session/refresh` | F | refresh_token,next_refresh_token (persisted successor) | token,expires_at,refresh_after,refresh_token,user.user_id | `S/Application/SessionController.swift:42`. R:123 |
| `POST session/revoke` | F | refresh_token | revoked, best effort after local sign-out | `S/Application/AppModel.swift:508`. R:124 |
| `POST session/logout` | U | {} | revoked, best effort for a saved session without a refresh token | `S/Application/AppModel.swift:509`. R:122 |
| `POST user/get` | U | {} | must_change_password | `S/Application/AppModel.swift:188`. R:125 |
| `POST user/password/change` | U | current_password,new_password | changed,sessions_revoked, then local sign-out | `S/Application/AppModel.swift:487`. R:25 |
| `POST user/delete` | U | confirmation (current username) | status=cleanup_queued,sessions_revoked | `S/UI/SettingsView.swift:69`. R:33 |
| `POST users/list` | A | limit=100,after_id=null or last user_id | users[].{user_id,username,is_admin} | `S/UI/AccountViews.swift:65`. R:28 |
| `POST users/create` | A | username,password | user_id,username,is_admin on the returned user itself | `S/UI/AccountViews.swift:102`. R:29 |
| `POST users/delete` | A | user_id,confirmation (selected username) | user_id | `S/UI/AccountViews.swift:75`. R:30 |
| `POST files/upload` | U | multipart in order: file (filename, MIME, bytes), optional original (filename, MIME, bytes). X-Upload-Id: stable UUID | file,job,replayed. Swift uses file.file_id when the queued import supplies a source name. Other uploads only require decodable JSON at present | `S/Core/APIClient.swift:133`. R:127 |
| `GET files/{file_id}/download` | U | no body | original bytes moved to account-local file | `S/Application/AppModel.swift:354`. R:130 |
| `POST jobs/list` | U | limit=100 | jobs[].{job_id,file_id,status} | `S/Application/AppModel.swift:205`, `S/UI/ReportView.swift:517`. R:131 |
| `POST jobs/retry` | U | job_id | Job object at the root, then reload | `S/UI/ReportView.swift:368`. R:132 |
| `POST reports/list` | U | limit=100,after_id=null or last report_id | reports[].{report_id,created_at,collection_date,context.source_name} | `S/Application/AppModel.swift:197`. R:44 |
| `POST reports/get` | U | report_id | Report document described below. The upload follow-up uses context and report.revision | `S/Application/AppModel.swift:317`, `S/Application/AppModel.swift:339`, `S/Application/AppModel.swift:347`. R:45 |
| `POST reports/submit` | U | report_id,expected_revision,context or null,observations[] (change records below) | Report document, optional created_metrics[], updated_metric_loinc keyed by metric_id. Editor and bulk handling differ on 409 | `S/Application/AppModel.swift:322`, `S/UI/ReportView.swift:535`, `S/UI/ReportView.swift:665`. R:52 |
| `POST reports/delete` | U | report_id,expected_revision | status=cleanup_queued | `S/UI/ReportView.swift:67`. R:31 |
| `POST reports/rescan` | U | report_id,expected_revision,replace_results=true | job, including file_id,job_id,status. Then fresh report | `S/UI/ReportView.swift:464`. R:32 |
| `POST reports/relate` | U | report_id,preferred_report_id=null,kind=duplicate,expected_revision | updated, then reload. Swift removes an existing relation | `S/UI/ReportView.swift:582`. R:55 |
| `POST reports/input/get` | U | report_id,run_id,page | text_layer.{status,text,words[]},error_code | `S/UI/ReportView.swift:702`. R:46 |
| `POST reports/extraction/get` | U | report_id,run_id,page,stage | content (nullable),response_body (archived string) | `S/UI/ReportView.swift:632`. R:48 |
| `POST metrics/list` | U | {} | metrics[].{metric_id,name,standard_unit,loinc[]}. Each entry has code and official_name in LOINC entries | `S/Application/AppModel.swift:203`. R:56 |
| `POST metrics/loinc/get` | U | code | official_name | `S/UI/ReportView.swift:379`. R:57 |
| `POST metrics/rename` | U | metric_id,name | name (client already knows the ID) | `S/Application/AppModel.swift:175`. R:58 |
| `POST metrics/history/get` | U | metric_id | metric.{metric_id,name,loinc},records[],points[],chart_ranges,chart_unit_conflict[],result_charts,pending_chart_ranges,reference_guidance. See history fields below | `S/UI/MetricHistoryView.swift:145`. R:60 |
| `POST browse/catalog` | U | {} | categories[].{id,title,symbol,color,section},entries[].{id,kind,title,category_id,aliases,presentation,definition}. Presentation selects the view | `S/UI/BrowseView.swift:151`. R:59 |
| `POST exports/create` | U | {} | export_id, then list | `S/UI/ExportSection.swift:11`. R:34 |
| `POST exports/list` | U | {} | exports[].{export_id,status,created_at} | `S/UI/ExportSection.swift:23`. R:35 |
| `POST exports/delete` | U | export_id | status=cleanup_queued, then local file cleanup and list | `S/UI/ExportSection.swift:16`. R:36 |
| `GET exports/{export_id}/download` | U | no body | ZIP bytes moved to shareable file | `S/UI/ExportSection.swift:28`. R:37 |
| `POST health/connect` | U | platform=apple_health or health_connect,installation_id (UUID) | connection_id | `I/HealthBridge.swift:88`, `A/HealthBridge.swift:36`. R:61 |
| `POST health/sync` | U | connection_id,batch_id,coverage[],records[] (platform envelopes below) | batch_id,replayed,total_records. iOS requires total_records. Android advances its cursor on decodable success without reading receipt fields | `I/HealthBridge.swift:195`, `A/HealthBridge.swift:47`. R:63 |
| `POST health/coverage` | U | {} | total_records,coverage[].{platform,installation_id,record_type,status,last_success_at,visible_start_at,visible_end_at} | `S/UI/HealthView.swift:98`, `I/HealthBridge.swift:91`, `I/HealthBridge.swift:181`, `A/HealthBridge.swift:95`. R:66 |
| `POST insights/get` | U | timezone | dashboard[],cardiovascular,training. See card and detail fields below | `S/UI/InsightsView.swift:59`. R:38 |
| `POST wellness/preferences/get` | U | {} | version,preferences (nested preferences below) | `S/Application/AppModel.swift:204`, `S/UI/AutoSavedPreferencesForm.swift:43`, `S/UI/SourceAliasesView.swift:39`, `S/UI/SourceAliasesView.swift:79`. R:90 |
| `POST wellness/preferences/save` | U | expected_version,batch_id,preferences | version,preferences. These update shared state even when the screen discards the return | `S/UI/AutoSavedPreferencesForm.swift:61`, `S/UI/SourceAliasesView.swift:94`. R:94 |
| `POST wellness/sources` | U | {} | sources[].{platform,record_type,record_count,source_id},catalog[].{source_key,name}; alias lookup uses the catalog | `S/UI/SourceAliasesView.swift:40`, `S/UI/SourceRecordCountsView.swift:35`. R:119 |
| `POST wellness/chart` | U | timezone,record_type,period,start_at,end_at | chart_ranges,components,first_at,last_at,sources[],unit,valid_samples,excluded_samples,reference_guidance,latest_reading and reference_days for combined charts | `S/UI/MetricMeasurementsView.swift:69`. R:103 |
| `POST wellness/measurements` | U | record_type,start_at,end_at,offset,expected_revision (null for first page) | points[].{at,source,value,unit,raw_value,raw_unit},next_offset (null ends paging),data_revision | `S/UI/MetricMeasurementsView.swift:115`. R:104 |
| `POST wellness/history` | U | record_type,timezone,dates=null or [start_date,end_date] | history[].{date,alternatives}, alternatives[].{source,value,unit},chart_ranges,unit,reference_guidance,first_record_at,last_record_at | `S/UI/DailyMetricView.swift:63`. R:102 |
| `POST wellness/records/list` | U | kind,after=null or cursor (ECG also sends kind=ecg) | records[].{at,platform,source_id,record_id,record_type,version,details},next_cursor. See specialty display fields below | `S/UI/ECGRecordsView.swift:36`, `S/UI/HealthRecordHistoryView.swift:45`, `S/UI/HealthRecordHistoryView.swift:51`. R:109 |
| `POST wellness/records/get` | U | platform,source_id,record_id,sample_offset | details,related[].{state,records},samples,sample_count,next_sample_offset,notes and type-specific fields below | `S/UI/HealthRecordHistoryView.swift:56`, `S/UI/SpecialtyRecordsView.swift:104`, `S/UI/TrainingDetailView.swift:63`. R:110 |
| `POST wellness/entries/list` | U | start_at,end_at,kind=null in these calls | entries[].{record_id,at,version,entry,calculation}; calculation.session_load_au and entry.{kind,content} | `S/UI/DailyLogsView.swift:59`, `S/UI/TrainingPlannerView.swift:62`. R:71 |
| `POST wellness/entries/save` | U | record_id,version,batch_id,at,timezone,entry.{kind,content} | record_id,record consumed by AppModel even when the UI ignores the return | `S/UI/DailyLogsView.swift:137`, `S/UI/SleepSessionsView.swift:170`. R:68 |
| `POST wellness/entries/delete` | U | record_id,version,batch_id,kind | record_id,record (null or absent for removal) consumed by AppModel | `S/UI/DailyLogsView.swift:67`, `S/UI/FoodLibraryView.swift:48`, `S/UI/MealPlannerView.swift:60`, `S/UI/RemindersView.swift:80`, `S/UI/TrainingPlannerView.swift:72`. R:73 |
| `POST wellness/library` | U | kind (e.g. food,recipe,reminder or training library kind) | entries[].{record_id,version,at,entry.{kind,content}}. Content varies by kind | `S/UI/FoodLibraryView.swift:40`, `S/UI/FoodLibraryView.swift:121`, `S/UI/MealPlannerView.swift:71`, `S/UI/RemindersView.swift:43`, `S/UI/TrainingPlannerView.swift:63`. R:105 |
| `POST wellness/reminders` | U | start_at,end_at | occurrences[].{state,at,record_id,title,body} | `S/UI/RemindersView.swift:44`. R:108 |
| `POST wellness/import/list` | U | after_id=null or next_after_id | imports[].{filename,record_id,source_id,version,start_at,distance_m},next_after_id | `S/UI/TrainingImportsView.swift:69`. R:84 |
| `POST wellness/import/fit` | U | filename,data_base64 | record_id,source,sync (or duplicate=true on replay) | `S/UI/TrainingImportsView.swift:81`. R:106 |
| `POST wellness/import/gpx` | U | filename,xml (UTF-8 text) | record_id,source,sync (or duplicate=true on replay) | `S/UI/TrainingImportsView.swift:81`. R:77 |
| `POST wellness/import/tcx` | U | filename,xml (UTF-8 text) | record_id,source,sync (or duplicate=true on replay) | `S/UI/TrainingImportsView.swift:81`. R:81 |
| `POST wellness/import/delete` | U | record_id,source_id,expected_version | Sync receipt for tombstone | `S/UI/TrainingImportsView.swift:91`. R:86 |
| `POST wellness/food/lookup` | U | barcode | candidate.content.{name,brand,nutrients_per_100g,external_source},attribution. Client edits mass_basis_confirmed before saving | `S/UI/FoodLookupView.swift:47`. R:112 |
| `POST wellness/food/portion` | U | basis.{record_id,version,amount,unit},meal | food,meal,nutrients (dynamic keys),incomplete_nutrients[],basis,source_snapshot | `S/UI/FoodLibraryView.swift:89`. R:111 |
| `POST wellness/nutrition/day` | U | date,timezone | goal_state,nutrients[].{nutrient,observed_sum,unit,known_records,missing_records,target,recorded_fraction_of_target},records[].entry.content.{food,meal},notes[] | `S/UI/NutritionDayView.swift:40`. R:113 |
| `POST wellness/diet` | U | date,timezone | windows[].{days,complete_days,result.{total,components[]}},components[].{component,score,maximum},notes[] | `S/UI/DietQualityView.swift:40`. R:116 |
| `POST wellness/meals` | U | start_at,end_at | plans[].{record_id,version,at,entry.content.{recipe.name,planned_servings,status}},shopping[].{food,grams,source} | `S/UI/MealPlannerView.swift:70`. R:117 |
| `POST wellness/meal-glucose` | U | start_at,end_at,maximum_gap_seconds | series.sources[].{source,points[].{at,value},state,glucose_summary.coverage_fraction},events[].{at,entry.{kind,content.{food,carbohydrate_g}}},notes[] | `S/UI/MealGlucoseView.swift:63`. R:118 |
| `POST wellness/sleep` | U | start_at,end_at,timezone | sources[].{source,sessions[]},algorithm_version. Session fields include start_at,end_at,asleep_seconds,user_asleep_seconds,efficiency,state,classification,correction_state,corrections,timeline | `S/UI/SleepSessionsView.swift:101`. R:97 |
| `POST wellness/sleep/regularity` | U | start_at,end_at,timezone (seven-day interval ending on a minute) | sources[].{source,value,known_minutes,state},notes[] | `S/UI/SleepSessionsView.swift:106`. R:99 |

### Transport, errors and replay

| Surface | Contract to exercise |
|---|---|
| Session | Login and refresh return `token,expires_at,refresh_token,refresh_expires_at,refresh_after,user`. User fields are `user_id,username,is_admin,must_change_password`. Times are Unix seconds. Refresh must echo the persisted successor and the same user ID. Swift retries an authenticated POST, upload or download once on 401. A final 401 expires the session. Preserve revoke with a refresh secret and logout with an older access-only session. Bootstrap permits `user/get`, password change and logout before rotation. Password change revokes sessions. |
| Upload | Send a multipart boundary, stable UUID in `X-Upload-Id`, then `file` with filename, MIME and binary PDF, PNG or JPEG. For a HEIC/HEIF image, send the JPEG processing part first and the original as `original` with its own name, MIME and bytes. Swift limits each part to 20 MiB. The server inspects bytes, enforces configured limits and rejects extra parts. Repeat the same upload after a lost receipt. Download the preserved original with its original media type. A Swift source-name follow-up treats `file.file_id` as the report ID. See `src/backend_api/files.rs:21–150`, `src/shared/Core/APIClient.swift:120–145`, `src/ios/ReportImportControl.swift:64–76`. |
| Health and training | Sync uses a UUID connection and stable batch ID. `coverage[]` carries `record_type,status`. Records carry `record_id,source_id,record_type,start_at,end_at,version,deleted,payload`. Preserve empty coverage-only batches, Apple wildcard deletions, original archives, FHIR resources, fractional precision inside original payloads, series and device metadata. The 8 MiB batch target permits a larger single record. Both platforms commit local checkpoints after server success. iOS requires a nonnegative integer `total_records`. Android reads that field on coverage. Apple medication-dose updates can send fractional versions on the wire. Preserve that accepted input. Training uploads use JSON and a 4 MiB client file limit. XML remains UTF-8 and FIT remains base64. See `src/shared/Core/HealthSyncBatch.swift:26–59`, `TrainingFile.swift:7–15`, and both platform bridges in the matrix. |
| Status and error body | Application errors use `{error:{code,message}}` and `Content-Language`. Preserve 400 for invalid input or association, 401 for credentials, 403 for admin/protected account or `password_change_required`, and 404 for an absent owner-scoped resource. Preserve 409 for stale revisions, conflicting replays, active rescan or unavailable exports as applicable. Upload and bounded requests can return 413. Admission/login limits can return 429. Dependency errors can return 503 and storage failures 500. LOINC errors include `loinc_mapping_unverified` (400) and `loinc_map_unavailable` (503). See `error.rs:60–112`. |
| Framework errors | Pin actual route responses for malformed JSON, wrong field type, unsupported media type, excessive body and wrong method. Axum JSON extraction can return 400, 422 or 415 before the handler. Health sync has its own 400 JSON-content rejection in `transport.rs:16–48`. A missing route returns 404. A recognized route with the wrong method returns 405. Swift accepts a non-JSON error with a fallback message. The provider's archived 422 for bad OCR JSON is distinct from the HTTP result of `reports/extraction/get`. |
| Offline reads and conflicts | A 404 evicts the cached read. A missing report also removes its local source. Only eligible reads use cached data on specified network errors. Swift retries certain interrupted reads independently of token refresh. Bulk review reloads on any 409. The editor reloads on `Report changed; reload before reviewing` or `Observation changed` exactly. Keep those English strings, translated messages, status and existing codes for installed apps. Exercise both languages. See `src/shared/Application/AppModel.swift:79–139,338–347` and `src/shared/UI/ReportView.swift:383–392,499–506`. |
| Paging | Reports and users continue with the last ID at 100 rows. Jobs currently read the first 100. Imports continue with `next_after_id`. Specialty lists echo `next_cursor.{at,platform,source_id,record_id}` as `after`. Detail sample pages use `next_sample_offset`. Measurements carry the returned `data_revision` into the next request. Preserve null terminal cursors, empty lists and ordering. |

The following status cases apply to specific mobile operations in addition to the common transport rules.

| Operation | Response case to pin |
|---|---|
| Login, refresh, password and admin actions | Wrong credentials or expired refresh secret returns 401. Bootstrap business access and non-admin user management return 403. Wrong deletion confirmation returns 400. Rate-limited password checks return 429. |
| Upload, jobs and original | Identical upload ID, name and content return 200 with the original receipt and replay flag. Changed content under the same ID returns 409. A missing job returns 404. Retrying a nonfailed job returns 409. |
| Report reads and writes | Missing owned report, input or output returns 404. Missing rescan acknowledgement returns 400. Stale row/report revisions or an edit during active rescan return 409. Invalid mapping returns 400. Preserve the localized LOINC error details. |
| Metrics, charts and paged wellness reads | An unknown but well-formed LOINC lookup returns 200 with `official_name=null`. Malformed code returns 400. Unsupported measurement requests return 400. A changed measurement revision returns 409. |
| Sync, imports and other wellness writes | Same batch and content replay returns 200. Reusing a batch ID with different content returns 409. Invalid mixed batch returns 400 with no partial writes. A stale preferences or import-delete version returns 409. Barcode lookup distinguishes absent product (404), service rate limits (429) and unavailable provider (503). |
| Export download | Ready ZIP returns 200 and `application/zip`. A missing or foreign ZIP returns 404. An existing nonready or stale ZIP returns 409. |

See `src/backend_api/files.rs:150–165`, `jobs.rs:19–32`, `reports.rs:884,1254–1266,1394`, `maintenance.rs:143–152`, `health.rs:155–165,209–221`, and `wellness/measurement_chart.rs:129–166` in the API crate.

### Nested values consumed by mobile

- Review reads `report.{report_id,revision,page_count,created_at,collection_date}`, `context.{report_title,source_name,fasting,recent_exercise,illness,medications,notes}`, `relation.{kind,preferred_report_id}`, and `observations,pages,extraction_inputs,extraction_outputs,validation_issues`. Page detail uses page, status and content. Evidence uses run ID, page, stage, model, text status and `words[].{text,bounding_box}`. Issue rows use `page,item_index,item_name,field,reason`. Preserve `context=null` for no change. An explicit null inside a context object can clear that value.
- A change uses `observation_id,expected_revision,status,payload`. New rows send null for both identity fields. Valid statuses are `pending` and `submitted`. Payloads carry `raw_name,raw_lab_code,raw_result,raw_unit,reference_range,report_flag,sampled_at,metric_id,notes,source.{page,quote,bounding_box}`. Bounds are null or four normalized coordinates in left/top/right/bottom order. Dates retain day precision or an offset timestamp.
- Preserve optional `ocr_mapping_note,ocr_metric_candidate,ocr_section_heading,ocr_new_metric,ocr_normalization`. A reviewer can send `unmapped_choice=null`, `{"kind":"unmapped"}`, or `{"kind":"new","definition":{"name":"…","standard_unit":"…","loinc_code":"…"}}`. The code is optional. Review also reads `observation_id,report_id,revision,status,display_name,resolved_metric_id,lab_test_code,lab_test_name,reported_negative_bound,ocr_suggestion_name`, `metric_suggestions[].{metric_id,name,standard_unit,unit_match}`, `browse_issues[].{scope,code,message}`, and `interpretation.{result,reference}`. Submit returns the full document for immediate adoption. `created_metrics` contains definitions and `updated_metric_loinc` maps IDs to code entries. See `reports.rs:18–87,211–245,719–750`, `src/shared/Core/ReportReview.swift:4–79`, and `src/shared/UI/ReportView.swift:530–565`.
- Browse uses category metadata and each entry's presentation to open daily, laboratory, measurement or specialty detail. Definitions supply type, unit, family and description. History records and points have distinct uses. Preserve `point_id,report_id,sampled_at,timestamp,source_key,source_name,unit,value,display_value,comparator,observation,original,original_records`. Preserve qualitative charts, `result_charts[].{kind,ranges,sources}`, and `original_records[].observation.valueQuantity.{value,unit,code,comparator}`. Keep unplottable records available.
- Charts read period-keyed ranges, components, sources, units, `start_at,end_at,last_at,min,max,display_min,display_max,latest_value`, and separate `reference_days`. Periods are `H,D,W,M,6M,Y,All`. Levels read `reference_assessment.{kind,status,label,applicable_rule,reference_origin}`, rule bands, lower/upper bounds and inclusive flags. Preserve hidden-source filters, timestamps and day counts. See `src/shared/UI/MetricChart.swift:69–101` and `src/shared/Core/ReferenceLevels.swift:14–75`.
- Specialty detail reads `record_type,source_classification,sampling_frequency_hz,details.average_heart_rate,details.ecg_symptoms_status,fhir.resource,related,samples,sample_count,next_sample_offset,notes`. Preserve arbitrary members of original clinical resources. ECG uses `time_since_start,lead_i_volts`. Routes use latitude, longitude and horizontal accuracy. Training uses elapsed/source times, timestamped power, cadence, heart rate, speed and laps. Characteristics use `date_of_birth.{NS.year,NS.month,NS.day}`. Pressure uses paired values. See `src/shared/UI/SpecialtyRecordsView.swift:15–104`, `TrainingDetailView.swift:8–65`, `src/shared/Core/HistoricalValue.swift:161–174`.
- Insights cards use `id,title,symbol,summary,method,evidence,session,goal_minutes,references,missing`. Evidence includes metric/source/unit, latest value/time, baseline bounds, cue and series points. Cardiovascular detail uses risk label/percent, explanation, findings, actions, inputs, cards and missing data. Training reads status, signals, recent/baseline periods, change percent, fitness and actions. Sleep uses session times, classifications, correction state and timeline intervals. Preserve the named fields and nested types tested from `src/shared/UI/InsightDashboard.swift:9–55,84–137,189–286` and `InsightsView.swift:59–183`.
- Preferences save the complete object with `source_priority,source_aliases,sleep_target_minutes,reference_profile,cardiovascular`. Older saved objects can lack newer members. Preserve other settings during a one-field update. A stale `expected_version` must leave the stored object intact. See `src/backend_api/wellness/preferences.rs:14–32`. Entry save/delete also update local state from `record_id,record`.

These are the entry variants used by mobile. Preserve the common note and nullable editor values. Keep maps, ingredient lists, exercise prescriptions, lookup attribution and recipe snapshots structured. See `src/shared/Core/EntryDraft.swift:13–139` and `src/shared/UI/SleepSessionsView.swift:148–170`.

| Entry kind | Content fields (the common editor also supplies note) | Definition |
|---|---|---|
| journal | mood, perceived_stress, behaviors, measurements, times | S/Core/EntryDraft.swift:18 |
| memory | name, content, enabled | S/Core/EntryDraft.swift:19 |
| reminder | title, body, enabled, recurrence, start_date, end_date, local_time, weekdays, quiet_start_minute, quiet_end_minute | S/Core/EntryDraft.swift:20 |
| food | name, brand, barcode, source, nutrients_per_100g | S/Core/EntryDraft.swift:21 |
| recipe | name, servings, ingredients, instructions | S/Core/EntryDraft.swift:22 |
| meal_plan | recipe object, planned_servings, status | S/Core/EntryDraft.swift:23 |
| diet_quality | source, complete_day, age_two_or_older, totals | S/Core/EntryDraft.swift:24 |
| nutrition_goals | daily_targets | S/Core/EntryDraft.swift:25 |
| exercise | name, equipment, muscle_groups, instructions | S/Core/EntryDraft.swift:26 |
| workout_template | name, blocks | S/Core/EntryDraft.swift:27 |
| planned_workout | title, duration_minutes, status, blocks | S/Core/EntryDraft.swift:28 |
| training_day | status | S/Core/EntryDraft.swift:29 |
| training | activity, duration_minutes, ended_at, paused_minutes, duration_basis, rpe_answered_at, rpe_cr10, sets | S/Core/EntryDraft.swift:30 |
| nutrition | food, meal, energy_kcal, protein_g, carbohydrate_g, fat_g, fiber_g, water_ml, micronutrients | S/Core/EntryDraft.swift:31 |
| body | weight_kg, body_fat_percent, waist_cm | S/Core/EntryDraft.swift:32 |
| blood_pressure | systolic_mmhg, diastolic_mmhg, pulse_bpm, arm, posture | S/Core/EntryDraft.swift:33 |
| cycle_prediction | start_date, end_date, generated_at, source, uncertainty | S/Core/EntryDraft.swift:34 |
| cycle | flow, context, symptoms | S/Core/EntryDraft.swift:35 |
| sleep_correction | source, session_start, session_end, classification, corrected_asleep_minutes, basis_revisions (record ID → version), note | S/UI/SleepSessionsView.swift:148-170 |

## Existing tests and missing contracts

`python3 -B tests/tools/test_mobile_api_contract.py` passes with 71 registrations. The other ten cover seven browser actions, two documented API actions and the initial APK download. The script supplies dynamic download and track paths explicitly. It compares path strings. Switching POST to GET, changing a field type or sending an empty receipt can still pass. The dated inventory in `docs/reviews/` lists retired calls. Use the current Swift sources and router as the baseline.

| Existing evidence | Add before the first production edit |
|---|---|
| `tests/backend_api/authentication.rs:132,213,281`, `accounts.rs:7`, `tests/ios/AppModelTests.swift:134,155,387` | Exercise bootstrap, refresh, saved successor replay, final 401, both logout paths and admin-only operations. Assert exact member types. Race two authenticated operations with expiry. Use both interface languages and a second account. |
| `tests/backend_api/routes.rs:12,130,171,206,277`, `files.rs:54`, `tests/shared/Core/APITransportTests.swift:8` | Pass Swift-compatible multipart bytes through the real router with and without an original. Assert the file receipt even with no entered source, replay identity, file bytes/MIME, and rejection before queue removal. Test retry/404 for downloads. |
| `tests/backend_api/reports.rs:38,176,434,783,1028,1606,2064` and the shared `ReportReviewTests` | Round-trip pending, edited, unmapped, new, and submitted rows through HTTP. Check both revision levels, response updates, source evidence, English/Chinese conflicts, LOINC errors, retry, confirmed rescan and its failure state. Test source changes with zero observations. |
| `tests/backend_api/metric_history.rs:354,415,939,1644`, `reference_guides.rs:112,228` and shared chart tests | Feed the actual handler shape to the unmodified shared readers. Include multiple sources on one date, two intervals at one timestamp, a missing date, text/bounded results, paired pressure, and changed revision between pages. |
| `tests/backend_api/health_batch.rs:509,536,676`, `transport.rs:132` and shared sync tests | Run real HTTP coverage and mixed batches for Apple Health and Health Connect. Assert replay, fractional medication versions, tombstones, per-installation coverage, delayed body, and retention after an invalid response. Record the different receipt requirements of each platform. |
| `tests/backend_api/wellness/mod.rs:134,332,496,599,968,1183,1345`, wellness submodules and Swift entry/chart tests | Exercise list/detail, edit/delete, full preferences, nested chart/specialty data, version conflict, terminal cursors, all three import encodings and every entry variant. Exercise barcode rejection through HTTP. Feed a controlled product reply to the existing `wellness/food_lookup.rs:38` projection for the success fixture. The hardcoded external service at line 109 requires a separate live integration test. |
| `tests/backend_api/maintenance.rs:6,197,254,285`, `tests/archive/` | Test export create → list → GET → delete via HTTP. Compare restored identities, original bytes and owner isolation. Exercise missing, ready and stale archives, deleted upload IDs, and download during relocation. |
| `tests/frontend/client.mjs`, `presentation.mjs`, `tests/frontend/e2e/browser.mjs` | All 12 Node unit tests passed on the baseline during planning. Add actual shell navigation and first-login rotation. The separate browser harness uses Playwright against an isolated deployment. Repair stale fixture expectations explicitly, then exercise the embedded assets in Chromium. |

## Findings and decisions

High severity means incorrect health-item identity, loss of recoverable data, or loss of a primary workflow. Medium means a narrower failure, incomplete data presentation, or a timing-dependent risk. Each row names its owning stage. Concurrency risks below follow from code ordering. Their frequency in production is unknown. Rust paths in this and subsequent tables are relative to `src/backend_api/` unless another root is shown.

| Stage / severity | Location and failure | Fix and regression case |
|---|---|---|
| 2 / High | `src/frontend/app.mjs:215–246,348–357`. Evaluating the render table reads the undefined `seriesView` even for Reports. | Restore Device trends using `browse/catalog` and `wellness/chart`. Register titles and renderers together. Visit every hash after login and follow the Health link. |
| 2 / High | `src/frontend/app.mjs:151–155,784–801` calls `user/password/change`. `src/frontend/client.mjs:1–28` rejects it before fetch. | Allow the authenticated action. Assert one request, server revocation, local sign-out and login with the replacement password. |
| 3 / High | `laboratory.rs:167–187,331–367,802–832`. A qualitative result can pass a physical source unit into a target with explicit unit `1`. | Run the same unit decision in OCR validation, review and submit. Test Negative with /HPF, no printed unit, explicit 1, and a target with no specified unit. Preserve raw text. |
| 3 / High | `reports.rs:752–785,815–832,1454–1469`. New definitions turn a blank standard unit into 1. Duplicate detection equates the two. | Keep blank on create. Compare the two distinctly during duplicate detection. Test New → Submit → list → association with a physical unit against the unspecified target. |
| 3 / High | `reports.rs:702–716,1475–1532,1906–1929`. Unknown names can bypass the mismatch test. A learned code can return a target without positive name evidence. | Resolve account ownership, analyte, approved aliases and compatible code first. Test unrelated custom assays with a shared unit, an ambiguous generic label, and a renamed item with its approved alias. Reject an unsupported submit with the existing error shape, retaining the draft. |
| 3 / High | `clinical_labs.rs:373–403,446–456`. One known LOINC can select a built-in item despite contradictory FHIR text. | Apply the same identity rules to parent and component measurements. Test a non-vitamin-D conflict and a valid renamed target. Retain the original resource and an unresolved history record with evidence. |
| 3 / Medium | `chart.rs:242`, `reference_guides.rs:334–411`. Latest-point selection hides a second same-day interval. Equal time/value siblings can lose their specific interval. | Build reference-day rows from attributable observations before chart aggregation. Group equal unit, bounds and inclusivity, retain source names and mark general guidance. Test the existing Swift day grouping and plotted point counts separately. |
| 4 / High, timing risk | `worker.rs:357–375,381–430`, `maintenance.rs:315–347`. Final successful rescan publication bumps the report alone. An intervening export can remain current. | Update the account revision and invalidate exports in the publication transaction. Place a synthetic export between the last evidence write and publication. Assert stale export and fresh Browse/history. |
| 4 / Medium | `worker.rs:435–471`, `report_dedup.rs:4–54`. Inserting current-page keys in the comparison set drops independent printed occurrences. | Compare against the existing cross-report set without consuming distinct same-page occurrences. Preserve the established cross-report overlap behavior in `tests/backend_api/worker.rs:1337`. Test repeated number/name/unit with different local codes, flags, positions or reference intervals. |
| 4 / Medium, timing risk | `routes.rs:196–209,588–604`, `worker.rs:370–375`, `reports.rs:1284–1317`, `maintenance.rs:175–206`. Automatic relocation bypasses the file lock. Download also reads a path before opening it. | Use the same file-mutation lock for relocation, cleanup and owner lookup plus open. Release it once the download holds a file handle. Interleave rename, cleanup, download and deletion. Compare the returned bytes with the original. |
| 4 / Medium | `worker.rs:233–251`. The worker reads the entire render before applying its 40 MiB limit. | Read through a bounded reader with one extra byte to detect excess. Preserve pixel bounds and temporary-file cleanup. Test a file just below and above the limit. |
| 4 / Medium, transport risk | `routes.rs:301–313,425–430,475–482,549–570,713–721,822–831`. Several parameterless POST handlers return without consuming the accepted body. Health coverage already handles delayed bodies at line 539. | Consume bounded `Bytes` last on these routes. Preserve accepted empty bodies and existing authentication order. Extend the delayed real-TCP test at `tests/backend_api/transport.rs:132` to a large response, compare its full length, then repeat through Caddy. |
| 5 / Medium | `ocr.rs:341–355`, `worker.rs:370–375`, `reports.rs:1123–1153,1195–1219`. A short invalid issuer or title can abort later pages during autofill. | Validate optional metadata with the context rules before autofill. Archive the rejected text and record a warning. A bad first page must leave the second page processable. |
| 5 / Medium | `ocr.rs:28–54,341–355,431–442`, `worker.rs:263–330`. One wrong-typed required row can hide readable siblings. | Validate the envelope, then each row. Record its one-based index and reason. Save valid sibling drafts on ordinary import. A structurally incomplete rescan publishes zero replacement rows. |
| 5 / Medium | `ocr.rs:474–497`, `worker.rs:270–294`. The presence of a recognized header suppresses missing-date issues and fills every blank row. | Require a row-to-header citation. Test applicable continuation dates, multiple specimens, and one genuinely undated result. Keep the latter visibly unresolved. |
| 5 / Medium | `reports.rs:300–320,426–449`, `prompts/laboratory.txt:11`. A notes prefix can manufacture a displayed negative threshold without the required quote. | Require matching assay, comparator, unit and attributable statement before deriving a bound. Test an adjacent disclaimer, an inclusive threshold and no quotation. Preserve old notes verbatim. |
| 6 / High | `database/queries.rs:86–158`, `lab_metric_metadata.rs:290–333`, `src/archive/check_export.py:18–26`. The ZIP omits `named_report_metrics`. Startup cannot reconstruct a definition once its last source row disappears. | Include owned definitions in a versioned archive. Rename a reported item, remove its source and restore. Compare ID, display name, printed definition, unit, LOINCs and selectability. |
| 6 / High | `src/archive/restore_export.py:58–78`, `database/report_submission_migration.sql:16–28`, `database/draft_schema.sql:6`. Restore sends schema-8 rejected rows to a pending-only table. | Apply the existing migration semantics on isolated restore. Confirmed becomes submitted. Rejected becomes pending with its review warning and one revision increment. Test confirmed, rejected and pending together. |
| 6 / Medium | `src/archive/restore_export.py:79–81`, `src/archive/restore_queries.py:1–16`, `worker.rs:158–169`, `ocr.rs:259–278`. Restore drops the HEIC processing JPEG. The current decoder supports PNG and JPEG. | Export the verified JPEG, digest and association. Restore to a safe derived path and test original download plus rescan. For old ZIPs lacking the copy, retain the original and report the missing prerequisite. |
| 6 / Medium | `database/queries.rs:297–312,858–865`, `database/draft_schema.sql:10`. The export view omits draft-only `ocr_revision`. Restore can change which edited rows a retry can replace. | Preserve the draft ownership revision separately in the archive. Test pristine and manually edited drafts after restore/retry. For a historical ambiguous row, protect the human edit. |
| 6 / Medium | `database/mod.rs:35–93` initializes the draft file before rejecting an unsupported main version. `database/queries.rs:858–865` couples `o.*` to eight named draft columns. | Read both version headers before writes under the existing root lock. Make both view projections explicit. Reject unsupported pairs without touching either file. Reopen on fresh pooled connections. |

### Mobile limitations to pin separately

These limitations already exist in the shipped apps. Stage 1 records current behavior. Keep them out of the server refactor's release criteria for changed functionality.

| Severity | Location | Mitigation now and isolated fix if client work is approved |
|---|---|---|
| Medium | `src/shared/UI/ReportView.swift:383–392,499–506`, `error.rs:89–112`. The single-row editor compares English text. A translated revision conflict can skip reload. | Pin current en/zh responses and bulk versus single-row behavior. In a separate compatible client release, add a machine-readable reason alongside the existing code/message, decode it, and retain the existing message fallback for old servers. |
| Medium | `database/queries.rs:579–592`, `src/shared/Application/AppModel.swift:195–205`, `src/shared/UI/ReportView.swift:510–519`. First-page-only jobs ordered by ID can hide the open report's active job. | Exercise 101 jobs and pin the current list order. A client-only follow-up can use the existing `after_id` contract until it finds the file or reaches the last page. Keep the current server cursor ordering. |
| Medium | `src/shared/Application/AppModel.swift:311–331`, `src/android/Swift/HealthBridge.swift:43–50`. A malformed JSON success can clear a nameless upload or advance Android sync. | Guarantee a complete receipt on every server success and replay. In a separate client release, validate file ID and sync receipt before clearing local bytes or advancing cursors. Retry the same ID. |

Ownership inspection found account-scoped handlers and role checks at `routes.rs:149–209,326–354,573–604`, `accounts.rs:74–100,128–141` and `lab_metric_metadata.rs:218–259`. No confirmed cross-account read emerged on these paths. Test the boundary with two synthetic owners, including identical record/source IDs, foreign candidate IDs, downloads, delayed workers and deleted resources.

## OCR design and deletion boundary

Use a versioned, private provider response for the next prompt, proposed as `laboratory-page-v23`. Keep the mobile report and submission payloads from the matrix. The worker already reads image and positioned text together. It has no general Rust table-layout parser to remove. The current v22 prompt already describes wrapped rows, column alignment and identity conflicts. Its main weakness is asking the model and Rust to resolve the same measurement in different ways.

### Prompt and response

1. Send one rendered page, its dimensions, page number, positioned PDF words and verified report-header evidence. Mark document and catalog content as untrusted data.
2. Ask the model to inventory visual rows, then transcribe each occurrence in page order. Join wrapped text using visible columns. Preserve repeated rows, comparators, printed multipliers, local codes, qualifiers and inclusive bounds. Leave unreadable cells null.
3. Ask for the source of each date and unit. Accept a shared header only when its specimen and panel govern the row. Keep collection, birth, print and receipt dates distinct. Record uncertainty without guessing a unit from a value or reference.
4. Supply the account's eligible IDs, approved names/aliases, units, linked LOINCs and official code names. Ask for one evidence-backed suggestion per row. Distinguish analyte, specimen, property, method, fraction and scale. A catalog code must never appear as a printed code unless it is visible.
5. Return a closed JSON object. Exclude reviewer choices, assigned IDs, converted numbers, diagnoses and automatic links. Ask for short evidence quotes and reasons, without requesting hidden reasoning. Keep the single request per page and current image/token limits.

| Proposed private schema | Required shape and semantics |
|---|---|
| Page object | Require `schema_version,page,report_title,source_name,observations,warnings`. Fix the version and expected page number. Use string or null for optional metadata, arrays for rows and warnings, and reject unknown keys. Permit a valid empty page. |
| Printed row | Require `raw_name,raw_lab_code,printed_loinc,raw_result,raw_unit,reference_range,report_flag,sampled_at,section_heading,specimen,source,date_evidence,unit_evidence,proposal,negative_threshold`. Transcribe text exactly. Optional values use explicit null. Keep comparisons, ranges and annotations in the raw strings. A missing required measurement produces an indexed diagnostic. Separate the printed LOINC from the local lab code internally. Project the actual printed name/code into the existing public representation. |
| Source | Require `source.{page,quote,bounding_box}`. Bounding box is null or four finite normalized coordinates. Each date/unit evidence object specifies `origin=row/header,page,quote` or is null. Keep raw result/unit and evidence even when interpretation fails. |
| Proposal | A tagged choice `existing` carries an eligible `metric_id` as a suggestion and evidence for the choice. `new` carries suggested `name,standard_unit`. `unresolved` carries a reason. Forbid conflicting branches. Blank target and explicit unit `1` retain distinct meanings. Map to the existing OCR hint fields. Only a human New → Submit creates a Browse ID. |
| Negative threshold | Null or `{analyte,comparator,value,unit,page,quote}`. Require the printed positive coefficient and its exact comparator. Require a definition for the same assay, result category and unit. Reject analytical sensitivity or a neighboring range as proof. When evidence is unverifiable, display the original qualitative result and send it to review. |
| Implementation | Keep the schema beside `prompts/laboratory.txt`. Test the schema and Rust decoder against the same cases. Request provider-side JSON Schema constraints only after an authenticated synthetic vision probe demonstrates support. Otherwise send the same schema in the prompt and validate locally. A provider error stays visible. Analytics keeps its existing request contract. |

Archive the received provider body and content, prompt version, model label, page, run and diagnostics in existing extraction storage. Preserve the current `reports/input/get` and `reports/extraction/get` shapes. Keep richer evidence in the versioned archive. Project only supported fields into `ImportedBloodTestItem`. Its strict decoder also reads persisted payloads and accepts data that older clients send back. Match threshold evidence to the precise source occurrence and revision. An edited assay, value, date or unit invalidates that derived claim.

### Rust changes after the replacement passes

| Current implementation | Disposition |
|---|---|
| `ocr.rs:23–81,331–444`, `provider.rs:93–108`, `worker.rs:558–622` | Delete the bare-array `ModelPage::Observations` branch for new live responses, optional-hint repair loop, and the OCR fence-stripping/reparse pass. Decode one object into page metadata and individually validated rows. Return a typed outcome plus original response bytes. Serialize once at the archive boundary. Preserve archived v22 evidence and analytics' parser where it still has callers. |
| `laboratory.rs:852–981` (`name_similarity`, scoring in `metric_suggestions`), `reports.rs:500–716`, `ocr.rs:357–422` | Take fuzzy name ranking, normalized edit-distance thresholds, and issuer/section interpretation out of the new OCR candidate path. Map the model's suggestion through deterministic eligibility and identity rules. Preserve exact approved aliases, reviewed source-qualified identities, official codes and all manual search choices. Delete a helper only after tracing non-OCR callers. Existing pending/manual rows must still populate the mobile suggestion list. |
| `ocr.rs:411–429`, `laboratory.rs:1568–1580`, `prompts/laboratory.txt:19–25` | Delete parsing and comparison of a model-calculated normalization from new replies. Compute the derived value once with the existing Decimal conversion. Populate the existing response field when warranted. Remove the prompt's arithmetic and exact-English WBC warning instructions. Rust keeps the WBC check and the current warning codes/messages consumed by Swift. |
| `worker.rs:270–294`, `ocr.rs:449–501`, `documents.rs:274–369` | Remove blanket date filling and missing-date suppression. Keep the bounded, attributable MDLand header evidence as input until the replacement matches its supported continuation cases. Remove source-specific interpretation branches only after the per-row evidence cases pass. |
| `reports.rs:300–320` (`negative_bound`), `prompts/laboratory.txt:11` | Stop generating the magic notes line. Derive the public bound from validated evidence. Read historical notes and archives without rewriting them. Require corroboration before presenting a historical notes-only claim as a number. |
| `worker.rs:233–251`, `ocr.rs:249–278,291–327` | Pass bounded page bytes to preprocessing. Delete the encode/decode round trip before resize. Encode only the final PNG for the provider. Keep orientation, allocation limits and the normalized coordinate system. |
| `laboratory_names.rs:4–60`, `laboratory.rs:167–329,371–503,983–1177,1265–1569`, `loinc.rs:241–286`, `reports.rs:89–195` | Keep the deterministic boundary. Validate page, termination, field sizes, dates, source coordinates, row count (2,000), account catalog membership, approved identity and official LOINC replacement/method rules. Keep exact conversions, uncertainty, range inclusivity and administrative-field exclusions. Compare absolute WBC subcounts only to a unique total for the same sample/panel with compatible units. Keep percentage/rounding cross-checks. Never repair the printed numbers. |
| `worker.rs:435–555,625–714`, `database/queries.rs:297–312` | Keep lease validation, raw diagnostics, candidate occurrence identity, user-edit protection, replay, and complete-run rescan publication. A bad required row can fail the job while preserving valid ordinary drafts. A warning alone can yield a successful job with a page marked `needs_review`. |

### Evaluation before deleting rules

The template and runbook name `http://192.168.1.20:8080/v1` and `qwen3.8-flash-next-nvfp4`. The template sets temperature 0, thinking off, 16,384 OCR output tokens, 2,097,152 image pixels and a 900-second timeout. The unauthenticated host probe of `GET /v1/models` returned HTTP 401 at 18:49 UTC on November 26. Both tracked templates contain an empty key. This checkout has no `playground/backend_api/config.toml`. The address answered from this host. Model listing, container reachability, authenticated generation, schema support and image accuracy remain unverified. Use the intended operator TOML for the isolated evaluation. See `src/backend_api/config.toml:21–36`, `docker/config.toml:21–36` and `docs/runbooks/ocr.md:7–36`.

| Available material | Use in the comparison |
|---|---|
| `tests/docker/fixtures/synthetic-blood-work.png`, `tests/docker/unified_inference.py:51–81` | Real image upload, two result rows, dates, review, archived reply. Replace the hardcoded iq3_s model assertion with the expected model for that run. |
| `tests/docker/deployment.py:200–281,460–504` and `collection_dates.py:23–89` | Generate image, text PDF, mixed/scanned pages, two collection dates, DOB, print date and a genuinely undated row. Replace the historical v5 prompt assertion with the independently specified baseline or candidate version. Update the v5 CSV conversion assertion at line 771 against the expected conversion version (v11 at this revision). Feed the date image through the normal worker too. Its direct-model script omits the worker's catalog. |
| `tests/backend_api/documents.rs:4–41,71–93,195–250`, `files.rs:4–54` | PDF word geometry, continuations, empty text layer, source-specific header, PNG and HEIC/JPEG transport. A minimal codec fixture exercises file handling only. |
| `tests/backend_api/ocr.rs:5,83,240,271,307,372,469,533`, `worker.rs:235,401,516,791,921,1039,1215,1337` under tests | Replay supplied completions, truncated JSON, invalid fields, code/unit conflicts, WBC panels, failed rescan, cancellation and edit protection. Mock responses test acceptance and storage, independent of model skill. |
| `tests/backend_api/fixtures/function_health_markers.json`, `metric_history.rs:1380` under tests | 118 catalog entries. Use selected difficult pairs in generated pages. The catalog provides matching examples and contains no labeled page coordinates. |
| `tests/ios/simulator_fixture.py`, `tests/android/ui_smoke.py`, `docs/runbooks/ocr.md:27–39` | Mobile synthetic fixtures exercise review and presentation. The historical private 11-page, 126-result evaluation is optional with separate authorization. Its older prompt results cannot establish the v22 baseline. |

1. Freeze a human-labeled corpus before tuning. Reserve held-out layouts. Include two columns, wrapped names, date headers, repeated equal rows, poor scans, missing units, explicit 1, ambiguous LOINCs, fractions and multiple WBC panels. Label occurrences by page and visual position. Keep expected result, raw unit, code, flag, reference, date, evidence and acceptable unresolved decisions.
2. Run the baseline revision and candidate on separate, fresh synthetic data roots through upload → job → report and raw evidence retrieval. Use identical files, catalog IDs, alias definitions, model, generation parameters, pixel budget and Poppler settings. Alternate runs and repeat difficult pages three times. Keep each response and failure under the ignored build tree.
3. Score one-to-one row matching, precision/recall per layout, exact field matches per field, evidence localization, unsupported candidate rate, correct abstentions and false links. Count failed pages and missing rows in the denominator. Track reviewer corrections, WBC discrepancies, timeouts, token usage and seconds per page. Keep raw transcription scores separate from derived math and human corrections.
4. Release gate for this corpus: zero unsupported assignments, fabricated dates/units/bounds, lost distinct occurrences, or overwritten originals. All safety fixtures must pass. Require critical-field accuracy and row recall at least equal to baseline in each layout group. Require improvement on a preselected complex-layout failure. Publish counts, denominators, per-page differences and runtime. If evidence is insufficient or vision access fails, retain the current production path. Keep candidate development and offline fixture results available for the next paired run.

## Storage and rollback

Keep main schema 9 and draft schema 3. The current opener accepts main versions 0, 8 and 9, and draft versions 0, 1, 2 and 3. Version 0 is the initialization path. Older documents quote different versions. Use `database/mod.rs:35–120`, `database/drafts.rs:6–62` and the checked-in SQL as the implementation contract.

- Do the proposed changes with application logic, named queries, the temporary review view, and versioned extraction/export documents. Preserve the eight review columns in their established order. A pooled connection must attach the draft database and create its view each time.
- Keep destination-before-source ordering for draft promotion, demotion and restart reconciliation. The two databases use write-ahead logs. A transaction spanning attached files does not guarantee that both files survive a power loss at the same commit point. Test both copies present, destination only, and a restart between commits. Preserve observation ID, owner, candidate key, status, user revision and OCR revision.
- Preserve existing `custom:`, `clinical:` and `reported:` IDs, historical aliases, multi-LOINC links, raw health pointers, packed offsets, source dates, and delete tombstones. Leave ambiguous historical `1` units intact. Automatic relinking, mass unit correction, table rebuilds and removal of old code mappings all risk changing production meaning. Defer those changes.
- Version the ZIP independently of SQLite. Release a reader that accepts old and new manifests before enabling the new writer. Keep format-1 fixtures and allow only the declared files and columns for each version. Older readers can reject the new format. Test that rejection explicitly and document which tool opens each archive. Retain both generations of reader during rollout.
- Before a future deployment, stop all writers to the selected data root. Make a coordinated, private copy of the entire root, including both databases, any WAL/SHM sidecars, raw and derived files, exports and operator TOML. Rehearse restart on a copy. Compare row-level evidence, identity links and file hashes, then test submit, export, restore, download and rescan with synthetic records. A business export alone cannot restore accounts and credentials.
- Roll back a code-only stage with the prior image after testing its reads on a copy written by the candidate. Reverting the prompt affects future jobs. It must never rescan production reports automatically. Existing explicit `replace_results=true` clears prior rows immediately. Failure leaves diagnostics and zero replacement results. Restore a full backup only as a separate operator decision because it discards later writes.

## Implementation stages

The following Bash functions expand the repeated commands. Start at the repository root in the same shell. Local Rust tests need Poppler, the locked toolchain dependencies and the official LOINC ZIP. Cargo reads `src/backend_api/.cargo/config.toml` from the crate directory and places output under `build/backend_api/target`. Override an unrelated shell target directory for these checks by unsetting it in the subshell.

```bash
llh_root="$(pwd -P)"
test -s "$llh_root/dist/loinc/Loinc.zip"
llh_cargo() (
    cd "$llh_root/src/backend_api" || exit 1
    unset CARGO_TARGET_DIR
    export LONGLIVEHEALTH_LOINC_ARCHIVE="$llh_root/dist/loinc/Loinc.zip"
    cargo "$@"
)
llh_rust_checks() {
    llh_cargo fmt --all --check &&
    llh_cargo clippy --locked --release --all-targets -- -D warnings &&
    llh_cargo test --locked --release --all-targets
}
llh_contract() {
    python3 -B tests/tools/test_mobile_api_contract.py &&
    llh_cargo test --locked --release --test backend_api mobile_contract::
}
llh_web_checks() {
    node --check src/frontend/app.mjs &&
    node --check src/frontend/client.mjs &&
    node --check src/frontend/presentation.mjs &&
    node --test tests/frontend/*.mjs
}
```

Stage 1 creates and registers the proposed Rust test module `mobile_contract`. Until it exists, run the scanner and existing suites directly. Cargo can exit successfully with zero matching tests. Require the new module's named cases in the output. The Node glob matches the build script and runs the unit files directly. Browser end-to-end tests have separate prerequisites below.

### 1. Freeze shipped behavior before structural edits

Limit this stage to tests and synthetic fixtures. Use `tests/tools/test_mobile_api_contract.py`, `tests/backend_api/lib.rs`, a new `tests/backend_api/mobile_contract.rs`, and `tests/shared/Core`. Reuse the existing auth, upload, database and router helpers. Keep fixtures under `tests/backend_api/fixtures`. Use `tests/ios` for app-level session behavior that portable Core cannot exercise.

Build one operation table from the mobile matrix. Bind the method, auth class, request encoding, success shape, nullability and meaningful failure cases to each entry. Compare that table with the Swift scanner, including interpolated paths. Use a disposable router with two users and an administrator. Drive requests through `create_application`. Capture sanitized actual responses for the shared Swift readers. Pin exact required fields and types while allowing additive response members. Keep request-body unknown-field behavior specific to its extractor. For barcode lookup, label the projected success fixture and the exercised HTTP error separately. Do not require a live food service for the offline suite.

Exercise each row and the cross-request workflows in the test-gap table. Add a negative control by removing a required field or changing its type in a fixture. The contract test must reject it even when `JSONValue` silently supplies an empty string or array. Cover pending session renewal, a paused upload, offline eviction, queue replay, saved preferences, currently issued metric IDs and strict empty-versus-null distinctions. Capture known defects separately from passing compatibility cases.

```bash
llh_contract
llh_rust_checks
llh_web_checks
python3 -B tests/tools/test_apple_catalog.py
./build_ios.sh --core-only
```

Accept when all 61 routes have executed method/shape cases, both binary GETs return the expected bytes, and benign old request and cached-response fixtures pass. Produce an explicit baseline report of any pre-existing failures. A permissive decoder, empty test filter or route-count match alone cannot close this stage.

### 2. Repair the embedded GUI and remove browser duplication

Change `src/frontend/app.mjs:121–246,348–357,486–493,694–723,778–801`, `client.mjs:1–28`, `presentation.mjs`, and `tests/frontend/`. Keep the fixed asset list in `src/backend_api/webgui.rs:19–64`. Combine title and renderer registration. Preserve deep links, abort-on-navigation, generation guards, logout cleanup and all active edits and imports.

Repair the missing trends renderer and forced-password flow first. Use the existing measurement-range plot after wiring it to actual chart data. Keep the separate point plot used by review. Replace duplicate blob-link code with one helper that revokes the URL. Collapse the read/action sets where they have identical behavior. Derive the authenticated action set from actual browser callers and keep the pre-fetch rejection test. Avoid a shared Swift/JS form rewrite. Preserve editor state and unsaved changes when closing an overlay.

Use the Playwright fixture against the tagged test image. Update the login helper at `tests/frontend/e2e/browser.mjs:32–38`. It looks for an Archive navigation link. The current shell labels that link Blood Work (`src/frontend/app.mjs:180`). Provision Playwright once in the ignored tooling directory if needed. Migrate stale harness navigation to the current UI. Keep assertions for the underlying workflow or identify an obsolete assertion against the current router before replacing it.

```bash
llh_contract
llh_web_checks
npm install --prefix build/webgui/tooling --no-save --package-lock=false playwright@1.58.2
node build/webgui/tooling/node_modules/playwright/cli.js install chromium
./build_docker.sh refactor-web
LONGLIVEHEALTH_API_IMAGE=longlivehealth-backend-api:refactor-web python3 -B tests/docker/deployment.py --webgui build/webgui/tooling/node_modules/playwright/index.mjs
```

Accept when every registered view renders after sign-in, Device trends shows a seeded source, and a bootstrap user changes password and logs in again. Exercise sign-out during a pending request, empty and populated screens, original downloads, and the approved browser action limits. Preserve the in-memory session and existing content-security policy.

### 3. Unify laboratory identity and interval attribution

Change `laboratory.rs:167–187,331–368,543–567,667–832`, `reports.rs:500–785,1363–1550,1906–1929`, `clinical_labs.rs:336–456`, `lab_metric_metadata.rs:69–90,218–259`, `loinc.rs:241–286`, `metric_history.rs:167–185,381–521`, `reference_guides.rs:251–411` and `chart.rs:242`.

Extract one side-effect-free association decision with explicit account catalog, imported evidence, proposed target, alias and LOINC inputs. Return identity evidence, conflict/ambiguity, and unit compatibility separately. Use it from OCR validation, draft suggestions, explicit submit, and clinical history. A known conflict wins over a suggestion. Treat uncertain similar names as reviewable. Honor the existing explicit New and Unmapped choices, multiple LOINCs and compatible method-only variants. Preserve stored approved links on historical reads. Fix future decisions without rewriting history.

Keep SQL writes and code registration inside the existing submission transaction. Keep response rendering before commit where rendering failure must roll back the edit. Consolidate duplicate FHIR parent/component walking only after golden records agree for IDs, timestamps, source, archived fields, special charts and exclusions. Populate the existing `chart_ranges.reference_days` shape from observation-level assessments. Emit distinct source/interval rows with the same day start where appropriate. Keep plotted buckets and reference-day rows separate. Confirm `ReferenceLevels.levels` counts each day once per interval with all contributing sources.

```bash
llh_cargo test --locked --release --test backend_api reports::
llh_cargo test --locked --release --test backend_api metric_history::
llh_cargo test --locked --release --test backend_api reference_guides::
llh_contract
llh_rust_checks
./build_ios.sh --core-only
```

Accept when the same printed analyte produces the same safe decision from PDF and Apple clinical records. A physical unit against explicit 1 fails without losing evidence. A blank target permits association while retaining the printed unit. Distinct assays sharing a unit stay separate. All valid fixtures retain IDs, history, raw fields, chart values and mobile actions. Reviewers can still search, select, save and submit as before.

### 4. Shorten worker and handler paths at durable boundaries

Change `worker.rs:139–169,233–251,330–430,435–555,625–714`, `jobs.rs:96–116`, `maintenance.rs:175–206`, `routes.rs:196–209,425–482,534–620,764–781,883–900,1018–1033`, `transport.rs:16–59`, `analysis.rs:122–143` and `wellness/import.rs:126–147`. This stage can run independently of the identity changes.

Extract one transaction-bound worker lease assertion with owner, job ID, token and time. Call it inside every protected write transaction. Share revision and export invalidation at matching commit points. Preserve hard-link lifetime, file-lock order, lease renewal, cleanup and cancellation. Make the current-page duplicate fix without changing existing cross-report exclusions. Bound reads before allocating. Remove the first page-image base64 round trip and update all in-tree callers and tests.

Consume accepted parameterless POST bodies once under the current size limit. Keep health sync streaming/admission and multipart extraction separate. Share GPX and TCX admission and file mutation code. Keep their separate parsers and routes. FIT currently waits for capacity, while XML requests can return 429. Preserve both policies. Delete the second `computed_at` cleanup in `prepare_analysis_input` and assert the analysis input digest. Trace `observation_history` at `reports.rs:1626` before moving its test-only query. Retain externally used library functions, stored-ID mappings and `wellness_series` used by meal-glucose.

```bash
llh_cargo test --locked --release --test backend_api worker::
llh_cargo test --locked --release --test backend_api transport::
llh_cargo test --locked --release --test backend_api maintenance::
llh_contract
llh_rust_checks
```

Accept when a lost lease cannot write, late completion cannot revive a deleted report, and the rescan transaction invalidates an intervening export. Force the file-relocation race with a synchronization barrier. Compare original downloads and verify that retries retain human-edited drafts and distinct printed occurrences. At the release gate, repeat the delayed-body test over the packaged proxy.

### 5. Replace OCR interpretation and measure it before cutover

Start after the mobile contract, association tests and worker changes pass in Stages 1, 3 and 4. Change `prompts/laboratory.txt`, a versioned schema in `prompts/`, `ocr.rs`, `provider.rs`, `documents.rs`, `reports.rs`, `worker.rs`, `tests/backend_api/{documents,ocr,worker}.rs` and `tests/docker/`.

First build a v22 baseline from the fixed revision in a separate checkout. Build the candidate against the same inputs. Implement the prompt, private response type and deterministic adapter specified above. Keep a versioned archive and indexed diagnostics for each failure. Cover an old report's raw-output display, submit after OCR, edited rows on ordinary retry, and the explicit clear-at-start rescan contract. Remove the superseded live branches after the evaluation gate passes. Use the prior image for rollback instead of keeping two production inference pipelines.

Add `tests/docker/ocr_eval.py` in this stage. Give it the arguments below. It must run each tagged image in its own disposable environment, seed identical catalog fixtures, submit the frozen pages and compare results with human labels. Keep the experiment independent of mobile and production databases. Use the offline tests to validate the scorer on a known deletion, wrong unit, swapped date and duplicate observation.

```bash
llh_cargo test --locked --release --test backend_api ocr::
llh_cargo test --locked --release --test backend_api documents::
llh_cargo test --locked --release --test backend_api worker::
llh_contract
llh_rust_checks
```

On the evaluation host, set `LLH_BASELINE_ROOT` to the separate checkout of the baseline commit with the official LOINC ZIP. Set `LLH_EVAL_CONFIG` to an existing operator TOML authorized for synthetic inference. The variable names hold paths only. Use a distinct synthetic data root for each image. The direct date script requires Pillow and the directory containing that TOML as `--data-dir`. The main quality comparison must go through the worker.

```bash
(cd "${LLH_BASELINE_ROOT:?baseline checkout required}" && ./build_docker.sh refactor-ocr-v22)
./build_docker.sh refactor-ocr-v23
python3 -B tests/docker/ocr_eval.py --baseline-image longlivehealth-backend-api:refactor-ocr-v22 --candidate-image longlivehealth-backend-api:refactor-ocr-v23 --llm-config "${LLH_EVAL_CONFIG:?operator TOML path required}" --output build/ocr-eval
LONGLIVEHEALTH_API_IMAGE=longlivehealth-backend-api:refactor-ocr-v23 python3 -B tests/docker/deployment.py --ocr --llm-config "$LLH_EVAL_CONFIG"
```

Accept when the paired comparison meets all corpus gates above, malformed required rows remain attributable, and client-visible review actions pass with both versions of archived evidence. If authentication, vision or model support is unavailable, record the blocked live gate and defer production cutover. Other stages can proceed on the current OCR version.

### 6. Make restore and startup preserve existing data

Change `database/mod.rs:35–120`, `database/drafts.rs:6–62`, `database/queries.rs:86–158,858–877`, `maintenance.rs:249–347`, `src/archive/{check_export.py,restore_export.py,restore_queries.py,field_dictionary.json}`, `tests/archive/` and `tests/backend_api/maintenance.rs`. This stage can run after Stage 1 on its own branch.

Use the existing schema and the data-preservation rules above. Preflight both versions under the root lock. Test unsupported pairs byte-for-byte on closed fixtures. Support old ZIPs before emitting the next format. Include named definitions, draft edit provenance and the verified HEIC processing copy. Retain exact source bytes, ZIP integrity checks, member allowlists, entry limits and account-scoped paths. Keep restore isolated in a new directory until integrity and ownership checks succeed.

For old ZIPs, recover only what their evidence establishes. An unavailable processing copy or missing definition is a specific recovery limitation. Surface it without inventing data. Defer deduplicating fresh-install and migration DDL at `database/schema.sql:12–43`, `database/lab_metric_schema.sql:1–21` and `database/rescan_schema.sql:1–3`. The Python restorer executes the canonical SQL directly. Removing text duplication cannot justify a schema rebuild.

```bash
python3 -B -m unittest discover -s tests/archive -p 'test_*.py'
llh_cargo test --locked --release --test backend_api maintenance::
llh_cargo test --locked --release --test backend_api health_batch::
llh_contract
llh_rust_checks
```

Accept when current and historical database pairs reopen and fresh connections see matching projections. Restore a new-format ZIP and both format-1 fixtures from database versions 8 and 9. Compare IDs, ownership, statuses, revisions, aliases, LOINCs, printed fields, packed and loose originals, and byte digests. Reconcile after simulated interruptions. Download the HEIC original and rescan the JPEG-backed restored report. An old reader must reject unsupported formats cleanly. Run compaction and packing tests on synthetic copies only.

### 7. Exercise the installed clients against the packaged server

Test the release image, Android package, embedded browser assets and installed apps. Reconcile only contract documentation affected by the implementation, including stale schema/model claims in `README.md:9,17`, `docs/api.md` and the OCR runbook. Do not retire routes solely because a mobile call disappeared. Browser and documented API consumers use analysis, review, timeline and coach operations.

Run the root build with a test tag. `build_docker.sh` runs the project check suite, including Python inventory/development/entrypoint tests, Node unit and syntax checks, and `./build_android.sh`. The Docker builder runs release fmt, Clippy, all Rust targets and the binary build. The separate archive suite, Playwright, installed-app workflows, live OCR and native iOS tests require their own commands. Keep reusable BuildKit layers and the official LOINC package. The test tag avoids replacing the release tags.

```bash
llh_contract
llh_web_checks
python3 -B -m unittest discover -s tests/archive -p 'test_*.py'
./build_ios.sh --core-only
./build_docker.sh refactor-acceptance
LONGLIVEHEALTH_API_IMAGE=longlivehealth-backend-api:refactor-acceptance python3 -B tests/docker/deployment.py --webgui build/webgui/tooling/node_modules/playwright/index.mjs
```

Use an already-shipped APK and iOS app pointed at the same isolated candidate API. Seed two accounts, saved drafts, prior sessions, enough jobs to cross a page, and a report with multiple reference intervals. Exercise login/rotation, background upload and replay, original download, retry/rescan, edit/submit/New, Browse/history, sync/replay, wellness edits, export and sign-out. Compare with the baseline server on an equivalent fixture. Repeat the platform-specific Health Connect and HealthKit flows on supported devices. Distinguish a fixture UI pass from a real server/device pass.

Linux can run portable Swift Core tests and the Android build. Native iOS compilation, HealthKit and simulator workflows require a Mac with Xcode, XcodeGen and an installed simulator. On that Mac, set `LLH_SIMULATOR_ID` to its UDID and run:

```bash
./build_ios.sh --test-destination "platform=iOS Simulator,id=${LLH_SIMULATOR_ID:?installed simulator required}"
```

Accept the release only with a recorded result per surface, all relevant stage gates green, and a successful rollback rehearsal on a copy. If Mac or device access is pending, report that status separately. Ship independently completed stages only with their applicable gates. No production deployment or data migration is part of this planning task.
