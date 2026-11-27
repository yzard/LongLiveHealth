//! Shipped Swift operations, exercised through the same Axum router as the server.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use longlivehealth::app::create_application;
use uuid::Uuid;

const MATRIX: &str = include_str!("fixtures/mobile_contract.txt");

fn operation(path: &str) -> Vec<&'static str> {
    MATRIX
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|row| row.get(1) == Some(&path))
        .expect("operation in mobile matrix")
}

fn matches_shape(value: &Value, field: &str) -> bool {
    let (pointer, kind) = field.split_once(':').unwrap();
    value
        .pointer(&format!("/{pointer}"))
        .is_some_and(|value| match kind {
            "s" => value.is_string(),
            "i" => value.is_i64(),
            "b" => value.is_boolean(),
            "o" => value.is_object(),
            "a" => value.is_array(),
            "null" => value.is_null(),
            _ => panic!("unknown shape {kind}"),
        })
}

fn receipt(path: &str, value: &Value) {
    for field in &operation(path)[4..] {
        assert!(matches_shape(value, field), "{path}: {field}");
    }
}

async fn post(app: &Router, token: Option<&str>, path: &str, body: Value) -> Value {
    let (status, value) = request(app, &format!("/api/v1/{path}"), token, body).await;
    assert_eq!(status, StatusCode::OK, "{path}: {value}");
    receipt(path, &value);
    value
}

#[test]
fn required_fields_distinguish_null_missing_and_wrong_type() {
    assert!(matches_shape(
        &json!({"next_offset":null}),
        "next_offset:null"
    ));
    assert!(!matches_shape(&json!({}), "next_offset:null"));
    assert!(!matches_shape(
        &json!({"total_records":"1"}),
        "total_records:i"
    ));
}

#[tokio::test]
async fn every_mobile_operation_checks_method_and_protected_routes_require_bearer() {
    let (_dir, state) = fixture().await;
    let app = create_application(state);
    let rows: Vec<_> = MATRIX
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect();
    assert_eq!(rows.len(), 61);
    for row in rows {
        let fields: Vec<_> = row.split_whitespace().collect();
        let path = format!(
            "/api/v1/{}",
            fields[1]
                .replace("{file_id}", "absent")
                .replace("{export_id}", "absent")
        );
        let send = |method| {
            app.clone().oneshot(
                Request::builder()
                    .method(method)
                    .uri(&path)
                    .header("accept-language", "zh-Hans")
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
        };
        assert_eq!(
            send("PUT").await.unwrap().status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "{path}"
        );
        if matches!(fields[2], "bearer" | "admin") {
            let response = send(fields[0]).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
            assert!(response.headers().contains_key("content-language"));
            let value: Value =
                serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            assert!(
                value["error"]["code"].is_string() && value["error"]["message"].is_string(),
                "{path}"
            );
        }
    }
}

#[tokio::test]
async fn sessions_and_administration() {
    let (_dir, state) = fixture().await;
    longlivehealth::authentication::initialize_admin(&state.database, false)
        .await
        .unwrap();
    let app = create_application(state);
    let login = |password| {
        post(
            &app,
            None,
            "session/login",
            json!({"username":"admin","password":password}),
        )
    };
    let first = login("admin").await;
    let token = first["token"].as_str();
    post(&app, token, "user/get", json!({})).await;
    post(
        &app,
        token,
        "user/password/change",
        json!({"current_password":"admin","new_password":"contract-admin-123"}),
    )
    .await;
    assert_eq!(
        request(&app, "/api/v1/user/get", token, json!({})).await.0,
        StatusCode::UNAUTHORIZED
    );
    let admin = login("contract-admin-123").await;
    let token = admin["token"].as_str();
    post(
        &app,
        token,
        "users/list",
        json!({"limit":100,"after_id":null}),
    )
    .await;
    let bob = post(
        &app,
        token,
        "users/create",
        json!({"username":"bob","password":"contract-bob-123"}),
    )
    .await;
    let alice = post(
        &app,
        token,
        "users/create",
        json!({"username":"alice","password":"contract-alice-123"}),
    )
    .await;
    post(
        &app,
        token,
        "users/delete",
        json!({"user_id":bob["user_id"],"confirmation":"bob"}),
    )
    .await;
    let session = post(
        &app,
        None,
        "session/login",
        json!({"username":"alice","password":"contract-alice-123"}),
    )
    .await;
    let successor = "ab".repeat(32);
    let body = json!({"refresh_token":session["refresh_token"],"next_refresh_token":successor});
    let refreshed = post(&app, None, "session/refresh", body.clone()).await;
    let replay = post(&app, None, "session/refresh", body).await;
    assert_eq!(refreshed["token"], replay["token"]);
    assert_eq!(replay["user"]["user_id"], alice["user_id"]);
    assert_eq!(replay["refresh_token"], successor);
    post(
        &app,
        None,
        "session/revoke",
        json!({"refresh_token":successor}),
    )
    .await;
    let fresh = post(
        &app,
        None,
        "session/login",
        json!({"username":"alice","password":"contract-alice-123"}),
    )
    .await;
    post(
        &app,
        fresh["token"].as_str(),
        "user/delete",
        json!({"confirmation":"alice"}),
    )
    .await;
    post(&app, token, "session/logout", json!({})).await;
}

async fn download(app: &Router, token: &str, route: &str, id: &str, expected: &[u8]) {
    let path = route.replace("{export_id}", id).replace("{file_id}", id);
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/{path}"))
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], operation(route)[4]);
    assert_eq!(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .as_ref(),
        expected
    );
}

