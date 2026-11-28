use crate::{
    authentication::normalize_username,
    config::Config,
    database::{Database, queries},
    error::AppError,
    lab_metric_metadata, laboratory,
    models::Job,
    reports::{
        ImportedBloodTestItem, Observation, OperatorRestore, ReportResultChange,
        ReportResultStatus, ReportSubmission, UnmappedChoice, restore_identity_matches,
    },
};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
use unicode_normalization::UnicodeNormalization;

#[derive(Args)]
pub struct Arguments {
    #[arg(long)]
    username: String,
    #[arg(long)]
    decisions: PathBuf,
    #[arg(long)]
    report_id: Option<String>,
    #[arg(long, value_enum)]
    phase: Phase,
    #[arg(long)]
    restore_only: bool,
}

#[derive(Clone, Copy, PartialEq, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Validate,
    Preflight,
    Rescan,
    Plan,
    Apply,
    Verify,
}

#[derive(Deserialize)]
struct DecisionsFile {
    version: u32,
    sequence: Vec<String>,
    // Decode each report in select so validation can continue after a malformed decision.
    reports: Vec<Value>,
}

#[derive(Deserialize)]
struct ReportDecisions {
    report_id: String,
    gold_rows: usize,
    rows: Vec<Decision>,
}

#[derive(Deserialize)]
struct Decision {
    key: Key,
    alt_key: Option<Key>,
    class: String,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    SubmitGold(Box<Gold>),
    SubmitIfReady { metric_id: String, expect: Fields },
    LeavePending,
    NeverSubmit,
}

type Fields = Map<String, Value>;
const REVIEWED: [&str; 9] = [
    "raw_name",
    "raw_lab_code",
    "raw_result",
    "raw_unit",
    "reference_range",
    "report_flag",
    "sampled_at",
    "metric_id",
    "notes",
];

#[derive(Deserialize)]
struct Gold {
    gold_observation_id: String,
    snapshot_payload_sha256: String,
    snapshot_payload_json: String,
    #[serde(skip)]
    snapshot: Option<ImportedBloodTestItem>,
    restore_payload: ImportedBloodTestItem,
    fields: Fields,
    owner_question: Option<String>,
    default: Option<String>,
    alternative_fields: Option<Fields>,
}

#[derive(Deserialize, Serialize)]
struct Key {
    page: i64,
    name: String,
    loinc: Option<String>,
    lab_code: Option<String>,
    unit: Option<String>,
    #[serde(default)]
    unit_disambiguates: bool,
}

impl Key {
    fn from_payload(payload: &ImportedBloodTestItem) -> Self {
        let normalized = payload.raw_name.nfkc().collect::<String>().to_lowercase();
        let (name, suffix) = normalized
            .trim()
            .strip_suffix(')')
            .and_then(|s| s.rsplit_once('('))
            .filter(|(_, code)| laboratory::valid_test_code(code.trim()))
            .map_or((normalized.as_str(), None), |(label, code)| {
                (label, Some(code.trim()))
            });
        let lab_code = payload.raw_lab_code.clone().filter(|s| !s.is_empty());
        let loinc = suffix.or_else(|| {
            lab_code
                .as_deref()
                .map(str::trim)
                .filter(|s| laboratory::valid_test_code(s))
        });
        Self {
            page: payload.source.page,
            name: name.chars().filter(|ch| ch.is_alphanumeric()).collect(),
            loinc: loinc.map(str::to_owned),
            lab_code,
            unit: payload.raw_unit.as_ref().map(|s| {
                // Match Python casefold: lowercase alone does not fold the micro sign (µ) to Greek μ.
                unicase::UniCase::new(s.split_whitespace().collect::<Vec<_>>().join(" "))
                    .to_folded_case()
            }),
            unit_disambiguates: false,
        }
    }

    fn matches(&self, candidate: &Self) -> bool {
        self.page == candidate.page
            && self.name == candidate.name
            && self.loinc == candidate.loinc
            && self.lab_code == candidate.lab_code
            && (!self.unit_disambiguates || self.unit == candidate.unit)
    }
}

impl Decision {
    fn matches(&self, key: &Key) -> bool {
        self.key.matches(key)
            || self.alt_key.as_ref().is_some_and(|alt| {
                alt.matches(key) && (!self.key.unit_disambiguates || self.key.unit == key.unit)
            })
    }
}

