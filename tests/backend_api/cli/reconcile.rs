use crate::{add_user, archive, fixture};
use longlivehealth::{app::AppState, authentication::now, reports::ReportSubmission};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc, time::Duration};

const USER: &str = "synthetic_operator";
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

fn payload(name: &str, result: &str) -> Value {
    json!({"raw_name": name, "raw_result":result, "raw_unit":"mg/dL","reference_range":null,
        "report_flag":null,"sampled_at":"2040-04-17","metric_id":"glucose","notes":null,
        "source":{"page":1,"quote":format!("Fixture {name} {result} mg/dL 2040-04-17"),"bounding_box":null}})
}

fn key(name: &str) -> Value {
    json!({"page":1,"name":name.to_lowercase().replace(' ', ""),"loinc":null,"lab_code":null,
        "unit":"mg/dl","unit_disambiguates":false})
}

fn gold(row: &Value) -> Value {
    let payload = &row["payload"];
    let fields: serde_json::Map<_, _> = REVIEWED
        .iter()
        .map(|k| (k.to_string(), payload[k].clone()))
        .collect();
    let typed: longlivehealth::reports::ImportedBloodTestItem =
        serde_json::from_value(payload.clone()).unwrap();
    json!({"key":key(payload["raw_name"].as_str().unwrap()),"action":"submit_gold","class":"fixture",
        "fields":fields,"restore_payload":payload,"gold_observation_id":row["observation_id"],
        "snapshot_payload_sha256":hex::encode(Sha256::digest(serde_json::to_vec(&typed).unwrap()))})
}

fn decisions(path: &Path, id: &str, rows: &[Value]) {
    let count = rows.iter().filter(|r| r["action"] == "submit_gold").count();
    let data = json!({"version":1,"sequence":[id],"reports":[{"report_id":id,"gold_rows":count,"rows":rows}]});
    std::fs::write(path.join("decisions.json"), data.to_string()).unwrap();
}

async fn phase(path: &Path, id: &str, name: &str, restore_only: bool, success: bool) -> Value {
    let mut cli = tokio::process::Command::new(env!("CARGO_BIN_EXE_longlivehealth"));
    cli.arg("--data-dir")
        .arg(path)
        .args([
            "reconcile-report",
            "--username",
            USER,
            "--report-id",
            id,
            "--decisions",
        ])
        .arg(path.join("decisions.json"))
        .args(["--phase", name]);
    if restore_only {
        cli.arg("--restore-only");
    }
    let output = cli.output().await.unwrap();
    let summary: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("{output:?}"));
    assert_eq!(output.status.success(), success, "{summary}");
    assert_eq!(summary["ok"], success);
    summary
}

async fn save(state: &AppState, user: &str, id: &str, rows: Value) -> Value {
    let revision = state
        .database
        .report_summary(user, id)
        .await
        .unwrap()
        .revision;
    let request: ReportSubmission = serde_json::from_value(
        json!({"report_id":id,"expected_revision":revision,"observations":rows}),
    )
    .unwrap();
    state
        .database
        .submit_report_changes(user, request, false, None)
        .await
        .unwrap()
}

async fn finish(state: &AppState, failure: bool) {
    let at = now().unwrap();
    let job = state.database.claim_job(at, 60, 3).await.unwrap().unwrap();
    state
        .database
        .finish_job(&job, at, failure.then_some("synthetic_failure"))
        .await
        .unwrap();
}