#[tokio::test]
async fn report_review_evidence_and_original_downloads() {
    let (_dir, mut state) = fixture().await;
    let user = add_user(&state, "reviewer").await;
    let session = token(&state, "reviewer").await;
    let (address, server) = super::provider::mock().await;
    std::sync::Arc::make_mut(&mut state.config).llm.base_url = address;
    let app = create_application(state.clone());
    let call = |path, body| post(&app, Some(&session), path, body);
    let upload_id = Uuid::new_v4().to_string();
    let image = png();
    let (status, first) = upload(&app, &session, &upload_id, &image).await;
    assert_eq!(status, StatusCode::OK);
    receipt("files/upload", &first);
    let replay = upload(&app, &session, &upload_id, &image).await;
    receipt("files/upload", &replay.1);
    assert_eq!(first["file"], replay.1["file"]);
    let id = first["file"]["file_id"].as_str().unwrap();
    download(&app, &session, "files/{file_id}/download", id, &image).await;
    call("jobs/list", json!({"limit":100})).await;
    let job = state
        .database
        .claim_job(2000000000, 600, 3)
        .await
        .unwrap()
        .unwrap();
    state
        .database
        .finish_job(&job, 2000000001, Some("fixture_failure"))
        .await
        .unwrap();
    call("jobs/retry", json!({"job_id":job.job_id})).await;
    assert!(longlivehealth::worker::extract_next(&state).await.unwrap());
    call("reports/list", json!({"limit":100,"after_id":null})).await;
    let doc = call("reports/get", json!({"report_id":id})).await;
    let output = &doc["extraction_outputs"][0];
    let input = json!({"report_id":id,"run_id":output["run_id"],"page":1});
    call("reports/input/get", input.clone()).await;
    let mut query = input;
    query["stage"] = json!("ocr");
    call("reports/extraction/get", query).await;
    let row = &doc["observations"][0];
    let expected: Value =
        serde_json::from_str(include_str!("fixtures/mobile_review.json")).unwrap();
    for field in [
        "payload",
        "status",
        "resolved_metric_id",
        "revision",
        "interpretation",
        "browse_issues",
    ] {
        assert_eq!(row[field], expected[field], "{field}");
    }
    let mut payload = row["payload"].clone();
    payload["metric_id"] = json!("ldl_cholesterol");
    let change = json!({"report_id":id,"expected_revision":doc["report"]["revision"],"context":null,
        "observations":[{"expected_revision":row["revision"],"observation_id":row["observation_id"],"status":"submitted","payload":payload}]});
    let submitted = call("reports/submit", change.clone()).await;
    assert_eq!(submitted["observations"][0]["status"], "submitted");
    let (status, error) = request(&app, "/api/v1/reports/submit", Some(&session), change).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        error["error"]["message"],
        "Report changed; reload before reviewing"
    );
    call("metrics/list", json!({})).await;
    call("metrics/loinc/get", json!({"code":"9999999-9"})).await;
    call(
        "metrics/rename",
        json!({"metric_id":"ldl_cholesterol","name":"My LDL"}),
    )
    .await;
    call(
        "metrics/history/get",
        json!({"metric_id":"ldl_cholesterol"}),
    )
    .await;
    call("browse/catalog", json!({})).await;
    call("reports/relate",json!({"report_id":id,"expected_revision":submitted["report"]["revision"],"preferred_report_id":null,"kind":"duplicate"})).await;
    let export = call("exports/create", json!({})).await;
    call("exports/list", json!({})).await;
    assert!(
        longlivehealth::maintenance::export_next(&state)
            .await
            .unwrap()
    );
    let eid = export["export_id"].as_str().unwrap();
    let zip = std::fs::read(
        state
            .config
            .data_dir
            .join("exports")
            .join(&user.user_id)
            .join(format!("{eid}.zip")),
    )
    .unwrap();
    assert!(zip.starts_with(b"PK"));
    download(&app, &session, "exports/{export_id}/download", eid, &zip).await;
    call("exports/delete", export).await;
    let doc = call("reports/get", json!({"report_id":id})).await;
    call("reports/rescan",json!({"report_id":id,"expected_revision":doc["report"]["revision"],"replace_results":true})).await;
    assert!(longlivehealth::worker::extract_next(&state).await.unwrap());
    let doc = call("reports/get", json!({"report_id":id})).await;
    call(
        "reports/delete",
        json!({"report_id":id,"expected_revision":doc["report"]["revision"]}),
    )
    .await;
    server.abort();
}