impl DecisionsFile {
    fn select(&self, id: &str) -> Result<(usize, ReportDecisions), AppError> {
        let mut positions = self.sequence.iter().enumerate().filter(|(_, s)| *s == id);
        let Some((sequence_index, _)) = positions.next() else {
            return Err(AppError::Invalid("Report missing from decisions sequence"));
        };
        if self.version != 1 || positions.next().is_some() {
            return Err(AppError::Invalid(
                "Unsupported decisions version or report sequence",
            ));
        }
        let mut reports = self.reports.iter().filter(|r| r["report_id"] == id);
        let selected = reports
            .next()
            .ok_or(AppError::Invalid("Report missing from decisions"))?;
        if reports.next().is_some() {
            return Err(AppError::Invalid("Duplicate report in decisions"));
        }
        let mut report = ReportDecisions::deserialize(selected)
            .map_err(|_| AppError::Invalid("Invalid decisions file or unknown action"))?;
        let mut ids = HashSet::new();
        for row in &mut report.rows {
            match &mut row.action {
                Action::SubmitGold(gold) => {
                    if gold.owner_question.is_some() {
                        match gold.default.as_deref().unwrap_or("keep_gold") {
                            "keep_gold" => {}
                            "alternative_fields" | "use_alternative" => {
                                let alternative = gold
                                    .alternative_fields
                                    .take()
                                    .ok_or(AppError::Invalid("Missing alternative fields"))?;
                                gold.fields.extend(alternative);
                            }
                            _ => return Err(AppError::Invalid("Unknown owner question default")),
                        }
                    }
                    if gold.fields.len() != REVIEWED.len()
                        || !REVIEWED.iter().all(|key| gold.fields.contains_key(*key))
                        || !ids.insert(&gold.gold_observation_id)
                    {
                        return Err(AppError::Invalid(
                            "Invalid reviewed fields or duplicate gold ID",
                        ));
                    }
                    let hash = hex::encode(Sha256::digest(gold.snapshot_payload_json.as_bytes()));
                    if !hash.eq_ignore_ascii_case(&gold.snapshot_payload_sha256) {
                        return Err(AppError::Invalid("Gold snapshot payload hash mismatch"));
                    }
                    gold.snapshot = Some(
                        serde_json::from_str(&gold.snapshot_payload_json)
                            .map_err(|_| AppError::Invalid("Invalid gold snapshot payload"))?,
                    );
                    gold.restore_payload = gold.overlay(&gold.restore_payload)?;
                }
                Action::SubmitIfReady { expect, .. }
                    if expect.is_empty()
                        || !expect.keys().all(|key| REVIEWED.contains(&key.as_str())) =>
                {
                    return Err(AppError::Invalid("Invalid expected candidate fields"));
                }
                _ => {}
            }
        }
        if ids.len() != report.gold_rows {
            return Err(AppError::Invalid("Gold count differs from decisions"));
        }
        Ok((sequence_index, report))
    }
}

impl Gold {
    fn overlay(&self, original: &ImportedBloodTestItem) -> Result<ImportedBloodTestItem, AppError> {
        if matches!(original.unmapped_choice, Some(UnmappedChoice::New(_))) {
            return Err(AppError::Invalid(
                "Reconciliation cannot create a blood test item",
            ));
        }
        let mut value = serde_json::to_value(original)?;
        for (field, reviewed) in &self.fields {
            value[field] = reviewed.clone();
        }
        value["unmapped_choice"] = Value::Null;
        serde_json::from_value(value).map_err(|_| AppError::Invalid("Invalid reviewed payload"))
    }
}

fn differences(payload: &ImportedBloodTestItem, fields: &Fields) -> Result<Fields, AppError> {
    let value = serde_json::to_value(payload)?;
    Ok(fields
        .iter()
        .filter(|(k, v)| value[*k] != **v)
        .map(|(k, v)| (k.clone(), json!({"v23": value[k], "decided": v})))
        .collect())
}

struct Snapshot {
    revision: i64,
    rows: Vec<Observation>,
    submitted_hashes: HashMap<String, String>,
    job: Option<Job>,
    is_rescan: bool,
    edited: bool,
}

