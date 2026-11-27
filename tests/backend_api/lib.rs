use longlivehealth::reports::ReportResultStatus;
mod accounts;
mod analysis;
mod app;
mod authentication;
mod chart;
mod cli;
mod combined_chart;
mod config;
mod database;
mod documents;
#[path = "main.rs"]
mod entrypoint;
mod error;
mod execution;
mod files;
mod health;
mod health_batch;
mod health_connect;
mod insight_history;
mod insights;
mod interface_language;
mod jobs;
mod laboratory;
mod lifecycle;
mod maintenance;
mod metric_history;
mod middleware;
mod mobile_contract;
mod models;
mod ocr;
mod provider;
mod raw;
mod reports;
mod routes;
mod sources;
mod temporary;
mod transport;
mod webgui;
mod worker;

pub fn observation_payload() -> longlivehealth::reports::ImportedBloodTestItem {
    serde_json::from_value(json!({"raw_name":"LDL Cholesterol","raw_result":"120","raw_unit":"mg/dL","reference_range":"<100","report_flag":"H",
        "sampled_at":"2026-08-01","metric_id":"ldl_cholesterol","source":{"page":1,"quote":"LDL Cholesterol 120 mg/dL","bounding_box":null},"notes":null})).unwrap()
}

pub async fn archive(state: &AppState, username: &str) -> String {
    let token = token(state, username).await;
    let (status, response) = upload(
        &longlivehealth::app::create_application(state.clone()),
        &token,
        &uuid::Uuid::new_v4().to_string(),
        &png(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{response}");
    response["file"]["file_id"].as_str().unwrap().into()
}

pub async fn submit(state: &AppState, user_id: &str, report_id: &str) -> String {
    let report = state
        .database
        .report_summary(user_id, report_id)
        .await
        .unwrap();
    let response = state
        .database
        .submit_report_changes(
            user_id,
            longlivehealth::reports::ReportSubmission {
                report_id: report_id.into(),
                expected_revision: report.revision,
                context: None,
                observations: vec![longlivehealth::reports::ReportResultChange {
                    observation_id: None,
                    expected_revision: None,
                    status: ReportResultStatus::Submitted,
                    payload: observation_payload(),
                }],
            },
            false,
            None,
        )
        .await
        .unwrap();
    response["observations"][0]["observation_id"]
        .as_str()
        .unwrap()
        .into()
}

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use longlivehealth::{
    app::AppState,
    authentication::hash_password,
    config::{Config, TEMPLATE},
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

pub async fn fixture() -> (TempDir, AppState) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("config.toml");
    std::fs::write(&path, configured_template()).unwrap();
    let config = Config::load(directory.path()).unwrap();
    let state = AppState::open(config).await.unwrap();
    (directory, state)
}

pub async fn seed_legacy_submitted_observation(
    directory: &TempDir,
    user_id: &str,
    report_id: &str,
    source: Option<&str>,
    payload: &longlivehealth::reports::ImportedBloodTestItem,
) {
    let pool = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new()
            .filename(directory.path().join("database.sqlite")),
    )
    .await
    .unwrap();
    let mut transaction = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO observations (observation_id,user_id,report_id,current_revision,status,payload_json) VALUES (?,?,?,1,'submitted',?)")
        .bind(uuid::Uuid::new_v4().to_string())
        .bind(user_id)
        .bind(report_id)
        .bind(serde_json::to_string(payload).unwrap())
        .execute(&mut *transaction)
        .await
        .unwrap();
    sqlx::query("UPDATE reports SET revision=revision+1, context_json=CASE WHEN ?1 IS NULL THEN context_json ELSE json_set(context_json,'$.source_name',?1) END WHERE user_id=?2 AND report_id=?3")
        .bind(source)
        .bind(user_id)
        .bind(report_id)
        .execute(&mut *transaction)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    pool.close().await;
}

pub fn configured_template() -> String {
    TEMPLATE
        .replace("analysis_enabled = true", "analysis_enabled = false")
        .replacen(
            "api_key = \"\"",
            "api_key = \"synthetic-ocr-service-key-123456789\"",
            1,
        )
}

pub async fn connect_platform(
    database: &longlivehealth::database::Database,
    user: &str,
    platform: &str,
) -> longlivehealth::health::Connection {
    database
        .create_connection(
            user,
            longlivehealth::health::ConnectionRequest {
                platform: platform.into(),
                installation_id: uuid::Uuid::new_v4().to_string(),
            },
        )
        .await
        .unwrap()
}

pub async fn add_user(state: &AppState, username: &str) -> longlivehealth::models::User {
    let hash = hash_password("correct-password-123".into()).await.unwrap();
    state
        .database
        .create_user(username, &hash, 1)
        .await
        .unwrap()
}

pub async fn request(
    router: &Router,
    path: &str,
    token: Option<&str>,
    payload: Value,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    let response = router
        .clone()
        .oneshot(builder.body(Body::from(payload.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({"text":String::from_utf8_lossy(&bytes)})),
    )
}

pub async fn token(state: &AppState, username: &str) -> String {
    longlivehealth::authentication::login(
        state,
        longlivehealth::models::LoginRequest {
            username: username.into(),
            password: "correct-password-123".into(),
        },
    )
    .await
    .unwrap()
    .token
}

pub fn png() -> Vec<u8> {
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .unwrap();
    encoded.into_inner()
}

pub async fn upload(
    router: &Router,
    token: &str,
    upload_id: &str,
    content: &[u8],
) -> (StatusCode, Value) {
    let mut payload = b"--boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"report.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
    payload.extend_from_slice(content);
    payload.extend_from_slice(b"\r\n--boundary--\r\n");
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/files/upload")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "multipart/form-data; boundary=boundary")
                .header("x-upload-id", upload_id)
                .body(Body::from(payload))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({"text":String::from_utf8_lossy(&bytes)})),
    )
}

mod wellness;

mod client_download;

mod recovery_hrv;

mod apple_health;

mod reference_guides;

mod browse_catalog;
