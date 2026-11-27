use clap::Parser;
use longlivehealth::cli::{Cli, Command, write_template};

#[test]
fn config_generation_never_overwrites_existing_files() {
    let directory = tempfile::tempdir().unwrap();
    write_template(directory.path()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = std::fs::metadata(directory.path().join("config.toml"))
            .unwrap()
            .permissions();
        assert_eq!(permissions.mode() & 0o777, 0o600);
    }
    assert!(write_template(directory.path()).is_err());
    assert!(longlivehealth::config::Config::load(directory.path()).is_err());
    std::fs::write(
        directory.path().join("config.toml"),
        crate::configured_template(),
    )
    .unwrap();
    assert!(longlivehealth::config::Config::load(directory.path()).is_ok());
    let parsed = Cli::try_parse_from([
        "longlivehealth",
        "--data-dir",
        directory.path().to_str().unwrap(),
        "reset-password",
        "--username",
        "alice",
        "--password-stdin",
    ])
    .unwrap();
    assert!(matches!(parsed.command, Command::ResetPassword { .. }));
    assert!(
        Cli::try_parse_from([
            "longlivehealth",
            "create-user",
            "--username",
            "alice",
            "--password",
            "secret"
        ])
        .is_err()
    );
}

#[test]
fn loinc_archive_is_read_without_opening_a_database() {
    use std::{fs::File, io::Write, process::Command};
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("release.zip");
    let mut archive = zip::ZipWriter::new(File::create(&source).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    archive.start_file("LoincTable/Loinc.csv", options).unwrap();
    write!(
        archive,
        "LOINC_NUM,LONG_COMMON_NAME,VersionLastChanged,COMPONENT,PROPERTY,TIME_ASPCT,SYSTEM,SCALE_TYP,METHOD_TYP\r\n33914-3,Previous term,1.0ma,GFR,VRat,Pt,Ser,Qn,Old method\r\n77147-7,Replacement term,9.17,GFR,VRat,Pt,Ser,Qn,New method\r\n"
    ).unwrap();
    archive.start_file("LoincTable/MapTo.csv", options).unwrap();
    write!(archive, "LOINC,MAP_TO,COMMENT\r\n33914-3,77147-7,\"Replacement, with context\r\non another line\"\r\n").unwrap();
    archive.finish().unwrap();

    let check = |path: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_longlivehealth"))
            .args([
                "--data-dir",
                directory.path().to_str().unwrap(),
                "check-loinc",
            ])
            .env("LONGLIVEHEALTH_LOINC_ARCHIVE", path)
            .output()
            .unwrap()
    };
    let output = check(&source);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "LOINC 9.17: 2 terms, 1 MapTo rows"
    );
    assert!(!directory.path().join("database.sqlite").exists());
    let missing = check(&directory.path().join("missing.zip"));
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr)
            .contains("Cannot open the official LOINC release ZIP")
    );
}