impl Database {
    async fn reconciliation_snapshot(&self, user: &str, id: &str) -> Result<Snapshot, AppError> {
        let revision = self.report_summary(user, id).await?.revision;
        let mut rows = self.observations(user, id).await?;
        // The API can enrich a decoded payload with suggestions. Hash the original bytes
        // and retain the stored candidate for an exact rollback after a failed readiness check.
        let mut originals: HashMap<String, String> = sqlx::query(queries::REPORT_CANDIDATES)
            .bind(user)
            .bind(id)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|r| (r.get("observation_id"), r.get("payload_json")))
            .collect();
        let mut submitted_hashes = HashMap::new();
        for row in &mut rows {
            let original = originals
                .remove(&row.observation_id)
                .ok_or(AppError::Conflict(
                    "Report changed while reading observations",
                ))?;
            if row.status == "submitted" {
                submitted_hashes.insert(
                    row.observation_id.clone(),
                    hex::encode(Sha256::digest(original.as_bytes())),
                );
            }
            row.payload = serde_json::from_str(&original)?;
        }
        if !originals.is_empty() {
            return Err(AppError::Conflict(
                "Report contains observations missing from review",
            ));
        }
        let (edited, rescan_id): (bool, Option<String>) =
            sqlx::query_as(queries::REPORT_RECONCILE_STATE)
                .bind(user)
                .bind(id)
                .fetch_one(&self.pool)
                .await?;
        let job = match self.job_by_file(user, id).await {
            Ok(job) => Some(job),
            Err(AppError::NotFound) => None,
            Err(err) => return Err(err),
        };
        let is_rescan = job
            .as_ref()
            .is_some_and(|j| Some(&j.job_id) == rescan_id.as_ref());
        if self.report_summary(user, id).await?.revision != revision {
            return Err(AppError::Conflict("Report changed during reconciliation"));
        }
        Ok(Snapshot {
            revision,
            rows,
            submitted_hashes,
            job,
            is_rescan,
            edited,
        })
    }
}

impl Snapshot {
    fn active_job(&self) -> Option<&Job> {
        self.job
            .as_ref()
            .filter(|j| matches!(j.status.as_str(), "running" | "queued"))
    }

    fn rescan_status(&self, status: &str) -> bool {
        self.is_rescan && self.job.as_ref().is_some_and(|j| j.status == status)
    }

    fn check_snapshot(&self, report: &ReportDecisions) -> Result<(), AppError> {
        if self.submitted_hashes.len() != report.gold_rows
            || !report.rows.iter().all(|d| {
                let Action::SubmitGold(gold) = &d.action else {
                    return true;
                };
                self.submitted_hashes
                    .get(&gold.gold_observation_id)
                    .is_some_and(|hash| hash.eq_ignore_ascii_case(&gold.snapshot_payload_sha256))
            })
        {
            return Err(AppError::Conflict(
                "Submitted observation IDs or payload hashes differ from the snapshot",
            ));
        }
        Ok(())
    }
}

impl ReportDecisions {
    async fn check_items(
        &self,
        db: &Database,
        user: &str,
        restore_only: bool,
    ) -> Result<(), AppError> {
        let mut available: HashSet<String> = db
            .custom_metrics(user)
            .await?
            .into_iter()
            .map(|m| m.metric_id)
            .collect();
        available.extend(
            db.lab_metric_metadata(user)
                .await?
                .named_reports
                .into_keys(),
        );
        available.extend(
            lab_metric_metadata::clinical_groups(db, user)
                .await?
                .into_keys(),
        );
        for row in &self.rows {
            let id = match &row.action {
                Action::SubmitGold(gold) => gold.restore_payload.metric_id.as_deref(),
                Action::SubmitIfReady { metric_id, .. } if !restore_only => {
                    Some(metric_id.as_str())
                }
                _ => continue,
            };
            if !id.is_some_and(|id| {
                available.contains(id) || laboratory::metric_definition(id).is_some()
            }) {
                return Err(AppError::Invalid(
                    "Decided metric ID is missing or unavailable to this account",
                ));
            }
        }
        Ok(())
    }
}

pub async fn run(directory: &Path, args: Arguments) -> Result<(), AppError> {
    let mut summary = json!({"phase":args.phase, "report_id":args.report_id, "rows":[]});
    let result = execute(directory, &args, &mut summary).await;
    summary["ok"] = json!(result.is_ok());
    if let Err(error) = &result {
        summary["error"] = json!(error.to_string());
    }
    println!("{summary}");
    result
}

