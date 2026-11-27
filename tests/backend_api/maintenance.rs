use crate::{add_user, archive, fixture, submit};
use longlivehealth::reports::ReportResultStatus;
use std::io::Read;

#[tokio::test]
async fn export_contains_raw_and_revisions_without_credentials_and_delete_cleans_them() {
    let (_directory, state) = fixture().await;
    let user = add_user(&state, "alice").await;
    let report = archive(&state, "alice").await;
    submit(&state, &user.user_id, &report).await;
    state
        .database
        .submit_report_changes(
            &user.user_id,
            longlivehealth::reports::ReportSubmission {
                report_id: report.clone(),
                expected_revision: 2,
                context: None,
                observations: vec![longlivehealth::reports::ReportResultChange {
                    observation_id: None,
                    expected_revision: None,
                    status: ReportResultStatus::Pending,
                    payload: crate::observation_payload(),
                }],
            },
            false,
            None,
        )
        .await
        .unwrap();
    additional_sources(&state, &user.user_id).await;
    // Historical research outputs remain exportable after their calculator is retired.
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        state.config.data_dir.join("database.sqlite").display()
    ))
    .await
    .unwrap();
    sqlx::query("INSERT INTO derived_results (result_id,user_id,kind,algorithm_version,input_revision,parameters_json,input_json,output_json,created_at) VALUES ('archived-result',?,'behavior_association','retired',0,'{}','{}','{}',0)")
        .bind(&user.user_id).execute(&pool).await.unwrap();
    let named = format!("reported:{}", "1".repeat(64));
    sqlx::query("INSERT INTO lab_metric_aliases(user_id,metric_id,display_name) VALUES (?,?,?)")
        .bind(&user.user_id)
        .bind(&named)
        .bind("Renamed item")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO named_report_metrics(user_id,metric_id,printed_name,standard_unit,loinc_code) VALUES (?,?,?,?,?)")
        .bind(&user.user_id).bind(&named).bind("Printed item").bind("").bind("50560-2").execute(&pool).await.unwrap();
    let drafts = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        state.config.data_dir.join("draft.sqlite").display()
    ))
    .await
    .unwrap();
    sqlx::query("UPDATE observations SET ocr_revision=0 WHERE user_id=?")
        .bind(&user.user_id)
        .execute(&drafts)
        .await
        .unwrap();
    drafts.close().await;
    pool.close().await;
    let export = state.database.request_export(&user.user_id).await.unwrap();
    assert!(
        longlivehealth::maintenance::export_next(&state)
            .await
            .unwrap()
    );
    state
        .database
        .export_ready(&user.user_id, &export)
        .await
        .unwrap();
    let path = state
        .config
        .data_dir
        .join("exports")
        .join(&user.user_id)
        .join(format!("{export}.zip"));
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let mut bytes = Vec::new();
    zip.by_name(&format!("raw/{}/unassigned/{report}.png", user.user_id))
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(bytes, crate::png());
    assert!(zip.by_name("observations.jsonl").is_ok());
    assert!(zip.by_name("sessions.jsonl").is_err());
    let manifest: serde_json::Value =
        serde_json::from_reader(zip.by_name("manifest.json").unwrap()).unwrap();
    assert_eq!(manifest["database_schema_version"], 9);
    drop(zip);
    let checker = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../archive/check_export.py"
        ))
        .arg(&path)
        .args(["--max-bytes", "10485760"])
        .output()
        .expect("Python 3 is required for the independent export contract test");
    assert!(
        checker.status.success(),
        "{}",
        String::from_utf8_lossy(&checker.stderr)
    );
    let checked: serde_json::Value = serde_json::from_slice(&checker.stdout).unwrap();
    assert_eq!(checked["status"], "passed");
    assert_eq!(checked["format_version"], 2);
    assert!(checked["member_sha256_checked"].as_u64().unwrap() >= 19);
    assert_eq!(checked["document_sha256_checked"], 1);
    assert_eq!(checked["health_payloads_checked"], 3);
    let restore_root = tempfile::tempdir().unwrap();
    let restored_path = restore_root.path().join("restored");
    let restored = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../archive/restore_export.py"
        ))
        .arg(&path)
        .arg("--destination")
        .arg(&restored_path)
        .args(["--username", "restored", "--max-bytes", "10485760"])
        .output()
        .unwrap();
    assert!(
        restored.status.success(),
        "{}",
        String::from_utf8_lossy(&restored.stderr)
    );
    let restored_db = longlivehealth::database::Database::open(&restored_path)
        .await
        .unwrap();
    assert_eq!(
        restored_db.data_revision(&user.user_id).await.unwrap(),
        state.database.data_revision(&user.user_id).await.unwrap()
    );
    assert!(
        restored_db
            .report_summary(&user.user_id, &report)
            .await
            .is_ok()
    );
    assert!(restored_db.credentials("restored").await.unwrap().is_none());
    restored_db
        .enable_user(
            "restored",
            &longlivehealth::authentication::hash_password("restored-password".into())
                .await
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(restored_db.credentials("restored").await.unwrap().is_some());
    assert_eq!(
        std::fs::read(restored_path.join(format!("raw/{}/unassigned/{report}.png", user.user_id)))
            .unwrap(),
        crate::png()
    );
    let restored_pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        restored_path.join("database.sqlite").display()
    ))
    .await
    .unwrap();
    let historical: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM derived_results WHERE user_id=? AND result_id='archived-result'",
    )
    .bind(&user.user_id)
    .fetch_one(&restored_pool)
    .await
    .unwrap();
    assert_eq!(historical, 1);
    let definition:(String,String,String,String)=sqlx::query_as("SELECT a.display_name,n.printed_name,n.standard_unit,n.loinc_code FROM named_report_metrics n JOIN lab_metric_aliases a USING(user_id,metric_id) WHERE n.user_id=? AND n.metric_id=?")
        .bind(&user.user_id).bind(&named).fetch_one(&restored_pool).await.unwrap();
    assert_eq!(
        definition,
        (
            "Renamed item".into(),
            "Printed item".into(),
            "".into(),
            "50560-2".into()
        )
    );
    let drafts = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        restored_path.join("draft.sqlite").display()
    ))
    .await
    .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT ocr_revision FROM observations WHERE user_id=?")
            .bind(&user.user_id)
            .fetch_one(&drafts)
            .await
            .unwrap(),
        0
    );
    drafts.close().await;
    restored_pool.close().await;
    assert_eq!(
        restored_db
            .observations(&user.user_id, &report)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        restored_db
            .submitted_observations(&user.user_id)
            .await
            .unwrap()
            .len(),
        1
    );
    restored_db.close().await;
    state
        .database
        .delete_report(&user.user_id, &report, 3)
        .await
        .unwrap();
    assert!(
        state
            .database
            .export_ready(&user.user_id, &export)
            .await
            .is_err()
    );
    longlivehealth::maintenance::cleanup(&state).await.unwrap();
    assert!(!path.exists());
    assert!(
        !state
            .config
            .data_dir
            .join("raw")
            .join(&user.user_id)
            .join("unassigned")
            .join(format!("{report}.png"))
            .exists()
    );
    assert!(state.database.report(&user.user_id, &report).await.is_err());
}

