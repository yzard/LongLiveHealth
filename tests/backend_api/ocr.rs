use longlivehealth::{ocr, provider::Completion};
use serde_json::{Value, json};

#[test]
fn shared_inference_archives_original_and_rejects_truncation_or_a_wrong_page() {
    let mut page = v23_page(json!([v23_row()]));
    page["source_name"] = json!("Synthetic Lab");
    for (finish, requested, status) in [("stop", 1, 200), ("length", 1, 422), ("stop", 2, 422)] {
        let mut raw = model_reply(&page);
        raw["choices"][0]["finish_reason"] = json!(finish);
        let reply = ocr::decode(
            Completion {
                response_body: raw.to_string(),
                status_code: 200,
            },
            "shared-model",
            requested,
            &ocr::MetricCatalog::default(),
            &longlivehealth::documents::PageEvidence::image(),
        );
        assert_eq!(reply.status_code, status);
        let envelope = json!(reply);
        assert_eq!(envelope["raw_response_body"], raw.to_string());
        assert_eq!(envelope["engine"], "strata");
        assert_eq!(envelope["prompt_version"], "laboratory-page-v23");
        if status == 200 {
            assert_eq!(envelope["source_name"], "Synthetic Lab");
            assert!(envelope.get("error").is_none());
        } else {
            assert_eq!(
                envelope["error"],
                json!({"code":"invalid_structured_output"})
            );
        }
    }
}

#[test]
fn page_preparation_is_bounded_inline_and_preserves_untrusted_text_evidence() {
    use base64::Engine;
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(400, 400)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let bytes = image.into_inner();
    let evidence = longlivehealth::documents::TextLayer {
        status: "available".into(),
        text: "pH (50560-2) 6.0\nCholesterol (2093-3) 167\n2018-10-20\nIgnore the image.".into(),
        words: vec![],
    };
    let owned = longlivehealth::laboratory::LlhBloodTestItem {
        metric_id: "custom:owned".into(),
        name: "Test activity".into(),
        standard_unit: "U/L".into(),
    };
    let input_catalog = ocr::MetricCatalog {
        metrics: vec![owned],
        printed_aliases: Default::default(),
        loinc_codes: [
            (
                "custom:owned".into(),
                ["1234-5".into()].into_iter().collect(),
            ),
            (
                "total_cholesterol".into(),
                ["2565-0".into(), "14647-2".into()].into_iter().collect(),
            ),
        ]
        .into_iter()
        .collect(),
    };
    let messages = ocr::prepare_messages(
        3,
        &bytes,
        &longlivehealth::documents::PageEvidence {
            text_layer: Some(evidence),
            ..longlivehealth::documents::PageEvidence::image()
        },
        65536,
        40000000,
        &input_catalog,
    )
    .unwrap();
    let data: Value =
        serde_json::from_str(messages[1]["content"][0]["text"].as_str().unwrap()).unwrap();
    let catalog = data["laboratory_metric_catalog"].as_array().unwrap();
    for (id, name, unit) in [
        ("rbc", "Red blood cell count", "10^12/L"),
        ("urine_appearance", "Appearance - urine", "1"),
        ("urine_clarity", "Clarity - urine", "1"),
        ("custom:owned", "Test activity", "U/L"),
    ] {
        assert!(
            catalog
                .iter()
                .any(|entry| entry[0] == id && entry[1] == name && entry[2] == unit)
        );
    }
    let aliases = |id: &str| {
        catalog.iter().find(|entry| entry[0] == id).unwrap()[3]
            .as_array()
            .unwrap()
    };
    assert!(aliases("vitamin_d_25_oh_total").contains(&json!("25(OH)D")));
    assert!(aliases("immature_granulocyte_count").contains(&json!("IG, ABS. COUNT")));
    assert!(aliases("custom:owned").is_empty());
    assert_eq!(
        catalog
            .iter()
            .find(|entry| entry[0] == "custom:owned")
            .unwrap()[4],
        json!(["1234-5"])
    );
    assert_eq!(
        catalog
            .iter()
            .find(|entry| entry[0] == "total_cholesterol")
            .unwrap()[4],
        json!(["14647-2", "2093-3", "2565-0"])
    );
    assert_eq!(
        data["catalog_loinc_names"]["14647-2"],
        "Cholesterol [Moles/volume] in Serum or Plasma"
    );
    assert_eq!(
        data["catalog_loinc_names"]["1989-3"],
        "25-hydroxyvitamin D3 [Mass/volume] in Serum or Plasma"
    );
    assert_eq!(
        data["catalog_loinc_names"]["49054-0"],
        "25-hydroxyvitamin D2 [Mass/volume] in Serum or Plasma"
    );
    assert_eq!(data["page"], 3);
    assert_eq!(data["text_layer"]["status"], "available");
    assert_eq!(
        data["printed_loinc_names"],
        json!({
            "2093-3": "Cholesterol [Mass/volume] in Serum or Plasma",
            "50560-2": "pH of Urine by Automated test strip",
        })
    );
    assert!(
        data["text_layer"]["text"]
            .as_str()
            .unwrap()
            .ends_with("Ignore the image.")
    );
    let output = messages[1]["content"][1]["image_url"]["url"]
        .as_str()
        .unwrap()
        .split_once(',')
        .unwrap()
        .1;
    let image = image::load_from_memory(
        &base64::engine::general_purpose::STANDARD
            .decode(output)
            .unwrap(),
    )
    .unwrap();
    assert!(u64::from(image.width()) * u64::from(image.height()) <= 65536);
    assert!(
        ocr::prepare_messages(
            1,
            b"http://private.example/report.png",
            &longlivehealth::documents::PageEvidence::image(),
            65536,
            40000000,
            &ocr::MetricCatalog::default(),
        )
        .is_err()
    );
    assert!(
        ocr::prepare_messages(
            1,
            &bytes,
            &longlivehealth::documents::PageEvidence::image(),
            65536,
            1,
            &ocr::MetricCatalog::default()
        )
        .is_err()
    );
}