async fn execute(directory: &Path, args: &Arguments, summary: &mut Value) -> Result<(), AppError> {
    if args.restore_only && args.phase != Phase::Apply {
        return Err(AppError::Invalid("--restore-only requires --phase apply"));
    }
    let file: DecisionsFile = serde_json::from_reader(std::fs::File::open(&args.decisions)?)
        .map_err(|_| AppError::Invalid("Invalid decisions file or unknown action"))?;
    if args.phase == Phase::Validate {
        return validate(directory, args, &file, summary).await;
    }
    let id = args
        .report_id
        .as_deref()
        .ok_or(AppError::Invalid("--report-id is required for this phase"))?;
    let (sequence_index, report) = file.select(id)?;
    summary["sequence_index"] = json!(sequence_index);
    let (config, db, user) = open_account(directory, &args.username).await?;
    let snapshot = db.reconciliation_snapshot(&user, id).await?;
    summary["job"] = json!(snapshot.job);
    if matches!(args.phase, Phase::Preflight | Phase::Rescan) {
        summary["rows_to_delete"] = json!(snapshot.rows.len());
    }
    if snapshot.active_job().is_some() {
        return Err(AppError::Conflict("Report extraction is active"));
    }
    if args.phase == Phase::Verify {
        return verify(&db, &user, &report, &snapshot, summary).await;
    }
    if snapshot.edited {
        return Err(AppError::Conflict("A pending draft has user edits"));
    }
    report.check_items(&db, &user, args.restore_only).await?;
    if matches!(args.phase, Phase::Preflight | Phase::Rescan) {
        // A failed rescan already deleted its snapshot. Only retry that same job on an empty report.
        let retry = args.phase == Phase::Rescan
            && snapshot.rescan_status("failed")
            && snapshot.rows.is_empty();
        if !retry {
            snapshot.check_snapshot(&report)?;
        }
        if args.phase == Phase::Preflight {
            return Ok(());
        }
        let job = if retry {
            db.retry_job(
                &user,
                &snapshot.job.as_ref().ok_or(AppError::Internal)?.job_id,
                Some(snapshot.revision),
            )
            .await?
        } else {
            db.rescan_report(&user, &report.report_id, snapshot.revision)
                .await?
        };
        return wait_for_job(&db, &user, job, summary).await;
    }
    if args.restore_only {
        if !snapshot.rescan_status("failed") || !snapshot.rows.is_empty() {
            return Err(AppError::Conflict(
                "Restore requires an empty report after a failed rescan",
            ));
        }
    } else if !snapshot.rescan_status("succeeded") || !snapshot.submitted_hashes.is_empty() {
        return Err(AppError::Conflict(
            "Plan and apply require a completed rescan with no submitted results",
        ));
    }
    let plan = plan(&report, &snapshot.rows, args.restore_only, summary)?;
    if args.phase == Phase::Plan {
        return Ok(());
    }
    let mut writer = Writer {
        db: &db,
        user: &user,
        report: &report.report_id,
        revision: snapshot.revision,
        loinc_links: Vec::new(),
        analysis_queued: false,
        reverted_rows_marked_edited: Vec::new(),
    };
    let result = writer.apply(plan, config.analysis_enabled, summary).await;
    summary["loinc_links"] = Value::Array(writer.loinc_links);
    summary["analysis_queued"] = json!(writer.analysis_queued);
    summary["reverted_rows_marked_edited"] = json!(writer.reverted_rows_marked_edited);
    result
}

async fn open_account(
    directory: &Path,
    username: &str,
) -> Result<(Config, Database, String), AppError> {
    let config = Config::load(directory)?;
    let db = Database::open_existing(&config.data_dir).await?;
    let user = db
        .credentials(&normalize_username(username)?)
        .await?
        .ok_or(AppError::NotFound)?
        .user_id;
    Ok((config, db, user))
}

fn validation_error(error: &AppError) -> String {
    match error {
        AppError::LoincCodeConflict {
            existing, native, ..
        } => {
            format!("{error} (existing={existing}, native={native})")
        }
        _ => error.to_string(),
    }
}

#[derive(Default)]
struct Validation {
    failures: Vec<Value>,
    needs_restore_exemption: Vec<Value>,
    rows_checked: usize,
    batches_checked: usize,
}