async fn worker_result(state: &mut AppState, rows: Vec<Value>) {
    let reply = crate::provider::completion(json!({"observations":rows,"warnings":[]}));
    let provider = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move || {
            let reply = reply.clone();
            async move { axum::Json(reply) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    Arc::make_mut(&mut state.config).llm.base_url =
        format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    assert!(longlivehealth::worker::extract_next(state).await.unwrap());
    server.abort();
}

async fn await_queued(state: &AppState, user: &str, id: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while state.database.job_by_file(user, id).await.unwrap().status != "queued" {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
}

fn named<'a>(document: &'a Value, name: &str) -> &'a Value {
    document["observations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["payload"]["raw_name"] == name)
        .unwrap()
}

#[tokio::test]
async fn rescan_overlays_and_restores_gold_and_stages_checks_and_reverts_new_rows() {
    let (directory, mut state) = fixture().await;
    let path = directory.path();
    std::fs::write(
        path.join("config.toml"),
        crate::configured_template().replace("analysis_enabled = false", "analysis_enabled = true"),
    )
    .unwrap();
    let user = add_user(&state, USER).await.user_id;
    let report = archive(&state, USER).await;
    finish(&state, false).await;
    let reviewed = payload("Reviewed fixture", "51.625");
    let missing = payload("Omitted fixture", "42.875");
    let original = save(
        &state,
        &user,
        &report,
        json!([{"status":"submitted","payload":reviewed},{"status":"submitted","payload":missing}]),
    )
    .await;
    let mut overlay = gold(named(&original, "Reviewed fixture"));
    overlay["alt_key"] = overlay["key"].clone();
    overlay["key"] = key("Printed fixture");
    overlay["owner_question"] = json!("fixture range?");
    overlay["default"] = json!("keep_gold");
    overlay["alternative_fields"] = json!({"reference_range":"synthetic alternative"});
    let mut restore = gold(named(&original, "Omitted fixture"));
    restore["owner_question"] = json!("fixture note?");
    restore["default"] = json!("alternative_fields");
    restore["alternative_fields"] = json!({"notes":"Synthetic owner selection"});
    let mut decisions_rows = vec![overlay, restore];
    let candidate = |name: &str, expected: &str| {
        json!({"key":key(name),"action":"submit_if_ready","class":"fixture",
        "metric_id":"glucose","expect":{"raw_name":name,"raw_result":expected,"raw_unit":"mg/dL"}})
    };
    decisions_rows.extend([
        candidate("Ready fixture", "37.625"),
        candidate("Mismatch fixture", "37.625"),
        candidate("Warning fixture", "Negative"),
        candidate("Creatinine", "55.375"),
        json!({"key":key("Held fixture"),"action":"never_submit","class":"fixture"}),
        json!({"key":key("Wait fixture"),"action":"leave_pending","class":"fixture"}),
    ]);
    decisions(path, &report, &decisions_rows);
    assert_eq!(
        phase(path, &report, "preflight", false, true).await["rows_to_delete"],
        2
    );
    let run = phase(path, &report, "rescan", false, true);
    let stub = async {
        await_queued(&state, &user, &report).await;
        worker_result(
            &mut state,
            vec![
                payload("Printed fixture", "87.375"),
                payload("Ready fixture", "37.625"),
                payload("Mismatch fixture", "90.125"),
                payload("Warning fixture", "Negative"),
                payload("Creatinine", "55.375"),
                payload("Held fixture", "76.875"),
                payload("Wait fixture", "61.375"),
                payload("Unknown fixture", "32.625"),
            ],
        )
        .await;
    };
    let (rescan, ()) = tokio::join!(run, stub);
    assert_eq!(rescan["job"]["status"], "succeeded");
    let before = state.database.report(&user, &report).await.unwrap();
    let plan = phase(path, &report, "plan", false, true).await;
    assert_eq!(
        plan["rows"][0]["differences"]["raw_result"],
        json!({"v23":"87.375","decided":"51.625"})
    );
    assert_eq!(plan["rows"][1]["action"], "restore_gold");
    assert_eq!(state.database.report(&user, &report).await.unwrap(), before);
    // The second gold row fails after the first change inside the same transaction.
    let mut invalid_gold = decisions_rows.clone();
    invalid_gold[1]["fields"]["raw_unit"] = json!("synthetic unsupported unit");
    decisions(path, &report, &invalid_gold);
    let failed = phase(path, &report, "apply", false, false).await;
    assert!(failed["error"].as_str().unwrap().contains("incompatible"));
    assert_eq!(state.database.report(&user, &report).await.unwrap(), before);
    decisions(path, &report, &decisions_rows);
    let applied = phase(path, &report, "apply", false, false).await;
    assert_eq!(applied["rows"][2]["outcome"], "submitted", "{applied}");
    assert_eq!(applied["rows"][3]["outcome"], "expect_mismatch");
    assert_eq!(applied["rows"][4]["outcome"], "reverted_pending");
    assert_eq!(applied["rows"][5]["outcome"], "reverted_pending");
    assert!(
        applied["rows"][5]["reason"]
            .as_str()
            .unwrap()
            .contains("Name mismatch")
    );
    assert_eq!(applied["analysis_queued"], true);
    let final_doc = state.database.report(&user, &report).await.unwrap();
    let gold = named(&final_doc, "Reviewed fixture");
    assert_eq!(gold["status"], "submitted");
    assert_eq!(
        gold["payload"]["source"],
        named(&before, "Printed fixture")["payload"]["source"]
    );
    assert_eq!(gold["payload"]["raw_result"], reviewed["raw_result"]);
    assert!(gold["payload"]["reference_range"].is_null());
    let restored = named(&final_doc, "Omitted fixture");
    assert_eq!(restored["payload"]["source"], missing["source"]);
    assert_eq!(restored["payload"]["notes"], "Synthetic owner selection");
    assert_ne!(
        restored["observation_id"],
        named(&original, "Omitted fixture")["observation_id"]
    );
    for name in [
        "Warning fixture",
        "Mismatch fixture",
        "Creatinine",
        "Held fixture",
        "Wait fixture",
        "Unknown fixture",
    ] {
        let current = named(&final_doc, name);
        assert_eq!(current["payload"], named(&before, name)["payload"]);
        assert_eq!(current["status"], "pending");
        let increment = if matches!(name, "Warning fixture" | "Creatinine") {
            2
        } else {
            0
        };
        assert_eq!(
            current["revision"].as_i64().unwrap(),
            named(&before, name)["revision"].as_i64().unwrap() + increment
        );
    }
    let verified = phase(path, &report, "verify", false, true).await;
    assert_eq!(verified["accepted_new"], 1);
    assert_eq!(verified["submitted"], 3);
    assert_eq!(verified["pending"].as_array().unwrap().len(), 6);
    phase(path, &report, "apply", false, false).await;
    // A manual submission of a forbidden row must fail verification.
    let held = named(&final_doc, "Held fixture");
    let mut mapped = held["payload"].clone();
    mapped["metric_id"] = json!("glucose");
    save(&state,&user,&report,json!([{"status":"submitted","payload":mapped,"observation_id":held["observation_id"],"expected_revision":held["revision"]}])).await;
    assert!(
        !phase(path, &report, "verify", false, false).await["verification_failures"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn preflight_guards_the_snapshot_and_failed_rescan_retry_and_restore() {
    let (directory, state) = fixture().await;
    let path = directory.path();
    let user = add_user(&state, USER).await.user_id;
    let report = archive(&state, USER).await;
    let document = save(
        &state,
        &user,
        &report,
        json!([{"status":"submitted","payload":payload("Restore fixture","65.125")}]),
    )
    .await;
    let good = gold(named(&document, "Restore fixture"));
    decisions(path, &report, std::slice::from_ref(&good));
    assert!(
        phase(path, &report, "preflight", false, false).await["error"]
            .as_str()
            .unwrap()
            .contains("active")
    );
    finish(&state, false).await;
    let mut bad = good.clone();
    bad["snapshot_payload_sha256"] = json!("0".repeat(64));
    decisions(path, &report, &[bad]);
    assert!(
        phase(path, &report, "rescan", false, false).await["error"]
            .as_str()
            .unwrap()
            .contains("snapshot")
    );
    assert_eq!(
        state.database.report(&user, &report).await.unwrap(),
        document
    );
    let mut unknown = good.clone();
    unknown["fields"]["metric_id"] = json!(format!("custom:{}", uuid::Uuid::new_v4()));
    decisions(path, &report, &[unknown]);
    assert!(
        phase(path, &report, "preflight", false, false).await["error"]
            .as_str()
            .unwrap()
            .contains("unavailable")
    );
    decisions(path, &report, &[good]);
    phase(path, &report, "apply", true, false).await;
    let mut failed_jobs = Vec::new();
    for _ in 0..2 {
        let (failed, ()) = tokio::join!(phase(path, &report, "rescan", false, false), async {
            await_queued(&state, &user, &report).await;
            finish(&state, true).await;
        });
        assert_eq!(failed["job"]["status"], "failed");
        failed_jobs.push(failed["job"]["job_id"].clone());
    }
    assert_eq!(failed_jobs[0], failed_jobs[1]);
    assert!(
        state
            .database
            .observations(&user, &report)
            .await
            .unwrap()
            .is_empty()
    );
    phase(path, &report, "apply", false, false).await;
    phase(path, &report, "apply", true, true).await;
    phase(path, &report, "apply", true, false).await;
    assert_eq!(
        phase(path, &report, "verify", false, true).await["submitted"],
        1
    );
    let restored = state.database.report(&user, &report).await.unwrap();
    assert_eq!(
        restored["observations"][0]["payload"],
        document["observations"][0]["payload"]
    );
}

#[tokio::test]
async fn ambiguous_candidates_and_edited_ocr_drafts_refuse_without_writes() {
    let (directory, mut state) = fixture().await;
    let path = directory.path();
    let user = add_user(&state, USER).await.user_id;
    let report = archive(&state, USER).await;
    finish(&state, false).await;
    state
        .database
        .rescan_report(&user, &report, 1)
        .await
        .unwrap();
    let first = payload("Duplicate fixture", "37.875");
    let mut second = payload("Duplicate fixture", "78.125");
    second["raw_unit"] = json!("mg/L");
    second["source"]["quote"] = json!("Fixture Duplicate fixture 78.125 mg/L 2040-04-17");
    worker_result(&mut state, vec![first, second]).await;
    let mut decision =
        json!({"key":key("Duplicate fixture"),"action":"leave_pending","class":"fixture"});
    decisions(path, &report, &[decision.clone()]);
    let before = state.database.report(&user, &report).await.unwrap();
    for name in ["plan", "apply"] {
        assert!(phase(path, &report, name, false, false).await["ambiguous_key"].is_object());
    }
    assert_eq!(before, state.database.report(&user, &report).await.unwrap());
    decision["key"]["unit_disambiguates"] = json!(true);
    decisions(path, &report, &[decision]);
    let planned = phase(path, &report, "plan", false, true).await;
    assert_eq!(planned["rows"][1]["action"], "unmatched_pending");
    let row = &before["observations"][0];
    let mut edited = row["payload"].clone();
    edited["notes"] = json!("Synthetic draft edit");
    save(&state,&user,&report,json!([{"status":"pending","observation_id":row["observation_id"],"expected_revision":row["revision"],"payload":edited}])).await;
    for name in ["preflight", "rescan", "apply"] {
        assert!(
            phase(path, &report, name, false, false).await["error"]
                .as_str()
                .unwrap()
                .contains("user edits")
        );
    }
}
