use super::{ExtractedPage, MetricCatalog};
use crate::{
    documents::TextLayer,
    laboratory,
    reports::{ImportedBloodTestItem, NewMetric, Source},
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::LazyLock;

pub(super) const SCHEMA: &str = include_str!("../prompts/laboratory-v23.schema.json");
pub(super) static SYSTEM_PROMPT: LazyLock<String> = LazyLock::new(|| {
    let schema: Value = serde_json::from_str(SCHEMA).expect("valid v23 schema");
    format!(
        "{}\nSchema:\n{schema}",
        include_str!("../prompts/laboratory-v23.txt")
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
    document_dates: Vec<DocumentDate>,
    observations: Vec<Value>,
    warnings: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentDate {
    kind: String,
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
    result_kind: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    raw_unit: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    reference_range: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    report_flag: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    sampled_at: Option<String>,
    date_origin: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    date_printed: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    section_heading: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    specimen: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    notes: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    negative_threshold: Option<Threshold>,
    proposal: Proposal,
    source: RowSource,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Threshold {
    comparator: String,
    value: String,
    unit: String,
    quote: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    kind: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    metric_id: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    new_name: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    new_unit: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RowSource {
    page: i64,
    quote: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    bounding_box: Option<[f64; 4]>,
}

fn within(text: &Option<String>, limit: usize) -> bool {
    text.as_ref().is_none_or(|value| value.len() <= limit)
}

fn nonempty(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.len() <= limit
}

fn iso_date(text: &str) -> bool {
    text.len() == 10
        && text.as_bytes()[4] == b'-'
        && text.as_bytes()[7] == b'-'
        && chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok()
}

fn contains_quote(haystack: &str, needle: &str) -> bool {
    let collapse = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    !needle.trim().is_empty() && collapse(haystack).contains(&collapse(needle))
}

impl DocumentDate {
    fn valid(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "collection" | "received" | "reported" | "printed" | "birth" | "other"
        ) && iso_date(&self.date)
            && nonempty(&self.printed, 64)
            && nonempty(&self.quote, 512)
            && contains_quote(&self.quote, &self.printed)
    }
}

impl Threshold {
    fn valid(&self) -> bool {
        let (whole, fraction) = self
            .value
            .split_once('.')
            .map_or((self.value.as_str(), None), |(a, b)| (a, Some(b)));
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        matches!(self.comparator.as_str(), "<" | "<=")
            && digits(whole)
            && fraction.is_none_or(digits)
            && nonempty(&self.unit, 128)
            && nonempty(&self.quote, 1024)
    }

    fn append(self, notes: &mut Option<String>, result: &str, unit: Option<&str>) {
        if !matches!(
            result.trim().to_ascii_lowercase().as_str(),
            "negative" | "not detected" | "阴性" | "未检出"
        ) || !self
            .value
            .parse::<rust_decimal::Decimal>()
            .is_ok_and(|v| v > rust_decimal::Decimal::ZERO)
            || unit.map(laboratory::custom_unit) != Some(laboratory::custom_unit(&self.unit))
        {
            return;
        }
        let text = notes.get_or_insert_with(String::new);
        if !text.is_empty() {
            text.push('\n');
        }
        if self.comparator == "<" {
            text.push_str(&format!(
                "Reported negative threshold: <{} {}\n",
                self.value, self.unit
            ));
        }
        text.push_str(&self.quote);
    }
}

impl Proposal {
    fn valid(&self) -> bool {
        within(&self.metric_id, 128)
            && within(&self.new_name, 256)
            && within(&self.new_unit, 128)
            && within(&self.note, 160)
            && match self.kind.as_str() {
                "existing" => {
                    self.metric_id.is_some()
                        && self.new_name.is_none()
                        && self.new_unit.is_none()
                        && self.note.is_none()
                }
                "new" => {
                    self.metric_id.is_none()
                        && self.new_name.is_some()
                        && self.new_unit.is_some()
                        && self.note.is_none()
                }
                "unresolved" => {
                    self.metric_id.is_none() && self.new_name.is_none() && self.new_unit.is_none()
                }
                _ => false,
            }
    }

    fn apply(self, item: &mut ImportedBloodTestItem, catalog: &MetricCatalog, not_performed: bool) {
        if not_performed {
            item.ocr_mapping_note = Some(
                self.note
                    .unwrap_or_else(|| "No measurement was performed.".into()),
            );
            return;
        }
        if laboratory::test_code_conflicts(&item.raw_name) {
            item.ocr_mapping_note = Some(
                "The printed test name and LOINC code identify different measurements.".into(),
            );
            return;
        }
        item.ocr_metric_candidate = self.metric_id;
        item.ocr_mapping_note = self.note;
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
                    ))
                && laboratory::association_units_compatible(
                    id,
                    laboratory::metric_standard_unit(id, account),
                    item,
                )
            {
                item.ocr_metric_candidate = Some(id.clone());
            } else {
                item.ocr_metric_candidate = None;
                item.ocr_mapping_note = Some("Review the proposed item against the source.".into());
            }
        } else if let (Some(name), Some(standard_unit)) = (self.new_name, self.new_unit) {
            let proposal = NewMetric {
                name,
                standard_unit,
                loinc_code: None,
            };
            if proposal.is_valid() {
                item.ocr_new_metric = Some(proposal);
            } else {
                item.ocr_mapping_note = Some("Review the proposed item against the source.".into());
            }
        }
    }
}

impl Row {
    fn date_supported(&self, dates: &[DocumentDate], layer: Option<&str>) -> bool {
        if self.date_origin == "none" {
            return self.sampled_at.is_none() && self.date_printed.is_none();
        }
        let (Some(date), Some(printed)) = (&self.sampled_at, &self.date_printed) else {
            return false;
        };
        if !iso_date(date) || !nonempty(printed, 64) {
            return false;
        }
        if self.date_origin == "row" {
            return contains_quote(&self.source.quote, printed);
        }
        let mut cited = dates
            .iter()
            .filter(|d| contains_quote(&d.quote, printed))
            .peekable();
        if cited.peek().is_some() {
            cited.any(|d| {
                d.kind == "collection" && d.date == *date && contains_quote(&d.printed, printed)
            })
        } else {
            layer.is_some_and(|l| contains_quote(l, printed))
        }
    }

    fn project(
        mut self,
        page: i64,
        catalog: &MetricCatalog,
        dates: &[DocumentDate],
        layer: Option<&TextLayer>,
        warnings: &mut Vec<String>,
        index: usize,
    ) -> Result<ImportedBloodTestItem, &'static str> {
        if self.source.page != page
            || !nonempty(&self.source.quote, 8192)
            || !nonempty(&self.raw_name, 256)
            || !nonempty(&self.raw_result, 4096)
            || !within(&self.raw_lab_code, 128)
            || !within(&self.raw_unit, 128)
            || !within(&self.reference_range, 4096)
            || !within(&self.report_flag, 256)
            || !within(&self.notes, 4096)
            || !matches!(self.date_origin.as_str(), "row" | "page_header" | "none")
            || !matches!(
                self.result_kind.as_str(),
                "numeric" | "qualitative" | "text" | "not_performed"
            )
            || !matches!(
                self.specimen.as_deref(),
                None | Some("blood" | "serum" | "plasma" | "urine" | "stool" | "other")
            )
            || !self.proposal.valid()
            || self.negative_threshold.as_ref().is_some_and(|t| !t.valid())
        {
            return Err("invalid row fields");
        }
        if !self.date_supported(dates, layer.map(|l| l.text.as_str())) {
            self.sampled_at = None;
            warnings.push(format!(
                "Row {index} collection date lacks valid printed evidence."
            ));
        }
        if let Some(threshold) = self.negative_threshold {
            threshold.append(&mut self.notes, &self.raw_result, self.raw_unit.as_deref());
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
                quote: self.source.quote,
                bounding_box: self.source.bounding_box,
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
        self.proposal
            .apply(&mut item, catalog, self.result_kind == "not_performed");
        if !laboratory::is_administrative_name(&item.raw_name) {
            item.validate(page).map_err(|_| "invalid observation")?;
        }
        Ok(item)
    }
}

impl Page {
    fn collection_date(
        &self,
        previous: Option<&crate::documents::ReportCollectionDate>,
        layer: Option<&str>,
    ) -> Option<crate::documents::ReportCollectionDate> {
        let mut collections = self
            .document_dates
            .iter()
            .filter(|date| date.kind == "collection");
        if self.page != 1 {
            let previous = previous?;
            return collections
                .all(|date| date.date == previous.date)
                .then(|| previous.clone());
        }
        let first = collections.next()?;
        if collections.any(|other| other.date != first.date)
            || self.observations.iter().any(|row| {
                matches!(row["date_origin"].as_str(), Some("row" | "page_header"))
                    && row["sampled_at"]
                        .as_str()
                        .is_some_and(|date| date != first.date)
            })
        {
            return None;
        }
        let cited = self.document_dates.iter().find(|date| {
            date.kind == "collection"
                && layer
                    .filter(|text| !text.trim().is_empty())
                    .is_none_or(|text| contains_quote(text, &date.quote))
        })?;
        Some(crate::documents::ReportCollectionDate {
            date: first.date.clone(),
            source_page: 1,
            source_quote: cited.quote.clone(),
        })
    }
}

pub(super) fn decode(
    text: &str,
    page: i64,
    catalog: &MetricCatalog,
    evidence: &crate::documents::PageEvidence,
    dates: &mut super::PageDates,
) -> Option<ExtractedPage> {
    let mut data: Page = crate::provider::parse_json(text).ok()?;
    if data.page != page
        || page < 1
        || data.schema_version != super::PromptVersion::V23.id()
        || data.observations.len() > 2000
        || data.warnings.len() > 64
        || data.warnings.iter().any(|s| !nonempty(s, 1024))
        || data.document_dates.len() > 16
        || !data.document_dates.iter().all(DocumentDate::valid)
    {
        return None;
    }
    dates.collection = data.collection_date(
        evidence.report_collection_date.as_ref(),
        evidence.text_layer.as_ref().map(|l| l.text.as_str()),
    );
    if page > 1 && evidence.report_collection_date.is_some() && dates.collection.is_none() {
        data.warnings.push(
            "The collection date on this page differs from the report collection date.".into(),
        );
    }
    let mut observations = Vec::new();
    for (index, value) in data.observations.into_iter().enumerate() {
        let block_fill = page == 1 && value["date_origin"] != "none";
        let row = serde_json::from_value::<Row>(value)
            .map_err(|_| "invalid structure")
            .and_then(|row| {
                row.project(
                    page,
                    catalog,
                    &data.document_dates,
                    evidence.text_layer.as_ref(),
                    &mut data.warnings,
                    index + 1,
                )
            });
        match row {
            Ok(item) => {
                if block_fill {
                    dates.blocked_fill.insert(observations.len());
                }
                observations.push(item);
            }
            Err(reason) => data
                .warnings
                .push(format!("Row {} could not be read: {reason}", index + 1)),
        }
    }
    Some(ExtractedPage {
        report_title: data.report_title,
        source_name: data.source_name,
        observations,
        warnings: data.warnings,
    })
}

pub(super) fn validation_issues(
    content: &str,
    page: i64,
    previous: Option<&crate::documents::ReportCollectionDate>,
    layer: Option<&str>,
) -> Option<Vec<Value>> {
    let data: Page = crate::provider::parse_json(content).ok()?;
    if data.schema_version != super::PromptVersion::V23.id() || data.page != page {
        return None;
    }
    let can_fill = data.document_dates.iter().all(DocumentDate::valid)
        && data.collection_date(previous, layer).is_some();
    let mut issues = super::validation_issues(content, page, can_fill);
    for (index, value) in data.observations.into_iter().enumerate() {
        let Ok(row) = serde_json::from_value::<Row>(value) else {
            continue;
        };
        if laboratory::is_administrative_name(&row.raw_name) {
            continue;
        }
        if row.date_supported(&data.document_dates, layer)
            || (can_fill && (page != 1 || row.date_origin == "none"))
        {
            continue;
        }
        if !issues
            .iter()
            .any(|i| i["field"] == "collection_date" && i["item_index"] == index + 1)
        {
            issues.push(serde_json::json!({"page":page,"item_index":index+1,"item_name":row.raw_name,"field":"collection_date","reason":"missing"}));
        }
    }
    Some(issues)
}