async fn validate(
    directory: &Path,
    args: &Arguments,
    file: &DecisionsFile,
    summary: &mut Value,
) -> Result<(), AppError> {
    let ids = args
        .report_id
        .as_ref()
        .map_or(file.sequence.as_slice(), std::slice::from_ref);
    let mut validation = Validation::default();
    let mut reports = Vec::new();
    let mut account = None;
    for id in ids {
        let mut entry = json!({"report_id":id, "rows":[]});
        let result = async {
            let (index, report) = file.select(id)?;
            entry["sequence_index"] = json!(index);
            if account.is_none() {
                account = Some(open_account(directory, &args.username).await?);
            }
            let (_, db, user) = account.as_ref().ok_or(AppError::Internal)?;
            validation
                .validate_report(db, user, &report, &mut entry)
                .await
        }
        .await;
        if let Err(error) = result {
            entry["error"] = json!(validation_error(&error));
            validation
                .failures
                .push(json!({"report_id":id, "error":entry["error"]}));
        }
        reports.push(entry);
    }
    let ok = validation.failures.is_empty();
    *summary = json!({
        "phase":args.phase, "report_id":args.report_id, "reports":reports,
        "failures":validation.failures, "needs_restore_exemption":validation.needs_restore_exemption,
        "totals":{"reports":reports.len(), "gold_rows_checked":validation.rows_checked,
            "batches_checked":validation.batches_checked, "failures":validation.failures.len(),
            "needs_restore_exemption":validation.needs_restore_exemption.len()}
    });
    if !ok {
        return Err(AppError::Conflict("Gold restoration validation failed"));
    }
    Ok(())
}

impl Validation {
    async fn validate_report(
        &mut self,
        db: &Database,
        user: &str,
        report: &ReportDecisions,
        entry: &mut Value,
    ) -> Result<(), AppError> {
        let id = &report.report_id;
        let snapshot = db.reconciliation_snapshot(user, id).await?;
        entry["state"] = json!(if snapshot.check_snapshot(report).is_ok() {
            "snapshot_matches"
        } else if snapshot.rescan_status("failed") && snapshot.rows.is_empty() {
            "restorable"
        } else if snapshot.rescan_status("succeeded") && snapshot.submitted_hashes.is_empty() {
            "rescanned"
        } else {
            "changed"
        });
        entry["edited_draft"] = json!(snapshot.edited);
        entry["active_job"] = json!(snapshot.active_job());
        entry["check_items"] = match report.check_items(db, user, false).await {
            Ok(()) => json!("ok"),
            Err(error) => {
                let message = validation_error(&error);
                self.failures
                    .push(json!({"report_id":id, "check":"check_items", "error":message}));
                json!(message)
            }
        };
        if snapshot.active_job().is_some() {
            entry["batch"] = json!("skipped");
            return Err(AppError::Conflict("Report extraction is active"));
        }

        // Use the restore-only plan even if the old observations or fresh candidates exist.
        let batch = plan(report, &[], true, entry)?;
        let rows = entry["rows"].as_array_mut().ok_or(AppError::Internal)?;
        for ((observation, prior), row) in batch.gold.iter().zip(&batch.snapshots).zip(rows) {
            let request = || submission(id, snapshot.revision, vec![observation.clone()]);
            let today = validate_submission(db, user, request(), &[None]).await;
            let restore =
                validate_submission(db, user, request(), std::slice::from_ref(prior)).await;
            row["today"] = validation_status(&today);
            row["restore"] = validation_status(&restore);
            row["would_link"] = json!(restore.as_ref().ok().and_then(Option::as_ref));
            let detail = json!({"report_id":id, "key":row["key"], "class":row["class"],
                "gold_observation_id":row["gold_observation_id"]});
            if restore.is_err() {
                let mut failure = detail.clone();
                failure["check"] = json!("restore");
                failure["error"] = row["restore"].clone();
                self.failures.push(failure);
            } else if today.is_err() {
                let mut needed = detail.clone();
                needed["today"] = row["today"].clone();
                self.needs_restore_exemption.push(needed);
            }
            if !row["would_link"].is_null() {
                let mut failure = detail;
                failure["check"] = json!("would_link");
                failure["would_link"] = row["would_link"].clone();
                self.failures.push(failure);
            }
            self.rows_checked += 1;
        }
        let result = validate_submission(
            db,
            user,
            submission(id, snapshot.revision, batch.gold),
            &batch.snapshots,
        )
        .await;
        entry["batch"] = validation_status(&result);
        if let Err(error) = result {
            self.failures
                .push(json!({"report_id":id, "check":"batch", "error":validation_error(&error)}));
        }
        self.batches_checked += 1;
        Ok(())
    }
}

async fn validate_submission(
    db: &Database,
    user: &str,
    request: ReportSubmission,
    snapshots: &[Option<ImportedBloodTestItem>],
) -> Result<Option<Value>, AppError> {
    let document = db
        .restore_report_changes(
            user,
            request,
            false,
            OperatorRestore {
                snapshots,
                commit: false,
            },
        )
        .await?;
    Ok(document.get("updated_metric_loinc").cloned())
}