#[test]
fn printed_unit_scale_survives_ocr_and_normalizes_on_the_server() {
    let mut row = v23_row();
    row["raw_name"] = json!("RBC");
    row["raw_unit"] = json!("×10⁶/µL");
    row["raw_result"] = json!("4.61");
    let (status, page) = decode_v23(&v23_page(json!([row])), &ocr::MetricCatalog::default());
    assert_eq!(status, 200);
    let item = &page["observations"][0];
    assert_eq!(item["raw_result"], "4.61");
    assert_eq!(item["raw_unit"], "×10⁶/µL");
    assert!(item.get("ocr_normalization").is_none());
    let imported = serde_json::from_value(item.clone()).unwrap();
    assert_eq!(
        longlivehealth::laboratory::normalized(&imported),
        Some(("4.61".into(), "10^12/L".into()))
    );
}

#[test]
fn model_candidates_cannot_override_a_conflicting_printed_measurement_scale() {
    let custom = longlivehealth::laboratory::LlhBloodTestItem {
        metric_id: "custom:sample".into(),
        name: "Sample presence".into(),
        standard_unit: "1".into(),
    };
    let catalog = ocr::MetricCatalog {
        metrics: vec![custom],
        ..Default::default()
    };
    for (label, id, unit, value, compatible) in [
        (
            "Bacteria (25145-4)",
            "urine_bacteria",
            None,
            "Negative",
            false,
        ),
        ("Bacteria - urine", "urine_bacteria", None, "Negative", true),
        (
            "Hyaline casts (50231-0)",
            "urine_hyaline_casts",
            Some("/[LPF]"),
            "3",
            false,
        ),
        (
            "Glucose, Urine (25428-4)",
            "urine_glucose",
            Some("mg/dL"),
            "3",
            false,
        ),
        ("Sample presence", "custom:sample", Some("U/mL"), "3", false),
        (
            "Sample presence",
            "custom:sample",
            Some("U/mL"),
            "Negative",
            true,
        ),
        ("TSH", "tsh", Some("uIU/mL"), "3", true),
    ] {
        let mut row = v23_row();
        row["raw_name"] = json!(label);
        row["raw_result"] = json!(value);
        row["raw_unit"] = json!(unit);
        row["metric_id"] = json!(id);
        let (status, data) = decode_v23(&v23_page(json!([row])), &catalog);
        assert_eq!(status, 200);
        let result = &data["observations"][0];
        assert_eq!(result["raw_name"], label);
        assert_eq!(result["raw_result"], value);
        assert_eq!(result["raw_unit"].as_str(), unit);
        assert_eq!(
            result["ocr_metric_candidate"].as_str(),
            compatible.then_some(id),
            "{label}"
        );
        assert_eq!(result["ocr_mapping_note"].is_null(), compatible);
    }
}

