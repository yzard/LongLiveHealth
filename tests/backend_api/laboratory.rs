use crate::observation_payload;
use longlivehealth::laboratory::{canonical_unit, interpret, metrics, normalized};

#[test]
fn analyte_specific_conversions_and_aliases_retain_printed_payload() {
    for (metric, value, unit, expected, standard) in [
        ("ldl_cholesterol", "2.586", "mmol/L", "100", "mg/dL"),
        ("triglycerides", "1.129", "mmol / L", "100", "mg/dL"),
        ("glucose", "5.551", "MMOL/L", "100", "mg/dL"),
        ("creatinine", "88.4", "μmol / l", "1", "mg/dL"),
        ("hemoglobin", "150", "g/L", "15", "g/dL"),
        ("apob", "0.9", "g/L", "90", "mg/dL"),
        ("ferritin", "35", "µg/L", "35", "ng/mL"),
        ("hba1c", "42", "mmol/mol", "5.99416", "%"),
        ("glucose", "100", "MG / DL", "100", "mg/dL"),
        ("albumin", "45", "g/L", "4.5", "g/dL"),
        ("crp", "1", "mg/L", "0.1", "mg/dL"),
        ("wbc", "5", "10^3/µL", "5", "10^9/L"),
        ("wbc", "5", "K/uL", "5", "10^9/L"),
        ("wbc", "5", "x10(3)/uL", "5", "10^9/L"),
        ("wbc", "5", "10*3/uL", "5", "10^9/L"),
        ("wbc", "5", "10*9/L", "5", "10^9/L"),
        ("wbc", "5000000000", "cells/L", "5", "10^9/L"),
        ("wbc", "5000000", "count/mL", "5", "10^9/L"),
        ("wbc", "0.005", "10*12{cells}/L", "5", "10^9/L"),
        ("mcv", "90", "fL", "90", "fL"),
        ("mcv", "0.09", "10*-12.L", "90", "fL"),
        ("alp", "60", "IU/L", "60", "U/L"),
    ] {
        let mut input = observation_payload();
        input.metric_id = Some(metric.into());
        input.raw_result = value.into();
        input.raw_unit = Some(unit.into());
        let before = serde_json::to_value(&input).unwrap();
        assert_eq!(
            normalized(&input),
            Some((expected.into(), standard.into())),
            "{metric} {unit}"
        );
        assert_eq!(serde_json::to_value(input).unwrap(), before);
    }
    assert_eq!(canonical_unit("Mmol/L"), None);
    assert_eq!(canonical_unit("m9/dL"), None);
    for metric in metrics() {
        assert!(metric.accepted_units.contains(&metric.standard_unit));
    }
}

#[test]
fn bounds_are_converted_without_becoming_exact_trend_values() {
    let mut input = observation_payload();
    input.metric_id = Some("glucose".into());
    input.raw_unit = Some("mmol/L".into());
    for (printed, lower, upper, inclusive) in [
        ("<5.551", None, Some("100"), false),
        ("≤5.551", None, Some("100"), true),
        (">=5.551", Some("100"), None, true),
        ("5.551–11.102", Some("100"), Some("200"), true),
    ] {
        input.raw_result = printed.into();
        let derived = interpret(&input).result;
        assert_eq!(derived.lower.as_deref(), lower);
        assert_eq!(derived.upper.as_deref(), upper);
        if lower.is_some() {
            assert_eq!(derived.lower_inclusive, Some(inclusive));
        } else {
            assert_eq!(derived.upper_inclusive, Some(inclusive));
        }
        assert!(normalized(&input).is_none());
    }
}

#[test]
fn trailing_digit_in_a_printed_reference_is_part_of_the_bound() {
    let mut input = observation_payload();
    input.metric_id = Some("creatinine".into());
    input.raw_unit = Some("mg/dL".into());
    input.reference_range = Some("0.67-1.31".into());
    let reference = interpret(&input).reference;
    assert_eq!(reference.lower.as_deref(), Some("0.67"));
    assert_eq!(reference.upper.as_deref(), Some("1.31"));
    assert_eq!(reference.unit.as_deref(), Some("mg/dL"));
}