fn validation_status(result: &Result<Option<Value>, AppError>) -> Value {
    match result {
        Ok(_) => json!("ok"),
        Err(error) => json!(validation_error(error)),
    }
}

async fn wait_for_job(
    db: &Database,
    user: &str,
    mut job: Job,
    summary: &mut Value,
) -> Result<(), AppError> {
    tokio::time::timeout(Duration::from_secs(3600), async {
        loop {
            summary["job"] = json!(job);
            match job.status.as_str() {
                "succeeded" => return Ok(()),
                "queued" | "running" => tokio::time::sleep(Duration::from_secs(2)).await,
                _ => return Err(AppError::Conflict("Rescan job did not succeed")),
            }
            job = db.job(user, &job.job_id).await?;
        }
    })
    .await
    .map_err(|_| AppError::Conflict("Rescan job exceeded the 60 minute limit"))?
}

struct NewRow<'a> {
    decision: usize,
    candidate: &'a Observation,
    metric_id: &'a str,
}

struct Plan<'a> {
    gold: Vec<ReportResultChange>,
    snapshots: Vec<Option<ImportedBloodTestItem>>,
    new_rows: Vec<NewRow<'a>>,
    refused: bool,
}

fn change(
    row: Option<&Observation>,
    payload: ImportedBloodTestItem,
    status: ReportResultStatus,
) -> ReportResultChange {
    ReportResultChange {
        observation_id: row.map(|r| r.observation_id.clone()),
        expected_revision: row.map(|r| r.revision),
        payload,
        status,
    }
}

fn plan<'a>(
    report: &'a ReportDecisions,
    rows: &'a [Observation],
    restore_only: bool,
    summary: &mut Value,
) -> Result<Plan<'a>, AppError> {
    let mut plan = Plan {
        gold: Vec::new(),
        snapshots: Vec::new(),
        new_rows: Vec::new(),
        refused: false,
    };
    let keys: Vec<_> = rows.iter().map(|r| Key::from_payload(&r.payload)).collect();
    let mut claimed = HashSet::new();
    let mut actions = Vec::new();
    for (index, decision) in report.rows.iter().enumerate() {
        if restore_only && !matches!(decision.action, Action::SubmitGold(_)) {
            continue;
        }
        let matches: Vec<_> = keys
            .iter()
            .enumerate()
            .filter(|(_, k)| decision.matches(k))
            .map(|(i, _)| i)
            .collect();
        let candidate = matches.first().copied();
        if matches.len() > 1 || candidate.is_some_and(|i| !claimed.insert(i)) {
            summary["ambiguous_key"] = json!(decision.key);
            summary["matching_observations"] = json!(
                matches
                    .iter()
                    .map(|&i| &rows[i].observation_id)
                    .collect::<Vec<_>>()
            );
            return Err(AppError::Conflict("Ambiguous decision key"));
        }
        let row = candidate.map(|i| &rows[i]);
        let mut action = json!({"key":decision.key,"class":decision.class,"observation_id":row.map(|r| &r.observation_id)});
        match &decision.action {
            Action::SubmitGold(gold) => {
                action["gold_observation_id"] = json!(gold.gold_observation_id);
                let payload = if let Some(row) = row {
                    action["action"] = json!("overlay_gold");
                    action["differences"] = json!(differences(&row.payload, &gold.fields)?);
                    gold.overlay(&row.payload)?
                } else {
                    action["action"] = json!("restore_gold");
                    gold.restore_payload.clone()
                };
                let snapshot = gold.snapshot.as_ref().ok_or(AppError::Internal)?;
                action["restore_exempt"] = json!(
                    payload
                        .metric_id
                        .as_deref()
                        .is_some_and(|id| restore_identity_matches(snapshot, &payload, id))
                );
                plan.snapshots.push(Some(snapshot.clone()));
                plan.gold
                    .push(change(row, payload, ReportResultStatus::Submitted));
            }
            Action::SubmitIfReady { metric_id, expect } => {
                action["action"] = json!("submit_if_ready");
                if let Some(row) = row {
                    let diff = differences(&row.payload, expect)?;
                    if !diff.is_empty() {
                        action["outcome"] = json!("expect_mismatch");
                        action["differences"] = json!(diff);
                        plan.refused = true;
                    } else {
                        if matches!(row.payload.unmapped_choice, Some(UnmappedChoice::New(_))) {
                            return Err(AppError::Invalid(
                                "Reconciliation cannot create a blood test item",
                            ));
                        }
                        plan.new_rows.push(NewRow {
                            decision: index,
                            candidate: row,
                            metric_id,
                        });
                    }
                } else {
                    action["outcome"] = json!("absent");
                }
            }
            Action::LeavePending => action["action"] = json!("leave_pending"),
            Action::NeverSubmit => action["action"] = json!("never_submit"),
        }
        actions.push(action);
    }
    for (i, row) in rows
        .iter()
        .enumerate()
        .filter(|(i, _)| !claimed.contains(i))
    {
        actions.push(
            json!({"key":keys[i],"observation_id":row.observation_id,"action":"unmatched_pending"}),
        );
    }
    summary["rows"] = Value::Array(actions);
    Ok(plan)
}

