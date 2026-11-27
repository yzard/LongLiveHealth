use crate::{
    authentication::normalize_username,
    config::Config,
    database::{Database, queries},
    error::AppError,
    lab_metric_metadata, laboratory,
    models::Job,
    reports::{
        ImportedBloodTestItem, Observation, ReportResultChange, ReportResultStatus,
        ReportSubmission, UnmappedChoice,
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
    report_id: String,
    #[arg(long, value_enum)]
    phase: Phase,
    #[arg(long)]
    restore_only: bool,
}

#[derive(Clone, Copy, PartialEq, ValueEnum, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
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
    reports: Vec<ReportDecisions>,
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
    fn select(self, id: &str) -> Result<ReportDecisions, AppError> {
        if self.version != 1 || self.sequence.iter().filter(|s| *s == id).count() != 1 {
            return Err(AppError::Invalid(
                "Unsupported decisions version or report sequence",
            ));
        }
        let mut reports = self.reports.into_iter().filter(|r| r.report_id == id);
        let mut report = reports
            .next()
            .ok_or(AppError::Invalid("Report missing from decisions"))?;
        if reports.next().is_some() {
            return Err(AppError::Invalid("Duplicate report in decisions"));
        }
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
                        || gold.snapshot_payload_sha256.len() != 64
                        || !gold
                            .snapshot_payload_sha256
                            .bytes()
                            .all(|c| c.is_ascii_hexdigit())
                    {
                        return Err(AppError::Invalid(
                            "Invalid reviewed fields, snapshot hash or duplicate gold ID",
                        ));
                    }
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
        Ok(report)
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
    let report = file.select(&args.report_id)?;
    let config = Config::load(directory)?;
    let db = Database::open_existing(&config.data_dir).await?;
    let user = db
        .credentials(&normalize_username(&args.username)?)
        .await?
        .ok_or(AppError::NotFound)?
        .user_id;
    let snapshot = db.reconciliation_snapshot(&user, &args.report_id).await?;
    summary["job"] = json!(snapshot.job);
    if matches!(args.phase, Phase::Preflight | Phase::Rescan) {
        summary["rows_to_delete"] = json!(snapshot.rows.len());
    }
    if snapshot
        .job
        .as_ref()
        .is_some_and(|j| matches!(j.status.as_str(), "running" | "queued"))
    {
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
    };
    writer.apply(plan, config.analysis_enabled, summary).await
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
                let payload = if let Some(row) = row {
                    action["action"] = json!("overlay_gold");
                    action["differences"] = json!(differences(&row.payload, &gold.fields)?);
                    gold.overlay(&row.payload)?
                } else {
                    action["action"] = json!("restore_gold");
                    gold.restore_payload.clone()
                };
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
}

impl Writer<'_> {
    async fn save(
        &mut self,
        changes: Vec<ReportResultChange>,
        analysis: bool,
    ) -> Result<Value, AppError> {
        let request = ReportSubmission {
            report_id: self.report.to_owned(),
            expected_revision: self.revision,
            context: None,
            observations: changes,
        };
        let document = self
            .db
            .submit_report_changes(self.user, request, analysis, None)
            .await?;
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
        let mut last_submission = None;
        let mut refused = plan.refused;
        let mut queued = false;
        if !plan.gold.is_empty() {
            let count = plan.gold.len();
            queued = analysis && plan.new_rows.is_empty();
            last_submission = Some(self.save(plan.gold, queued).await?);
            summary["gold_submitted"] = json!(count);
        }
        let mut new_rows = plan.new_rows.into_iter().peekable();
        while let Some(row) = new_rows.next() {
            let enable = analysis && new_rows.peek().is_none();
            let action = &mut summary["rows"][row.decision];
            match self.submit_if_ready(&row, enable, action).await? {
                Some(document) => {
                    last_submission = Some(document);
                    queued = enable;
                }
                None => refused = true,
            }
        }
        if analysis
            && !queued
            && let Some(document) = last_submission
        {
            // The last prospective submit can fail its readiness or transaction checks.
            // Re-submit one unchanged accepted row at its known revision to queue analysis once.
            let row = document["observations"]
                .as_array()
                .and_then(|rows| rows.iter().find(|r| r["status"] == "submitted"))
                .ok_or(AppError::Internal)?;
            self.save(
                vec![existing_change(
                    row,
                    serde_json::from_value(row["payload"].clone())?,
                    ReportResultStatus::Submitted,
                )?],
                true,
            )
            .await?;
            queued = true;
        }
        summary["analysis_queued"] = json!(queued);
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
    ) -> Result<Option<Value>, AppError> {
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
            match self.save(vec![submit], analysis).await {
                Ok(document) => {
                    action["outcome"] = json!("submitted");
                    return Ok(Some(document));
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
        self.save(vec![revert], false).await?;
        action["outcome"] = json!("reverted_pending");
        Ok(None)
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