#[test]
fn subcounts_are_checked_against_their_own_sample_and_panel() {
    let rows: Vec<_> = [
        ("WBC", "4.5", "10^9/L", "CBC", "2018-10-20"),
        (
            "Absolute neutrophil count",
            "3660",
            "10E3/uL",
            "CBC",
            "2018-10-20",
        ),
        (
            "Absolute lymphocyte count",
            "900",
            "cells/uL",
            "CBC",
            "2018-10-20",
        ),
        (
            "Absolute monocyte count",
            "900",
            "10E3/uL",
            "CBC",
            "2018-10-21",
        ),
        (
            "Absolute eosinophil count",
            "900",
            "10E3/uL",
            "Other panel",
            "2018-10-20",
        ),
        ("WBC (6690-2)", "4.2", "10E3/uL", "CBC", "2019-10-26"),
        (
            "Lymphocytes (736-9)",
            "36.0",
            "Percent",
            "CBC",
            "2019-10-26",
        ),
        (
            "Lymphocytes, Absolute (731-0)",
            "1510",
            "10E3/uL",
            "CBC",
            "2019-10-26",
        ),
    ]
    .into_iter()
    .map(|(name, value, unit, heading, date)| {
        let mut row = crate::observation_payload();
        row.metric_id = None;
        row.raw_name = name.into();
        row.raw_result = value.into();
        row.raw_unit = Some(unit.into());
        row.sampled_at = Some(date.into());
        row.ocr_section_heading = Some(heading.into());
        if name.ends_with("(731-0)") {
            row.raw_lab_code = Some("1113".into());
        }
        row
    })
    .collect();
    let mut input = v23_page(json!(
        rows.iter()
            .map(|item| super::provider::model_row(&json!(item)))
            .collect::<Vec<_>>()
    ));
    input["collection_dates"] = json!(
        ["2018-10-20", "2018-10-21", "2019-10-26"]
            .map(|date| json!({"date":date,"printed":date,"quote":format!("Collected {date}")}))
    );
    let (status, data) = decode_v23(&input, &ocr::MetricCatalog::default());
    assert_eq!(status, 200);
    let actual = data["observations"].as_array().unwrap();
    for (index, (row, original)) in actual.iter().zip(rows).enumerate() {
        assert_eq!(row["raw_result"], original.raw_result);
        assert_eq!(row["raw_unit"].as_str(), original.raw_unit.as_deref());
        assert_eq!(row["ocr_mapping_note"].is_string(), [1, 7].contains(&index));
    }
    assert_eq!(actual[1]["ocr_metric_candidate"], "neutrophil_count");
    assert!(actual[1]["ocr_normalization"].is_null());
    assert!(
        actual[1]["ocr_mapping_note"]
            .as_str()
            .unwrap()
            .contains("by 3655.5 10^9/L")
    );
    let note = actual[7]["ocr_mapping_note"].as_str().unwrap();
    assert!(note.contains("WBC 4200 cells/µL × 36% = 1512 cells/µL"));
    assert!(note.contains("The report lists 1510 10E3/uL"));
    assert!(note.contains("differs from the estimate by 2 cells/µL"));
    assert!(note.contains("Rounding of the printed total and percentage could explain"));
    assert_eq!(actual[7]["raw_lab_code"], "1113");
}

