//! Data-driven clinical items. Identity comes from codes, never a guessed analyte name.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

pub(crate) struct Group {
    pub(crate) loinc_codes: BTreeSet<String>,
    pub definition: Value,
    pub records: Vec<Value>,
    pub points: Vec<Value>,
}

pub(crate) fn decode_resource(record: &Value) -> Option<Value> {
    let encoded = record["payload"]["fhir"]["data_base64"]
        .as_str()
        .filter(|s| s.len() <= 8 * 1024 * 1024)?;
    serde_json::from_slice(&STANDARD.decode(encoded).ok()?).ok()
}

pub(crate) fn candidates(resource: &Value) -> impl Iterator<Item = (&Value, String)> {
    std::iter::once((resource, "root".to_owned())).chain(
        resource["component"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(index, component)| (component, format!("component:{index}"))),
    )
}

pub(crate) fn conflicting_title(candidate: &Value, metric: &str) -> bool {
    let name = candidate["code"]["text"].as_str().or_else(|| {
        candidate["code"]["coding"]
            .as_array()?
            .iter()
            .find_map(|coding| coding["display"].as_str())
    });
    let Some(name) = name.filter(|name| !name.trim().is_empty()) else {
        return false;
    };
    let Some(code) =
        loinc_codes(candidate).find(|code| crate::laboratory::loinc_metric(code) == Some(metric))
    else {
        return false;
    };
    !crate::laboratory::name_identifies_target(
        &format!("{name} ({code})"),
        metric,
        None,
        std::iter::empty::<&str>(),
    )
}

