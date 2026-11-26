use crate::{
    authentication::now,
    database::{Database, queries},
    error::AppError,
};
use chrono::{NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::Row;
use std::collections::BTreeMap;

pub const ALGORITHM_VERSION: &str = "health-daily-v2";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionRequest {
    pub platform: String,
    pub installation_id: String,
}
#[derive(Serialize, sqlx::FromRow)]
pub struct Connection {
    pub connection_id: String,
    pub platform: String,
    pub installation_id: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthRecordInput {
    pub record_id: String,
    pub source_id: String,
    pub record_type: String,
    pub start_at: i64,
    pub end_at: i64,
    pub version: i64,
    pub deleted: bool,
    pub payload: Value,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncRequest {
    pub connection_id: String,
    pub batch_id: String,
    pub record_type: String,
    pub coverage_status: String,
    pub records: Vec<HealthRecordInput>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AggregateRequest {
    pub record_type: String,
    pub start_date: String,
    pub end_date: String,
    pub timezone: String,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct StoredHealthRecord {
    pub platform: String,
    pub source_id: String,
    pub record_id: String,
    pub record_type: String,
    pub start_at: i64,
    pub end_at: i64,
    pub version: i64,
    #[serde(skip_serializing)]
    pub payload_json: String,
}

impl Database {
    pub async fn require_device_connection(
        &self,
        user: &str,
        connection: &str,
    ) -> Result<(), AppError> {
        let platform: String = sqlx::query_scalar(queries::CONNECTION)
            .bind(user)
            .bind(connection)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)?;
        if !["apple_health", "health_connect"].contains(&platform.as_str()) {
            return Err(AppError::Invalid(
                "Use the domain endpoint for this connection",
            ));
        }
        Ok(())
    }

    pub async fn create_connection(
        &self,
        user_id: &str,
        request: ConnectionRequest,
    ) -> Result<Connection, AppError> {
        if !["apple_health", "health_connect", "manual", "file_import"]
            .contains(&request.platform.as_str())
            || uuid::Uuid::parse_str(&request.installation_id).is_err()
        {
            return Err(AppError::Invalid("Invalid platform or installation ID"));
        }
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let inserted = sqlx::query(queries::CREATE_CONNECTION)
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(user_id)
            .bind(&request.platform)
            .bind(&request.installation_id)
            .bind(now()?)
            .execute(&mut *transaction)
            .await?;
        if inserted.rows_affected() > 0 {
            sqlx::query(queries::INVALIDATE_EXPORTS)
                .bind(user_id)
                .execute(&mut *transaction)
                .await?;
        }
        let connection = sqlx::query_as(queries::CONNECTION_BY_INSTALLATION)
            .bind(user_id)
            .bind(request.platform)
            .bind(request.installation_id)
            .fetch_one(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(connection)
    }
    pub(crate) async fn sync_observed_record(
        &self,
        user: &str,
        connection_id: String,
        batch_id: String,
        record: HealthRecordInput,
    ) -> Result<Value, AppError> {
        self.sync_health(
            user,
            SyncRequest {
                connection_id,
                batch_id,
                record_type: record.record_type.clone(),
                coverage_status: "observed".into(),
                records: vec![record],
            },
        )
        .await
    }

    pub async fn sync_health(
        &self,
        user_id: &str,
        request: SyncRequest,
    ) -> Result<Value, AppError> {
        let request = self
            .cpu
            .run(move || crate::health_batch::prepare(request))
            .await?;
        self.apply_health_batch(user_id, request).await
    }
    pub(crate) async fn apply_health_batch(
        &self,
        user_id: &str,
        request: crate::health_batch::PreparedBatch,
    ) -> Result<Value, AppError> {
        let started = std::time::Instant::now();
        let batch_digest = &request.digest;
        // Authenticate and reject/replay completed batches without writing temporary files.
        let initial_platform: String = sqlx::query_scalar(queries::CONNECTION)
            .bind(user_id)
            .bind(&request.connection_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)?;
        let existing: Option<String> = sqlx::query_scalar(queries::SYNC_BATCH)
            .bind(user_id)
            .bind(&request.connection_id)
            .bind(&request.batch_id)
            .fetch_optional(&self.pool)
            .await?;
        if let Some(existing) = existing {
            if existing != *batch_digest {
                return Err(AppError::Conflict("Batch ID reused with different content"));
            }
            let total: i64 = sqlx::query_scalar(queries::HEALTH_RECORD_TOTAL)
                .bind(user_id)
                .fetch_one(&self.pool)
                .await?;
            return Ok(json!({"batch_id":request.batch_id,"replayed":true,"total_records":total}));
        }
        // Bound concurrent file flushes and drain the stream even on an I/O failure.
        // No SQLite write transaction is held during this expensive phase.
        let staged = futures_util::stream::iter(
            request
                .records
                .iter()
                .map(|record| {
                    let initial_platform = &initial_platform;
                    async move {
                        if record.deleted || initial_platform == "apple_health" {
                            return Ok(None);
                        }
                        crate::raw::stage(
                            &self.temporary_files,
                            &self.data_dir,
                            record.raw_json.as_bytes(),
                        )
                        .await
                        .map(Some)
                    }
                })
                .collect::<Vec<_>>(),
        )
        .buffered(8)
        .collect::<Vec<Result<_, AppError>>>()
        .await;
        let staged = staged.into_iter().collect::<Result<Vec<_>, _>>()?;
        let staging_ms = started.elapsed().as_millis() as u64;
        let waiting = std::time::Instant::now();
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let lock_wait_ms = waiting.elapsed().as_millis() as u64;
        let locked = std::time::Instant::now();
        let mut published_paths = Vec::new();
        let mut appends = crate::health_archive::Appends::default();
        let platform: String = sqlx::query_scalar(queries::CONNECTION)
            .bind(user_id)
            .bind(&request.connection_id)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(AppError::NotFound)?;
        let existing: Option<String> = sqlx::query_scalar(queries::SYNC_BATCH)
            .bind(user_id)
            .bind(&request.connection_id)
            .bind(&request.batch_id)
            .fetch_optional(&mut *transaction)
            .await?;
        if let Some(existing) = existing {
            if existing != *batch_digest {
                return Err(AppError::Conflict("Batch ID reused with different content"));
            }
            let total: i64 = sqlx::query_scalar(queries::HEALTH_RECORD_TOTAL)
                .bind(user_id)
                .fetch_one(&mut *transaction)
                .await?;
            return Ok(json!({"batch_id":request.batch_id,"replayed":true,"total_records":total}));
        }
        // Append-only batches use one indexed SQL read instead of two round trips per
        // record. Mixed deletion batches retain sequential tombstone semantics.
        let mut current =
            if platform != "manual" && request.records.iter().all(|record| !record.deleted) {
                let keys = request
                    .records
                    .iter()
                    .map(|record| {
                        (
                            &record.source_id,
                            &record.record_id,
                            record.payload_json.len(),
                        )
                    })
                    .collect::<Vec<_>>();
                let rows = sqlx::query(queries::HEALTH_BATCH_CURRENT)
                    .bind(user_id)
                    .bind(&platform)
                    .bind(serde_json::to_string(&keys).map_err(|_| AppError::Internal)?)
                    .fetch_all(&mut *transaction)
                    .await?;
                Some(
                    rows.into_iter()
                        .map(|row| {
                            (
                                (
                                    row.get::<String, _>("input_source"),
                                    row.get::<String, _>("input_id"),
                                ),
                                row,
                            )
                        })
                        .collect::<BTreeMap<_, _>>(),
                )
            } else {
                None
            };
        let bulk_apple = platform == "apple_health" && current.is_some();
        let mut bulk_rows = Vec::new();
        let mut changed = false;
        let mut written_originals = 0;
        for (record, staged) in request.records.iter().zip(&staged) {
            if platform == "manual" {
                let previous = sqlx::query(queries::HEALTH_RECORD)
                    .bind(user_id)
                    .bind(&platform)
                    .bind(&record.source_id)
                    .bind(&record.record_id)
                    .fetch_optional(&mut *transaction)
                    .await?;
                match previous {
                    None if record.deleted => return Err(AppError::NotFound),
                    None if record.version != 1 => {
                        return Err(AppError::Conflict(
                            "A new manual entry must start at version 1",
                        ));
                    }
                    Some(previous) => {
                        let version = previous.get::<i64, _>("version");
                        if previous.get::<i64, _>("deleted") == 1
                            || previous.get::<String, _>("record_type") != record.record_type
                        {
                            return Err(AppError::Conflict(
                                "Entry was deleted or its type differs; refresh before editing",
                            ));
                        }
                        let replay = !record.deleted
                            && record.version == version
                            && previous.get::<String, _>("payload_json") == record.payload_json;
                        if !replay && version.checked_add(1) != Some(record.version) {
                            return Err(AppError::Conflict(
                                "Entry changed; refresh before editing",
                            ));
                        }
                    }
                    _ => {}
                }
            }
            let snapshot = current.as_mut().and_then(|rows| {
                rows.remove(&(record.source_id.clone(), record.record_id.clone()))
            });
            if !record.deleted {
                let deleted: i64 = if let Some(row) = &snapshot {
                    row.get("tombstoned")
                } else {
                    sqlx::query_scalar(queries::HEALTH_TOMBSTONE)
                        .bind(user_id)
                        .bind(&platform)
                        .bind(&record.record_id)
                        .bind(&record.source_id)
                        .fetch_one(&mut *transaction)
                        .await?
                };
                if deleted > 0 {
                    continue;
                }
            }
            if record.deleted && platform != "apple_health" {
                let paths: Vec<String> = sqlx::query_scalar(queries::HEALTH_RAW_TO_DELETE)
                    .bind(user_id)
                    .bind(&platform)
                    .bind(&record.record_id)
                    .bind(&record.source_id)
                    .bind(&record.source_id)
                    .fetch_all(&mut *transaction)
                    .await?;
                for path in paths {
                    crate::maintenance::queue_file_cleanup(&mut transaction, path).await?;
                }
            }
            if record.deleted && record.source_id == "*" {
                sqlx::query(queries::DELETE_HEALTH_ORIGINS)
                    .bind(user_id)
                    .bind(&platform)
                    .bind(&record.record_id)
                    .execute(&mut *transaction)
                    .await?;
                if platform != "apple_health" {
                    sqlx::query(queries::PURGE_HEALTH_ORIGINS)
                        .bind(user_id)
                        .bind(&platform)
                        .bind(&record.record_id)
                        .execute(&mut *transaction)
                        .await?;
                }
                changed = true;
            }
            let stored = if current.is_some() {
                snapshot.filter(|row| row.get::<Option<i64>, _>("version").is_some())
            } else {
                sqlx::query(queries::HEALTH_RECORD)
                    .bind(user_id)
                    .bind(&platform)
                    .bind(&record.source_id)
                    .bind(&record.record_id)
                    .fetch_optional(&mut *transaction)
                    .await?
            };
            let payload = &record.payload_json;
            if let Some(stored) = stored {
                if stored.get::<i64, _>("deleted") == 1 {
                    continue;
                }
                let version = stored.get::<i64, _>("version");
                if !record.deleted && record.version < version {
                    continue;
                }
                if !record.deleted && record.version == version {
                    let mut previous = stored.get::<Option<String>, _>("payload_json");
                    if previous
                        .as_deref()
                        .map(|previous| crate::health_batch::same_content(previous, payload))
                        .transpose()?
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    // The bulk lookup omits differently-sized payloads. Fetch only this
                    // exceptional same-version candidate for a strict structured comparison.
                    if previous.is_none() {
                        let row = sqlx::query(queries::HEALTH_RECORD)
                            .bind(user_id)
                            .bind(&platform)
                            .bind(&record.source_id)
                            .bind(&record.record_id)
                            .fetch_one(&mut *transaction)
                            .await?;
                        previous = Some(row.get::<String, _>("payload_json"));
                    }
                    if previous
                        .as_deref()
                        .map(|previous| crate::health_batch::same_content(previous, payload))
                        .transpose()?
                        .unwrap_or(false)
                    {
                        continue;
                    }
                    if platform == "apple_health" {
                        let original = sqlx::query(queries::CURRENT_HEALTH_ORIGINAL)
                            .bind(user_id)
                            .bind(&platform)
                            .bind(&record.source_id)
                            .bind(&record.record_id)
                            .fetch_optional(&mut *transaction)
                            .await?;
                        if let Some(original) = original {
                            let bytes = crate::health_archive::Location::from_row(&original)?
                                .read(&self.data_dir)
                                .await?;
                            let incoming = record.raw_json.clone();
                            if self
                                .cpu
                                .run(move || {
                                    crate::health_batch::same_archived_sample(&bytes, &incoming)
                                })
                                .await?
                            {
                                continue;
                            }
                        }
                    }
                    if platform != "apple_health"
                        || !crate::health_batch::only_source_name_changed(
                            previous.as_deref().ok_or(AppError::Internal)?,
                            &record.raw_json,
                        )?
                    {
                        return Err(AppError::Conflict(
                            "Health record changed without a new source version",
                        ));
                    }
                    // A renamed display label is not a new measurement or raw revision.
                    // Preserve its original provenance without rewriting unchanged samples.
                    continue;
                }
            }
            if bulk_apple {
                let revision_id = uuid::Uuid::new_v4().to_string();
                let location = appends
                    .push(
                        &mut transaction,
                        user_id,
                        &record.record_type,
                        &record.raw_json,
                    )
                    .await?;
                written_originals += 1;
                bulk_rows.push(json!([
                    record.source_id,
                    record.record_id,
                    record.record_type,
                    record.start_at,
                    record.end_at,
                    record.version,
                    record.payload_json,
                    revision_id,
                    location.path,
                    location.offset,
                    location.length
                ]));
                changed = true;
                continue;
            }
            sqlx::query(queries::UPSERT_HEALTH)
                .bind(user_id)
                .bind(&platform)
                .bind(&record.source_id)
                .bind(&record.record_id)
                .bind(&record.record_type)
                .bind(if record.deleted { 0 } else { record.start_at })
                .bind(if record.deleted { 0 } else { record.end_at })
                .bind(record.version)
                .bind(i64::from(record.deleted))
                .bind(payload)
                .execute(&mut *transaction)
                .await?;
            if record.deleted && platform != "apple_health" {
                sqlx::query(queries::PURGE_HEALTH_ORIGINALS)
                    .bind(user_id)
                    .bind(&platform)
                    .bind(&record.source_id)
                    .bind(&record.record_id)
                    .execute(&mut *transaction)
                    .await?;
            } else {
                let revision_id = uuid::Uuid::new_v4().to_string();
                let location = if platform == "apple_health" {
                    appends
                        .push(
                            &mut transaction,
                            user_id,
                            &record.record_type,
                            &record.raw_json,
                        )
                        .await?
                } else {
                    let path = crate::raw::health_path(
                        user_id,
                        &platform,
                        &record.source_id,
                        &revision_id,
                    )?;
                    crate::raw::publish(
                        &self.data_dir,
                        &path,
                        staged.as_ref().ok_or(AppError::Internal)?,
                    )
                    .await?;
                    published_paths.push(path.clone());
                    crate::health_archive::Location {
                        path,
                        offset: None,
                        length: None,
                    }
                };
                written_originals += 1;
                sqlx::query(queries::INSERT_HEALTH_ORIGINAL)
                    .bind(user_id)
                    .bind(&platform)
                    .bind(&record.source_id)
                    .bind(&record.record_id)
                    .bind(&revision_id)
                    .bind(location.path)
                    .bind(now()?)
                    .bind(location.offset)
                    .bind(location.length)
                    .execute(&mut *transaction)
                    .await?;
                if !record.deleted {
                    sqlx::query(queries::SET_HEALTH_ORIGINAL)
                        .bind(&revision_id)
                        .bind(user_id)
                        .bind(&platform)
                        .bind(&record.source_id)
                        .bind(&record.record_id)
                        .execute(&mut *transaction)
                        .await?;
                }
            }
            changed = true;
        }
        if !bulk_rows.is_empty() {
            let rows = serde_json::to_string(&bulk_rows)?;
            sqlx::query(queries::UPSERT_APPLE_BATCH)
                .bind(user_id)
                .bind(&rows)
                .execute(&mut *transaction)
                .await?;
            sqlx::query(queries::INSERT_APPLE_ORIGINALS)
                .bind(user_id)
                .bind(&rows)
                .bind(now()?)
                .execute(&mut *transaction)
                .await?;
        }
        let (mut transaction, appended_paths) =
            appends.flush(self.data_dir.clone(), transaction).await?;
        published_paths.extend(appended_paths);
        sqlx::query(queries::INSERT_SYNC_BATCH)
            .bind(user_id)
            .bind(&request.connection_id)
            .bind(&request.batch_id)
            .bind(batch_digest)
            .bind(now()?)
            .execute(&mut *transaction)
            .await?;
        for coverage in &request.coverage {
            let successful = ["observed", "no_visible_samples"]
                .contains(&coverage.status.as_str())
                .then_some(now()?);
            sqlx::query(queries::UPSERT_COVERAGE)
                .bind(user_id)
                .bind(&request.connection_id)
                .bind(&coverage.record_type)
                .bind(&coverage.status)
                .bind(now()?)
                .bind(successful)
                .bind(successful)
                .execute(&mut *transaction)
                .await?;
        }
        sqlx::query(queries::INVALIDATE_EXPORTS)
            .bind(user_id)
            .execute(&mut *transaction)
            .await?;
        if changed {
            if request.records.iter().any(|record| record.deleted) {
                sqlx::query(queries::PURGE_FEEDBACK)
                    .bind(user_id)
                    .execute(&mut *transaction)
                    .await?;
            }
            sqlx::query(queries::TOUCH_USER_DATA)
                .bind(user_id)
                .execute(&mut *transaction)
                .await?;
            sqlx::query(queries::INVALIDATE_ANALYSES)
                .bind(user_id)
                .execute(&mut *transaction)
                .await?;
        }
        crate::raw::sync_archive_directories(
            &self.data_dir,
            &published_paths
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        )
        .await?;
        let total: i64 = sqlx::query_scalar(queries::HEALTH_RECORD_TOTAL)
            .bind(user_id)
            .fetch_one(&mut *transaction)
            .await?;
        transaction.commit().await?;
        tracing::info!(
            records = request.records.len(),
            originals = written_originals,
            raw_files = published_paths.len(),
            staging_ms,
            lock_wait_ms,
            write_lock_ms = locked.elapsed().as_millis() as u64,
            total_ms = started.elapsed().as_millis() as u64,
            "health sync batch committed"
        );
        Ok(json!({"batch_id":request.batch_id,"replayed":false,"total_records":total}))
    }
    pub async fn health_coverage(&self, user_id: &str) -> Result<Value, AppError> {
        let total: i64 = sqlx::query_scalar(queries::HEALTH_RECORD_TOTAL)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await?;
        let rows = sqlx::query(queries::COVERAGE)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(
            json!({"total_records":total,"coverage":rows.into_iter().map(|row|json!({"connection_id":row.get::<String,_>("connection_id"),"platform":row.get::<String,_>("platform"),
            "installation_id":row.get::<String,_>("installation_id"),"record_type":row.get::<Option<String>,_>("record_type"),"status":row.get::<Option<String>,_>("status"),
            "last_sync_at":row.get::<Option<i64>,_>("last_sync_at"),"first_success_at":row.get::<Option<i64>,_>("first_success_at"),"last_success_at":row.get::<Option<i64>,_>("last_success_at"),"visible_start_at":row.get::<Option<i64>,_>("visible_start_at"),"visible_end_at":row.get::<Option<i64>,_>("visible_end_at"),"visible_range_scope":"platform_and_type"})).collect::<Vec<_>>(),"read_permission":"unknown"}),
        )
    }
    pub(crate) async fn hydrate_health_record(
        &self,
        user: &str,
        row: &mut StoredHealthRecord,
    ) -> Result<(), AppError> {
        let original = sqlx::query(queries::CURRENT_HEALTH_ORIGINAL)
            .bind(user)
            .bind(&row.platform)
            .bind(&row.source_id)
            .bind(&row.record_id)
            .fetch_one(&self.pool)
            .await?;
        let bytes = crate::health_archive::Location::from_row(&original)?
            .read(&self.data_dir)
            .await?;
        row.payload_json = String::from_utf8(bytes).map_err(|_| AppError::Internal)?;
        Ok(())
    }

    pub async fn health_records(
        &self,
        user_id: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Value, AppError> {
        if !(1..=500).contains(&limit) || offset < 0 {
            return Err(AppError::Invalid("Invalid health page"));
        }
        let rows = sqlx::query(queries::HEALTH_LIST)
            .bind(user_id)
            .bind(limit)
            .bind(offset)
            .fetch_all(&self.pool)
            .await?;
        let mut records = Vec::new();
        for row in rows {
            let bytes = crate::health_archive::Location::from_row(&row)?
                .read(&self.data_dir)
                .await?;
            records.push((row.get::<String, _>("platform"), bytes));
        }
        self.cpu
            .run(move || {
                let records = records.into_iter().map(|(platform, bytes)| {
                Ok(json!({"platform":platform,"record":serde_json::from_slice::<Value>(&bytes)?}))
            }).collect::<Result<Vec<_>, AppError>>()?;
                Ok(json!({"records": records}))
            })
            .await
    }
    pub async fn health_raw_files(
        &self,
        user_id: &str,
        request: &crate::models::ListRequest,
    ) -> Result<Value, AppError> {
        request.validate()?;
        let rows = sqlx::query(queries::HEALTH_RAW_LIST)
            .bind(user_id)
            .bind(&request.after_id)
            .bind(&request.after_id)
            .bind(request.limit)
            .fetch_all(&self.pool)
            .await?;
        let files = rows
            .into_iter()
            .map(|row| {
                json!({
                    "raw_id": row.get::<String, _>("revision_id"),
                    "platform": row.get::<String, _>("platform"),
                    "source_id": row.get::<String, _>("source_id"),
                    "record_id": row.get::<String, _>("record_id"),
                    "relative_path": row.get::<String, _>("raw_path"),
                    "received_at": row.get::<i64, _>("received_at"),
                    "raw_offset": row.get::<Option<i64>, _>("raw_offset"),
                    "raw_length": row.get::<Option<i64>, _>("raw_length")
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({"files": files}))
    }
    pub async fn health_raw_bytes(&self, user_id: &str, raw_id: &str) -> Result<Vec<u8>, AppError> {
        let row = sqlx::query(queries::HEALTH_RAW_GET)
            .bind(user_id)
            .bind(raw_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)?;
        crate::health_archive::Location::from_row(&row)?
            .read(&self.data_dir)
            .await
    }
    pub(crate) async fn health_range(
        &self,
        user: &str,
        kind: &str,
        start: i64,
        end: i64,
    ) -> Result<Vec<StoredHealthRecord>, AppError> {
        let rows = sqlx::query_as(queries::HEALTH_RANGE)
            .bind(user)
            .bind(kind)
            .bind(start)
            .bind(end)
            .fetch_all(&self.pool)
            .await?;
        if rows.len() > 50000 {
            return Err(AppError::TooLarge);
        }
        Ok(rows)
    }

    pub async fn aggregate_health(
        &self,
        user_id: &str,
        request: AggregateRequest,
    ) -> Result<Value, AppError> {
        daily_unit(&request.record_type)?;
        let timezone: Tz = request
            .timezone
            .parse()
            .map_err(|_| AppError::Invalid("Unknown IANA timezone"))?;
        let start = NaiveDate::parse_from_str(&request.start_date, "%Y-%m-%d")
            .map_err(|_| AppError::Invalid("Invalid start date"))?;
        let end = NaiveDate::parse_from_str(&request.end_date, "%Y-%m-%d")
            .map_err(|_| AppError::Invalid("Invalid end date"))?;
        if end < start || (end - start).num_days() > 366 {
            return Err(AppError::Invalid("Select at most 367 days"));
        }
        let revision = self.data_revision(user_id).await?;
        let mut cursor = start;
        let mut days = Vec::new();
        let mut combined_days = Vec::new();
        while cursor <= end {
            let chunk_end = cursor
                .checked_add_days(chrono::Days::new(6))
                .unwrap_or(end)
                .min(end);
            let exclusive = chunk_end
                .succ_opt()
                .ok_or(AppError::Invalid("Date overflow"))?;
            let records = self
                .health_range(
                    user_id,
                    &request.record_type,
                    day_boundary(timezone, cursor)?,
                    day_boundary(timezone, exclusive)?,
                )
                .await?;
            let kind = request.record_type.clone();
            let result = self
                .cpu
                .run_interactive(move || {
                    aggregate_records(records, &kind, cursor, chunk_end, timezone)
                })
                .await?;
            days.extend(
                result["days"]
                    .as_array()
                    .ok_or(AppError::Internal)?
                    .iter()
                    .cloned(),
            );
            combined_days.extend(
                result["combined_days"]
                    .as_array()
                    .ok_or(AppError::Internal)?
                    .iter()
                    .cloned(),
            );
            if days.len() > 10000 {
                return Err(AppError::TooLarge);
            }
            cursor = exclusive;
        }
        self.require_revision(
            user_id,
            revision,
            "Archive changed; refresh daily aggregates",
        )
        .await?;
        Ok(
            json!({"days":days,"combined_days":combined_days,"timezone":timezone.name(),"algorithm_version":ALGORITHM_VERSION,"source_policy":"separate_sources_no_cross_source_sum","computed_at":now()?,"data_revision":revision}),
        )
    }
}

pub(crate) fn day_boundary(timezone: Tz, date: NaiveDate) -> Result<i64, AppError> {
    timezone
        .from_local_datetime(
            &date
                .and_hms_opt(0, 0, 0)
                .ok_or(AppError::Invalid("Invalid day"))?,
        )
        .earliest()
        .map(|date| date.timestamp())
        .ok_or(AppError::Invalid(
            "Midnight does not exist in selected timezone",
        ))
}

pub fn daily_unit(kind: &str) -> Result<&'static str, AppError> {
    match kind {
        "sleep" | "workout" => Ok("seconds"),
        "steps" => Ok("count"),
        "hrv_sdnn" => Ok("ms"),
        "heart_rate" | "resting_heart_rate" => Ok("count/min"),
        "active_energy" | "basal_energy" => Ok("kcal"),
        _ => Err(AppError::Invalid(
            "This record type has no aggregation algorithm",
        )),
    }
}

pub fn aggregate_records(
    records: Vec<StoredHealthRecord>,
    kind: &str,
    start: NaiveDate,
    end: NaiveDate,
    timezone: Tz,
) -> Result<Value, AppError> {
    let records = crate::health_connect::sleep_intervals(records)?;
    let expected_unit = daily_unit(kind)?;
    let cumulative = matches!(kind, "steps" | "active_energy" | "basal_energy");
    let mut days = Vec::new();
    let mut combined_days = Vec::new();
    let mut date = start;
    while date <= end {
        let next = date.succ_opt().ok_or(AppError::Invalid("Date overflow"))?;
        let lower = day_boundary(timezone, date)?;
        let upper = day_boundary(timezone, next)?;
        if kind == "steps" {
            let mut combined = crate::wellness::steps::combined_day(&records, lower, upper)?;
            combined["date"] = json!(date.to_string());
            combined_days.push(combined);
        }
        let mut sources: BTreeMap<String, Vec<(&StoredHealthRecord, Value)>> = BTreeMap::new();
        for record in &records {
            if record.end_at < lower || record.start_at >= upper {
                continue;
            }
            let envelope: Value = serde_json::from_str(&record.payload_json)?;
            sources
                .entry(format!("{}:{}", record.platform, record.source_id))
                .or_default()
                .push((
                    record,
                    envelope.get("payload").ok_or(AppError::Internal)?.clone(),
                ));
        }
        for (source, entries) in sources {
            let mut numbers = Vec::new();
            let mut intervals = Vec::new();
            let mut unit: Option<String> = None;
            for (record, payload) in &entries {
                if kind == "sleep" || kind == "workout" {
                    if kind == "sleep"
                        && !payload
                            .get("category")
                            .and_then(Value::as_i64)
                            .is_some_and(|category| [1, 3, 4, 5].contains(&category))
                    {
                        continue;
                    }
                    let from = record.start_at.max(lower);
                    let to = record.end_at.min(upper);
                    if to > from {
                        intervals.push((from, to));
                    }
                    continue;
                }
                let Some(number) = payload
                    .get("value")
                    .and_then(Value::as_f64)
                    .filter(|number| number.is_finite() && *number >= 0.0)
                else {
                    continue;
                };
                let Some(record_unit) = payload.get("unit").and_then(Value::as_str) else {
                    continue;
                };
                if record_unit != expected_unit {
                    continue;
                }
                unit = Some(record_unit.to_owned());
                if cumulative && record.end_at > record.start_at {
                    let overlap = (i128::from(record.end_at.min(upper))
                        - i128::from(record.start_at.max(lower)))
                    .max(0);
                    if overlap > 0 {
                        numbers.push(
                            number
                                * (overlap as f64
                                    / (i128::from(record.end_at) - i128::from(record.start_at))
                                        as f64),
                        );
                    }
                } else if record.start_at >= lower && record.start_at < upper {
                    numbers.push(number);
                }
            }
            let included_count = if kind == "sleep" || kind == "workout" {
                intervals.len()
            } else {
                numbers.len()
            };
            let (result, algorithm) = if kind == "sleep" || kind == "workout" {
                intervals.sort_unstable();
                let mut merged: Vec<(i64, i64)> = Vec::new();
                for interval in intervals {
                    if let Some(last) = merged.last_mut().filter(|last| interval.0 <= last.1) {
                        last.1 = last.1.max(interval.1);
                    } else {
                        merged.push(interval);
                    }
                }
                unit = Some("seconds".into());
                (
                    if merged.is_empty() {
                        None
                    } else {
                        Some(
                            merged
                                .iter()
                                .map(|(from, to)| (to - from) as f64)
                                .sum::<f64>(),
                        )
                    },
                    "interval_union",
                )
            } else if numbers.is_empty() {
                (None, "missing")
            } else if cumulative {
                (Some(numbers.iter().sum::<f64>()), "interval_prorated_sum")
            } else {
                (
                    Some(
                        numbers
                            .iter()
                            .map(|number| number / numbers.len() as f64)
                            .sum::<f64>(),
                    ),
                    "sample_mean",
                )
            };
            let value_status = match result {
                Some(number) if number.is_finite() => "available",
                Some(_) => "numeric_overflow",
                None => "missing",
            };
            let result = result.filter(|number| number.is_finite());
            days.push(json!({"date":date.to_string(),"source":source,"value":result,"unit":unit,
                "sample_count":included_count,"source_record_count":entries.len(),"excluded_sample_count":entries.len()-included_count,
                "value_status":value_status,"algorithm":algorithm}));
        }
        date = next;
    }
    Ok(
        json!({"days":days,"combined_days":combined_days,"timezone":timezone.name(),"algorithm_version":ALGORITHM_VERSION,"source_policy":"separate_sources_no_cross_source_sum","computed_at":Utc::now().timestamp()}),
    )
}