#[tokio::test]
async fn wellness_sync_entries_paging_and_training_imports() {
    let (_dir, state) = fixture().await;
    add_user(&state, "athlete").await;
    let session = token(&state, "athlete").await;
    let app = create_application(state);
    let call = |path, body| post(&app, Some(&session), path, body);
    for platform in ["apple_health", "health_connect"] {
        let conn = call(
            "health/connect",
            json!({"platform":platform,"installation_id":Uuid::new_v4()}),
        )
        .await;
        let batch = json!({"connection_id":conn["connection_id"],"batch_id":Uuid::new_v4(),"coverage":[{"record_type":"heart_rate","status":"observed"}],"records":[{"source_id":"watch","record_id":"same-id","record_type":"heart_rate","start_at":100,"end_at":100,"version":1,"deleted":false,"payload":{"value":72,"unit":"count/min"}}]});
        let first = call("health/sync", batch.clone()).await;
        let again = call("health/sync", batch).await;
        assert_eq!(again["replayed"], true);
        assert_eq!(first["batch_id"], again["batch_id"]);
    }
    call("health/coverage", json!({})).await;
    call("insights/get", json!({"timezone":"UTC"})).await;
    let prefs = call("wellness/preferences/get", json!({})).await;
    let save = json!({"expected_version":prefs["version"],"preferences":prefs["preferences"],"batch_id":Uuid::new_v4()});
    call("wellness/preferences/save", save).await;
    call("wellness/sources", json!({})).await;
    call("wellness/chart",json!({"record_type":"heart_rate","timezone":"UTC","period":"D","start_at":0,"end_at":86400})).await;
    call("wellness/measurements",json!({"record_type":"heart_rate","start_at":0,"end_at":86400,"offset":0,"expected_revision":null})).await;
    call(
        "wellness/history",
        json!({"record_type":"steps","timezone":"UTC","dates":null}),
    )
    .await;
    call("wellness/records/list", json!({"kind":"ecg","after":null})).await;
    call("wellness/records/get",json!({"record_id":"same-id","platform":"apple_health","source_id":"watch","sample_offset":0})).await;
    let id = Uuid::new_v4();
    call("wellness/entries/save",json!({"record_id":id,"version":1,"batch_id":Uuid::new_v4(),"at":100,"timezone":"UTC","entry":{"kind":"food","content":{"name":"Oats","brand":"","barcode":null,"source":"label","nutrients_per_100g":{"energy_kcal":370},"note":""}}})).await;
    let span = json!({"start_at":0,"end_at":86400});
    call(
        "wellness/entries/list",
        json!({"start_at":0,"end_at":86400,"kind":null}),
    )
    .await;
    call("wellness/library", json!({"kind":"food"})).await;
    call(
        "wellness/food/portion",
        json!({"basis":{"record_id":id,"version":1,"amount":25,"unit":"g"},"meal":"lunch"}),
    )
    .await;
    call(
        "wellness/entries/delete",
        json!({"kind":"food","record_id":id,"version":2,"batch_id":Uuid::new_v4()}),
    )
    .await;
    call("wellness/reminders", span.clone()).await;
    let gpx = r#"<gpx version="1.1" xmlns="http://www.topografix.com/GPX/1/1"><trk><trkseg><trkpt lat="0" lon="0"><time>2026-01-01T00:00:00Z</time></trkpt><trkpt lat="0" lon="0.001"><time>2026-01-01T00:01:00Z</time></trkpt></trkseg></trk></gpx>"#;
    let first = call(
        "wellness/import/gpx",
        json!({"filename":"walk.gpx","xml":gpx}),
    )
    .await;
    call(
        "wellness/import/tcx",
        json!({"filename":"walk.tcx","xml":crate::wellness::tcx_fixture()}),
    )
    .await;
    call("wellness/import/fit",json!({"filename":"walk.fit","data_base64":STANDARD.encode(crate::wellness::synthetic_fit())})).await;
    call("wellness/import/list", json!({"after_id":null})).await;
    call(
        "wellness/import/delete",
        json!({"record_id":first["record_id"],"source_id":"gpx-1.1","expected_version":1}),
    )
    .await;
    let (status, error) = request(
        &app,
        "/api/v1/wellness/food/lookup",
        Some(&session),
        json!({"barcode":"bad"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error["error"]["code"].is_string());
    // The HTTP success path uses an external product service. Exercise its parser offline.
    let product=longlivehealth::wellness::food_lookup::project("12345678",json!({"status":1,"product":{"code":"12345678","product_name":"Oats","nutriments":{"energy-kcal_100g":370}}}),100).unwrap();
    receipt("wellness/food/lookup", &product);
    let day = json!({"date":"2026-01-01","timezone":"UTC"});
    call("wellness/nutrition/day", day.clone()).await;
    call("wellness/diet", day).await;
    call("wellness/meals", span).await;
    call(
        "wellness/meal-glucose",
        json!({"start_at":0,"end_at":86400,"maximum_gap_seconds":900}),
    )
    .await;
    let week = json!({"start_at":0,"end_at":604800,"timezone":"UTC"});
    call("wellness/sleep", week.clone()).await;
    call("wellness/sleep/regularity", week).await;
}

#[tokio::test]
async fn jobs_page_at_one_hundred_and_framework_errors() {
    let (_dir, state) = fixture().await;
    add_user(&state, "paging").await;
    let token = token(&state, "paging").await;
    let app = create_application(state);
    let image = png();
    let mut ids = Vec::new();
    for _ in 0..101 {
        let (status, result) = upload(&app, &token, &Uuid::new_v4().to_string(), &image).await;
        assert_eq!(status, StatusCode::OK);
        ids.push(result["job"]["job_id"].as_str().unwrap().to_owned());
    }
    ids.sort();
    let first = post(&app, Some(&token), "jobs/list", json!({"limit":100})).await;
    let actual: Vec<_> = first["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|job| job["job_id"].as_str().unwrap())
        .collect();
    assert_eq!(actual, ids[..100]);
    let last = post(
        &app,
        Some(&token),
        "jobs/list",
        json!({"limit":100,"after_id":actual.last()}),
    )
    .await;
    assert_eq!(last["jobs"][0]["job_id"], ids[100]);
    assert_eq!(last["jobs"].as_array().unwrap().len(), 1);
    for (media, body, status) in [
        ("application/json", "{", StatusCode::BAD_REQUEST),
        (
            "application/json",
            r#"{"limit":"100"}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        ("text/plain", "{}", StatusCode::UNSUPPORTED_MEDIA_TYPE),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::post("/api/v1/jobs/list")
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", media)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }
}

#[tokio::test]
async fn pending_unmapped_and_new_choices_survive_review_conflicts() {
    let (_dir, state) = fixture().await;
    add_user(&state, "editor").await;
    let token = token(&state, "editor").await;
    let id = archive(&state, "editor").await;
    let app = create_application(state);
    let call = |path, body| post(&app, Some(&token), path, body);
    let mut doc = call("reports/get", json!({"report_id":id})).await;
    let context = json!({"report_id":id,"expected_revision":doc["report"]["revision"],"context":{"source_name":"Example Lab"},"observations":[]});
    let (status, updated) = request(&app, "/api/v1/reports/submit", Some(&token), context).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["context"]["source_name"], "Example Lab");
    doc = updated;
    let mut payload = json!(observation_payload());
    payload["raw_name"] = json!("Example assay");
    payload["metric_id"] = Value::Null;
    for (status, choice) in [
        ("pending", json!({"kind":"unmapped"})),
        (
            "pending",
            json!({"kind":"new","definition":{"name":"Example assay","standard_unit":"mg/dL"}}),
        ),
        (
            "submitted",
            json!({"kind":"new","definition":{"name":"Example assay","standard_unit":"mg/dL"}}),
        ),
    ] {
        let row = &doc["observations"][0];
        payload["unmapped_choice"] = choice;
        let body = json!({"report_id":id,"expected_revision":doc["report"]["revision"],"context":null,"observations":[{"status":status,"payload":payload,"observation_id":row["observation_id"],"expected_revision":row["revision"]}]});
        doc = call("reports/submit", body.clone()).await;
        assert_eq!(doc["observations"][0]["status"], status);
        for (lang, message) in [
            ("en", "Report changed; reload before reviewing"),
            ("zh-Hans", "报告已更改；审核前请重新加载"),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::post("/api/v1/reports/submit")
                        .header("authorization", format!("Bearer {token}"))
                        .header("accept-language", lang)
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::CONFLICT);
            assert_eq!(response.headers()["content-language"], lang);
            let error: Value =
                serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                    .unwrap();
            assert_eq!(error["error"], json!({"code":"conflict","message":message}));
        }
    }
    assert!(
        doc["created_metrics"][0]["metric_id"]
            .as_str()
            .unwrap()
            .starts_with("custom:")
    );
    assert_eq!(
        doc["observations"][0]["payload"]["metric_id"],
        doc["created_metrics"][0]["metric_id"]
    );
}

#[tokio::test]
async fn reviewer_can_link_an_unaliased_printed_name() {
    let (_dir, state) = fixture().await;
    add_user(&state, "reviewer").await;
    let token = token(&state, "reviewer").await;
    let id = archive(&state, "reviewer").await;
    let app = create_application(state);
    let mut payload = json!(observation_payload());
    payload["raw_name"] = json!("Local chemistry assay X");
    payload["source"]["quote"] = json!("Local chemistry assay X 120 mg/dL");
    let submitted = post(
        &app,
        Some(&token),
        "reports/submit",
        json!({"report_id":id,
        "expected_revision":1, "observations":[{"status":"submitted","payload":payload}]}),
    )
    .await;
    let row = &submitted["observations"][0];
    assert_eq!(row["status"], "submitted");
    assert_eq!(row["payload"]["raw_name"], payload["raw_name"]);
    assert_eq!(row["resolved_metric_id"], "ldl_cholesterol");
}

#[test]
fn mixed_chart_keeps_same_week_lab_intervals_and_meter_days() {
    use longlivehealth::reference_guides::{Profile, annotate};
    let points = json!([
        {"source_key":"lab","unit":"mg/dL","timestamp":100,"value":90,"report_id":"a","reference":{"lower":70,"unit":"mg/dL"}},
        {"source_key":"lab","unit":"mg/dL","timestamp":200,"value":95,"report_id":"b","reference":{"lower":65,"unit":"mg/dL"}},
        {"source_key":"lab","unit":"mg/dL","timestamp":300,"value":80},
        {"source_key":"lab","timestamp":400,"value":88},
        {"source_key":"meter","timestamp":86500,"value":85}
    ]);
    let meter = json!({"source":"meter","unit":"mg/dL","start_at":86400,"last_at":86500,"count":2,"latest_value":85,"mean":84});
    let no_unit_point_day = json!({"source":"lab","unit":"mg/dL","first_at":400,"last_at":400,"latest_value":88,"mean":88,"count":1});
    let mut chart = json!({"points":points,"chart_ranges":{"reference_days":[
        {"source":"lab","unit":"mg/dL","start_at":0,"last_at":300,"count":3,"latest_value":80}, no_unit_point_day, meter]}});
    annotate(&mut chart, "glucose", &Profile::default());
    let rows = chart["chart_ranges"]["reference_days"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    for (at, lower, report) in [(100.0, 70.0, "a"), (200.0, 65.0, "b")] {
        let row = rows.iter().find(|row| row["last_at"] == at).unwrap();
        assert_eq!(row["count"], 1);
        assert_eq!(row["reference_assessment"]["lower"], lower);
        assert_eq!(
            row["reference_assessment"]["reference_origin"]["report_id"],
            report
        );
    }
    let mixed = rows.iter().find(|row| row["last_at"] == 300.0).unwrap();
    assert_eq!(mixed["count"], 1);
    assert_eq!(mixed["mean"], 80.0);
    let preserved = rows.iter().find(|row| row["last_at"] == 400).unwrap();
    for (field, expected) in no_unit_point_day.as_object().unwrap() {
        assert_eq!(&preserved[field], expected);
    }
    let retained = rows.iter().find(|row| row["source"] == "meter").unwrap();
    for (field, expected) in meter.as_object().unwrap() {
        assert_eq!(&retained[field], expected);
    }
}
