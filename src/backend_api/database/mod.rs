mod accounts;
mod drafts;
pub(crate) mod queries;

use crate::{
    error::AppError,
    models::{ArchivedFile, Job, ListRequest, User},
};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone)]
pub struct Database {
    pub(crate) pool: SqlitePool,
    pub(crate) data_dir: PathBuf,
    pub(crate) cpu: crate::execution::CpuExecutor,
    pub(crate) temporary_files: crate::temporary::TemporaryFiles,
}

#[derive(sqlx::FromRow)]
pub struct Credentials {
    pub user_id: String,
    pub username: String,
    pub password_hash: String,
    pub credential_version: i64,
    pub must_change_password: bool,
}

pub(crate) async fn advance_revision_and_invalidate_exports(
    connection: &mut sqlx::SqliteConnection,
    user: &str,
) -> Result<(), AppError> {
    sqlx::query(queries::TOUCH_USER_DATA)
        .bind(user)
        .execute(&mut *connection)
        .await?;
    sqlx::query(queries::INVALIDATE_EXPORTS)
        .bind(user)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

pub(crate) async fn read_data_revision<'a>(
    executor: impl sqlx::SqliteExecutor<'a>,
    user_id: &str,
) -> Result<Option<i64>, AppError> {
    Ok(sqlx::query_scalar(queries::USER_DATA_REVISION)
        .bind(user_id)
        .fetch_optional(executor)
        .await?)
}

async fn stored_version(path: &Path) -> Result<i64, AppError> {
    use sqlx::Connection;
    if !tokio::fs::try_exists(path).await? {
        return Ok(0);
    }
    // A closed database without a WAL needs no journal sidecars for a version read.
    // An existing WAL can contain a newer committed version than the main header.
    let wal = path.with_extension("sqlite-wal");
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .immutable(!tokio::fs::try_exists(wal).await?);
    let mut connection = sqlx::SqliteConnection::connect_with(&options).await?;
    let version = sqlx::query_scalar(queries::SCHEMA_VERSION)
        .fetch_one(&mut connection)
        .await?;
    connection.close().await?;
    Ok(version)
}

