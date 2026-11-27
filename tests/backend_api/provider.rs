use serde_json::{Value, json};

pub fn model_row(item: &Value) -> Value {
    let mut quote = item["source"]["quote"].as_str().unwrap_or("").to_owned();
    if let Some(date) = item["sampled_at"].as_str()
        && !quote.contains(date)
    {
        quote.push(' ');
        quote.push_str(date);
    }
    let new_item = item["ocr_new_metric"]
        .as_object()
        .map(|m| json!([m["name"], m["standard_unit"]]));
    json!({
        "raw_name":item["raw_name"], "raw_lab_code":item["raw_lab_code"],
        "raw_result":item["raw_result"], "raw_unit":item["raw_unit"],
        "reference_range":item["reference_range"], "report_flag":item["report_flag"],
        "sampled_at":item["sampled_at"],
        "section_heading":item["ocr_section_heading"], "notes":item["notes"], "quote":quote,
        "metric_id":item["ocr_metric_candidate"], "new_item":new_item, "review_note":item["ocr_mapping_note"]
    })
}

pub fn completion(page: Value) -> Value {
    let items = page["observations"].as_array().unwrap();
    let rows: Vec<_> = items.iter().map(model_row).collect();
    let mut model = super::ocr::v23_page(json!(rows));
    model["collection_dates"] = json!(
        items
            .iter()
            .filter_map(|row| row["sampled_at"].as_str())
            .map(|date| json!({"date":date,"printed":date,"quote":date}))
            .collect::<Vec<_>>()
    );
    model["page"] = page["page"]
        .as_i64()
        .or_else(|| {
            items
                .first()
                .and_then(|item| item["source"]["page"].as_i64())
        })
        .unwrap_or(1)
        .into();
    for key in ["report_title", "source_name", "warnings"] {
        model[key] = page[key].clone();
    }
    super::ocr::model_reply(&model)
}
pub fn request_page(request: &Value) -> i64 {
    let evidence: Value = serde_json::from_str(
        request["messages"][1]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    evidence["page"].as_i64().unwrap()
}
pub async fn mock() -> (String, tokio::task::JoinHandle<()>) {
    async fn respond(
        headers: axum::http::HeaderMap,
        axum::Json(request): axum::Json<Value>,
    ) -> axum::Json<Value> {
        assert_eq!(
            headers["authorization"],
            "Bearer synthetic-ocr-service-key-123456789"
        );
        if request["messages"][0]["content"]
            .as_str()
            .is_some_and(|prompt| prompt.contains("Review submitted lipid"))
        {
            let input: Value =
                serde_json::from_str(request["messages"][1]["content"].as_str().unwrap()).unwrap();
            let output=json!({"summary":"Discuss the observed lipid trend.","findings":[{"topic":"lipid_risk","title":"Lipid trend","hypothesis":"A risk factor to discuss, not a diagnosis.","observation_ids":[input["observations"][0]["observation_id"]],"evidence_source_ids":["medlineplus-cholesterol"],"other_explanations":["Measurement context"],"missing_information":["Family history"],"questions_for_clinician":["How should this trend be evaluated?"]}]}).to_string();
            return axum::Json(
                json!({"choices":[{"message":{"content":output},"finish_reason":"stop"}]}),
            );
        }
        assert!(
            request["messages"][1]["content"][1]["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        let evidence: Value = serde_json::from_str(
            request["messages"][1]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let item = json!(crate::observation_payload());
        let mut row = model_row(&item);
        let mut page = super::ocr::v23_page(json!([]));
        if evidence["text_layer"].is_null() {
            // The image fixture has a collection date in the panel header.
            row["quote"] = item["source"]["quote"].clone();
            row["sampled_at"] = Value::Null;
            page["collection_dates"] = json!([{"date":"2026-08-01","printed":"08/01/2026","quote":"Collected 08/01/2026"}]);
        }
        page["page"] = evidence["page"].clone();
        page["report_title"] = json!("Comprehensive laboratory report");
        page["source_name"] = json!("Function Health");
        page["observations"] = json!([row]);
        axum::Json(super::ocr::model_reply(&page))
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route("/v1/chat/completions", axum::routing::post(respond)),
        )
        .await
        .unwrap();
    });
    (format!("http://{address}/v1"), task)
}

#[test]
fn structured_response_requires_valid_complete_json() {
    assert_eq!(
        longlivehealth::provider::parse_json::<Value>("```json\n{\"ok\":true}\n```").unwrap()["ok"],
        true
    );
    assert!(longlivehealth::provider::parse_json::<Value>("```json {} ").is_err());
    assert!(longlivehealth::provider::parse_json::<Value>("not json").is_err());
}

#[tokio::test]
async fn temporary_provider_failure_retries_but_auth_failure_does_not() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    for code in [429, 401] {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counter = attempts.clone();
        let router = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move |headers: axum::http::HeaderMap| {
                let counter = counter.clone();
                async move {
                    assert_eq!(headers["authorization"], "Bearer synthetic-analysis-key");
                    if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            axum::http::StatusCode::from_u16(code).unwrap(),
                            axum::Json(json!({})),
                        )
                    } else {
                        (
                            axum::http::StatusCode::OK,
                            axum::Json(json!({"choices":[{"message":{"content":"ready"}}]})),
                        )
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let mut config: longlivehealth::config::Config =
            toml::from_str(longlivehealth::config::TEMPLATE).unwrap();
        config.analysis_enabled = true;
        config.llm.api_key = "synthetic-analysis-key".into();
        config.llm.base_url = format!("http://{address}/v1");
        let result = longlivehealth::provider::probe(&config.llm).await;
        assert_eq!(result.is_ok(), code == 429);
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            if code == 429 { 2 } else { 1 }
        );
        task.abort();
    }
}
