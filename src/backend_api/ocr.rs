mod page;
use crate::{
    error::AppError, laboratory::LlhBloodTestItem, provider::Completion,
    reports::ImportedBloodTestItem,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const PROMPT_VERSION: &str = "laboratory-page-v23";

#[derive(Serialize)]
pub(crate) struct ExtractedPage {
    pub(crate) report_title: Option<String>,
    pub(crate) source_name: Option<String>,
    pub(crate) observations: Vec<ImportedBloodTestItem>,
    pub(crate) warnings: Vec<String>,
    pub(crate) diagnostics: Vec<Value>,
    #[serde(skip)]
    pub(crate) page_collection_date: Option<String>,
    #[serde(skip)]
    pub(crate) report_collection_date: Option<crate::documents::ReportCollectionDate>,
}

#[derive(Default)]
pub struct MetricCatalog {
    pub metrics: Vec<LlhBloodTestItem>,
    pub loinc_codes: BTreeMap<String, BTreeSet<String>>,
    pub printed_aliases: BTreeMap<String, String>,
}

pub(crate) async fn database_metrics(
    database: &crate::database::Database,
    user_id: &str,
) -> Result<Arc<MetricCatalog>, AppError> {
    // Submitting a result writes the definition and its LOINC link together.
    let mut snapshot = database.pool.begin().await?;
    let metadata = crate::lab_metric_metadata::Metadata::load(&mut snapshot, user_id).await?;
    let stored: Vec<LlhBloodTestItem> =
        sqlx::query_as(crate::database::queries::CUSTOM_LAB_METRICS)
            .bind(user_id)
            .fetch_all(&mut *snapshot)
            .await?;
    snapshot.commit().await?;
    let mut loinc_codes = metadata.linked_codes_by_metric();
    let mut metrics: BTreeMap<_, _> = stored
        .into_iter()
        .map(|metric| (metric.metric_id.clone(), metric))
        .collect();
    for (id, group) in crate::lab_metric_metadata::clinical_groups(database, user_id).await? {
        metrics.insert(
            id.clone(),
            crate::lab_metric_metadata::clinical_metric(&group)?,
        );
        loinc_codes.entry(id).or_default().extend(group.loinc_codes);
    }
    for metric in metadata.named_report_metrics() {
        metrics.insert(metric.metric_id.clone(), metric);
    }
    let mut printed_aliases: BTreeMap<_, _> = metadata
        .named_reports
        .iter()
        .map(|(id, metric)| (id.clone(), metric.printed_name.clone()))
        .collect();
    for (id, metric) in &metadata.named_reports {
        loinc_codes
            .entry(id.clone())
            .or_default()
            .extend(metric.loinc_code.iter().cloned());
    }
    for (id, name) in metadata.aliases {
        if let Some(entry) = metrics.get_mut(&id) {
            printed_aliases
                .entry(id)
                .or_insert_with(|| entry.name.clone());
            entry.name = name;
        } else if let Some(metric) = crate::laboratory::metrics()
            .into_iter()
            .find(|metric| metric.metric_id == id)
        {
            printed_aliases.insert(id.clone(), metric.name.into());
            metrics.insert(
                id.clone(),
                LlhBloodTestItem {
                    metric_id: id,
                    name,
                    standard_unit: metric.standard_unit.into(),
                },
            );
        }
    }
    Ok(Arc::new(MetricCatalog {
        metrics: metrics.into_values().collect(),
        loinc_codes,
        printed_aliases,
    }))
}

#[derive(Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
enum CompletionError {
    InferenceServiceFailed,
    InvalidStructuredOutput {
        #[serde(skip)]
        stopped: bool,
    },
}

#[derive(Serialize)]
pub struct DecodedCompletion {
    #[serde(skip)]
    pub status_code: u16,
    attempts: u8,
    pub(crate) model: String,
    engine: &'static str,
    prompt_version: &'static str,
    pub(crate) content: Option<String>,
    pub(crate) raw_response_body: String,
    #[serde(flatten)]
    pub(crate) page: Option<ExtractedPage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<CompletionError>,
}

impl DecodedCompletion {
    pub(crate) fn into_page(self) -> Result<(ExtractedPage, String, String), AppError> {
        match (self.page, self.content, self.error) {
            (Some(page), Some(content), None) => Ok((page, content, self.model)),
            (_, _, Some(CompletionError::InvalidStructuredOutput { .. })) => Err(
                AppError::Invalid("OCR service returned invalid structured output"),
            ),
            _ => Err(AppError::ProviderUnavailable),
        }
    }
}

pub(crate) async fn extract(
    cpu: &crate::execution::CpuExecutor,
    config: &crate::config::Config,
    page: i64,
    bytes: Vec<u8>,
    evidence: Arc<crate::documents::PageEvidence>,
    catalog_metrics: Arc<MetricCatalog>,
) -> Result<DecodedCompletion, AppError> {
    let budget = config.extraction.image_pixel_budget;
    let maximum_image_pixels = config.storage.maximum_image_pixels;
    let prompt_metrics = catalog_metrics.clone();
    let page_evidence = evidence.clone();
    let mut messages = cpu
        .run_background(move || {
            prepare_messages(
                page,
                &bytes,
                &page_evidence,
                budget,
                maximum_image_pixels,
                &prompt_metrics,
            )
        })
        .await?;
    let mut provider = config.llm.clone();
    provider
        .extra_body
        .get_or_insert_with(Default::default)
        .insert("max_tokens".into(), json!(config.extraction.output_tokens));
    let request = async |messages| {
        let reply = crate::provider::complete_once(&provider, Value::Array(messages)).await?;
        let model = provider.model.clone();
        let catalog = catalog_metrics.clone();
        let evidence = evidence.clone();
        cpu.run_background(move || Ok(decode(reply, &model, page, &catalog, &evidence)))
            .await
    };
    let mut decoded = request(messages.clone()).await?;
    if matches!(
        decoded.error,
        Some(CompletionError::InvalidStructuredOutput { stopped: true })
    ) {
        tracing::warn!(page, "Retrying invalid OCR page after a completed reply");
        messages.extend([
            json!({"role":"assistant","content":decoded.content.take().unwrap_or_default()}),
            json!({"role":"user","content":format!("That reply is not a valid page object for the schema. Reply with the complete page object only, starting with {{\"schema_version\":\"{PROMPT_VERSION}\",\"page\":{page}.")}),
        ]);
        decoded = request(messages).await?;
        decoded.attempts = 2;
    }
    Ok(decoded)
}

pub fn prepare_messages(
    page: i64,
    bytes: &[u8],
    evidence: &crate::documents::PageEvidence,
    pixel_budget: u64,
    maximum_pixels: u64,
    catalog: &MetricCatalog,
) -> Result<Vec<Value>, AppError> {
    use base64::Engine;
    use image::ImageDecoder;
    use std::io::Cursor;
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| AppError::Invalid("Invalid page image"))?;
    if !matches!(
        reader.format(),
        Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
    ) {
        return Err(AppError::Invalid("Inline PNG or JPEG required"));
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(maximum_pixels.saturating_mul(8));
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .map_err(|_| AppError::Invalid("Cannot decode page image"))?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > maximum_pixels {
        return Err(AppError::TooLarge);
    }
    let orientation = decoder
        .orientation()
        .map_err(|_| AppError::Invalid("Cannot read page orientation"))?;
    let mut image = image::DynamicImage::from_decoder(decoder)
        .map_err(|_| AppError::Invalid("Cannot decode page image"))?;
    image.apply_orientation(orientation);
    let scale = (pixel_budget as f64 / (f64::from(image.width()) * f64::from(image.height())))
        .sqrt()
        .min(1.);
    if scale < 1. {
        image = image.resize_exact(
            (f64::from(image.width()) * scale).floor().max(1.) as u32,
            (f64::from(image.height()) * scale).floor().max(1.) as u32,
            image::imageops::FilterType::Lanczos3,
        );
    }
    let mut png = Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|_| AppError::Invalid("Cannot encode page image"))?;
    let text_layer = &evidence.text_layer;
    let printed_loinc_names: BTreeMap<_, _> = text_layer
        .iter()
        .flat_map(|layer| {
            layer
                .text
                .split(|character: char| !character.is_ascii_digit() && character != '-')
        })
        .filter_map(|code| crate::loinc::long_common_name(code).map(|name| (code, name)))
        .take(256)
        .collect();
    let laboratory_metric_catalog = crate::laboratory::ocr_metric_catalog(
        &catalog.metrics,
        &catalog.loinc_codes,
        &catalog.printed_aliases,
    );
    let catalog_loinc_names: BTreeMap<_, _> = laboratory_metric_catalog
        .iter()
        .flat_map(|entry| entry.4.iter().copied())
        .filter_map(|code| crate::loinc::long_common_name(code).map(|name| (code, name)))
        .collect();
    let evidence = json!({
        "page": page,
        "text_layer": text_layer,
        "printed_loinc_names": printed_loinc_names,
        "catalog_loinc_names": catalog_loinc_names,
        "source_qualified_aliases": crate::laboratory_names::SOURCE_QUALIFIED_ALIASES,
        "laboratory_metric_catalog": laboratory_metric_catalog,
    });
    Ok(vec![
        json!({"role":"system","content":page::SYSTEM_PROMPT.as_str()}),
        json!({"role":"user","content":[{"type":"text","text":evidence.to_string()},{"type":"image_url","image_url":{"url":format!("data:image/png;base64,{}",base64::engine::general_purpose::STANDARD.encode(png.into_inner()))}}]}),
    ])
}

