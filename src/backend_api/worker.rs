use crate::documents::PageEvidence;
use crate::ocr::ExtractedPage;
use crate::{
    app::AppState,
    authentication::{digest, now},
    database::{advance_revision_and_invalidate_exports, queries},
    error::AppError,
    jobs::ClaimedJob,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

type ImportedBloodTestItem = crate::reports::ImportedBloodTestItem;

#[derive(sqlx::FromRow)]
struct StoredCandidate {
    observation_id: String,
    candidate_key: Option<String>,
    editable: bool,
    payload_json: String,
}

fn same_printed_result(a: &ImportedBloodTestItem, b: &ImportedBloodTestItem) -> bool {
    same_printed_identity(a, b) && a.raw_result.trim() == b.raw_result.trim()
}

fn same_printed_identity(a: &ImportedBloodTestItem, b: &ImportedBloodTestItem) -> bool {
    a.source.page == b.source.page
        && crate::laboratory_names::key(&a.raw_name) == crate::laboratory_names::key(&b.raw_name)
        && a.raw_unit.as_deref().map(str::trim) == b.raw_unit.as_deref().map(str::trim)
        && a.sampled_at == b.sampled_at
}

pub async fn run(state: AppState, stop: CancellationToken) {
    let tasks = async {
        tokio::join!(
            extraction_loop(state.clone()),
            maintenance_loop(state.clone()),
            analysis_loop(state.clone()),
            report_analysis_loop(state.clone()),
            export_loop(state.clone()),
            daily_view_loop(state)
        );
    };
    tokio::select! {_ = stop.cancelled()=>{}, _ = tasks=>{}}
}

async fn maintenance_loop(state: AppState) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        if let Err(error) = crate::maintenance::cleanup(&state).await {
            tracing::warn!(code=%error,"cleanup will retry");
        }
    }
}
async fn analysis_loop(state: AppState) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        if let Err(error) = crate::analysis::analyze_next(&state).await {
            tracing::warn!(code=%error,"analysis worker failed");
        }
    }
}
async fn report_analysis_loop(state: AppState) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if let Err(error) = crate::analysis::prepare_next_report_analysis(&state).await {
            tracing::warn!(code=%error,"report analysis snapshot worker will retry");
        }
    }
}

async fn export_loop(state: AppState) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        if let Err(error) = crate::maintenance::export_next(&state).await {
            tracing::warn!(code=%error,"export worker failed");
        }
    }
}

async fn extraction_loop(state: AppState) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        if let Err(error) = extract_next(&state).await {
            tracing::warn!(code=%error,"document task could not finish");
        }
    }
}

pub async fn extract_next(state: &AppState) -> Result<bool, AppError> {
    let Some(job) = state
        .database
        .claim_job(
            now()?,
            state.config.jobs.lease_seconds,
            state.config.jobs.maximum_attempts,
        )
        .await?
    else {
        return Ok(false);
    };
    let renewal = async {
        let period = Duration::from_secs((state.config.jobs.lease_seconds / 3).max(1) as u64);
        let mut heartbeat = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        loop {
            heartbeat.tick().await;
            if let Err(error) = state
                .database
                .renew_job(&job, now()?, state.config.jobs.lease_seconds)
                .await
            {
                break Err::<(), AppError>(error);
            }
        }
    };
    // Poll both futures throughout renewal: extraction may own a SQLite write transaction.
    // Suspending it while awaiting renewal would prevent that transaction from committing.
    let result = tokio::select! {
        result = extract(state, &job) => result,
        renewal_result = renewal => { renewal_result?; return Err(AppError::Internal); }
    };
    if let Err(error) = &result {
        tracing::warn!(job_id=%job.job_id,code=%error,"document extraction failed");
    }
    let code = result.as_ref().err().map(|_| "extraction_failed");
    state.database.finish_job(&job, now()?, code).await?;
    Ok(true)
}