#[test]
fn reference_units_and_hba1c_affine_conversion_do_not_invent_context() {
    let mut input = observation_payload();
    input.metric_id = Some("glucose".into());
    input.raw_unit = Some("mg/dL".into());
    input.reference_range = Some("5.551 - 11.102 mmol/L".into());
    let reference = interpret(&input).reference;
    assert_eq!(reference.lower.as_deref(), Some("100"));
    assert_eq!(reference.upper.as_deref(), Some("200"));
    assert_eq!(reference.unit_origin, "reference_explicit");
    input.reference_range = Some("Male: <100; Female: <90 mg/dL".into());
    assert_eq!(interpret(&input).reference.status, "unparsed_reference");
    input.metric_id = Some("hba1c".into());
    input.raw_unit = Some("mmol/mol".into());
    input.reference_range = Some("<42".into());
    assert_eq!(
        interpret(&input).reference.upper.as_deref(),
        Some("5.99416")
    );
    assert_eq!(interpret(&input).reference.rule, Some("hba1c-ifcc-ngsp"));
}

#[test]
fn unknown_ambiguous_overflow_and_unmapped_values_remain_explicit() {
    let mut input = observation_payload();
    for text in [
        "1,234",
        "positive",
        "-5",
        "1.2.3",
        "<5 or >10",
        "NaN",
        "1_000",
        "0.1%",
        "1e-99",
    ] {
        input.raw_result = text.into();
        assert!(normalized(&input).is_none(), "{text}");
    }
    input.raw_result = "79228162514264337593543950335".into();
    input.raw_unit = Some("g/L".into());
    assert_eq!(interpret(&input).result.status, "overflow");
    input.raw_result = "120".into();
    input.raw_unit = Some("bananas".into());
    assert_eq!(interpret(&input).result.status, "unsupported_unit");
    input.raw_unit = None;
    assert_eq!(interpret(&input).result.status, "missing_unit");
    input.metric_id = None;
    assert_eq!(interpret(&input).result.status, "missing_unit");
    input.raw_name = "Unknown biomarker".into();
    assert_eq!(interpret(&input).result.status, "unmapped_metric");
    input.metric_id = Some("apob".into());
    input.raw_unit = Some("mmol/L".into());
    assert_eq!(interpret(&input).result.status, "unsupported_unit");
}

#[test]
fn small_values_and_identity_precision_are_not_rounded_into_zero() {
    let mut input = observation_payload();
    input.raw_result = "0.0000001".into();
    assert_eq!(normalized(&input).unwrap().0, "0.0000001");
    input.raw_unit = Some("mmol/L".into());
    assert_ne!(normalized(&input).unwrap().0, "0");
}

#[test]
fn clinical_spelling_aliases_keep_prefix_magnitudes_distinct() {
    for (aliases, expected) in [
        (vec!["NG/mL", "NG/ML", "ng/ml", "ng/mL"], "ng/mL"),
        (vec!["NG/dL", "ng/dl", "NG/DL"], "ng/dL"),
        (vec!["x 10(3)/uL", "×10³/µL", "x10^9/L", "10*9/L"], "10^9/L"),
        (vec!["M/uL", "x10(6)/uL", "10^12/L"], "10^12/L"),
        (vec!["uIU/mL", "µIU/ml", "mIU/L"], "mIU/L"),
    ] {
        for alias in aliases {
            assert_eq!(canonical_unit(alias), Some(expected), "{alias}");
        }
    }
    assert_eq!(canonical_unit("/100 WBC’s"), Some("/100 WBC's"));
    assert_ne!(canonical_unit("M/uL"), canonical_unit("K/uL"));
    assert_ne!(canonical_unit("ng/L"), canonical_unit("ng/mL"));
    assert_eq!(canonical_unit("Mmol/L"), None);
}