#[tokio::test]
async fn ocr_extract_prints_one_record_per_page_with_the_rows_accepted_by_the_worker() {
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let copies = Arc::new(Mutex::new(Vec::new()));
    let received = copies.clone();
    let router = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(req): axum::Json<Value>| {
            let received = received.clone();
            async move {
                let evidence: Value = serde_json::from_str(
                    req["messages"][1]["content"][0]["text"].as_str().unwrap(),
                )
                .unwrap();
                let page = evidence["page"].as_i64().unwrap();
                assert!(
                    req["messages"][0]["content"]
                        .as_str()
                        .unwrap()
                        .contains("laboratory-page-v23")
                );
                assert!(evidence.get("report_collection_date").is_none());
                assert!(evidence.get("browse_metric_index").is_none());
                let mut requests = received.lock().unwrap();
                let first = !requests.iter().any(|(number, _)| *number == page);
                requests.push((page, req["messages"].clone()));
                let row = super::ocr::v23_row();
                let mut admin = row.clone();
                admin["raw_name"] = json!("Patient Name");
                let mut reply = super::ocr::v23_page(json!([row, admin]));
                reply["page"] = json!(page);
                if page == 1 || page == 3 {
                    let date = if page == 1 {
                        "2024-05-06"
                    } else {
                        "2024-05-07"
                    };
                    reply["collection_dates"] =
                        json!([{"date":date,"printed":date,"quote":format!("Collected {date}")}]);
                }
                if page == 2 {
                    reply = reply["observations"].take();
                }
                let mut body = super::ocr::model_reply(&reply);
                body["model"] = json!("synthetic-provider");
                body["usage"] = json!({"completion_tokens":37});
                if (page == 3 && first) || page >= 4 {
                    body["choices"][0]["message"]["content"] = json!("rejected page");
                }
                if page == 5 {
                    body["choices"][0]["finish_reason"] = json!("length");
                }
                let status = if page == 6 {
                    axum::http::StatusCode::SERVICE_UNAVAILABLE
                } else {
                    axum::http::StatusCode::OK
                };
                (status, axum::Json(body))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = path.join("config.toml");
    std::fs::write(
        &config,
        crate::configured_template().replace(
            "http://192.168.1.20:8080/v1",
            &format!("http://{}/v1", listener.local_addr().unwrap()),
        ),
    )
    .unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let input = path.join("synthetic.pdf");
    std::fs::write(
        &input,
        super::documents::text_pdf(&[
            &["Collected 2024-05-06"],
            &["Results"],
            &["Collected 2024-05-07"],
            &["Invalid envelope"],
            &["Truncated reply"],
            &["Provider error"],
        ]),
    )
    .unwrap();
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_longlivehealth"))
        .arg("--data-dir")
        .arg(path)
        .args(["ocr-extract", "--input"])
        .arg(input)
        .output()
        .await
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let requests = copies.lock().unwrap();
    assert_eq!(
        requests.iter().map(|(page, _)| *page).collect::<Vec<_>>(),
        [1, 2, 3, 3, 4, 4, 5, 6]
    );
    for index in [2, 4] {
        let (page, first) = &requests[index];
        let retry = requests[index + 1].1.as_array().unwrap();
        assert_eq!(&retry[..2], first.as_array().unwrap());
        assert_eq!(
            retry[2..],
            [
                json!({"role":"assistant","content":"rejected page"}),
                json!({"role":"user","content":format!("That reply is not a valid page object for the schema. Reply with the complete page object only, starting with {{\"schema_version\":\"laboratory-page-v23\",\"page\":{page}.")}),
            ]
        );
    }
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 6);
    for (index, line) in stdout.lines().enumerate() {
        let page = index + 1;
        let record: Value = serde_json::from_str(line).unwrap();
        let response = &record["response"];
        let raw: Value =
            serde_json::from_str(response["raw_response_body"].as_str().unwrap()).unwrap();
        assert_eq!(response["content"], raw["choices"][0]["message"]["content"]);
        assert_eq!(raw["usage"]["completion_tokens"], 37);
        assert_eq!(record["page"], page);
        assert_eq!(
            response["attempts"],
            if matches!(page, 3 | 4) { 2 } else { 1 }
        );
        if page >= 4 {
            assert_eq!(record["status"], "failed");
            assert_eq!(
                response["error"]["code"],
                if page == 6 {
                    "inference_service_failed"
                } else {
                    "invalid_structured_output"
                }
            );
            continue;
        }
        assert_eq!(
            record["report_collection_date"]["date"].as_str(),
            (page == 1).then_some("2024-05-06")
        );
        assert!(record["elapsed_ms"].is_u64());
        assert!(record["warnings"].is_array());
        assert_eq!(record["diagnostics"], json!([]));
        assert_eq!(response["diagnostics"], record["diagnostics"]);
        assert!(record["candidates"][0].get("resolved_metric_id").is_some());
        assert_eq!(record["candidates"].as_array().unwrap().len(), 1);
        assert_eq!(
            record["candidates"][0]["sampled_at"].as_str(),
            Some(if page == 3 {
                "2024-05-07"
            } else {
                "2024-05-06"
            })
        );
        assert_eq!(
            record["status"],
            if page == 2 {
                "needs_review"
            } else {
                "extracted"
            }
        );
        assert_eq!(raw["choices"][0]["finish_reason"], "stop");
    }
    server.abort();
}

mod reconcile;