pub(crate) fn groups(records: &[Value]) -> BTreeMap<String, Group> {
    let mut groups = BTreeMap::<String, Group>::new();
    for record in records {
        let Some(resource) = decode_resource(record) else {
            continue;
        };
        if resource["resourceType"] != "Observation" {
            continue;
        }
        if !matches!(
            resource["status"].as_str(),
            Some("final" | "amended" | "corrected")
        ) {
            continue;
        }
        for (candidate, suffix) in candidates(&resource) {
            // Workflow fields remain in the original FHIR archive, not in the metric index.
            if !has_value(candidate) || administrative(candidate) {
                continue;
            }
            let needs_review = vitamin_d3_needs_review(candidate);
            let (metric, name) = identity(candidate, record, &suffix, needs_review);
            let known = crate::laboratory::metric_definition(&metric);
            let definition = known.map(|m| json!(m)).unwrap_or_else(|| json!({"metric_id":metric,"name":name.clone(),"standard_unit":"","accepted_units":[],"clinical":true}));
            let group = groups.entry(metric.clone()).or_insert_with(|| Group {
                definition,
                loinc_codes: BTreeSet::new(),
                records: vec![],
                points: vec![],
            });
            if needs_review {
                group.loinc_codes.insert("1989-3".into());
            } else {
                group
                    .loinc_codes
                    .extend(loinc_codes(candidate).map(str::to_owned));
            }
            let quantity = &candidate["valueQuantity"];
            let unit = quantity["code"]
                .as_str()
                .filter(|u| !u.trim().is_empty())
                .or_else(|| quantity["unit"].as_str())
                .unwrap_or("");
            let date = resource["effectiveDateTime"]
                .as_str()
                .or_else(|| resource["effectivePeriod"]["start"].as_str());
            let timestamp = date.and_then(|d| crate::reports::parse_time(d).ok());
            let provider = record["payload"]["source_name"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Apple Health");
            let point_id = format!(
                "apple_health:{}:{}:{suffix}",
                record["source_id"].as_str().unwrap_or(""),
                record["record_id"].as_str().unwrap_or("")
            );
            let mut entry = json!({"point_id":point_id,"metric_id":metric,"source_name":provider,"source_id":record["source_id"],"source_key":format!("apple_health:{}", record["source_id"].as_str().unwrap_or("")),"method":resource["method"],"specimen":resource["specimen"],"channel":"Apple Health","sampled_at":date,"timestamp":timestamp,"display_value":display_value(candidate),"unit":unit,"status":resource["status"],"original":candidate});
            let valid_system = quantity["system"]
                .as_str()
                .is_none_or(|s| s == "http://unitsofmeasure.org");
            if valid_system && !unit.is_empty() {
                entry["unit"] = json!(crate::laboratory::canonical_unit(unit).unwrap_or(unit));
            }
            let unit_conflict = known.is_some_and(|item| item.standard_unit == "1")
                && !unit.trim().is_empty()
                && crate::laboratory::custom_unit(unit) != "1";
            if needs_review || unit_conflict || conflicting_title(candidate, &metric) {
                entry["status"] = json!("pending");
                entry["review_reason"] = json!(if needs_review {
                    "The clinical record title says total vitamin D, but LOINC 1989-3 identifies 25-hydroxyvitamin D3 alone."
                } else if unit_conflict {
                    "The printed unit is incompatible with the dimensionless laboratory item."
                } else {
                    "The clinical title does not identify the analyte in the LOINC code."
                });
                group.records.push(entry);
                continue;
            }
            // A missing unit does not erase an exact hospital result. Keep it in
            // a separate, explicitly unreported-unit series; never infer a unit.
            let numeric = quantity["value"]
                .as_number()
                .map(ToString::to_string)
                .or_else(|| {
                    candidate["valueString"]
                        .as_str()
                        .map(str::trim)
                        .map(str::to_owned)
                })
                .and_then(|text| rust_decimal::Decimal::from_str(&text).ok());
            if unit.is_empty() && numeric.is_some() {
                entry["unit"] = json!("Not reported");
            }
            if valid_system
                && quantity["comparator"].is_null()
                && timestamp.is_some()
                && let Some(value) = numeric
            {
                let normalized = if metric.starts_with("clinical:") || unit.is_empty() {
                    rust_decimal::Decimal::from_str(&value.to_string())
                        .ok()
                        .map(|value| {
                            (
                                value.normalize().to_string(),
                                entry["unit"].as_str().unwrap_or(unit).to_owned(),
                            )
                        })
                } else {
                    crate::laboratory::normalized(&crate::reports::ImportedBloodTestItem {
                        raw_lab_code: None,
                        raw_name: name.clone(),
                        raw_result: value.to_string(),
                        raw_unit: Some(unit.into()),
                        reference_range: None,
                        report_flag: None,
                        sampled_at: date.map(str::to_owned),
                        metric_id: Some(metric.clone()),
                        source: crate::reports::Source {
                            page: 1,
                            quote: String::new(),
                            bounding_box: None,
                        },
                        notes: None,
                        ocr_mapping_note: None,
                        ocr_metric_candidate: None,
                        ocr_section_heading: None,
                        unmapped_choice: None,
                        ocr_new_metric: None,
                        ocr_normalization: None,
                    })
                    .filter(|_| {
                        metric != "hba1c" || crate::laboratory::canonical_unit(unit) == Some("%")
                    })
                    .or_else(|| {
                        // Mapping a previously separate clinical item must not erase its
                        // numeric history. Keep unconverted units in a separate series.
                        (metric != "hba1c")
                            .then(|| crate::laboratory::canonical_unit(unit))
                            .flatten()
                            .map(|unit| (value.normalize().to_string(), unit.to_owned()))
                    })
                };
                if let Some((value, unit)) = normalized {
                    entry["value"] = json!(value);
                    entry["display_value"] = json!(value);
                    entry["unit"] = json!(unit);
                    entry["plotted"] = json!(true);
                }
            }
            if timestamp.is_some()
                && let Some((display, original_unit, sample)) =
                    special_sample(candidate, &metric, &name, unit)
            {
                entry["display_value"] = json!(display);
                entry["unit"] = json!(original_unit);
                entry["special_chart"] = sample;
            }
            group.records.push(entry);
        }
    }
    for group in groups.values_mut() {
        group.records.sort_by_key(|r| {
            (
                r["timestamp"].as_i64(),
                r["point_id"].as_str().unwrap_or("").to_owned(),
            )
        });
        let raw_count = group.records.len();
        let mut seen = BTreeMap::new();
        let mut unique: Vec<Value> = Vec::new();
        for mut record in group.records.drain(..) {
            // Display-only coalescing. Preserve source, status, method and specimen boundaries.
            let key = if record["plotted"] == true {
                Some(
                    json!([
                        record["source_id"],
                        record["source_name"],
                        record["timestamp"],
                        record["sampled_at"],
                        record["value"],
                        record["unit"],
                        record["status"],
                        record["method"],
                        record["specimen"],
                        record["original"]["method"],
                        record["original"]["code"]["coding"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|coding| {
                                let system = coding["system"].as_str()?;
                                let code = coding["code"].as_str()?;
                                Some((system, code))
                            })
                            .collect::<BTreeSet<_>>()
                    ])
                    .to_string(),
                )
            } else {
                None
            };
            let original = json!({"point_id":record["point_id"],"observation":record["original"]});
            if let Some(index) = key.as_ref().and_then(|k| seen.get(k)).copied() {
                let previous: &mut Value = &mut unique[index];
                previous["original_records"]
                    .as_array_mut()
                    .expect("originals array")
                    .push(original);
                continue;
            }
            if let Some(key) = key {
                seen.insert(key, unique.len());
            }
            record["original_records"] = json!([original]);
            unique.push(record);
        }
        group.records = unique;
        group.points = group.records.iter().filter(|r| r["plotted"] == true).cloned().map(|mut point| {
            point["original"] = json!({"provider":point["source_name"],"source_id":point["source_id"],"clinical_observation":point["original"]});
            point
        }).collect();
        group.definition["raw_record_count"] = json!(raw_count);
        group.definition["display_units"] = json!(
            group
                .records
                .iter()
                .filter_map(|r| r["unit"].as_str())
                .filter(|u| !u.is_empty())
                .collect::<BTreeSet<_>>()
        );
        group.definition["record_count"] = json!(group.records.len());
    }
    groups
}

fn special_sample(
    candidate: &Value,
    metric: &str,
    name: &str,
    unit: &str,
) -> Option<(String, String, Value)> {
    let range = &candidate["valueRange"];
    let (raw, unit) = if let (Some(low), Some(high)) = (
        range["low"]["value"].as_number(),
        range["high"]["value"].as_number(),
    ) {
        let range_unit = |bound: &str| {
            let quantity = &range[bound];
            if !quantity["system"]
                .as_str()
                .is_none_or(|system| system == "http://unitsofmeasure.org")
                || !quantity["comparator"].is_null()
            {
                return None;
            }
            quantity["code"]
                .as_str()
                .or_else(|| quantity["unit"].as_str())
        };
        let low_unit = range_unit("low")?;
        let high_unit = range_unit("high")?;
        if crate::laboratory::custom_unit(low_unit) != crate::laboratory::custom_unit(high_unit) {
            return None;
        }
        (format!("{low}–{high}"), low_unit)
    } else {
        let label = display_value(candidate);
        crate::laboratory::qualitative_shape(&label)?;
        (label, unit)
    };
    let payload = crate::reports::ImportedBloodTestItem {
        raw_lab_code: None,
        raw_name: name.to_owned(),
        raw_result: raw.clone(),
        raw_unit: (!unit.is_empty()).then(|| unit.to_owned()),
        reference_range: None,
        report_flag: None,
        sampled_at: None,
        metric_id: Some(metric.to_owned()),
        source: crate::reports::Source {
            page: 1,
            quote: String::new(),
            bounding_box: None,
        },
        notes: None,
        ocr_mapping_note: None,
        ocr_metric_candidate: None,
        ocr_section_heading: None,
        unmapped_choice: None,
        ocr_new_metric: None,
        ocr_normalization: None,
    };
    let custom = crate::laboratory::metric_definition(metric)
        .is_none()
        .then(|| crate::laboratory::LlhBloodTestItem {
            metric_id: metric.to_owned(),
            name: name.to_owned(),
            standard_unit: crate::laboratory::custom_unit(unit).to_owned(),
        });
    let result =
        crate::laboratory::interpret_metric(&payload, Some(metric), custom.as_ref()).result;
    let (kind, lower, upper) = crate::laboratory::chart_shape(&result, &raw)?;
    let chart_unit = result.unit.as_deref().unwrap_or(unit);
    Some((
        raw,
        unit.to_owned(),
        json!({"kind":kind,"lower":lower,"upper":upper,"unit":chart_unit}),
    ))
}

fn administrative(candidate: &Value) -> bool {
    crate::laboratory::is_administrative_name(candidate["code"]["text"].as_str().unwrap_or(""))
        || candidate["code"]["coding"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|coding| {
                (matches!(
                    coding["system"].as_str(),
                    Some("http://loinc.org" | "https://loinc.org")
                ) && matches!(coding["code"].as_str(), Some("45374-6" | "19066-0")))
                    || crate::laboratory::is_administrative_name(
                        coding["display"].as_str().unwrap_or(""),
                    )
            })
}

fn has_value(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.keys().any(|key| key.starts_with("value")))
}