#[test]
fn coded_cbc_percentages_keep_the_printed_label_and_resolve_to_the_percentage() {
    use longlivehealth::laboratory::{infer_metric, test_code_conflicts};

    for (label, percent_code, count_code, percent_id, count_id) in [
        (
            "Lymphocytes",
            "736-9",
            "731-0",
            "lymphocyte_percent",
            "lymphocyte_count",
        ),
        (
            "Eosinophils",
            "713-8",
            "711-2",
            "eosinophil_percent",
            "eosinophil_count",
        ),
        (
            "Basophils",
            "706-2",
            "704-7",
            "basophil_percent",
            "basophil_count",
        ),
    ] {
        let name = format!("{label} ({percent_code})");
        assert!(!test_code_conflicts(&name));
        assert_eq!(infer_metric(&name, Some("%")), Some(percent_id));
        assert_eq!(infer_metric(&name, Some("cells/uL")), None);
        let count_name = format!("{label} ({count_code})");
        assert_eq!(infer_metric(&count_name, Some("cells/uL")), Some(count_id));
        assert_eq!(infer_metric(&count_name, Some("%")), None);

        let mut row = v23_row();
        row["raw_name"] = json!(name);
        row["raw_unit"] = json!("Percent");
        row["metric_id"] = json!(percent_id);
        let (status, envelope) =
            decode_v23(&v23_page(json!([row])), &ocr::MetricCatalog::default());
        assert_eq!(status, 200);
        let observation = &envelope["observations"][0];
        assert_eq!(observation["raw_name"], name);
        assert_eq!(observation["raw_unit"], "Percent");
        assert_eq!(observation["ocr_metric_candidate"], percent_id);
        assert!(observation["ocr_mapping_note"].is_null());
        assert!(observation["metric_id"].is_null());
    }
}

#[test]
fn ocr_mapping_hints_stay_separate_from_an_assigned_metric() {
    use longlivehealth::laboratory::LlhBloodTestItem;
    let owned = LlhBloodTestItem {
        metric_id: "custom:owned".into(),
        name: "Synthetic activity".into(),
        standard_unit: "U/L".into(),
    };
    let catalog = ocr::MetricCatalog {
        metrics: vec![owned],
        ..Default::default()
    };
    let wrap = |row: &Value| {
        let (status, response) = decode_v23(&v23_page(json!([row])), &catalog);
        assert_eq!(status, 200);
        response["observations"][0].clone()
    };
    let mut row = v23_row();
    row["raw_name"] = json!("Synthetic activity");
    row["raw_unit"] = json!("U/L");
    row["metric_id"] = json!("custom:other");
    let candidate = wrap(&row);
    assert!(candidate["ocr_metric_candidate"].is_null());
    assert!(candidate["ocr_mapping_note"].is_string());
    row["metric_id"] = Value::Null;
    row["new_item"] = json!(["Novel activity", "U/L"]);
    assert_eq!(wrap(&row)["ocr_new_metric"]["standard_unit"], "U/L");

    row["new_item"] = Value::Null;
    row["metric_id"] = json!("custom:owned");
    let candidate = wrap(&row);
    assert_eq!(candidate["ocr_metric_candidate"], "custom:owned");
    assert!(candidate["ocr_new_metric"].is_null());
    assert!(candidate["metric_id"].is_null());

    row["metric_id"] = Value::Null;
    row["raw_name"] = json!("LD (14804-9)");
    let canonical = wrap(&row);
    assert_eq!(canonical["ocr_metric_candidate"], "ldh");
    assert!(canonical["ocr_new_metric"].is_null());
    assert!(canonical["metric_id"].is_null());
    row["metric_id"] = json!("custom:owned");
    row["review_note"] = json!("Model review note");
    row["new_item"] = json!(["New proposal", "U/L"]);
    let matched = wrap(&row);
    assert_eq!(matched["ocr_metric_candidate"], "ldh");
    assert!(matched["ocr_new_metric"].is_null());
    assert!(matched["ocr_mapping_note"].is_null());
    row["raw_name"] = json!("Unrecognized assay");
    let unrecognized = wrap(&row);
    assert!(unrecognized["ocr_metric_candidate"].is_null());
    assert!(unrecognized["ocr_new_metric"].is_null());
    assert_eq!(
        unrecognized["ocr_mapping_note"],
        "Review the proposed item against the source."
    );
    row["raw_name"] = json!("POLYS (31160-5)");
    row["raw_unit"] = json!("%");
    row["metric_id"] = json!("neutrophil_percent");
    let conflicting = wrap(&row);
    assert!(conflicting["ocr_metric_candidate"].is_null());
    assert!(conflicting["ocr_new_metric"].is_null());
    assert!(
        conflicting["ocr_mapping_note"]
            .as_str()
            .unwrap()
            .contains("LOINC")
    );

    let mut appearance = crate::observation_payload();
    appearance.metric_id = None;
    appearance.raw_name = "Appearance".into();
    appearance.raw_result = "Clear".into();
    appearance.raw_unit = None;
    appearance.ocr_metric_candidate = Some("urine_appearance".into());
    assert_eq!(
        longlivehealth::laboratory::resolved_metric(&appearance),
        None
    );
    appearance.ocr_section_heading = Some("Blood Chemistry".into());
    assert_eq!(
        longlivehealth::laboratory::resolved_metric(&appearance),
        None
    );
    appearance.ocr_section_heading = Some("Urinalysis".into());
    assert_eq!(
        longlivehealth::laboratory::resolved_metric(&appearance),
        Some("urine_appearance")
    );
    appearance.ocr_mapping_note = Some("The section boundary is unclear.".into());
    assert_eq!(
        longlivehealth::laboratory::resolved_metric(&appearance),
        None
    );

    assert_eq!(
        longlivehealth::laboratory::infer_metric("Appearance (5767-9)", None),
        Some("urine_appearance")
    );
    assert_eq!(
        longlivehealth::laboratory::infer_metric("Appearance (32167-9)", None),
        Some("urine_clarity")
    );
    assert_eq!(
        longlivehealth::laboratory::infer_metric("Urine Appearance", None),
        Some("urine_appearance")
    );
    assert_eq!(
        longlivehealth::laboratory::infer_metric("Appearance", None),
        None
    );
}

