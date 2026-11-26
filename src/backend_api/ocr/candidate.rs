use super::*;
use crate::reports::{NewMetric, Source};
use serde::Serialize;
use std::sync::LazyLock;

const VERSION: &str = "laboratory-page-v23";
const SCHEMA: &str = include_str!("../prompts/laboratory-v23.schema.json");
static PAGE_SCHEMA: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let mut schema: Value = serde_json::from_str(SCHEMA).unwrap();
    // Diagnose individual rows after checking the envelope, so siblings survive a bad row.
    schema["properties"]["observations"]["items"] = json!(true);
    jsonschema::validator_for(&schema).unwrap()
});
static ROW_SCHEMA: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    jsonschema::validator_for(&json!({"$defs":schema["$defs"],"$ref":"#/$defs/row"})).unwrap()
});

#[derive(Deserialize)]
struct Page {
    schema_version: String,
    page: i64,
    source_name: Option<String>,
    report_title: Option<String>,
    observations: Vec<Value>,
    warnings: Vec<String>,
}

#[derive(Deserialize)]
struct Citation {
    page: i64,
    quote: String,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Proposal {
    Existing { metric_id: String },
    New { name: String, standard_unit: String },
    Unresolved { reason: String },
}

#[derive(Deserialize)]
struct Row {
    raw_name: String,
    raw_lab_code: Option<String>,
    printed_loinc: Option<String>,
    raw_result: String,
    raw_unit: Option<String>,
    reference_range: Option<String>,
    report_flag: Option<String>,
    sampled_at: Option<String>,
    section_heading: Option<String>,
    source: Source,
    date_evidence: Option<Citation>,
    unit_evidence: Option<Citation>,
    proposal: Proposal,
}

#[derive(Serialize)]
struct Projection {
    observations: Vec<ImportedBloodTestItem>,
    diagnostics: Vec<Value>,
    source_name: Option<String>,
    report_title: Option<String>,
    warnings: Vec<String>,
}

fn decode(content: &str, page_number: i64, catalog: &MetricCatalog) -> Result<Projection, String> {
    let envelope: Value = serde_json::from_str(content).map_err(|e| format!("{e}"))?;
    PAGE_SCHEMA.validate(&envelope).map_err(|e| e.to_string())?;
    let page: Page = serde_json::from_value(envelope).map_err(|e| e.to_string())?;
    if page.page != page_number || page.schema_version != VERSION {
        return Err("Unexpected page or version".into());
    }
    let mut output = Projection {
        observations: Vec::new(),
        diagnostics: Vec::new(),
        warnings: page.warnings,
        source_name: page.source_name,
        report_title: page.report_title,
    };
    sanitize_metadata(
        &mut output.report_title,
        &mut output.source_name,
        &mut output.warnings,
    );
    for (index, value) in page.observations.into_iter().enumerate() {
        let row = ROW_SCHEMA
            .validate(&value)
            .map_err(|e| e.to_string())
            .and_then(|()| serde_json::from_value::<Row>(value).map_err(|e| e.to_string()))
            .and_then(|row| project(row, page_number, catalog));
        match row {
            Ok(row) => output.observations.push(row),
            Err(reason) => output
                .diagnostics
                .push(json!({"page":page_number,"row":index+1,"reason":reason})),
        }
    }
    Ok(output)
}

fn project(row: Row, page: i64, catalog: &MetricCatalog) -> Result<ImportedBloodTestItem, String> {
    if row.source.page != page || row.source.quote.trim().is_empty() {
        return Err("Missing row evidence on this page".into());
    }
    for (value, evidence) in [
        (&row.sampled_at, row.date_evidence),
        (&row.raw_unit, row.unit_evidence),
    ] {
        match (value, evidence) {
            (None, None) => {}
            (Some(_), Some(c)) if c.page == page && !c.quote.trim().is_empty() => {}
            _ => return Err("Missing or inconsistent field citation".into()),
        }
    }
    let mut raw_name = row.raw_name;
    if let Some(code) = row.printed_loinc {
        match crate::laboratory::split_test_code(&raw_name).1 {
            Some(existing) if existing != code => return Err("Conflicting printed codes".into()),
            None => raw_name = format!("{raw_name} ({code})"),
            _ => {}
        }
    }
    let mut item = ImportedBloodTestItem {
        raw_name,
        raw_lab_code: row.raw_lab_code,
        raw_result: row.raw_result,
        raw_unit: row.raw_unit,
        reference_range: row.reference_range,
        report_flag: row.report_flag,
        sampled_at: row.sampled_at,
        source: row.source,
        metric_id: None,
        unmapped_choice: None,
        notes: None,
        ocr_mapping_note: None,
        ocr_metric_candidate: None,
        ocr_section_heading: row.section_heading,
        ocr_new_metric: None,
        ocr_normalization: None,
    };
    item.validate(page).map_err(|e| e.to_string())?;
    match row.proposal {
        Proposal::Existing { metric_id } => {
            let custom = catalog.metrics.iter().find(|m| m.metric_id == metric_id);
            if crate::laboratory::known_ocr_metric(&metric_id, &catalog.metrics)
                && crate::laboratory::name_identifies_target(
                    &item.raw_name,
                    &metric_id,
                    custom,
                    catalog.printed_aliases.get(&metric_id),
                )
                && crate::laboratory::association_units_compatible(
                    &metric_id,
                    crate::laboratory::metric_standard_unit(&metric_id, custom),
                    &item,
                )
            {
                item.ocr_metric_candidate = Some(metric_id);
            } else {
                item.ocr_mapping_note = Some("Review the proposed item against the source.".into());
            }
        }
        Proposal::New {
            name,
            standard_unit,
        } => {
            let proposal = NewMetric {
                name,
                standard_unit,
                loinc_code: None,
            };
            if proposal.is_valid() {
                item.ocr_new_metric = Some(proposal);
            }
        }
        Proposal::Unresolved { reason } => item.ocr_mapping_note = Some(reason),
    }
    // Threshold and specimen evidence remains in the archived content. A quote alone cannot
    // verify the scope of an assay definition against its page image.
    Ok(item)
}

#[test]
fn replay_dates_and_isolate_a_malformed_sibling() {
    let content = include_str!("../../../tests/backend_api/fixtures/ocr-eval/dates-v23.json");
    assert!(include_str!("../prompts/laboratory-v23.txt").contains(VERSION));
    let mut raw: Value = serde_json::from_str(content).unwrap();
    for (name, expected) in [("candidate", 3), ("candidate-invalid", 2)] {
        if expected == 2 {
            raw["observations"][1]["raw_result"] = json!(false);
        }
        let output = decode(&raw.to_string(), 1, &MetricCatalog::default()).unwrap();
        assert_eq!(output.observations.len(), expected);
        assert!(output.observations.iter().all(|r| r.metric_id.is_none()));
        assert_eq!(output.observations.last().unwrap().sampled_at, None);
        if expected == 2 {
            assert_eq!(output.diagnostics[0]["row"], 2);
        }
        if let Some(dir) = std::env::var_os("LLH_REPLAY_OUTPUT") {
            std::fs::write(
                std::path::PathBuf::from(dir).join(format!("{name}.json")),
                serde_json::to_vec_pretty(&output).unwrap(),
            )
            .unwrap();
        }
    }
    assert!(decode(content, 2, &MetricCatalog::default()).is_err());
    raw["observations"][0]["metric_id"] = json!("wbc");
    raw["observations"][2]["sampled_at"] = json!("2026-08-15");
    raw["source_name"] = json!("Apple Health");
    let decoded = decode(&raw.to_string(), 1, &MetricCatalog::default()).unwrap();
    assert_eq!(decoded.diagnostics.len(), 3);
    assert!(decoded.source_name.is_none());
}