fn loinc_codes(candidate: &Value) -> impl Iterator<Item = &str> {
    candidate["code"]["coding"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| {
            matches!(
                c["system"].as_str(),
                Some("http://loinc.org" | "https://loinc.org")
            )
        })
        .filter_map(|c| c["code"].as_str())
}

fn identity(
    candidate: &Value,
    record: &Value,
    suffix: &str,
    needs_review: bool,
) -> (String, String) {
    let coding = candidate["code"]["coding"].as_array();
    let loinc: BTreeSet<_> = loinc_codes(candidate).collect();
    let name = candidate["code"]["text"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            coding
                .into_iter()
                .flatten()
                .find_map(|c| c["display"].as_str().filter(|s| !s.trim().is_empty()))
        })
        .unwrap_or("Unnamed lab result")
        .to_owned();
    if needs_review {
        return ("vitamin_d_25_oh_d3".into(), name);
    }
    if loinc.len() == 1
        && let Some(metric) = loinc
            .iter()
            .next()
            .and_then(|c| crate::laboratory::loinc_metric(c))
    {
        return (metric.into(), name);
    }
    // Distinct assays must not appear as indistinguishable case variants.
    // Prefer reviewed titles for codes whose source text omits the analyte/formula.
    let name = if loinc.len() == 1 {
        match loinc.iter().next().copied().unwrap_or("") {
            "88293-6" => "eGFR (historical CKD-EPI, Black population adjustment)",
            "88294-4" => "eGFR (historical CKD-EPI, non-Black population adjustment)",
            "77147-7" => "eGFR (historical MDRD)",
            "69405-9" => "eGFR (formula not specified)",
            "33037-3" => "Anion gap",
            "1968-7" => "Direct bilirubin",
            "1971-1" => "Indirect bilirubin",
            _ => &name,
        }
        .to_owned()
    } else {
        name
    };
    let key = if !loinc.is_empty() {
        json!(["loinc", loinc])
    } else {
        let codes: BTreeSet<(&str, &str)> = coding
            .into_iter()
            .flatten()
            .filter_map(|c| Some((c["system"].as_str()?, c["code"].as_str()?)))
            .collect();
        if codes.is_empty() {
            json!(["uncoded", record["source_id"], record["record_id"], suffix])
        } else {
            json!(["local", record["source_id"], codes])
        }
    };
    let metric = format!("clinical:{:x}", Sha256::digest(key.to_string().as_bytes()));
    let name = if name == "Unnamed lab result" && !loinc.is_empty() {
        format!(
            "Lab result · {}",
            loinc.into_iter().collect::<Vec<_>>().join(", ")
        )
    } else {
        name
    };
    (metric, name)
}

