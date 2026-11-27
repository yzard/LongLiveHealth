use crate::{
    config::Config,
    database::Database,
    error::AppError,
    ocr,
    worker::{self, ReportPages},
};
use clap::Args;
use serde_json::json;
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

#[derive(Args)]
pub struct Arguments {
    #[arg(long)]
    input: PathBuf,
}

pub(super) async fn run(data_dir: &Path, args: Arguments) -> Result<(), AppError> {
    let config = Config::load(data_dir)?;
    if std::fs::metadata(&args.input)?.len() > config.storage.maximum_upload_bytes as u64 {
        return Err(AppError::TooLarge);
    }
    let (mime, count) = crate::files::inspect_document(&args.input, &config.storage)?;
    let pdf = mime == "application/pdf";
    let database = Database::open(data_dir).await?;
    let catalog = ocr::database_metrics(&database, "").await?;
    let scratch = tempfile::tempdir_in(data_dir.join("tmp"))?;
    let mut pages = ReportPages::default();
    let mut source_name = None;
    for page in 1..=count {
        let start = Instant::now();
        let mut candidates = Vec::new();
        let mut warnings = Vec::new();
        let mut diagnostics = Vec::new();
        let mut report_collection_date = None;
        let mut status = "failed";
        let result = async {
            let evidence = pages
                .evidence(&database.cpu, &args.input, page, pdf)
                .await?;
            let evidence = Arc::new(evidence);
            let bytes = worker::render_page(&args.input, scratch.path(), page, pdf).await?;
            let decoded = ocr::extract(
                &database.cpu,
                &config,
                page,
                bytes,
                evidence.clone(),
                catalog.clone(),
            )
            .await?;
            let response = serde_json::to_value(&decoded)?;
            if let Some(mut output) = decoded.page {
                status = pages.accept(&mut output, page, &evidence);
                if source_name.is_none() {
                    source_name = output.source_name;
                }
                for item in output.observations {
                    let mut candidate = serde_json::to_value(&item)?;
                    candidate["resolved_metric_id"] = json!(
                        crate::laboratory::resolved_report_metric(&item, source_name.as_deref())
                    );
                    candidates.push(candidate);
                }
                warnings = output.warnings;
                diagnostics = output.diagnostics;
                report_collection_date = output.report_collection_date;
            }
            Ok::<_, AppError>(response)
        }
        .await;
        let mut record = json!({
            "page":page, "status":status, "elapsed_ms":start.elapsed().as_millis(),
            "report_collection_date":report_collection_date, "candidates":candidates,
            "warnings":warnings, "diagnostics":diagnostics,
        });
        match result {
            Ok(response) => record["response"] = response,
            Err(error) => {
                record["response"] = serde_json::Value::Null;
                record["error"] = json!(error.to_string());
            }
        }
        writeln!(std::io::stdout().lock(), "{record}")?;
    }
    database.close().await;
    Ok(())
}