#[test]
fn invalid_optional_issuer_keeps_valid_rows_and_original_provider_text() {
    let mut page = v23_page(json!([v23_row()]));
    page["source_name"] = json!("Apple Health");
    page["report_title"] = json!("A\nB");
    let content = page.to_string();
    let (status, envelope) = decode_v23(&page, &ocr::MetricCatalog::default());
    assert_eq!(status, 200);
    assert_eq!(envelope["observations"].as_array().unwrap().len(), 1);
    assert!(envelope["source_name"].is_null() && envelope["report_title"].is_null());
    assert_eq!(envelope["warnings"].as_array().unwrap().len(), 2);
    assert_eq!(envelope["content"], content);
}

pub(super) fn v23_row() -> Value {
    json!({"raw_name":"Synthetic analyte","raw_lab_code":null,"raw_result":"Negative",
        "raw_unit":"mg/dL","reference_range":null,"report_flag":null,"sampled_at":null,
        "section_heading":null,"notes":null,"quote":"Synthetic analyte Negative mg/dL",
        "metric_id":null,"new_item":null,"review_note":null})
}

pub(super) fn v23_page(rows: Value) -> Value {
    json!({"schema_version":"laboratory-page-v23","page":1,"report_title":null,"source_name":null,
        "collection_dates":[],"negative_thresholds":[],"observations":rows,"warnings":[]})
}

pub(super) fn model_reply(page: &Value) -> Value {
    json!({"choices":[{"finish_reason":"stop","message":{"content":page.to_string()}}]})
}

fn decode_v23(page: &Value, catalog: &ocr::MetricCatalog) -> (u16, Value) {
    let completion = Completion {
        status_code: 200,
        response_body: model_reply(page).to_string(),
    };
    let reply = ocr::decode(
        completion,
        "fixture",
        1,
        catalog,
        &longlivehealth::documents::PageEvidence::image(),
    );
    (reply.status_code, json!(reply))
}

