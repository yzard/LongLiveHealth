use super::*;
use crate::ocr::{self, MetricCatalog};
use serde_json::json;

#[tokio::test]
async fn validated_dates_fill_their_page_and_only_page_one_can_date_the_report() {
    let cpu = crate::execution::CpuExecutor::new(2).unwrap();
    let source = Path::new("synthetic.png");
    for scenario in [
        "continuation",
        "page override",
        "ambiguous",
        "ambiguous header",
        "two dated rows",
        "missing evidence",
        "wrong year",
        "unlisted row date",
        "unlisted administrative date",
    ] {
        let mut pages = ReportPages::default();
        for page in 1..=4 {
            let mut evidence = pages.evidence(&cpu, source, page, false).await.unwrap();
            let has_report_collection_date = !matches!(
                scenario,
                "missing evidence" | "wrong year" | "ambiguous header"
            );
            assert_eq!(
                evidence.report_collection_date.is_some(),
                page > 1 && has_report_collection_date
            );
            let printed = "11/27/2024 09:01:00";
            let quote = format!("Collected Date: {printed}");
            let layer = if scenario == "missing evidence" {
                String::new()
            } else {
                printed.into()
            };
            evidence.text_layer = Some(crate::documents::TextLayer {
                status: "available".into(),
                text: format!("Collected\n{layer}\nDate:\n11/28/2024"),
                words: vec![],
            });
            let first = json!({"date":if scenario == "wrong year" { "2023-11-27" } else { "2024-11-27" }, "printed":printed, "quote":quote});
            let second = json!({"date":"2024-11-28", "printed":"11/28/2024", "quote":"Collected 11/28/2024"});
            let dates = match (page, scenario) {
                (1, "ambiguous header") => json!([first, second]),
                (1, _) => json!(vec![&first; 10]),
                (3, "page override") => json!([second]),
                (3, "ambiguous" | "two dated rows") => json!([first, second]),
                _ => json!([]),
            };
            let row = json!({"raw_name":"示例","raw_lab_code":null,"raw_result":"7","raw_unit":null,"reference_range":null,"report_flag":null,"sampled_at":null,"section_heading":null,"notes":null,"quote":"示例 7","metric_id":null,"new_item":null,"review_note":null});
            let mut rows = vec![row.clone()];
            if page == 1 {
                let mut dated = row;
                dated["sampled_at"] = first["date"].clone();
                if scenario == "unlisted administrative date" {
                    dated["raw_name"] = json!("Collection Date");
                }
                if matches!(
                    scenario,
                    "unlisted row date" | "unlisted administrative date" | "ambiguous header"
                ) {
                    dated["sampled_at"] = second["date"].clone();
                    dated["quote"] = json!("示例 7 11/28/2024");
                }
                rows.push(dated);
            } else if page == 3 && scenario == "two dated rows" {
                rows[0]["sampled_at"] = first["date"].clone();
                rows[0]["quote"] = json!(format!("示例 7 {printed}"));
                let mut dated = row;
                dated["sampled_at"] = second["date"].clone();
                dated["quote"] = json!("示例 7 11/28/2024");
                rows.push(dated);
            }
            let content=json!({"schema_version":ocr::PROMPT_VERSION,"page":page,"report_title":null,"source_name":null,"observations":rows,"warnings":[],"collection_dates":dates,"negative_thresholds":[]}).to_string();
            let reply = crate::provider::Completion {
                status_code: 200,
                response_body:
                    json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]})
                        .to_string(),
            };
            let decoded = ocr::decode(reply, "fixture", page, &MetricCatalog::default(), &evidence);
            let mut output = decoded.page.unwrap();
            let status = pages.accept(&mut output, page, &evidence);
            let expected = match (page, scenario) {
                (3, "page override") => Some("2024-11-28"),
                (3, "ambiguous") | (_, "missing evidence" | "wrong year" | "ambiguous header") => {
                    None
                }
                _ => Some("2024-11-27"),
            };
            assert_eq!(output.observations[0].sampled_at.as_deref(), expected);
            assert_eq!(output.diagnostics.is_empty(), expected.is_some());
            if page == 1 {
                let second_date = if scenario == "ambiguous header" {
                    Some("2024-11-28")
                } else {
                    expected
                };
                if scenario == "unlisted administrative date" {
                    assert_eq!(output.observations.len(), 1);
                } else {
                    assert_eq!(output.observations[1].sampled_at.as_deref(), second_date);
                }
                if scenario == "continuation" {
                    assert_eq!(status, "extracted");
                }
                if has_report_collection_date {
                    assert_eq!(
                        pages.report_collection_date.as_ref().unwrap().source_quote,
                        quote
                    );
                }
                if matches!(scenario, "missing evidence" | "wrong year") {
                    assert_eq!(
                        output
                            .warnings
                            .iter()
                            .filter(|w| *w == "A collection date lacks printed evidence.")
                            .count(),
                        1
                    );
                }
            }
            if (page == 3 && scenario == "ambiguous")
                || (page == 1 && scenario == "ambiguous header")
            {
                assert_eq!(status, "needs_review");
                assert!(output.diagnostics.iter().any(|issue| {
                    issue["item_index"] == 1
                        && issue["field"] == "collection_date"
                        && issue["reason"] == "missing"
                }));
                assert!(
                    !output
                        .warnings
                        .iter()
                        .any(|w| w.contains("more than one collection date"))
                );
            }
            if page == 3 && scenario == "two dated rows" {
                assert_eq!(
                    output.observations[1].sampled_at.as_deref(),
                    Some("2024-11-28")
                );
                assert!(output.warnings.is_empty());
                assert_eq!(status, "extracted");
            }
        }
    }
}

#[test]
fn invalid_model_output_and_provider_failures_return_different_errors() {
    let decode = |status_code| {
        ocr::decode(
            crate::provider::Completion {
                status_code,
                response_body: "{}".into(),
            },
            "fixture",
            1,
            &MetricCatalog::default(),
            &PageEvidence::image(),
        )
        .into_page()
    };
    assert!(matches!(
        decode(200),
        Err(AppError::Invalid(
            "OCR service returned invalid structured output"
        ))
    ));
    for status in [422, 503] {
        assert!(matches!(decode(status), Err(AppError::ProviderUnavailable)));
    }
}