async fn extract(state: &AppState, job: &ClaimedJob) -> Result<(), AppError> {
    state
        .database
        .report_summary(&job.user_id, &job.file_id)
        .await?;
    let scratch = state.database.temporary_files.reserve(
        state
            .config
            .data_dir
            .join("tmp")
            .join(&job.user_id)
            .join(format!("{}-{}", job.job_id, uuid::Uuid::new_v4())),
    )?;
    let source = scratch.path().join("processing-original");
    let file = {
        let _guard = state.file_mutation.lock().await;
        let current = state.database.file(&job.user_id, &job.file_id).await?;
        tokio::fs::create_dir_all(scratch.path()).await?;
        // Pin the inode for the whole task. Naming or user edits may relocate the
        // archive and cleanup may unlink its old path while subsequent pages render.
        tokio::fs::hard_link(
            state.config.data_dir.join(
                current
                    .processing_path
                    .as_ref()
                    .unwrap_or(&current.relative_path),
            ),
            &source,
        )
        .await?;
        current
    };
    let database_metrics = crate::ocr::database_metrics(&state.database, &job.user_id).await?;
    let run_id = uuid::Uuid::new_v4().to_string();
    let mut failed = false;
    let mut rescan_pages = Vec::new();
    let pdf = file.content_type == "application/pdf";
    let mut pages = ReportPages::new(pdf);
    for page in 1..=file.page_count {
        let evidence = pages.evidence(&state.database.cpu, &source, page).await?;
        save_input(state, job, &run_id, page, &evidence).await?;
        let bytes = render_page(&source, scratch.path(), page, pdf).await?;
        let page_output = extract_page(
            state,
            job,
            &run_id,
            page,
            bytes,
            &evidence,
            database_metrics.clone(),
        )
        .await;
        let mut identity = (None, None);
        let (candidates, content, model, status) = match page_output {
            Ok((mut output, content, model)) => {
                let status = pages.accept(&mut output, page, &evidence);
                failed |= !output.diagnostics.is_empty();
                identity = (output.report_title, output.source_name);
                (output.observations, content, model, status)
            }
            Err(_) => {
                failed = true;
                (
                    Vec::new(),
                    "Page extraction failed; retry or enter results manually".into(),
                    "unknown".into(),
                    "failed",
                )
            }
        };
        let mut transaction = state.database.pool.begin_with("BEGIN IMMEDIATE").await?;
        job.verify_lease(&mut transaction).await?;
        if job.is_rescan {
            rescan_pages.push((page, identity.1.clone(), candidates));
        } else {
            reconcile_page(&mut transaction, job, page, candidates).await?;
        }
        sqlx::query(queries::INSERT_PAGE)
            .bind(&job.user_id)
            .bind(&job.file_id)
            .bind(&run_id)
            .bind(page)
            .bind(status)
            .bind(content)
            .bind(&model)
            .bind(now()?)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(queries::BUMP_REPORT)
            .bind(&job.user_id)
            .bind(&job.file_id)
            .execute(&mut *transaction)
            .await?;
        advance_revision_and_invalidate_exports(&mut transaction, &job.user_id).await?;
        transaction.commit().await?;
        let _guard = state.file_mutation.lock().await;
        state
            .database
            .autofill_report_identity(
                &job.user_id,
                &job.file_id,
                identity.0,
                identity.1,
                Some(job),
            )
            .await?;
    }
    if failed {
        return Err(AppError::Invalid(
            "Some pages or fields could not be extracted",
        ));
    }
    if job.is_rescan {
        // The archived outputs above are useful on failure, but the review list
        // should represent a complete extraction, not a partial mixture of runs.
        let mut transaction = state.database.pool.begin_with("BEGIN IMMEDIATE").await?;
        job.verify_lease(&mut transaction).await?;
        sqlx::query(queries::DELETE_REPORT_DRAFTS)
            .bind(&job.user_id)
            .bind(&job.file_id)
            .execute(&mut *transaction)
            .await?;
        let source: Option<String> = sqlx::query_scalar(queries::RESCAN_SOURCE)
            .bind(&job.user_id)
            .bind(&job.file_id)
            .fetch_one(&mut *transaction)
            .await?;
        let metadata =
            crate::lab_metric_metadata::Metadata::load(&mut transaction, &job.user_id).await?;
        for (page, detected_source, candidates) in rescan_pages {
            let source = source
                .as_deref()
                .filter(|name| !name.trim().is_empty())
                .or(detected_source.as_deref());
            let candidates = rescan_unique_candidates(
                &mut transaction,
                job,
                source,
                pages
                    .collection
                    .as_ref()
                    .map(|collection| collection.date.as_str()),
                &metadata,
                candidates,
            )
            .await?;
            reconcile_page(&mut transaction, job, page, candidates).await?;
        }
        sqlx::query(queries::BUMP_REPORT)
            .bind(&job.user_id)
            .bind(&job.file_id)
            .execute(&mut *transaction)
            .await?;
        advance_revision_and_invalidate_exports(&mut transaction, &job.user_id).await?;
        transaction.commit().await?;
    }
    Ok(())
}