// A total vitamin D label and a D3-only code need source verification.
pub(crate) fn vitamin_d3_needs_review(candidate: &Value) -> bool {
    let codes: BTreeSet<_> = loinc_codes(candidate).collect();
    codes.contains("1989-3")
        && (codes
            .iter()
            .any(|code| crate::laboratory::loinc_metric(code) == Some("vitamin_d_25_oh_total"))
            || candidate["code"]["text"].as_str().is_some_and(|name| {
                crate::laboratory::infer_metric(name, None) == Some("vitamin_d_25_oh_total")
            }))
}

fn display_value(candidate: &Value) -> String {
    let q = &candidate["valueQuantity"];
    if let Some(value) = q["value"].as_number() {
        return format!("{}{}", q["comparator"].as_str().unwrap_or(""), value);
    }
    for key in [
        "valueString",
        "valueBoolean",
        "valueInteger",
        "valueDateTime",
        "valueTime",
    ] {
        let value = &candidate[key];
        if !value.is_null() {
            return value
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| value.to_string());
        }
    }
    let coded = &candidate["valueCodeableConcept"];
    if let Some(text) = coded["text"].as_str().or_else(|| {
        coded["coding"]
            .as_array()
            .and_then(|v| v.first())
            .and_then(|c| c["display"].as_str().or_else(|| c["code"].as_str()))
    }) {
        return text.into();
    }
    candidate
        .as_object()
        .and_then(|o| o.iter().find(|(key, _)| key.starts_with("value")))
        .map(|(_, v)| v.to_string())
        .unwrap_or_else(|| "No result value supplied".into())
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn a_code_does_not_override_an_unrelated_clinical_title() {
        let mut observation = json!({"resourceType":"Observation","status":"final",
            "code":{"text":"Unrelated synthetic assay","coding":[{"system":"http://loinc.org","code":"6690-2"}]},
            "valueQuantity":{"value":5,"code":"10^9/L"},"effectiveDateTime":"2020-01-01"});
        let group_for = |observation: &Value, metric: &str| {
            let record = json!({"source_id":"lab","record_id":"row","payload":{"fhir":{"data_base64":STANDARD.encode(observation.to_string())}}});
            groups(&[record]).remove(metric).unwrap()
        };
        let group = group_for(&observation, "wbc");
        assert_eq!(group.records[0]["status"], "pending");
        assert_eq!(group.records[0]["original"], observation);
        assert!(group.points.is_empty());
        observation["code"]["text"] = json!("White blood cell count");
        assert_eq!(group_for(&observation, "wbc").points.len(), 1);
        observation["code"] = json!({"text":"Ketone, Urine","coding":[{"system":"http://loinc.org","code":"2514-8"}]});
        observation["valueQuantity"] = json!({"value":2,"unit":"mg/dL"});
        let group = group_for(&observation, "urine_ketones");
        assert_eq!(group.records[0]["status"], "pending");
        assert_eq!(group.records[0]["original"], observation);
        assert!(group.points.is_empty());
    }
}