fn sanitize_metadata(
    title: &mut Option<String>,
    source: &mut Option<String>,
    warnings: &mut Vec<String>,
) {
    if title
        .as_deref()
        .is_some_and(|s| !crate::reports::valid_report_title(s))
    {
        *title = None;
        warnings.push("Review the report title in the archived page.".into());
    }
    if source
        .as_deref()
        .is_some_and(|s| !crate::reports::valid_source_name(s))
    {
        *source = None;
        warnings.push("Review the laboratory name in the archived page.".into());
    }
}

pub fn decode(
    reply: Completion,
    model: &str,
    page: i64,
    catalog: &MetricCatalog,
    evidence: &crate::documents::PageEvidence,
) -> DecodedCompletion {
    let parsed = serde_json::from_str::<serde_json::Value>(&reply.response_body).ok();
    let choice = parsed.as_ref().and_then(|v| v["choices"].get(0));
    let content = choice.and_then(|v| v["message"]["content"].as_str());
    let stopped = choice.is_some_and(|c| c["finish_reason"] == "stop");
    let mut status_code = reply.status_code;
    let mut output = None;
    let error = if !(200..300).contains(&status_code) {
        Some(CompletionError::InferenceServiceFailed)
    } else if let Some(mut rows) = content
        .filter(|_| stopped)
        .and_then(|text| page::decode(text, page, catalog, evidence))
    {
        sanitize_metadata(
            &mut rows.report_title,
            &mut rows.source_name,
            &mut rows.warnings,
        );
        let warnings = crate::laboratory::subcount_warnings(
            rows.observations.iter(),
            rows.page_collection_date.as_deref(),
        );
        for (row, warning) in rows.observations.iter_mut().zip(warnings) {
            if warning.is_some() {
                row.ocr_mapping_note = warning;
            }
        }
        output = Some(rows);
        None
    } else {
        status_code = 422;
        Some(CompletionError::InvalidStructuredOutput { stopped })
    };
    DecodedCompletion {
        attempts: 1,
        status_code,
        model: model.into(),
        engine: "strata",
        prompt_version: PROMPT_VERSION,
        content: content.map(str::to_owned),
        raw_response_body: reply.response_body,
        page: output,
        error,
    }
}