struct Writer<'a> {
    db: &'a Database,
    user: &'a str,
    report: &'a str,
    revision: i64,
    loinc_links: Vec<Value>,
    analysis_queued: bool,
    reverted_rows_marked_edited: Vec<String>,
}

impl Writer<'_> {
    async fn save(
        &mut self,
        changes: Vec<ReportResultChange>,
        analysis: bool,
        snapshots: Option<&[Option<ImportedBloodTestItem>]>,
    ) -> Result<Value, AppError> {
        let request = submission(self.report, self.revision, changes);
        let document = match snapshots {
            Some(snapshots) => {
                self.db
                    .restore_report_changes(
                        self.user,
                        request,
                        analysis,
                        OperatorRestore {
                            snapshots,
                            commit: true,
                        },
                    )
                    .await?
            }
            None => {
                self.db
                    .submit_report_changes(self.user, request, analysis, None)
                    .await?
            }
        };
        if let Some(links) = document.get("updated_metric_loinc") {
            self.loinc_links.push(links.clone());
        }
        self.analysis_queued |= document["analysis_trigger"]["status"] == "queued";
        self.revision = document["report"]["revision"]
            .as_i64()
            .ok_or(AppError::Internal)?;
        Ok(document)
    }

    async fn apply(
        &mut self,
        plan: Plan<'_>,
        analysis: bool,
        summary: &mut Value,
    ) -> Result<(), AppError> {
        let mut refused = plan.refused;
        summary["gold_restored_without_reassociation"] = json!(0);
        if !plan.gold.is_empty() {
            let count = plan.gold.len();
            let document = self
                .save(plan.gold, analysis, Some(&plan.snapshots))
                .await?;
            summary["gold_restored_without_reassociation"] = document["operator_restored"].clone();
            if !self.loinc_links.is_empty() {
                summary["warnings"] = json!(["The gold request changed LOINC links"]);
            }
            summary["gold_submitted"] = json!(count);
        }
        for row in plan.new_rows {
            let action = &mut summary["rows"][row.decision];
            if !self.submit_if_ready(&row, analysis, action).await? {
                refused = true;
            }
        }
        if refused {
            return Err(AppError::Invalid("Some new results require review"));
        }
        Ok(())
    }

    async fn submit_if_ready(
        &mut self,
        row: &NewRow<'_>,
        analysis: bool,
        action: &mut Value,
    ) -> Result<bool, AppError> {
        let mut mapped = row.candidate.payload.clone();
        mapped.metric_id = Some(row.metric_id.to_owned());
        mapped.unmapped_choice = None;
        let document = self
            .save(
                vec![change(
                    Some(row.candidate),
                    mapped.clone(),
                    ReportResultStatus::Pending,
                )],
                false,
                None,
            )
            .await?;
        // reports/submit reads the full reports/get view before commit, including review-only issues.
        let staged = document["observations"]
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|r| r["observation_id"] == row.candidate.observation_id)
            })
            .ok_or(AppError::Internal)?;
        if staged["status"] != "pending" {
            return Err(AppError::Conflict("Staged observation changed"));
        }
        let issues = staged["browse_issues"]
            .as_array()
            .ok_or(AppError::Internal)?;
        if staged["resolved_metric_id"] == row.metric_id && issues.is_empty() {
            let submit = existing_change(staged, mapped, ReportResultStatus::Submitted)?;
            match self.save(vec![submit], analysis, None).await {
                Ok(_) => {
                    action["outcome"] = json!("submitted");
                    return Ok(true);
                }
                Err(
                    error @ (AppError::Invalid(_)
                    | AppError::BloodTestAssociation(_)
                    | AppError::LoincMapping(_)
                    | AppError::LoincCodeConflict { .. }),
                ) => {
                    action["reason"] = json!(error.to_string());
                }
                Err(error) => return Err(error),
            }
        } else {
            action["browse_issues"] = json!(issues);
            action["resolved_metric_id"] = staged["resolved_metric_id"].clone();
        }
        let revert = existing_change(
            staged,
            row.candidate.payload.clone(),
            ReportResultStatus::Pending,
        )?;
        self.save(vec![revert], false, None).await?;
        self.reverted_rows_marked_edited
            .push(row.candidate.observation_id.clone());
        action["outcome"] = json!("reverted_pending");
        Ok(false)
    }
}