#[test]
fn report_names_resolve_without_rewriting_originals_or_merging_distinct_tests() {
    use longlivehealth::laboratory::infer_metric;
    for (names, unit, expected) in [
        (
            vec!["ApoB", "Apolipoprotein B", "Apolipoprotein B (ApoB)"],
            "mg/dL",
            "apob",
        ),
        (
            vec!["HDL-Cholesterol", "HDL cholesterol", "HDL-C"],
            "mg/dL",
            "hdl_cholesterol",
        ),
        (
            vec!["ALT", "SGPT", "Alanine Aminotransferase (ALT)"],
            "U/L",
            "alt",
        ),
        (
            vec!["WBC", "White Blood Cell (WBC) Count"],
            "Thousand/uL",
            "wbc",
        ),
        (
            vec!["Lymphocytes", "Lymphocytes, absolute"],
            "cells/uL",
            "lymphocyte_count",
        ),
        (
            vec!["Lymphocytes %", "Lymphocyte percentage"],
            "%",
            "lymphocyte_percent",
        ),
        (
            vec!["hs-CRP", "High-Sensitivity C-Reactive Protein (hs-CRP)"],
            "mg/L",
            "hs_crp",
        ),
        (
            vec!["Free PSA", "Prostate Specific Antigen (PSA), Free"],
            "ng/mL",
            "psa_free",
        ),
    ] {
        for name in names {
            assert_eq!(infer_metric(name, Some(unit)), Some(expected), "{name}");
        }
    }
    assert_ne!(
        infer_metric("Free PSA", Some("ng/mL")),
        infer_metric("Total PSA", Some("ng/mL"))
    );
    assert_ne!(
        infer_metric("CRP", Some("mg/L")),
        infer_metric("hs-CRP", Some("mg/L"))
    );
    assert_ne!(
        infer_metric("Albumin", Some("g/dL")),
        infer_metric("Albumin, Random Urine without Creatinine", Some("mg/dL"))
    );
    assert_eq!(infer_metric("Thyroglobulin", Some("IU/mL")), None);
    assert_eq!(infer_metric("LDL", Some("nmol/L")), None);
    assert_eq!(
        infer_metric("Unknown similar biomarker", Some("mg/dL")),
        None
    );
    let mut input = observation_payload();
    input.metric_id = None;
    input.raw_name = "Basophils".into();
    input.raw_unit = Some("cells/uL".into());
    input.raw_result = "40".into();
    let original = serde_json::to_value(&input).unwrap();
    assert_eq!(normalized(&input), Some(("0.04".into(), "10^9/L".into())));
    assert_eq!(serde_json::to_value(&input).unwrap(), original);
    input.metric_id = Some("wbc".into());
    assert_eq!(
        longlivehealth::laboratory::resolved_metric(&input),
        Some("wbc")
    );
}

#[test]
fn administrative_fields_cannot_be_saved_even_with_a_forged_metric_id() {
    for name in [
        "Specimen Expiration Date",
        "status INFORMATION",
        "Blood bank comment",
        "Accession Number",
        "Patient ID",
    ] {
        let mut payload = observation_payload();
        payload.raw_name = name.into();
        payload.metric_id = Some("glucose".into());
        assert!(payload.validate(1).is_err(), "{name}");
        assert!(longlivehealth::laboratory::resolved_metric(&payload).is_none());
    }
    for name in [
        "Antibody Screen",
        "Glucose - Urine",
        "Thyroglobulin Antibodies",
        "Specimen creatinine",
    ] {
        let mut payload = observation_payload();
        payload.raw_name = name.into();
        payload.metric_id = None;
        assert!(payload.validate(1).is_ok(), "{name}");
    }
}

#[test]
fn apple_volume_prefixes_do_not_accept_count_concentrations() {
    use longlivehealth::apple_health::normalize;
    assert_eq!(normalize(2.0, "10*-3.L", "mL"), Some(2.0));
    assert_eq!(normalize(2000.0, "10⁻⁶L", "mL"), Some(2.0));
    assert_eq!(normalize(2.0, "10⁻⁹L", "nL"), Some(2.0));
    assert_eq!(normalize(2.0, "10⁻¹²L", "pL"), Some(2.0));
    assert_eq!(normalize(2.0, "10^9/L", "mL"), None);
}

#[test]
fn printed_result_unit_suffixes_are_parsed_only_when_units_agree() {
    for (metric, raw, unit, value, standard) in [
        ("apob", "120 mg/dL", "mg/dL", "120", "mg/dL"),
        ("globulin", "2.8 g/dL (calc)", "g/dL", "2.8", "g/dL"),
        ("wbc", "4.8 Thousand/uL", "Thousand/uL", "4.8", "10^9/L"),
        ("glucose", "5.551 mmol/L", "mmol/L", "100", "mg/dL"),
    ] {
        let mut input = observation_payload();
        input.metric_id = Some(metric.into());
        input.raw_result = raw.into();
        input.raw_unit = Some(unit.into());
        let before = serde_json::to_value(&input).unwrap();
        assert_eq!(normalized(&input), Some((value.into(), standard.into())));
        assert_eq!(serde_json::to_value(&input).unwrap(), before);
    }
    let mut input = observation_payload();
    input.metric_id = Some("glucose".into());
    input.raw_unit = Some("mg/dL".into());
    for raw in [
        "90 mmol/L",
        "90 mg/dL 120",
        "90 unknown",
        "90 negative",
        "90 (estimated)",
    ] {
        input.raw_result = raw.into();
        assert!(normalized(&input).is_none(), "{raw}");
    }
    input.raw_result = "<90 mg/dL".into();
    let result = interpret(&input).result;
    assert_eq!(result.status, "comparison");
    assert_eq!(result.upper.as_deref(), Some("90"));
    assert_eq!(result.upper_inclusive, Some(false));
    assert!(normalized(&input).is_none());
}