pub(crate) fn page_validation_issues(
    version: Option<&str>,
    content: &str,
    page: i64,
    previous: Option<&str>,
    text: Option<&str>,
) -> Vec<Value> {
    if version == Some(PROMPT_VERSION)
        && let Some(issues) = page::validation_issues(content, page, previous, text)
    {
        return issues;
    }
    validation_issues(content, page, previous.is_some())
}

/// Validate the model's original rows, including rows rejected by typed decoding.
/// Never substitute a report date or manufacture a missing result.
pub fn validation_issues(
    content: &str,
    page: i64,
    has_report_collection_date: bool,
) -> Vec<serde_json::Value> {
    let Ok(value) = crate::provider::parse_json::<Value>(content) else {
        return Vec::new();
    };
    let Some(items) = value
        .as_array()
        .or_else(|| value["observations"].as_array())
    else {
        return Vec::new();
    };
    observation_issues(items, page, has_report_collection_date, |_| true)
}

fn observation_issues(
    items: &[Value],
    page: i64,
    has_report_collection_date: bool,
    date_supported: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let mut issues = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let name = item["raw_name"].as_str().unwrap_or("").trim();
        if crate::laboratory::is_administrative_name(name) {
            continue;
        }
        for (field, key) in [
            ("name", "raw_name"),
            ("collection_date", "sampled_at"),
            ("value", "raw_result"),
        ] {
            let text = item[key]
                .as_str()
                .filter(|_| field != "collection_date" || date_supported(item))
                .map(str::trim)
                .filter(|text| !text.is_empty());
            let reason = match text {
                None if field == "collection_date" && has_report_collection_date => None,
                None => Some("missing"),
                Some(date)
                    if field == "collection_date" && crate::reports::parse_time(date).is_err() =>
                {
                    Some("invalid_date")
                }
                _ => None,
            };
            if let Some(reason) = reason {
                issues.push(json!({"page":page,"item_index":index+1,"item_name":name,"field":field,"reason":reason}));
            }
        }
    }
    issues
}