fn submission(
    report_id: &str,
    revision: i64,
    observations: Vec<ReportResultChange>,
) -> ReportSubmission {
    ReportSubmission {
        report_id: report_id.to_owned(),
        expected_revision: revision,
        context: None,
        observations,
    }
}

fn existing_change(
    row: &Value,
    payload: ImportedBloodTestItem,
    status: ReportResultStatus,
) -> Result<ReportResultChange, AppError> {
    Ok(ReportResultChange {
        observation_id: Some(
            row["observation_id"]
                .as_str()
                .ok_or(AppError::Internal)?
                .to_owned(),
        ),
        expected_revision: Some(row["revision"].as_i64().ok_or(AppError::Internal)?),
        status,
        payload,
    })
}

async fn verify(
    db: &Database,
    user: &str,
    report: &ReportDecisions,
    snapshot: &Snapshot,
    summary: &mut Value,
) -> Result<(), AppError> {
    // History deduplicates reprints across reports. The report itself owns the submitted count.
    let history: HashSet<_> = db
        .submitted_observations(user)
        .await?
        .into_iter()
        .filter(|r| r.report_id == report.report_id)
        .map(|r| r.observation_id)
        .collect();
    let submitted: Vec<_> = snapshot
        .rows
        .iter()
        .filter(|r| r.status == "submitted")
        .map(|r| (r, Key::from_payload(&r.payload)))
        .collect();
    let mut accepted = HashSet::new();
    let mut new_count = 0;
    let mut failures = Vec::new();
    for decision in &report.rows {
        let mut matches = Vec::new();
        for (row, key) in &submitted {
            let matched = match &decision.action {
                Action::SubmitGold(gold) => {
                    row.payload.source.page == gold.restore_payload.source.page
                        && differences(&row.payload, &gold.fields)?.is_empty()
                }
                Action::SubmitIfReady { metric_id, expect } => {
                    decision.matches(key)
                        && row.payload.metric_id.as_ref() == Some(metric_id)
                        && differences(&row.payload, expect)?.is_empty()
                }
                Action::NeverSubmit | Action::LeavePending => decision.matches(key),
            };
            if matched {
                matches.push(row.observation_id.as_str());
            }
        }
        let valid = match &decision.action {
            Action::SubmitGold(_) => matches.len() == 1 && accepted.insert(matches[0]),
            Action::SubmitIfReady { .. } if matches.len() == 1 && accepted.insert(matches[0]) => {
                new_count += 1;
                true
            }
            _ => matches.is_empty(),
        };
        if !valid {
            failures.push(
                json!({"key":decision.key,"class":decision.class,"submitted_matches":matches}),
            );
        }
    }
    summary["pending"] = json!(
        snapshot
            .rows
            .iter()
            .filter(|r| r.status == "pending")
            .map(|r| json!({"observation_id":r.observation_id,"key":Key::from_payload(&r.payload)}))
            .collect::<Vec<_>>()
    );
    summary["submitted"] = json!(submitted.len());
    summary["gold"] = json!(report.gold_rows);
    summary["accepted_new"] = json!(new_count);
    summary["visible_in_history"] = json!(history.len());
    summary["unexpected_submitted"] = json!(
        submitted
            .iter()
            .map(|(r, _)| r.observation_id.as_str())
            .filter(|id| !accepted.contains(id))
            .collect::<Vec<_>>()
    );
    summary["verification_failures"] = json!(failures);
    if !failures.is_empty()
        || submitted.len() != report.gold_rows + new_count
        || history.iter().any(|id| !accepted.contains(id.as_str()))
    {
        return Err(AppError::Conflict(
            "Submitted observations differ from decisions",
        ));
    }
    if db.report_summary(user, &report.report_id).await?.revision != snapshot.revision {
        return Err(AppError::Conflict("Report changed during verification"));
    }
    Ok(())
}