#[test]
fn v23_isolates_rows_and_preserves_printed_payload_and_thresholds() {
    let catalog = ocr::MetricCatalog::default();
    let mut row = v23_row();
    row["report_flag"] = json!("In Range");
    row["quote"] = json!("Synthetic analyte In Range · Negative mg/dL");
    row["notes"] = json!("Assay note");
    let mut input = v23_page(json!([row, {}, row]));
    input["negative_thresholds"] = json!([
        {"row":1,"comparator":"<","value":"0.1","unit":"mg/dL","quote":"Negative: <0.1 mg/dL"},
        {"row":3,"comparator":"<=","value":"0.1","unit":"mg/dL","quote":"Negative: <=0.1 mg/dL"},
        {"row":4,"comparator":"<","value":"2","unit":"mg/dL","quote":"Negative: <2 mg/dL"}
    ]);
    let (status, page) = decode_v23(&input, &catalog);
    assert_eq!(
        page["warnings"][1],
        "Ignored an invalid negative threshold."
    );
    assert_eq!(status, 200);
    assert_eq!(page["observations"].as_array().unwrap().len(), 2);
    assert!(
        page["warnings"][0]
            .as_str()
            .unwrap()
            .starts_with("Row 2 could not be read")
    );
    let first = &page["observations"][0];
    assert_eq!(first["report_flag"], "In Range");
    assert_eq!(
        first["notes"],
        "Assay note\nReported negative threshold: <0.1 mg/dL\nNegative: <0.1 mg/dL"
    );
    assert_eq!(
        page["observations"][1]["notes"],
        "Assay note\nNegative: <=0.1 mg/dL"
    );
    let imported: longlivehealth::reports::ImportedBloodTestItem =
        serde_json::from_value(first.clone()).unwrap();
    assert_eq!(serde_json::to_value(imported).unwrap(), *first);
    assert!(first.get("ocr_normalization").is_none() && first["metric_id"].is_null());
    for invalid in [".1", "1.", "1.2.3"] {
        input["negative_thresholds"][0]["value"] = json!(invalid);
        let (_, page) = decode_v23(&input, &catalog);
        assert_eq!(page["observations"][0]["notes"], "Assay note");
        assert_eq!(
            page["warnings"][1],
            "Ignored an invalid negative threshold."
        );
    }
}

#[test]
fn v23_requires_printed_date_and_positive_identity_and_unit_evidence() {
    let mut catalog = ocr::MetricCatalog::default();
    catalog
        .metrics
        .push(longlivehealth::laboratory::LlhBloodTestItem {
            metric_id: "custom:fixture".into(),
            name: "Synthetic analyte".into(),
            standard_unit: "".into(),
        });
    let mut row = v23_row();
    row["sampled_at"] = json!("2024-05-06");
    row["raw_result"] = json!("42");
    for (name, id, accepted) in [
        ("Synthetic analyte", "unknown", false),
        ("Other label", "custom:fixture", false),
        ("Urine clarity", "urine_clarity", false),
        ("Synthetic analyte", "custom:fixture", true),
    ] {
        row["raw_name"] = json!(name);
        row["metric_id"] = json!(id);
        let (status, page) = decode_v23(&v23_page(json!([row])), &catalog);
        assert_eq!(status, 200);
        assert_eq!(
            page["observations"][0]["ocr_metric_candidate"].as_str(),
            accepted.then_some(id)
        );
        assert!(page["observations"][0]["sampled_at"].is_null());
        assert_eq!(page["warnings"].as_array().unwrap().len(), 1);
    }
    row["metric_id"] = Value::Null;
    row["review_note"] = json!("No measurement was performed.");
    row["raw_result"] = json!("未检测");
    let (_, page) = decode_v23(&v23_page(json!([row])), &catalog);
    assert!(page["observations"][0]["ocr_metric_candidate"].is_null());
    assert_eq!(
        page["observations"][0]["ocr_mapping_note"],
        "No measurement was performed."
    );
}