async fn rescan_unique_candidates(
    transaction: &mut sqlx::SqliteTransaction<'_>,
    job: &ClaimedJob,
    source: Option<&str>,
    document_date: Option<&str>,
    metadata: &crate::lab_metric_metadata::Metadata,
    candidates: Vec<ImportedBloodTestItem>,
) -> Result<Vec<ImportedBloodTestItem>, AppError> {
    let key_for = |payload: &ImportedBloodTestItem, source: Option<&str>, date: Option<&str>| {
        let metric = crate::reports::learned_report_mapping(payload, metadata)
            .or_else(|| crate::laboratory::resolved_report_metric(payload, source));
        crate::report_dedup::result_key(payload, metric, date)
    };
    let mut seen = HashSet::new();
    if !candidates.is_empty()
        && let Some(source) = source.filter(|name| !name.trim().is_empty())
    {
        type Overlap = (String, String, Option<String>);
        let rows: Vec<Overlap> = sqlx::query_as(queries::RESCAN_OVERLAPS)
            .bind(&job.user_id)
            .bind(&job.file_id)
            .bind(source)
            .fetch_all(&mut **transaction)
            .await?;
        for (payload, source, date) in rows {
            let payload = serde_json::from_str(&payload)?;
            if let Some(key) = key_for(&payload, Some(&source), date.as_deref()) {
                seen.insert(key);
            }
        }
    }
    Ok(candidates
        .into_iter()
        .filter(|candidate| {
            key_for(candidate, source, document_date).is_none_or(|key| !seen.contains(&key))
        })
        .collect())
}