#[tokio::test]
async fn account_deletion_revokes_sessions_and_cancels_queued_work() {
    let (_directory, state) = fixture().await;
    let user = add_user(&state, "alice").await;
    let report = archive(&state, "alice").await;
    let token = crate::token(&state, "alice").await;
    additional_sources(&state, &user.user_id).await;
    state.database.request_export(&user.user_id).await.unwrap();
    state.database.delete_account(&user.user_id).await.unwrap();
    assert!(
        state
            .database
            .session_user(
                &longlivehealth::authentication::digest(token.as_bytes()),
                longlivehealth::authentication::now().unwrap()
            )
            .await
            .is_err()
    );
    assert!(
        state
            .database
            .job_by_file(&user.user_id, &report)
            .await
            .is_err()
    );
    assert!(
        !longlivehealth::maintenance::export_next(&state)
            .await
            .unwrap()
    );
    longlivehealth::maintenance::cleanup(&state).await.unwrap();
    assert!(
        !state
            .config
            .data_dir
            .join("raw")
            .join(&user.user_id)
            .exists()
    );

    assert!(
        !state
            .config
            .data_dir
            .join("raw")
            .join(&user.user_id)
            .join("unassigned")
            .exists()
    );
}

#[test]
fn csv_formula_cells_are_inert() {
    assert_eq!(longlivehealth::maintenance::csv_cell("=1+1"), "\"'=1+1\"");
}

#[tokio::test]
async fn delayed_report_cleanup_does_not_remove_a_new_export() {
    let (_directory, state) = fixture().await;
    let user = add_user(&state, "alice").await;
    let report = archive(&state, "alice").await;
    state
        .database
        .delete_report(&user.user_id, &report, 1)
        .await
        .unwrap();
    let export = state.database.request_export(&user.user_id).await.unwrap();
    longlivehealth::maintenance::export_next(&state)
        .await
        .unwrap();
    longlivehealth::maintenance::cleanup(&state).await.unwrap();
    state
        .database
        .export_ready(&user.user_id, &export)
        .await
        .unwrap();
    assert!(
        state
            .config
            .data_dir
            .join("exports")
            .join(&user.user_id)
            .join(format!("{export}.zip"))
            .exists()
    );
}

