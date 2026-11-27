use super::{ExtractedPage, MetricCatalog};
use crate::{
    documents::{PageEvidence, ReportCollectionDate},
    laboratory,
    reports::{ImportedBloodTestItem, NewMetric, Source},
};
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::LazyLock};

pub(super) const SCHEMA: &str = include_str!("../prompts/laboratory.schema.json");
pub(super) static SYSTEM_PROMPT: LazyLock<String> = LazyLock::new(|| {
    let schema: Value = serde_json::from_str(SCHEMA).expect("valid v23 schema");
    format!(
        "{}\nSchema:\n{schema}",
        include_str!("../prompts/laboratory.txt")
    )
});

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    schema_version: String,
    page: i64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    report_title: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    source_name: Option<String>,
    collection_dates: Vec<Value>,
    negative_thresholds: Vec<Value>,
    observations: Vec<Value>,
    warnings: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CollectionDate {
    date: String,
    printed: String,
    quote: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    raw_name: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    raw_lab_code: Option<String>,
    raw_result: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    raw_unit: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    reference_range: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    report_flag: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    sampled_at: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    section_heading: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    notes: Option<String>,
    quote: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    metric_id: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    new_item: Option<[String; 2]>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    review_note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Threshold {
    row: usize,
    comparator: String,
    value: String,
    unit: String,
    quote: String,
}

fn within(text: &Option<String>, limit: usize) -> bool {
    text.as_ref().is_none_or(|value| value.len() <= limit)
}

fn nonempty(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.len() <= limit
}

fn iso_date(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(i, byte)| match i {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
        && chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

fn contains_quote(haystack: &str, needle: &str) -> bool {
    let collapse = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    !needle.trim().is_empty() && collapse(haystack).contains(&collapse(needle))
}

impl CollectionDate {
    fn supported(&self, layer: Option<&str>) -> bool {
        iso_date(&self.date)
            && nonempty(&self.printed, 64)
            && nonempty(&self.quote, 512)
            && (self.printed.contains(&self.date[..4]) || self.printed.contains(&self.date[2..4]))
            && layer
                .filter(|text| !text.trim().is_empty())
                .is_none_or(|text| contains_quote(text, &self.printed))
    }
}

type CollectionDates = BTreeMap<String, CollectionDate>;

fn date_supported(date: Option<&str>, quote: &str, dates: &CollectionDates) -> bool {
    date.is_none_or(|date| {
        dates
            .get(date)
            .is_some_and(|entry| dates.len() == 1 || contains_quote(quote, &entry.printed))
    })
}

impl Threshold {
    fn valid(&self) -> bool {
        matches!(self.comparator.as_str(), "<" | "<=")
            && self
                .value
                .splitn(2, '.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            && nonempty(&self.unit, 128)
            && nonempty(&self.quote, 1024)
    }

    fn append(self, item: &mut ImportedBloodTestItem) -> bool {
        if !self.valid()
            || !matches!(
                item.raw_result.trim().to_ascii_lowercase().as_str(),
                "negative" | "not detected" | "阴性" | "未检出"
            )
            || !self
                .value
                .parse::<rust_decimal::Decimal>()
                .is_ok_and(|v| v > rust_decimal::Decimal::ZERO)
            || item.raw_unit.as_deref().map(laboratory::custom_unit)
                != Some(laboratory::custom_unit(&self.unit))
        {
            return false;
        }
        let text = if self.comparator == "<" {
            format!(
                "Reported negative threshold: <{} {}\n{}",
                self.value, self.unit, self.quote
            )
        } else {
            self.quote
        };
        append_note(&mut item.notes, &text)
    }
}

fn append_note(notes: &mut Option<String>, text: &str) -> bool {
    let existing = notes.as_deref().unwrap_or("");
    if existing.len() + usize::from(!existing.is_empty()) + text.len() > 4096 {
        return false;
    }
    let notes = notes.get_or_insert_with(String::new);
    if !notes.is_empty() {
        notes.push('\n');
    }
    notes.push_str(text);
    true
}

fn printed_code_identifies(
    item: &ImportedBloodTestItem,
    id: &str,
    catalog: &MetricCatalog,
) -> bool {
    laboratory::split_test_code(&item.raw_name)
        .1
        .is_some_and(|code| {
            !laboratory::incompatible_lab_code(code, id)
                && (laboratory::loinc_metric(code) == Some(id)
                    || catalog
                        .loinc_codes
                        .get(id)
                        .is_some_and(|codes| codes.contains(code)))
        })
}

const REVIEW_PROPOSAL: &str = "Review the proposed item against the source.";

fn apply_proposal(
    item: &mut ImportedBloodTestItem,
    catalog: &MetricCatalog,
    metric_id: Option<String>,
    new_item: Option<[String; 2]>,
    review_note: Option<String>,
) {
    if laboratory::test_code_conflicts(&item.raw_name) {
        item.ocr_mapping_note =
            Some("The printed test name and LOINC code identify different measurements.".into());
        return;
    }
    let proposal_count = [
        metric_id.is_some(),
        new_item.is_some(),
        review_note.is_some(),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if proposal_count <= 1 {
        item.ocr_metric_candidate = metric_id;
        item.ocr_mapping_note = review_note;
    }
    let inferred = laboratory::resolved_metric(item).map(str::to_owned);
    if let Some(id) = inferred.as_ref().or(item.ocr_metric_candidate.as_ref()) {
        let account = catalog.metrics.iter().find(|m| m.metric_id == *id);
        if laboratory::known_ocr_metric(id, &catalog.metrics)
            && (inferred.is_some()
                || laboratory::name_identifies_target(
                    &item.raw_name,
                    id,
                    account,
                    catalog.printed_aliases.get(id),
                )
                || printed_code_identifies(item, id, catalog))
            && laboratory::association_units_compatible(
                id,
                laboratory::metric_standard_unit(id, account),
                item,
            )
        {
            item.ocr_metric_candidate = Some(id.clone());
        } else {
            item.ocr_metric_candidate = None;
            item.ocr_mapping_note = Some(REVIEW_PROPOSAL.into());
        }
    } else if proposal_count > 1 {
        item.ocr_mapping_note = Some(REVIEW_PROPOSAL.into());
    } else if let Some([name, standard_unit]) = new_item {
        let proposal = NewMetric {
            name,
            standard_unit,
            loinc_code: None,
        };
        if proposal.is_valid() {
            item.ocr_new_metric = Some(proposal);
        } else {
            item.ocr_mapping_note = Some(REVIEW_PROPOSAL.into());
        }
    }
}

impl Row {
    fn split_result_suffix(&mut self) {
        let raw = self.raw_result.trim();
        let number = ["<=", ">=", "<", ">", "≤", "≥"]
            .iter()
            .find_map(|prefix| raw.strip_prefix(prefix))
            .unwrap_or(raw)
            .trim_start();
        let digit = |c: char| c.is_ascii_digit();
        let mut rest = number.trim_start_matches(digit);
        if rest.len() == number.len() {
            return;
        }
        if let Some(fraction) = rest.strip_prefix('.').filter(|s| s.starts_with(digit)) {
            rest = fraction.trim_start_matches(digit);
        }
        let suffix = rest.trim();
        if suffix.is_empty() {
            return;
        }
        let unit = self.raw_unit.as_deref().unwrap_or("").trim();
        let annotation = suffix.strip_prefix(unit).unwrap_or(suffix).trim();
        if !annotation.is_empty() {
            if annotation.len() > 32
                || !annotation
                    .strip_prefix('(')
                    .and_then(|s| s.strip_suffix(')'))
                    .is_some_and(|s| !s.contains(['(', ')']))
                || !self.quote.contains(annotation)
            {
                return;
            }
            if !self.notes.as_deref().unwrap_or("").contains(annotation)
                && !append_note(&mut self.notes, annotation)
            {
                return;
            }
        }
        self.raw_result = raw[..raw.len() - rest.len()].to_owned();
    }

    fn project(
        mut self,
        page: i64,
        catalog: &MetricCatalog,
        dates: &CollectionDates,
        warnings: &mut Vec<String>,
        index: usize,
    ) -> Result<ImportedBloodTestItem, &'static str> {
        if !nonempty(&self.quote, 8192)
            || !nonempty(&self.raw_name, 256)
            || !nonempty(&self.raw_result, 4096)
            || !within(&self.raw_lab_code, 128)
            || !within(&self.raw_unit, 128)
            || !within(&self.reference_range, 4096)
            || !within(&self.report_flag, 256)
            || !within(&self.notes, 4096)
            || !within(&self.metric_id, 128)
            || !within(&self.review_note, 160)
            || self
                .new_item
                .as_ref()
                .is_some_and(|pair| pair.iter().any(|s| s.len() > 256))
        {
            return Err("invalid row fields");
        }
        self.split_result_suffix();
        if !date_supported(self.sampled_at.as_deref(), &self.quote, dates) {
            self.sampled_at = None;
            warnings.push(format!(
                "Row {index} collection date lacks valid printed evidence."
            ));
        }
        let mut item = ImportedBloodTestItem {
            raw_name: self.raw_name,
            raw_lab_code: self.raw_lab_code,
            raw_result: self.raw_result,
            raw_unit: self.raw_unit,
            reference_range: self.reference_range,
            report_flag: self.report_flag,
            sampled_at: self.sampled_at,
            notes: self.notes,
            source: Source {
                page,
                quote: self.quote,
                bounding_box: None,
            },
            ocr_section_heading: self
                .section_heading
                .map(|s| s.trim().to_owned())
                .filter(|s| nonempty(s, 160) && !s.chars().any(char::is_control)),
            metric_id: None,
            unmapped_choice: None,
            ocr_metric_candidate: None,
            ocr_new_metric: None,
            ocr_mapping_note: None,
            ocr_normalization: None,
        };
        apply_proposal(
            &mut item,
            catalog,
            self.metric_id,
            self.new_item,
            self.review_note,
        );
        if !laboratory::is_administrative_name(&item.raw_name) {
            item.validate(page).map_err(|_| "invalid observation")?;
        }
        Ok(item)
    }
}

impl Page {
    fn parse(content: &str, requested: i64) -> Option<Self> {
        let value = crate::provider::parse_json(content).ok()?;
        let page: Self = match value {
            Value::Array(rows) if rows.iter().all(Value::is_object) => Self {
                schema_version: super::PROMPT_VERSION.into(),
                page: requested,
                report_title: None,
                source_name: None,
                collection_dates: vec![],
                observations: rows,
                negative_thresholds: vec![],
                warnings: vec!["The reply had no page envelope.".into()],
            },
            value => serde_json::from_value(value).ok()?,
        };
        (requested >= 1
            && page.page == requested
            && page.schema_version == super::PROMPT_VERSION
            && page.observations.len() <= 2000
            && page.warnings.len() <= 64
            && page.warnings.iter().all(|s| nonempty(s, 1024)))
        .then_some(page)
    }

    fn accepted_dates(&mut self, layer: Option<&str>) -> CollectionDates {
        let mut dates = CollectionDates::new();
        let mut unsupported = false;
        for value in self.collection_dates.drain(..) {
            if let Some(date) = serde_json::from_value::<CollectionDate>(value)
                .ok()
                .filter(|d| d.supported(layer))
            {
                dates.entry(date.date.clone()).or_insert(date);
            } else {
                unsupported = true;
            }
        }
        if unsupported {
            self.warnings
                .push("A collection date lacks printed evidence.".into());
        }
        dates
    }

    fn diagnostics(&self, dates: &CollectionDates, can_fill: bool) -> Vec<Value> {
        super::observation_issues(&self.observations, self.page, can_fill, |row| {
            date_supported(
                row["sampled_at"].as_str(),
                row["quote"].as_str().unwrap_or(""),
                dates,
            )
        })
    }
}

fn page_collection_date<'a>(
    dates: &'a CollectionDates,
    previous: Option<&'a str>,
    warnings: &mut Vec<String>,
) -> Option<&'a str> {
    match dates.len() {
        0 => return previous,
        1 => return dates.keys().next().map(String::as_str),
        2..=8 => warnings.push("This page has more than one collection date; rows without their own date need review.".into()),
        _ => warnings.push("This page has more than eight distinct collection dates; rows without their own date need review.".into()),
    }
    None
}

pub(super) fn decode(
    content: &str,
    page: i64,
    catalog: &MetricCatalog,
    evidence: &PageEvidence,
) -> Option<ExtractedPage> {
    let mut data = Page::parse(content, page)?;
    let collections = data.accepted_dates(evidence.text_layer.as_ref().map(|l| l.text.as_str()));
    let page_collection_date = page_collection_date(
        &collections,
        evidence
            .report_collection_date
            .as_ref()
            .map(|d| d.date.as_str()),
        &mut data.warnings,
    )
    .map(str::to_owned);
    let diagnostics = data.diagnostics(&collections, page_collection_date.is_some());
    let mut rows = Vec::with_capacity(data.observations.len());
    for (index, value) in data.observations.into_iter().enumerate() {
        let row = serde_json::from_value::<Row>(value)
            .map_err(|_| "invalid structure")
            .and_then(|row| {
                row.project(page, catalog, &collections, &mut data.warnings, index + 1)
            });
        if let Err(reason) = &row {
            data.warnings
                .push(format!("Row {} could not be read: {reason}", index + 1));
        }
        rows.push(row.ok());
    }
    for value in data.negative_thresholds {
        let applied = serde_json::from_value::<Threshold>(value)
            .ok()
            .is_some_and(|threshold| {
                threshold
                    .row
                    .checked_sub(1)
                    .and_then(|i| rows.get_mut(i))
                    .and_then(Option::as_mut)
                    .is_some_and(|item| threshold.append(item))
            });
        if !applied {
            data.warnings
                .push("Ignored an invalid negative threshold.".into());
        }
    }
    let mut observations: Vec<_> = rows.into_iter().flatten().collect();
    let report_collection_date = collections
        .values()
        .next()
        .filter(|first| {
            page == 1
                && page_collection_date.is_some()
                && observations
                    .iter()
                    .filter_map(|row| row.sampled_at.as_ref())
                    .all(|date| *date == first.date)
        })
        .map(|first| ReportCollectionDate {
            date: first.date.clone(),
            source_page: page,
            source_quote: first.quote.clone(),
        });
    observations.retain(|row| !laboratory::is_administrative_name(&row.raw_name));
    Some(ExtractedPage {
        report_title: data.report_title,
        source_name: data.source_name,
        observations,
        warnings: data.warnings,
        diagnostics,
        page_collection_date,
        report_collection_date,
    })
}

pub(super) fn validation_issues(
    content: &str,
    page: i64,
    previous: Option<&str>,
    layer: Option<&str>,
) -> Option<Vec<Value>> {
    let mut data = Page::parse(content, page)?;
    let dates = data.accepted_dates(layer);
    let can_fill = page_collection_date(&dates, previous, &mut data.warnings).is_some();
    Some(data.diagnostics(&dates, can_fill))
}