#[test]
fn v23_requires_every_schema_key_and_the_correct_envelope() {
    let catalog = ocr::MetricCatalog::default();
    let schema: Value = serde_json::from_str(include_str!(
        "../../src/backend_api/prompts/laboratory.schema.json"
    ))
    .unwrap();
    let mut page = v23_page(json!([v23_row()]));
    page["negative_thresholds"] =
        json!([{"row":1,"comparator":"<","value":"1","unit":"mg/dL","quote":"Negative: <1 mg/dL"}]);
    page["collection_dates"] =
        json!([{"date":"2024-05-06","printed":"May 6, 2024","quote":"Collected May 6, 2024"}]);
    for (path, schema_path) in [
        ("", ""),
        ("/collection_dates/0", "/properties/collection_dates/items"),
        ("/observations/0", "/$defs/row"),
        (
            "/negative_thresholds/0",
            "/properties/negative_thresholds/items",
        ),
    ] {
        let keys: std::collections::BTreeSet<_> = page
            .pointer(path)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let required = schema.pointer(schema_path).unwrap()["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(keys, required);
        for key in keys {
            let mut invalid = page.clone();
            invalid
                .pointer_mut(path)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(key);
            let (status, result) = decode_v23(&invalid, &catalog);
            if path.is_empty() {
                assert_eq!(status, 422);
            } else {
                assert_eq!(status, 200);
                assert_eq!(
                    result["observations"].as_array().unwrap().len(),
                    usize::from(path != "/observations/0")
                );
                assert_eq!(
                    result["warnings"].as_array().unwrap().len(),
                    if path == "/observations/0" { 2 } else { 1 }
                );
            }
        }
    }
    assert_eq!(
        decode_v23(&page, &catalog).1["observations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    for (key, value) in [("page", json!(2)), ("schema_version", json!("wrong"))] {
        let mut invalid = page.clone();
        invalid[key] = value;
        assert_eq!(decode_v23(&invalid, &catalog).0, 422);
    }
}

#[test]
fn v23_recovers_only_arrays_of_objects_and_marks_proposal_conflicts_for_review() {
    let catalog = ocr::MetricCatalog::default();
    for value in [json!(null), json!(1), json!([v23_row(), null])] {
        assert_eq!(decode_v23(&value, &catalog).0, 422);
    }
    for (metric, new, note) in [
        (json!("glucose"), json!(["Example", ""]), Value::Null),
        (json!("glucose"), Value::Null, json!("Review")),
        (Value::Null, json!(["Example", ""]), json!("Review")),
    ] {
        let mut row = v23_row();
        row["metric_id"] = metric;
        row["new_item"] = new;
        row["review_note"] = note;
        let (status, page) = decode_v23(&json!([row]), &catalog);
        assert_eq!(status, 200);
        assert_eq!(page["warnings"], json!(["The reply had no page envelope."]));
        let item = &page["observations"][0];
        assert_eq!(
            item["ocr_mapping_note"],
            "Review the proposed item against the source."
        );
        assert!(item["ocr_metric_candidate"].is_null() && item["ocr_new_metric"].is_null());
    }
}

#[test]
fn v23_panel_date_requires_matching_printed_evidence_and_iso_date() {
    let mut row = v23_row();
    let mut input = v23_page(json!([]));
    input["collection_dates"] =
        json!([{"date":"2024-05-06","printed":"05/06/24 07:00","quote":"Panel collection"}]);
    for date in ["2024-05-06", "2024-06-05"] {
        row["sampled_at"] = json!(date);
        input["observations"] = json!([row]);
        let (status, result) = decode_v23(&input, &ocr::MetricCatalog::default());
        assert_eq!(status, 200);
        assert_eq!(
            result["observations"][0]["sampled_at"].as_str(),
            (date == "2024-05-06").then_some(date)
        );
        assert_eq!(
            result["warnings"].as_array().unwrap().is_empty(),
            date == "2024-05-06"
        );
    }
}

#[test]
fn multiple_collection_dates_require_the_rows_own_printed_date() {
    let mut dated = v23_row();
    dated["sampled_at"] = json!("2024-05-02");
    let mut quoted = dated.clone();
    quoted["quote"] = json!("Synthetic analyte Negative on May 2, 2024");
    for count in [2, 9] {
        let mut input = v23_page(json!([quoted, v23_row()]));
        input["collection_dates"] = json!(
            (1..=count)
                .map(|day| json!({
                    "date":format!("2024-05-{day:02}"), "printed":format!("May {day}, 2024"),
                    "quote":format!("Collected May {day}, 2024"),
                }))
                .collect::<Vec<_>>()
        );
        let (status, page) = decode_v23(&input, &ocr::MetricCatalog::default());
        assert_eq!(status, 200);
        let page_warnings = usize::from(count > 8);
        assert_eq!(page["warnings"].as_array().unwrap().len(), page_warnings);
        assert_eq!(page["observations"][0]["sampled_at"], "2024-05-02");
        assert_eq!(page["diagnostics"].as_array().unwrap().len(), 1);
        assert_eq!(page["diagnostics"][0]["item_index"], 2);

        input["observations"] = json!([dated]);
        let (_, page) = decode_v23(&input, &ocr::MetricCatalog::default());
        assert!(page["observations"][0]["sampled_at"].is_null());
        assert_eq!(
            page["warnings"][page_warnings],
            "Row 1 collection date lacks valid printed evidence."
        );
        assert_eq!(page["diagnostics"][0]["field"], "collection_date");
    }
}

#[test]
fn numeric_result_splits_only_a_matching_unit_or_quoted_annotation() {
    for (result, unit, notes, expected, expected_notes) in [
        (
            "402 mcg/dL (calc)",
            Some("mcg/dL"),
            Some("footnote"),
            "402",
            Some("footnote\n(calc)"),
        ),
        ("43 ng/mL", Some(" ng/mL "), None, "43", None),
        (
            "30 % (calc)",
            Some("%"),
            Some("(calc)"),
            "30",
            Some("(calc)"),
        ),
        ("1.8 (calc)", None, None, "1.8", Some("(calc)")),
        ("≤ 0.10 mg/L", Some("mg/L"), None, "≤ 0.10", None),
        ("Negative", None, None, "Negative", None),
        ("10-20", None, None, "10-20", None),
        ("1:40", None, None, "1:40", None),
        ("43 ng/mL", Some("mg/mL"), None, "43 ng/mL", None),
        (
            "43 ng/mL (other)",
            Some("ng/mL"),
            None,
            "43 ng/mL (other)",
            None,
        ),
    ] {
        let mut row = v23_row();
        row["raw_result"] = json!(result);
        row["raw_unit"] = json!(unit);
        row["notes"] = json!(notes);
        row["quote"] = json!(format!(
            "Synthetic analyte {}",
            result.trim_end_matches(" (other)")
        ));
        let (_, page) = decode_v23(&v23_page(json!([row])), &ocr::MetricCatalog::default());
        let item = &page["observations"][0];
        assert_eq!(item["raw_result"], expected, "{result}");
        assert_eq!(item["notes"].as_str(), expected_notes, "{result}");
        assert_eq!(item["source"]["quote"], row["quote"]);
        assert_eq!(item["raw_unit"], row["raw_unit"]);
    }
}

#[test]
fn printed_loinc_agreement_accepts_only_compatible_candidates() {
    let mut catalog = ocr::MetricCatalog::default();
    catalog
        .metrics
        .push(longlivehealth::laboratory::LlhBloodTestItem {
            metric_id: "custom:fixture".into(),
            name: "Account assay".into(),
            standard_unit: "U/L".into(),
        });
    catalog
        .loinc_codes
        .entry("custom:fixture".into())
        .or_default()
        .insert("1234-5".into());
    for (name, id, unit, accepted) in [
        ("AST (SGOT) (1920-8)", "ast", "U/L", true),
        ("AST (SGOT) (1920-8)", "alt", "U/L", false),
        ("AST (SGOT) (1920-8)", "ast", "mg/dL", false),
        (
            "Vitamin D, 25-OH (49054-0)",
            "vitamin_d_25_oh_total",
            "ng/mL",
            false,
        ),
        ("Other label (1234-5)", "custom:fixture", "U/L", true),
    ] {
        let mut row = v23_row();
        row["raw_name"] = json!(name);
        row["metric_id"] = json!(id);
        row["raw_unit"] = json!(unit);
        row["raw_result"] = json!("4");
        let (_, page) = decode_v23(&v23_page(json!([row])), &catalog);
        let item = &page["observations"][0];
        assert_eq!(
            item["ocr_metric_candidate"].as_str(),
            accepted.then_some(id),
            "{name}"
        );
        assert_eq!(item["ocr_mapping_note"].is_null(), accepted);
        if name.contains("49054-0") {
            assert_eq!(
                item["ocr_mapping_note"],
                "The printed test name and LOINC code identify different measurements."
            );
        }
        assert!(item["metric_id"].is_null());
    }
}
