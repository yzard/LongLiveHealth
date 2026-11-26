use crate::{
    app::AppState,
    authentication::now,
    database::{Database, queries},
    error::AppError,
};
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Column, Row, TypeInfo, ValueRef};
use std::{
    io::{BufRead, Write},
    path::Path,
};
use tokio::io::AsyncWriteExt;

impl Database {
    pub async fn data_revision(&self, user_id: &str) -> Result<i64, AppError> {
        sqlx::query_scalar(queries::USER_DATA_REVISION)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)
    }
    pub async fn delete_report(
        &self,
        user_id: &str,
        report_id: &str,
        revision: i64,
    ) -> Result<(), AppError> {
        let report = self.report_summary(user_id, report_id).await?;
        if report.revision != revision {
            return Err(AppError::Conflict("Report changed; reload before deleting"));
        }
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let updated = sqlx::query(queries::UPDATE_REPORT)
            .bind(Option::<String>::None)
            .bind(user_id)
            .bind(report_id)
            .bind(revision)
            .execute(&mut *transaction)
            .await?;
        if updated.rows_affected() != 1 {
            return Err(AppError::Conflict("Report changed"));
        }
        let original = self.file(user_id, report_id).await?;
        for path in [
            original.relative_path,
            format!("derived/{user_id}/{report_id}"),
        ] {
            sqlx::query(queries::INSERT_CLEANUP)
                .bind(uuid::Uuid::new_v4().to_string())
                .bind(path)
                .bind(now()?)
                .execute(&mut *transaction)
                .await?;
        }
        // Queue only exports that existed at deletion time. A later export must survive this cleanup.
        for row in sqlx::query(queries::ALL_EXPORT_IDS)
            .bind(user_id)
            .fetch_all(&mut *transaction)
            .await?
        {
            let export_id: String = row.get("export_id");
            sqlx::query(queries::INSERT_CLEANUP)
                .bind(uuid::Uuid::new_v4().to_string())
                .bind(format!("exports/{user_id}/{export_id}.zip"))
                .bind(now()?)
                .execute(&mut *transaction)
                .await?;
        }
        sqlx::query(queries::TOMBSTONE_UPLOAD)
            .bind(user_id)
            .bind(report_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(queries::DELETE_FILE)
            .bind(user_id)
            .bind(report_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(queries::TOUCH_USER_DATA)
            .bind(user_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(queries::INVALIDATE_ANALYSES)
            .bind(user_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(queries::PURGE_FEEDBACK)
            .bind(user_id)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(queries::INVALIDATE_EXPORTS)
            .bind(user_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        self.reconcile_report_drafts().await?;
        Ok(())
    }
    pub async fn delete_account(&self, user_id: &str) -> Result<(), AppError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let username: String = sqlx::query_scalar(queries::USERNAME_BY_ID)
            .bind(user_id)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(AppError::NotFound)?;
        if username == "admin" {
            return Err(AppError::Forbidden);
        }
        for folder in ["raw", "derived", "tmp", "exports"] {
            sqlx::query(queries::INSERT_CLEANUP)
                .bind(uuid::Uuid::new_v4().to_string())
                .bind(format!("{folder}/{user_id}"))
                .bind(now()?)
                .execute(&mut *transaction)
                .await?;
        }
        sqlx::query(queries::DELETE_USER)
            .bind(user_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        self.reconcile_report_drafts().await?;
        Ok(())
    }
    pub async fn request_export(&self, user_id: &str) -> Result<String, AppError> {
        let export_id = uuid::Uuid::new_v4().to_string();
        sqlx::query(queries::INSERT_EXPORT)
            .bind(&export_id)
            .bind(user_id)
            .bind(now()?)
            .execute(&self.pool)
            .await?;
        Ok(export_id)
    }
    pub async fn exports(&self, user_id: &str) -> Result<Value, AppError> {
        let exports=sqlx::query(queries::EXPORT_LIST).bind(user_id).fetch_all(&self.pool).await?.into_iter().map(|row|json!({"export_id":row.get::<String,_>("export_id"),"status":row.get::<String,_>("status"),"error_code":row.get::<Option<String>,_>("error_code"),"created_at":row.get::<i64,_>("created_at")})).collect::<Vec<_>>();
        Ok(json!({"exports":exports}))
    }
    pub async fn export_ready(&self, user_id: &str, export_id: &str) -> Result<(), AppError> {
        let status: String = sqlx::query_scalar(queries::EXPORT_GET)
            .bind(user_id)
            .bind(export_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)?;
        if status != "ready" {
            return Err(AppError::Conflict("Export is not current and ready"));
        }
        Ok(())
    }
    pub async fn delete_export(&self, user_id: &str, export_id: &str) -> Result<(), AppError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let deleted = sqlx::query(queries::DELETE_EXPORT)
            .bind(user_id)
            .bind(export_id)
            .execute(&mut *transaction)
            .await?;
        if deleted.rows_affected() != 1 {
            return Err(AppError::NotFound);
        }
        sqlx::query(queries::INSERT_CLEANUP)
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(format!("exports/{user_id}/{export_id}.zip"))
            .bind(now()?)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }
}

pub async fn cleanup(state: &AppState) -> Result<(), AppError> {
    state.database.temporary_files.cleanup().await?;
    let _guard = state.file_mutation.lock().await;
    let rows = sqlx::query(queries::CLEANUP_LIST)
        .fetch_all(&state.database.pool)
        .await?;
    for row in rows {
        let path: String = row.get("relative_path");
        let components = path.split('/').collect::<Vec<_>>();
        if components.len() < 2
            || !["raw", "derived", "tmp", "exports"].contains(&components[0])
            || if components[0] == "raw" {
                !(crate::raw::valid_relative_path(&path)
                    || (components.len() == 2 && uuid::Uuid::parse_str(components[1]).is_ok()))
            } else {
                uuid::Uuid::parse_str(components[1]).is_err()
            }
            || components
                .iter()
                .any(|part| part.is_empty() || *part == ".." || *part == "." || part.contains('\\'))
        {
            return Err(AppError::Internal);
        }
        let absolute = state.config.data_dir.join(path);
        match tokio::fs::symlink_metadata(&absolute).await {
            Ok(metadata) if metadata.is_dir() => tokio::fs::remove_dir_all(&absolute).await?,
            Ok(_) => tokio::fs::remove_file(&absolute).await?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        sqlx::query(queries::CLEANUP_DONE)
            .bind(row.get::<String, _>("cleanup_id"))
            .execute(&state.database.pool)
            .await?;
    }
    Ok(())
}

pub async fn export_next(state: &AppState) -> Result<bool, AppError> {
    let Some(row) = sqlx::query(queries::CLAIM_EXPORT)
        .fetch_optional(&state.database.pool)
        .await?
    else {
        return Ok(false);
    };
    let user_id: String = row.get("user_id");
    let export_id: String = row.get("export_id");
    let result = build_export(state, &user_id, &export_id).await;
    let (status, error) = if result.is_ok() {
        ("ready", None)
    } else {
        ("failed", Some("export_failed"))
    };
    sqlx::query(queries::FINISH_EXPORT)
        .bind(status)
        .bind(error)
        .bind(&user_id)
        .bind(&export_id)
        .execute(&state.database.pool)
        .await?;
    Ok(true)
}

async fn build_export(state: &AppState, user_id: &str, export_id: &str) -> Result<(), AppError> {
    let guard = std::sync::Arc::new(state.file_mutation.clone().lock_owned().await);
    let scratch = state.database.temporary_files.reserve(
        state
            .config
            .data_dir
            .join("tmp")
            .join(user_id)
            .join(export_id),
    )?;
    tokio::fs::create_dir_all(scratch.path()).await?;
    let mut transaction = state.database.pool.begin().await?;
    let revision: i64 = sqlx::query_scalar(queries::USER_DATA_REVISION)
        .bind(user_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(AppError::NotFound)?;
    let mut table_counts = serde_json::Map::new();
    let mut table_columns = serde_json::Map::new();
    for (table, query) in queries::EXPORT_TABLES {
        let columns = sqlx::query(queries::EXPORT_COLUMNS)
            .bind(table)
            .fetch_all(&mut *transaction)
            .await?;
        table_columns.insert((*table).into(), json!(columns.into_iter().map(|r|json!({"name":r.get::<String,_>("name"),"sqlite_type":r.get::<String,_>("type"),"not_null":r.get::<i64,_>("notnull")!=0,"primary_key_position":r.get::<i64,_>("pk")})).collect::<Vec<_>>()));
        if *table == "observations" {
            table_columns.get_mut(*table).and_then(Value::as_array_mut).ok_or(AppError::Internal)?.push(
                json!({"name":"ocr_revision","sqlite_type":"INTEGER","not_null":false,"primary_key_position":0}));
        }
        let mut count = 0_u64;
        let mut output =
            tokio::fs::File::create(scratch.path().join(format!("{table}.jsonl"))).await?;
        let mut rows = sqlx::query(query).bind(user_id).fetch(&mut *transaction);
        while let Some(row) = rows.try_next().await? {
            count += 1;
            let bytes = state
                .database
                .cpu
                .run_background(move || {
                    let mut object = serde_json::Map::new();
                    for column in row.columns() {
                        let name = column.name();
                        let raw = row.try_get_raw(name)?;
                        let value = if raw.is_null() {
                            Value::Null
                        } else {
                            match raw.type_info().name() {
                                "INTEGER" => json!(row.try_get::<i64, _>(name)?),
                                "REAL" => json!(row.try_get::<f64, _>(name)?),
                                _ => json!(row.try_get::<String, _>(name)?),
                            }
                        };
                        object.insert(name.into(), value);
                    }
                    Ok(serde_json::to_vec(&object)?)
                })
                .await?;
            output.write_all(&bytes).await?;
            output.write_all(b"\n").await?;
        }
        output.sync_all().await?;
        table_counts.insert((*table).into(), json!(count));
    }
    transaction.commit().await?;
    let field_dictionary: Value =
        serde_json::from_str(include_str!("../archive/field_dictionary.json"))?;
    let manifest = json!({"field_dictionary":field_dictionary,"format":"longlivehealth-export","version":2,"database_schema_version":9,"table_counts":table_counts,"table_columns":table_columns,"data_revision":revision,"user_id":user_id,"created_at":now()?,
        "conversion_version":crate::laboratory::CONVERSION_VERSION,"metrics":crate::laboratory::metrics(),"tables":queries::EXPORT_TABLES.iter().map(|(name,_)|format!("{name}.jsonl")).collect::<Vec<_>>(),"raw_directory":"raw/","csv":"observations.csv",
        "notes":"JSONL is lossless. CSV formula-leading text is prefixed with an apostrophe. No passwords, sessions or provider secrets are exported."});
    tokio::fs::write(
        scratch.path().join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )
    .await?;
    let archive_lease = scratch.clone();
    let archive_guard = guard.clone();
    let raw = state.config.data_dir.clone();
    state
        .database
        .cpu
        .run_background(move || {
            let _guard = archive_guard;
            write_zip(archive_lease.path(), &raw)
        })
        .await?;
    let mut transaction = state.database.pool.begin_with("BEGIN IMMEDIATE").await?;
    let current: Option<i64> = sqlx::query_scalar(queries::USER_DATA_REVISION)
        .bind(user_id)
        .fetch_optional(&mut *transaction)
        .await?;
    let status: Option<String> = sqlx::query_scalar(queries::EXPORT_GET)
        .bind(user_id)
        .bind(export_id)
        .fetch_optional(&mut *transaction)
        .await?;
    if current != Some(revision) || status.as_deref() != Some("running") {
        return Err(AppError::Conflict("Archive changed while exporting"));
    }
    let target = state.config.data_dir.join("exports").join(user_id);
    tokio::fs::create_dir_all(&target).await?;
    tokio::fs::rename(
        scratch.path().join("archive.zip"),
        target.join(format!("{export_id}.zip")),
    )
    .await?;
    sqlx::query(queries::FINISH_EXPORT)
        .bind("ready")
        .bind(Option::<String>::None)
        .bind(user_id)
        .bind(export_id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(())
}

fn write_zip(directory: &Path, raw: &Path) -> Result<(), AppError> {
    let file = std::fs::File::create(directory.join("archive.zip"))?;
    let mut archive = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut members = serde_json::Map::new();
    for name in queries::EXPORT_TABLES
        .iter()
        .map(|(table, _)| format!("{table}.jsonl"))
    {
        archive
            .start_file(&name, options)
            .map_err(|_| AppError::Internal)?;
        let mut member = DigestMember::new(&mut archive);
        std::io::copy(
            &mut std::fs::File::open(directory.join(&name))?,
            &mut member,
        )?;
        members.insert(name, member.finish());
    }
    archive
        .start_file("observations.csv", options)
        .map_err(|_| AppError::Internal)?;
    let mut csv_member = DigestMember::new(&mut archive);
    csv_member.write_all(b"observation_id,revision,status,name,result,unit,sampled_at,standardized_result,standard_unit,result_status,original_reference,standardized_reference,reference_status,conversion_version\n")?;
    let custom_metrics = std::io::BufReader::new(std::fs::File::open(
        directory.join("custom_lab_metrics.jsonl"),
    )?)
    .lines()
    .map(|line| {
        Ok(serde_json::from_str::<crate::laboratory::LlhBloodTestItem>(
            &line?,
        )?)
    })
    .collect::<Result<Vec<_>, AppError>>()?;
    for line in
        std::io::BufReader::new(std::fs::File::open(directory.join("observations.jsonl"))?).lines()
    {
        let row: Value = serde_json::from_str(&line?)?;
        let payload: Value =
            serde_json::from_str(row["payload_json"].as_str().ok_or(AppError::Internal)?)?;
        let typed: crate::reports::ImportedBloodTestItem = serde_json::from_value(payload.clone())?;
        let custom = custom_metrics
            .iter()
            .find(|metric| Some(metric.metric_id.as_str()) == typed.metric_id.as_deref());
        let interpreted = crate::laboratory::interpret_with_custom(&typed, custom);
        let fields = [
            row["observation_id"].as_str().unwrap_or("").to_string(),
            row["current_revision"].to_string(),
            row["status"].as_str().unwrap_or("").to_string(),
            payload["raw_name"].as_str().unwrap_or("").to_string(),
            payload["raw_result"].as_str().unwrap_or("").to_string(),
            payload["raw_unit"].as_str().unwrap_or("").to_string(),
            payload["sampled_at"].as_str().unwrap_or("").to_string(),
            interpreted.result.display.unwrap_or_default(),
            interpreted.result.unit.unwrap_or_default(),
            interpreted.result.status.into(),
            payload["reference_range"]
                .as_str()
                .unwrap_or("")
                .to_string(),
            interpreted.reference.display.unwrap_or_default(),
            interpreted.reference.status.into(),
            crate::laboratory::CONVERSION_VERSION.into(),
        ];
        csv_member.write_all(
            format!(
                "{}\n",
                fields
                    .iter()
                    .map(|field| csv_cell(field))
                    .collect::<Vec<_>>()
                    .join(",")
            )
            .as_bytes(),
        )?;
    }
    members.insert("observations.csv".into(), csv_member.finish());
    // Archive each category once, stopping at the snapshot's last committed frame.
    let mut raw_members: std::collections::BTreeMap<String, Option<u64>> =
        std::collections::BTreeMap::new();
    for (table, path_key) in [
        ("raw_files", "relative_path"),
        ("health_originals", "raw_path"),
    ] {
        for line in std::io::BufReader::new(std::fs::File::open(
            directory.join(format!("{table}.jsonl")),
        )?)
        .lines()
        {
            let row: Value = serde_json::from_str(&line?)?;
            if table == "raw_files"
                && let Some(processing) = row["processing_path"].as_str()
            {
                let owner = row["user_id"].as_str().ok_or(AppError::Internal)?;
                let id = row["file_id"].as_str().ok_or(AppError::Internal)?;
                if uuid::Uuid::parse_str(owner).is_err()
                    || uuid::Uuid::parse_str(id).is_err()
                    || processing != format!("derived/{owner}/{id}/input.jpg")
                {
                    return Err(AppError::Internal);
                }
                archive
                    .start_file(processing, options)
                    .map_err(|_| AppError::Internal)?;
                let mut member = DigestMember::new(&mut archive);
                std::io::copy(&mut std::fs::File::open(raw.join(processing))?, &mut member)?;
                let digest = member.finish();
                if digest["sha256"] != row["processing_sha256"]
                    || members.insert(processing.into(), digest).is_some()
                {
                    return Err(AppError::Conflict(
                        "Processing copy differs from its stored digest",
                    ));
                }
            }
            let path = row[path_key].as_str().ok_or(AppError::Internal)?;
            if !crate::raw::valid_relative_path(path) {
                return Err(AppError::Internal);
            }
            let end = match (row["raw_offset"].as_u64(), row["raw_length"].as_u64()) {
                (Some(offset), Some(length)) => Some(
                    offset
                        .checked_add(8)
                        .and_then(|v| v.checked_add(length))
                        .ok_or(AppError::Internal)?,
                ),
                (None, None) => None,
                _ => return Err(AppError::Internal),
            };
            if let Some(previous) = raw_members.get_mut(path) {
                match (*previous, end) {
                    (Some(a), Some(b)) => *previous = Some(a.max(b)),
                    _ => return Err(AppError::Internal),
                }
            } else {
                raw_members.insert(path.to_owned(), end);
            }
        }
    }
    for (path, end) in raw_members {
        archive
            .start_file(&path, options)
            .map_err(|_| AppError::Internal)?;
        let mut member = DigestMember::new(&mut archive);
        let file = std::fs::File::open(raw.join(&path))?;
        if let Some(end) = end {
            let count = std::io::copy(&mut std::io::Read::take(file, end), &mut member)?;
            if count != end {
                return Err(AppError::Conflict(
                    "Raw archive is shorter than its snapshot",
                ));
            }
        } else {
            std::io::copy(&mut std::io::BufReader::new(file), &mut member)?;
        }
        if members.insert(path, member.finish()).is_some() {
            return Err(AppError::Internal);
        }
    }
    let mut manifest: Value =
        serde_json::from_reader(std::fs::File::open(directory.join("manifest.json"))?)?;
    manifest["members"] = Value::Object(members);
    manifest["integrity"] = json!({"algorithm":"sha256","scope":"all_members_except_manifest","authenticity":"unsigned"});
    archive
        .start_file("manifest.json", options)
        .map_err(|_| AppError::Internal)?;
    serde_json::to_writer_pretty(&mut archive, &manifest)?;
    archive
        .finish()
        .map_err(|_| AppError::Internal)?
        .sync_all()?;
    Ok(())
}

pub fn csv_cell(text: &str) -> String {
    let protected = if text.trim_start().starts_with(['=', '+', '-', '@']) {
        format!("'{text}")
    } else {
        text.to_string()
    };
    format!("\"{}\"", protected.replace('"', "\"\""))
}

struct DigestMember<'a, W: Write> {
    writer: &'a mut W,
    digest: Sha256,
    bytes: u64,
}
impl<'a, W: Write> DigestMember<'a, W> {
    fn new(writer: &'a mut W) -> Self {
        Self {
            writer,
            digest: Sha256::new(),
            bytes: 0,
        }
    }
    fn finish(self) -> Value {
        json!({"sha256":format!("{:x}",self.digest.finalize()),"byte_count":self.bytes})
    }
}
impl<W: Write> Write for DigestMember<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let count = self.writer.write(bytes)?;
        self.digest.update(&bytes[..count]);
        self.bytes += count as u64;
        Ok(count)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.writer.flush()
    }
}

impl Database {
    pub async fn index_heart_samples(&self) -> Result<usize, AppError> {
        self.index_sample_projections(queries::HEART_SAMPLE_REINDEX, |payload| {
            crate::health_batch::heart_samples(payload)
                .map(|samples| json!({"quantity_samples": samples}))
        })
        .await
    }

    pub async fn index_recovery_hrv(&self) -> Result<usize, AppError> {
        self.index_sample_projections(
            queries::RECOVERY_HRV_REINDEX,
            crate::recovery_hrv::projection,
        )
        .await
    }

    async fn index_sample_projections(
        &self,
        query: &str,
        project: fn(&Value) -> Option<Value>,
    ) -> Result<usize, AppError> {
        let rows = sqlx::query(query).fetch_all(&self.pool).await?;
        let mut updated = 0;
        for (index, chunk) in rows.chunks(100).enumerate() {
            let mut prepared = Vec::new();
            for row in chunk {
                let raw = crate::health_archive::Location::from_row(row)?
                    .read(&self.data_dir)
                    .await?;
                let original: Value = serde_json::from_slice(&raw)?;
                let Some(fields) = project(&original["payload"]) else {
                    continue;
                };
                let previous: String = row.get("payload_json");
                let mut projection: Value = serde_json::from_str(&previous)?;
                projection["payload"]
                    .as_object_mut()
                    .ok_or(AppError::Internal)?
                    .extend(fields.as_object().ok_or(AppError::Internal)?.clone());
                prepared.push((row, previous, serde_json::to_string(&projection)?));
            }
            // Read originals outside the short transaction; commit at most 100 projections.
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            for (row, previous, projection) in prepared {
                let changed = sqlx::query(queries::UPDATE_HEALTH_SAMPLE_PROJECTION)
                    .bind(projection)
                    .bind(row.get::<String, _>("user_id"))
                    .bind(row.get::<String, _>("platform"))
                    .bind(row.get::<String, _>("source_id"))
                    .bind(row.get::<String, _>("record_id"))
                    .bind(row.get::<String, _>("raw_id"))
                    .bind(previous)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected() as usize;
                if changed > 0 {
                    sqlx::query(queries::TOUCH_USER_DATA)
                        .bind(row.get::<String, _>("user_id"))
                        .execute(&mut *tx)
                        .await?;
                    updated += changed;
                }
            }
            tx.commit().await?;
            if index % 10 == 0 {
                tracing::info!(
                    updated,
                    remaining = rows.len().saturating_sub((index + 1) * 100),
                    "Health sample projections indexed"
                );
            }
        }
        Ok(updated)
    }
}

impl Database {
    pub async fn index_apple_quantities(&self) -> Result<Value, AppError> {
        let mut cursor = 0i64;
        let mut updated = 0u64;
        let mut counts = std::collections::BTreeMap::<String, (u64, u64)>::new();
        loop {
            let rows = sqlx::query(queries::APPLE_QUANTITY_REINDEX)
                .bind(cursor)
                .fetch_all(&self.pool)
                .await?;
            if rows.is_empty() {
                break;
            }
            let mut prepared = Vec::new();
            for row in rows {
                cursor = row.get("archive_row");
                let kind: String = row.get("record_type");
                let bytes = crate::health_archive::Location::from_row(&row)?
                    .read(&self.data_dir)
                    .await?;
                let original: Value = serde_json::from_slice(&bytes)?;
                let Some(fields) = crate::apple_health::projection(&kind, &original["payload"])
                else {
                    counts.entry(kind).or_default().1 += 1;
                    continue;
                };
                let previous: String = row.get("payload_json");
                let mut projection: Value = serde_json::from_str(&previous)?;
                projection["payload"]
                    .as_object_mut()
                    .ok_or(AppError::Internal)?
                    .extend(fields.as_object().ok_or(AppError::Internal)?.clone());
                prepared.push((row, previous, serde_json::to_string(&projection)?));
            }
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            let mut users = std::collections::BTreeSet::new();
            for (row, previous, projection) in prepared {
                let user: String = row.get("user_id");
                let n = sqlx::query(queries::UPDATE_HEALTH_SAMPLE_PROJECTION)
                    .bind(projection)
                    .bind(&user)
                    .bind(row.get::<String, _>("platform"))
                    .bind(row.get::<String, _>("source_id"))
                    .bind(row.get::<String, _>("record_id"))
                    .bind(row.get::<String, _>("raw_id"))
                    .bind(previous)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
                if n > 0 {
                    users.insert(user);
                    counts.entry(row.get("record_type")).or_default().0 += n;
                    updated += n;
                }
            }
            for user in users {
                sqlx::query(queries::TOUCH_USER_DATA)
                    .bind(user)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
            if updated % 10000 < 500 {
                tracing::info!(updated, "Apple Health quantity projections indexed");
            }
        }
        Ok(json!({"updated":updated,"types":counts}))
    }
}

impl Database {
    pub async fn index_component_projections(&self) -> Result<Value, AppError> {
        let mut cursor = 0i64;
        let mut counts = std::collections::BTreeMap::<String, (u64, u64)>::new();
        loop {
            let rows = sqlx::query(queries::COMPONENT_REINDEX)
                .bind(cursor)
                .fetch_all(&self.pool)
                .await?;
            if rows.is_empty() {
                break;
            }
            let mut prepared = Vec::new();
            for row in rows {
                cursor = row.get("archive_row");
                let kind: String = row.get("record_type");
                let start: i64 = row.get("start_at");
                let end: i64 = row.get("end_at");
                let previous: String = row.get("payload_json");
                let stored: Value = serde_json::from_str(&previous)?;
                let original = if kind.starts_with("HKCategory") || kind == "mindful_session" {
                    stored.clone()
                } else {
                    let bytes = crate::health_archive::Location::from_row(&row)?
                        .read(&self.data_dir)
                        .await?;
                    serde_json::from_slice(&bytes)?
                };
                let compute_kind = kind.clone();
                let samples = self
                    .cpu
                    .run(move || {
                        Ok(crate::wellness::component_projection::project(
                            &compute_kind,
                            &original["payload"],
                            start as f64,
                            end as f64,
                        ))
                    })
                    .await?;
                if samples.as_array().is_none_or(|v| v.is_empty()) {
                    counts.entry(kind).or_default().1 += 1;
                    continue;
                }
                let mut projection = stored;
                projection["payload"]["chart_components"] = samples;
                if let Some(at) =
                    crate::wellness::component_projection::timestamp(&kind, &projection["payload"])
                {
                    projection["payload"]["chart_at"] = json!(at);
                }
                prepared.push((row, previous, serde_json::to_string(&projection)?));
            }
            let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
            let mut users = std::collections::BTreeSet::new();
            for (row, previous, projection) in prepared {
                let user: String = row.get("user_id");
                let n = sqlx::query(queries::UPDATE_HEALTH_SAMPLE_PROJECTION)
                    .bind(projection)
                    .bind(&user)
                    .bind(row.get::<String, _>("platform"))
                    .bind(row.get::<String, _>("source_id"))
                    .bind(row.get::<String, _>("record_id"))
                    .bind(row.get::<String, _>("raw_id"))
                    .bind(previous)
                    .execute(&mut *tx)
                    .await?
                    .rows_affected();
                if n > 0 {
                    users.insert(user);
                    counts.entry(row.get("record_type")).or_default().0 += n;
                }
            }
            for user in users {
                sqlx::query(queries::TOUCH_USER_DATA)
                    .bind(user)
                    .execute(&mut *tx)
                    .await?;
            }
            tx.commit().await?;
        }
        Ok(json!({"counts":counts}))
    }
}