async fn reconcile_page(
    transaction: &mut sqlx::SqliteTransaction<'_>,
    job: &ClaimedJob,
    page: i64,
    candidates: Vec<ImportedBloodTestItem>,
) -> Result<(), AppError> {
    let stored: Vec<StoredCandidate> = sqlx::query_as(queries::REPORT_CANDIDATES)
        .bind(&job.user_id)
        .bind(&job.file_id)
        .fetch_all(&mut **transaction)
        .await?;
    let stored = stored
        .into_iter()
        .map(|row| {
            let payload: ImportedBloodTestItem = serde_json::from_str(&row.payload_json)?;
            Ok((row, payload))
        })
        .collect::<Result<Vec<_>, AppError>>()?;
    let mut occurrences = HashMap::new();
    let mut used = HashSet::new();
    for candidate in &candidates {
        let occurrence = occurrences
            .entry((candidate.raw_name.clone(), candidate.source.quote.clone()))
            .or_insert(0);
        *occurrence += 1;
        let anchor = digest(
            format!(
                "{}|{}|{}|{}",
                page, candidate.raw_name, candidate.source.quote, occurrence
            )
            .as_bytes(),
        );
        let exact = stored
            .iter()
            .find(|(row, _)| row.candidate_key.as_ref() == Some(&anchor));
        if exact.is_some_and(|(row, _)| used.contains(&row.observation_id)) {
            continue;
        }
        let existing = exact.or_else(|| {
            let mut matches = stored.iter().filter(|(row, previous)| {
                !used.contains(&row.observation_id) && same_printed_result(previous, candidate)
            });
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        });
        if let Some((row, previous)) = existing {
            used.insert(row.observation_id.clone());
            if row.editable && previous.source.page == page {
                let mut updated = previous.clone();
                if same_printed_result(previous, candidate) {
                    updated.ocr_normalization = candidate.ocr_normalization.clone();
                }
                updated.ocr_mapping_note = candidate.ocr_mapping_note.clone();
                updated.ocr_metric_candidate = candidate.ocr_metric_candidate.clone();
                updated.ocr_section_heading = candidate.ocr_section_heading.clone();
                updated.ocr_new_metric = candidate.ocr_new_metric.clone();
                let payload = serde_json::to_string(&updated)?;
                if payload != row.payload_json {
                    sqlx::query(queries::REFRESH_OCR_CANDIDATE)
                        .bind(payload)
                        .bind(now()?)
                        .bind(&job.user_id)
                        .bind(&job.file_id)
                        .bind(&row.observation_id)
                        .execute(&mut **transaction)
                        .await?;
                }
            }
            continue;
        }
        sqlx::query(queries::SAVE_PENDING_OBSERVATION)
            .bind(&job.user_id)
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(1)
            .bind(serde_json::to_string(candidate)?)
            .bind(now()?)
            .bind(&job.file_id)
            .bind(&anchor)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

pub(crate) struct ReportPages {
    pdf: bool,
    collection: Option<crate::documents::ReportCollectionDate>,
}

impl ReportPages {
    pub(crate) fn new(pdf: bool) -> Self {
        Self {
            pdf,
            collection: None,
        }
    }

    pub(crate) async fn evidence(
        &self,
        cpu: &crate::execution::CpuExecutor,
        source: &Path,
        page: i64,
    ) -> Result<PageEvidence, AppError> {
        let mut evidence = if self.pdf {
            crate::documents::pdf_evidence(cpu, source, page).await?
        } else {
            PageEvidence::image()
        };
        evidence.report_collection_date = self.collection.clone();
        Ok(evidence)
    }

    pub(crate) fn accept(
        &mut self,
        output: &mut ExtractedPage,
        page: i64,
        evidence: &PageEvidence,
    ) -> &'static str {
        if page == 1 {
            self.collection.clone_from(&output.report_date);
        }
        let mut needs_review = evidence.error_code.is_some() || !output.warnings.is_empty();
        let mut accepted = Vec::new();
        for (index, mut row) in output.observations.drain(..).enumerate() {
            if crate::laboratory::is_administrative_name(&row.raw_name) {
                continue;
            }
            if row.sampled_at.is_none() {
                row.sampled_at.clone_from(&output.page_date);
            }
            if let Err(error) = row.validate(page) {
                output.diagnostics.push(serde_json::json!({
                    "page": page, "item_index": index + 1, "reason": error.to_string()
                }));
                continue;
            }
            needs_review |= row
                .ocr_mapping_note
                .as_ref()
                .is_some_and(|s| !s.trim().is_empty());
            accepted.push(row);
        }
        output.observations = accepted;
        if needs_review || !output.diagnostics.is_empty() {
            "needs_review"
        } else {
            "extracted"
        }
    }
}

pub(crate) async fn render_page(
    source: &Path,
    scratch: &Path,
    page: i64,
    pdf: bool,
) -> Result<Vec<u8>, AppError> {
    let image = if pdf {
        let prefix = scratch.join(format!("page-{page}"));
        let mut command = tokio::process::Command::new("pdftoppm");
        command
            .args([
                "-f",
                &page.to_string(),
                "-l",
                &page.to_string(),
                "-singlefile",
                "-scale-to",
                "2400",
                "-png",
            ])
            .arg(source)
            .arg(&prefix)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let status = tokio::time::timeout(Duration::from_secs(60), command.status())
            .await
            .map_err(|_| AppError::Invalid("PDF rendering timed out"))??;
        if !status.success() {
            return Err(AppError::Invalid("PDF rendering failed"));
        }
        prefix.with_extension("png")
    } else {
        source.to_owned()
    };
    const MAX_PAGE_BYTES: u64 = 40 * 1024 * 1024;
    let mut bytes = Vec::new();
    tokio::fs::File::open(image)
        .await?
        .take(MAX_PAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_PAGE_BYTES {
        return Err(AppError::TooLarge);
    }
    Ok(bytes)
}

async fn extract_page(
    state: &AppState,
    job: &ClaimedJob,
    run_id: &str,
    page: i64,
    bytes: Vec<u8>,
    evidence: &crate::documents::PageEvidence,
    database_metrics: std::sync::Arc<crate::ocr::MetricCatalog>,
) -> Result<(ExtractedPage, String, String), AppError> {
    let _permit = state
        .inference_slots
        .acquire()
        .await
        .map_err(|_| AppError::Internal)?;
    let decoded = crate::ocr::extract(
        &state.database.cpu,
        &state.config,
        page,
        bytes,
        evidence,
        database_metrics,
    )
    .await?;
    let (body, decoded) = state
        .database
        .cpu
        .run_background(move || Ok((serde_json::to_string(&decoded)?, decoded)))
        .await?;
    let mut transaction = state.database.pool.begin_with("BEGIN IMMEDIATE").await?;
    job.verify_lease(&mut transaction).await?;
    sqlx::query(queries::INSERT_EXTRACTION_OUTPUT)
        .bind(&job.user_id)
        .bind(&job.file_id)
        .bind(run_id)
        .bind(page)
        .bind("ocr")
        .bind(body)
        .bind(i64::from(decoded.status_code))
        .bind(&decoded.content)
        .bind(&decoded.model)
        .bind("strata")
        .bind(now()?)
        .execute(&mut *transaction)
        .await?;
    advance_revision_and_invalidate_exports(&mut transaction, &job.user_id).await?;
    transaction.commit().await?;
    let (output, content) = decoded
        .page
        .zip(decoded.content)
        .ok_or(AppError::ProviderUnavailable)?;
    Ok((output, content, decoded.model))
}

async fn save_input(
    state: &AppState,
    job: &ClaimedJob,
    run_id: &str,
    page: i64,
    evidence: &crate::documents::PageEvidence,
) -> Result<(), AppError> {
    let evidence = evidence.clone();
    let input_json = state
        .database
        .cpu
        .run_background(move || Ok(serde_json::to_string(&evidence)?))
        .await?;
    let mut transaction = state.database.pool.begin_with("BEGIN IMMEDIATE").await?;
    job.verify_lease(&mut transaction).await?;
    sqlx::query(queries::INSERT_EXTRACTION_INPUT)
        .bind(&job.user_id)
        .bind(&job.file_id)
        .bind(run_id)
        .bind(page)
        .bind(input_json)
        .bind(now()?)
        .execute(&mut *transaction)
        .await?;
    advance_revision_and_invalidate_exports(&mut transaction, &job.user_id).await?;
    transaction.commit().await?;
    Ok(())
}

async fn daily_view_loop(state: AppState) {
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        let Ok(_permit) = state.health_slots.try_acquire() else {
            continue;
        };
        let result = async { state.database.recompute_daily_next(now()?, 60).await }.await;
        if let Err(error) = result {
            tracing::warn!(code=%error,"daily view recomputation failed");
        }
    }
}

#[cfg(test)]
#[path = "../../tests/backend_api/worker_dates.rs"]
mod date_tests;
