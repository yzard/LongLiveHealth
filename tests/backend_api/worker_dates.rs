use super::*;
use crate::ocr::{MetricCatalog, PromptVersion};
use serde_json::json;

#[tokio::test]
async fn v23_three_page_date_context_follows_validated_collection_quotes() {
    let cpu = crate::execution::CpuExecutor::new(2).unwrap();
    let version = PromptVersion::V23;
    let source = Path::new("synthetic.png");
    for (multiple, conflict, unprinted) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let mut pages = ReportPages::open(&cpu, source, false, 3, version)
            .await
            .unwrap();
        for page in 1..=3 {
            let mut evidence = pages.evidence(&cpu, source, page).await.unwrap();
            let eligible = !multiple && !unprinted;
            assert_eq!(
                evidence.report_collection_date.is_some(),
                page > 1 && eligible
            );
            evidence.text_layer = Some(crate::documents::TextLayer {
                status: "available".into(),
                text: if unprinted {
                    "Other header"
                } else {
                    "Collected May 6\nCollected May 7"
                }
                .into(),
                words: vec![],
            });
            let collection = |date: &str, printed: &str| json!({"kind":"collection","date":date,"printed":printed,"quote":format!("Collected {printed}")});
            let mut dates = Vec::new();
            if page == 1 {
                dates.push(collection("2024-05-06", "May 6"));
            }
            if (page == 1 && multiple) || (page == 3 && conflict) {
                dates.push(collection("2024-05-07", "May 7"));
            }
            let row = json!({"raw_name":"示例","raw_lab_code":null,"raw_result":"7","result_kind":"numeric","raw_unit":null,"reference_range":null,"report_flag":null,"sampled_at":null,"date_origin":"none","date_printed":null,"section_heading":null,"specimen":null,"notes":null,"negative_threshold":null,"proposal":{"kind":"unresolved","metric_id":null,"new_name":null,"new_unit":null,"note":null},"source":{"page":page,"quote":"示例 7","bounding_box":null}});
            let mut rows = vec![row.clone()];
            if page == 1 {
                let mut unsupported = row;
                unsupported["sampled_at"] = json!("2024-05-06");
                unsupported["date_printed"] = json!("May 6");
                unsupported["date_origin"] = json!("row");
                rows.push(unsupported);
            }
            let content=json!({"schema_version":version.id(),"page":page,"report_title":null,"source_name":null,"observations":rows,"warnings":[],"document_dates":dates}).to_string();
            let reply = provider::Completion {
                status_code: 200,
                response_body:
                    json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]})
                        .to_string(),
            };
            let decoded = version
                .decode(reply, "fixture", page, &MetricCatalog::default(), &evidence)
                .unwrap();
            let mut output: ExtractionResponse =
                serde_json::from_str(&decoded.reply.response_body).unwrap();
            let accepted = pages
                .accept(&mut output, page, 3, &evidence, &decoded.dates)
                .unwrap();
            let fill = eligible && !(page == 3 && conflict);
            assert_eq!(
                accepted.candidates[0].sampled_at.as_deref(),
                fill.then_some("2024-05-06")
            );
            if page == 1 {
                assert!(accepted.candidates[1].sampled_at.is_none());
            }
            if page == 3 && conflict {
                assert!(output.warnings.iter().any(|w| w.contains("differs")));
                assert_eq!(accepted.status, "needs_review");
            }
        }
    }
}