#[tokio::test]
async fn deleted_upload_cannot_be_revived_by_a_lost_response_retry() {
    let (_directory, state) = fixture().await;
    let user = add_user(&state, "alice").await;
    let token = crate::token(&state, "alice").await;
    let app = longlivehealth::app::create_application(state.clone());
    let upload_id = uuid::Uuid::new_v4().to_string();
    let (_, response) = crate::upload(&app, &token, &upload_id, &crate::png()).await;
    let report = response["file"]["file_id"].as_str().unwrap();
    state
        .database
        .delete_report(&user.user_id, report, 1)
        .await
        .unwrap();
    let (status, _) = crate::upload(&app, &token, &upload_id, &crate::png()).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    assert!(
        state
            .database
            .reports(
                &user.user_id,
                &longlivehealth::models::ListRequest {
                    limit: 10,
                    after_id: None
                }
            )
            .await
            .unwrap()
            .is_empty()
    );
}

async fn additional_sources(state: &longlivehealth::app::AppState, user: &str) {
    state.database.save_wellness_entry(user, serde_json::from_value(serde_json::json!({
        "record_id":uuid::Uuid::new_v4(),"version":1,"batch_id":uuid::Uuid::new_v4(),"at":100,"timezone":"UTC",
        "entry":{"kind":"body","content":{"weight_kg":70,"body_fat_percent":null,"waist_cm":null,"note":"synthetic"}}
    })).unwrap()).await.unwrap();
    state.database.import_xml(user, longlivehealth::wellness::import::XmlImportRequest {
        filename:"synthetic.gpx".into(), xml:r#"<gpx version="1.1" xmlns="http://www.topografix.com/GPX/1/1"><trk><trkseg><trkpt lat="0" lon="0"><time>2026-01-01T00:00:00Z</time></trkpt><trkpt lat="0" lon="0.001"><time>2026-01-01T00:01:00Z</time></trkpt></trkseg></trk></gpx>"#.into()
    }, longlivehealth::wellness::import::parse).await.unwrap();
    state
        .database
        .import_xml(
            user,
            longlivehealth::wellness::import::XmlImportRequest {
                filename: "indoor.tcx".into(),
                xml: super::wellness::tcx_fixture(),
            },
            longlivehealth::wellness::import::parse_tcx,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn export_and_restore_skip_missing_and_changed_processing_copies() {
    let (_directory, state) = fixture().await;
    let user = add_user(&state, "alice").await;
    let root = &state.config.data_dir;
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        root.join("database.sqlite").display()
    ))
    .await
    .unwrap();
    let mut skipped = Vec::new();
    let mut originals = Vec::new();
    for missing in [true, false] {
        let id = archive(&state, "alice").await;
        let file = state.database.file(&user.user_id, &id).await.unwrap();
        originals.push((
            file.relative_path.clone(),
            std::fs::read(root.join(file.relative_path)).unwrap(),
        ));
        let relative = format!("derived/{}/{id}/input.jpg", user.user_id);
        if !missing {
            let path = root.join(&relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"changed").unwrap();
        }
        sqlx::query("UPDATE raw_files SET processing_path=?, processing_sha256=? WHERE file_id=?")
            .bind(&relative)
            .bind("0".repeat(64))
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        skipped.push(relative);
    }
    let export = state.database.request_export(&user.user_id).await.unwrap();
    longlivehealth::maintenance::export_next(&state)
        .await
        .unwrap();
    let path = root.join(format!("exports/{}/{export}.zip", user.user_id));
    let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_reader(zip.by_name("manifest.json").unwrap()).unwrap();
    assert_eq!(manifest["skipped_processing"].as_array().unwrap().len(), 2);
    for member in skipped {
        assert!(
            manifest["skipped_processing"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!(member))
        );
        assert!(zip.by_name(&member).is_err());
    }
    let restored = root.join("restored");
    let output = std::process::Command::new("python3")
        .arg("../archive/restore_export.py")
        .arg(path)
        .arg("--destination")
        .arg(&restored)
        .args(["--username", "restored", "--max-bytes", "10485760"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let db = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        restored.join("database.sqlite").display()
    ))
    .await
    .unwrap();
    assert_eq!(sqlx::query_scalar::<_,i64>("SELECT COUNT(*) FROM raw_files WHERE processing_path IS NULL AND processing_sha256 IS NULL").fetch_one(&db).await.unwrap(), 2);
    for (path, bytes) in originals {
        assert_eq!(std::fs::read(restored.join(path)).unwrap(), bytes);
    }
}