impl Database {
    pub async fn open(directory: &Path) -> Result<Self, AppError> {
        let main_path = directory.join("database.sqlite");
        let draft_path = directory.join("draft.sqlite");
        if !matches!(stored_version(&main_path).await?, 0 | 8 | 9) {
            return Err(AppError::Conflict(
                "Run the offline storage migration before starting this server",
            ));
        }
        if !matches!(stored_version(&draft_path).await?, 0..=3) {
            return Err(AppError::Conflict(
                "Unsupported report draft database version",
            ));
        }
        tokio::fs::create_dir_all(directory).await?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tokio::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).await?;
        }
        drafts::initialize(&draft_path).await?;
        let draft_path = draft_path.to_string_lossy().into_owned();
        let options = SqliteConnectOptions::new()
            .filename(main_path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .after_connect(move |connection, _| {
                let path = draft_path.clone();
                Box::pin(async move {
                    sqlx::query(queries::ATTACH_DRAFTS)
                        .bind(path)
                        .execute(&mut *connection)
                        .await?;
                    sqlx::query(queries::REVIEW_OBSERVATIONS_VIEW)
                        .execute(&mut *connection)
                        .await?;
                    Ok(())
                })
            })
            .connect_with(options)
            .await?;
        let mut transaction = pool.begin_with("BEGIN IMMEDIATE").await?;
        let version: i64 = sqlx::query_scalar(queries::SCHEMA_VERSION)
            .fetch_one(&mut *transaction)
            .await?;
        if !matches!(version, 0 | 8 | 9) {
            return Err(AppError::Conflict(
                "Run the offline storage migration before starting this server",
            ));
        }
        if version == 0 {
            sqlx::raw_sql(include_str!("schema.sql"))
                .execute(&mut *transaction)
                .await?;
        } else {
            sqlx::query(queries::CREATE_CUSTOM_LAB_METRICS)
                .execute(&mut *transaction)
                .await?;
        }
        if version == 8 {
            sqlx::raw_sql(include_str!("report_submission_migration.sql"))
                .execute(&mut *transaction)
                .await?;
            sqlx::query(queries::REVIEW_OBSERVATIONS_VIEW)
                .execute(&mut *transaction)
                .await?;
        }
        sqlx::raw_sql(include_str!("lab_metric_schema.sql"))
            .execute(&mut *transaction)
            .await?;
        sqlx::query(queries::CREATE_REPORT_ANALYSIS_REQUESTS)
            .execute(&mut *transaction)
            .await?;
        sqlx::raw_sql(include_str!("rescan_schema.sql"))
            .execute(&mut *transaction)
            .await?;
        sqlx::query(queries::SET_SCHEMA_VERSION)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        for folder in ["tmp", "raw"] {
            tokio::fs::create_dir_all(directory.join(folder)).await?;
        }
        let database = Self {
            pool,
            data_dir: directory.to_owned(),
            cpu: crate::execution::CpuExecutor::new(2)?,
            temporary_files: crate::temporary::TemporaryFiles::new(directory.join("tmp")),
        };
        database.reconcile_report_drafts().await?;
        crate::lab_metric_metadata::register_existing_report_aliases(&database).await?;
        Ok(database)
    }

    pub async fn close(&self) {
        self.cpu.shutdown().await;
        self.pool.close().await;
    }

    pub async fn create_user(
        &self,
        username: &str,
        password_hash: &str,
        now: i64,
    ) -> Result<User, AppError> {
        let user = User {
            user_id: uuid::Uuid::new_v4().to_string(),
            username: username.to_owned(),
            is_admin: username == "admin",
            must_change_password: false,
        };
        let inserted = sqlx::query(queries::CREATE_USER)
            .bind(&user.user_id)
            .bind(username)
            .bind(password_hash)
            .bind(now)
            .execute(&self.pool)
            .await;
        match inserted {
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(AppError::Conflict("Username already exists"));
            }
            outcome => {
                outcome?;
            }
        }
        Ok(user)
    }

    pub async fn credentials(&self, username: &str) -> Result<Option<Credentials>, AppError> {
        Ok(sqlx::query_as(queries::CREDENTIALS)
            .bind(username)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn enable_user(&self, username: &str, password_hash: &str) -> Result<(), AppError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let user_id: String = sqlx::query_scalar(queries::ENABLE_USER)
            .bind(password_hash)
            .bind(username)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(AppError::NotFound)?;
        sqlx::query(queries::REVOKE_USER_SESSIONS)
            .bind(user_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    pub async fn change_credentials(
        &self,
        username: &str,
        password_hash: Option<&str>,
    ) -> Result<(), AppError> {
        if username == "admin" && password_hash.is_none() {
            return Err(AppError::Forbidden);
        }
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let user_id: Option<String> = if let Some(password_hash) = password_hash {
            sqlx::query_scalar(queries::RESET_PASSWORD)
                .bind(password_hash)
                .bind(username)
                .fetch_optional(&mut *transaction)
                .await?
        } else {
            sqlx::query_scalar(queries::DISABLE_USER)
                .bind(username)
                .fetch_optional(&mut *transaction)
                .await?
        };
        let user_id = user_id.ok_or(AppError::NotFound)?;
        sqlx::query(queries::REVOKE_USER_SESSIONS)
            .bind(user_id)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    pub async fn reserve_login(
        &self,
        username_hash: &str,
        now: i64,
        window: i64,
        maximum: i64,
    ) -> Result<(), AppError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(queries::EXPIRE_LOGIN_WINDOWS)
            .bind(now - window)
            .execute(&mut *transaction)
            .await?;
        let attempts: i64 = sqlx::query_scalar(queries::RESERVE_LOGIN)
            .bind(username_hash)
            .bind(now)
            .fetch_one(&mut *transaction)
            .await?;
        transaction.commit().await?;
        if attempts > maximum {
            return Err(AppError::RateLimited);
        }
        Ok(())
    }

    pub async fn create_session(
        &self,
        token_hash: &str,
        expires_at: i64,
        refresh: Option<(&str, i64)>,
        credentials: &Credentials,
        now: i64,
    ) -> Result<(), AppError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(queries::EXPIRE_SESSIONS)
            .bind(now)
            .execute(&mut *transaction)
            .await?;
        let created = sqlx::query(queries::CREATE_SESSION)
            .bind(token_hash)
            .bind(expires_at)
            .bind(refresh.map(|value| value.0))
            .bind(refresh.map(|value| value.1))
            .bind(&credentials.user_id)
            .bind(credentials.credential_version)
            .execute(&mut *transaction)
            .await?;
        if created.rows_affected() != 1 {
            return Err(AppError::Unauthorized);
        }
        transaction.commit().await?;
        Ok(())
    }

    pub async fn session_user(&self, token_hash: &str, now: i64) -> Result<User, AppError> {
        sqlx::query_as(queries::SESSION_USER)
            .bind(token_hash)
            .bind(now)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::Unauthorized)
    }

    pub async fn rotate_session(
        &self,
        previous: &str,
        next: &str,
        token: &str,
        expires: i64,
        refresh_expires: i64,
        now: i64,
    ) -> Result<User, AppError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let (current_token, current_refresh): (String, String) =
            sqlx::query_as(queries::REFRESH_SESSION)
                .bind(previous)
                .bind(now)
                .fetch_optional(&mut *transaction)
                .await?
                .ok_or(AppError::Unauthorized)?;
        if current_refresh == previous {
            sqlx::query(queries::ROTATE_SESSION)
                .bind(now)
                .bind(token)
                .bind(expires)
                .bind(next)
                .bind(refresh_expires)
                .bind(&current_token)
                .execute(&mut *transaction)
                .await?;
        } else if current_refresh != next || current_token != token {
            // A consumed refresh credential with a different successor indicates replay.
            sqlx::query(queries::REVOKE_SESSION)
                .bind(&current_token)
                .execute(&mut *transaction)
                .await?;
            transaction.commit().await?;
            return Err(AppError::Unauthorized);
        }
        sqlx::query(queries::RENEW_SESSION_EXPIRY)
            .bind(expires)
            .bind(refresh_expires)
            .bind(token)
            .execute(&mut *transaction)
            .await?;
        let user = sqlx::query_as(queries::SESSION_USER)
            .bind(token)
            .bind(now)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or(AppError::Unauthorized)?;
        transaction.commit().await?;
        Ok(user)
    }

    pub async fn revoke_refresh_session(&self, hash: &str) -> Result<(), AppError> {
        sqlx::query(queries::REVOKE_REFRESH_SESSION)
            .bind(hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn revoke_session(&self, token_hash: &str) -> Result<(), AppError> {
        sqlx::query(queries::REVOKE_SESSION)
            .bind(token_hash)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn file_by_upload(
        &self,
        user_id: &str,
        upload_id: &str,
    ) -> Result<Option<ArchivedFile>, AppError> {
        Ok(sqlx::query_as(queries::FILE_BY_UPLOAD)
            .bind(user_id)
            .bind(upload_id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn file(&self, user_id: &str, file_id: &str) -> Result<ArchivedFile, AppError> {
        sqlx::query_as(queries::FILE_BY_ID)
            .bind(user_id)
            .bind(file_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)
    }

    pub(crate) async fn open_original(
        &self,
        file_mutation: &tokio::sync::Mutex<()>,
        user: &str,
        id: &str,
    ) -> Result<(String, tokio::fs::File), AppError> {
        let _guard = file_mutation.lock().await;
        let file = self.file(user, id).await?;
        let reader = tokio::fs::File::open(self.data_dir.join(file.relative_path)).await?;
        Ok((file.content_type, reader))
    }

    pub async fn archive_file(&self, user_id: &str, file: &ArchivedFile) -> Result<Job, AppError> {
        let job_id = uuid::Uuid::new_v4().to_string();
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let deleted: i64 = sqlx::query_scalar(queries::UPLOAD_DELETED)
            .bind(user_id)
            .bind(&file.upload_id)
            .fetch_one(&mut *transaction)
            .await?;
        if deleted != 0 {
            return Err(AppError::Conflict(
                "This upload was deleted; import explicitly as a new document",
            ));
        }
        sqlx::query(queries::INSERT_FILE)
            .bind(&file.file_id)
            .bind(user_id)
            .bind(&file.upload_id)
            .bind(&file.relative_path)
            .bind(&file.processing_path)
            .bind(&file.processing_sha256)
            .bind(&file.original_name)
            .bind(&file.content_type)
            .bind(&file.sha256)
            .bind(file.byte_count)
            .bind(file.page_count)
            .bind(file.created_at)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(queries::INSERT_JOB)
            .bind(&job_id)
            .bind(user_id)
            .bind(&file.file_id)
            .bind(file.created_at)
            .execute(&mut *transaction)
            .await?;
        sqlx::query(queries::INSERT_REPORT)
            .bind(&file.file_id)
            .bind(user_id)
            .bind(&file.file_id)
            .bind(file.created_at)
            .execute(&mut *transaction)
            .await?;
        advance_revision_and_invalidate_exports(&mut transaction, user_id).await?;
        transaction.commit().await?;
        Ok(Job {
            job_id,
            file_id: file.file_id.clone(),
            kind: "document_extract".into(),
            status: "queued".into(),
            attempt_count: 0,
            error_code: None,
            created_at: file.created_at,
        })
    }

    pub async fn files(
        &self,
        user_id: &str,
        request: &ListRequest,
    ) -> Result<Vec<ArchivedFile>, AppError> {
        request.validate()?;
        Ok(sqlx::query_as(queries::LIST_FILES)
            .bind(user_id)
            .bind(&request.after_id)
            .bind(&request.after_id)
            .bind(request.limit)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn job(&self, user_id: &str, job_id: &str) -> Result<Job, AppError> {
        sqlx::query_as(queries::JOB_BY_ID)
            .bind(user_id)
            .bind(job_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)
    }

    pub async fn job_by_file(&self, user_id: &str, file_id: &str) -> Result<Job, AppError> {
        sqlx::query_as(queries::JOB_BY_FILE)
            .bind(user_id)
            .bind(file_id)
            .fetch_optional(&self.pool)
            .await?
            .ok_or(AppError::NotFound)
    }

    pub async fn jobs(&self, user_id: &str, request: &ListRequest) -> Result<Vec<Job>, AppError> {
        request.validate()?;
        Ok(sqlx::query_as(queries::LIST_JOBS)
            .bind(user_id)
            .bind(&request.after_id)
            .bind(&request.after_id)
            .bind(request.limit)
            .fetch_all(&self.pool)
            .await?)
    }
}

#[cfg(test)]
mod original_download_tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn downloading_during_relocation_waits_for_the_new_name_and_pins_the_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let db = Database::open(directory.path()).await.unwrap();
        let user = db.create_user("fixture", "disabled", 1).await.unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let file = ArchivedFile {
            file_id: id.clone(),
            upload_id: id.clone(),
            original_name: "image.png".into(),
            relative_path: "old".into(),
            processing_path: None,
            processing_sha256: None,
            content_type: "image/png".into(),
            sha256: "0".repeat(64),
            byte_count: 5,
            page_count: 1,
            created_at: 1,
        };
        db.archive_file(&user.user_id, &file).await.unwrap();
        let path = directory.path().join("new");
        std::fs::write(&path, b"bytes").unwrap();
        let mutex = tokio::sync::Mutex::new(());
        let guard = mutex.lock().await;
        let download = db.open_original(&mutex, &user.user_id, &id);
        tokio::pin!(download);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut download)
                .await
                .is_err()
        );
        sqlx::query(queries::RELOCATE_ORIGINAL)
            .bind("new")
            .bind(&user.user_id)
            .bind(id.as_str())
            .execute(&db.pool)
            .await
            .unwrap();
        drop(guard);
        let (mime, mut reader) = download.await.unwrap();
        std::fs::remove_file(path).unwrap();
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await.unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(&bytes, b"bytes");
    }
}

#[cfg(test)]
mod version_preflight_tests {
    use super::*;
    use sqlx::Connection;

    #[tokio::test]
    async fn unsupported_pairs_leave_closed_files_and_directory_inventory_unchanged() {
        for (main, draft) in [(99, 1), (8, 99), (99, 0)] {
            let directory = tempfile::tempdir().unwrap();
            let mut snapshots = Vec::new();
            for (name, version) in [("database.sqlite", main), ("draft.sqlite", draft)] {
                let path = directory.path().join(name);
                if version == 0 {
                    continue;
                }
                let mut db = sqlx::SqliteConnection::connect_with(
                    &SqliteConnectOptions::new()
                        .filename(&path)
                        .create_if_missing(true),
                )
                .await
                .unwrap();
                sqlx::query(&format!("PRAGMA user_version={version}"))
                    .execute(&mut db)
                    .await
                    .unwrap();
                db.close().await.unwrap();
                snapshots.push((path.clone(), std::fs::read(path).unwrap()));
            }
            assert!(matches!(
                Database::open(directory.path()).await,
                Err(AppError::Conflict(_))
            ));
            assert_eq!(
                std::fs::read_dir(directory.path()).unwrap().count(),
                snapshots.len()
            );
            for (path, expected) in snapshots {
                assert_eq!(std::fs::read(path).unwrap(), expected);
            }
        }
    }
}
