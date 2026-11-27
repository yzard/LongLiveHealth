use crate::{
    authentication::normalize_username,
    config::Config,
    database::Database,
    error::AppError,
    ocr::{self, MetricCatalog, PromptVersion},
    worker::{self, ReportPages},
};
use clap::Args;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

#[derive(Args)]
pub struct Arguments {
    #[arg(long)]
    input: PathBuf,
    #[arg(long, value_enum)]
    prompt_version: PromptVersion,
    #[arg(long)]
    output: PathBuf,
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long, default_value_t=1, value_parser=clap::value_parser!(u32).range(1..))]
    runs: u32,
    /// Include pages in ascending order, for example 1,3-5.
    #[arg(long, value_parser=parse_pages)]
    pages: Option<PageSelection>,
    #[arg(long)]
    username: Option<String>,
}

#[derive(Clone)]
struct PageSelection(Vec<std::ops::RangeInclusive<i64>>);

fn parse_pages(text: &str) -> Result<PageSelection, &'static str> {
    let number = |s: &str| {
        s.parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or("expected a positive page number")
    };
    let mut ranges = Vec::new();
    for part in text.split(',') {
        let (low, high) = part.split_once('-').unwrap_or((part, part));
        let (low, high) = (number(low)?, number(high)?);
        if low > high {
            return Err("page range is reversed");
        }
        ranges.push(low..=high);
    }
    Ok(PageSelection(ranges))
}

fn outside_repo(path: &Path) -> Result<PathBuf, AppError> {
    let path = std::path::absolute(path)?;
    // Resolve existing symlinks before appending any new directory names.
    let mut ancestor = path.as_path();
    let mut suffix = Vec::new();
    let mut resolved = loop {
        match ancestor.canonicalize() {
            Ok(path) => break path,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                suffix.push(
                    ancestor
                        .file_name()
                        .ok_or(AppError::Invalid("Invalid output directory"))?,
                );
                ancestor = ancestor
                    .parent()
                    .ok_or(AppError::Invalid("Invalid output directory"))?;
            }
            Err(e) => return Err(e.into()),
        }
    };
    resolved.extend(suffix.into_iter().rev());
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("backend source root");
    if resolved.starts_with(repo)
        || resolved
            .ancestors()
            .any(|p| p.join(".git").exists() && p.join("docs/blood-test-items.md").is_file())
    {
        return Err(AppError::Invalid(
            "OCR output must be outside the repository",
        ));
    }
    Ok(resolved)
}

fn private_dir(path: &Path, recursive: bool) -> Result<(), AppError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(recursive).create(path)?;
    Ok(())
}

fn write_private(path: &Path, data: &[u8]) -> Result<(), AppError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(data)?;
    Ok(())
}

pub(super) async fn run(data_dir: &Path, args: Arguments) -> Result<(), AppError> {
    let stem = args
        .input
        .file_stem()
        .ok_or(AppError::Invalid("Input needs a file name"))?;
    let version_dir = match args.prompt_version {
        PromptVersion::V22 => "v22",
        PromptVersion::V23 => "v23",
    };
    let output = outside_repo(&args.output.join(version_dir).join(stem))?;
    let config = match &args.config {
        Some(path) => Config::load_path(data_dir, path)?,
        None => Config::load(data_dir)?,
    };
    if fs::metadata(&args.input)?.len() > config.storage.maximum_upload_bytes as u64 {
        return Err(AppError::TooLarge);
    }
    let (mime, count) = crate::files::inspect_document(&args.input, &config.storage)?;
    if args
        .pages
        .as_ref()
        .is_some_and(|pages| pages.0.iter().any(|r| *r.end() > count))
    {
        return Err(AppError::Invalid("Page selection exceeds document length"));
    }
    private_dir(&output, true)?;
    let database = Database::open(data_dir).await?;
    let user_id = if let Some(name) = &args.username {
        database
            .credentials(&normalize_username(name)?)
            .await?
            .ok_or(AppError::NotFound)?
            .user_id
    } else {
        String::new()
    };
    let catalog = ocr::database_metrics(&database, &user_id).await?;
    let job = Evaluation {
        input: &args.input,
        config: &config,
        database: &database,
        catalog,
        version: args.prompt_version,
        pdf: mime == "application/pdf",
        count,
    };
    for run in 1..=args.runs {
        let directory = output.join(format!("run-{run}"));
        private_dir(&directory, false)?;
        job.run(&directory, args.pages.as_ref()).await?;
    }
    database.close().await;
    Ok(())
}

struct Evaluation<'a> {
    input: &'a Path,
    config: &'a Config,
    database: &'a Database,
    catalog: Arc<MetricCatalog>,
    version: PromptVersion,
    pdf: bool,
    count: i64,
}

impl Evaluation<'_> {
    async fn run(
        &self,
        directory: &Path,
        selection: Option<&PageSelection>,
    ) -> Result<(), AppError> {
        let scratch = self.database.temporary_files.reserve(
            self.config
                .data_dir
                .join("tmp")
                .join(uuid::Uuid::new_v4().to_string()),
        )?;
        private_dir(scratch.path(), false)?;
        let mut pages = ReportPages::open(
            &self.database.cpu,
            self.input,
            self.pdf,
            self.count,
            self.version,
        )
        .await?;
        let mut source_name = None;
        for page in 1..=self.count {
            if selection.is_some_and(|s| !s.0.iter().any(|r| r.contains(&page))) {
                continue;
            }
            let start = Instant::now();
            let mut record = json!({"prompt_version":self.version.id(),"model":self.config.llm.model,"page":page,"status":"failed","status_code":null,"finish_reason":null,"usage":null,"content":null,"candidates":[],"warnings":[],"diagnostics":[],"report_collection_date":null});
            match self
                .extract_page(
                    page,
                    scratch.path(),
                    &mut pages,
                    &mut record,
                    &mut source_name,
                )
                .await
            {
                Ok(raw) => write_private(
                    &directory.join(format!("page-{page}.raw.json")),
                    raw.as_bytes(),
                )?,
                Err(error) => record["error"] = json!(error.to_string()),
            }
            record["elapsed_ms"] = json!(start.elapsed().as_millis());
            write_private(
                &directory.join(format!("page-{page}.json")),
                &serde_json::to_vec(&record)?,
            )?;
            println!(
                "{} page {page} {} {} ms, completion_tokens={}",
                self.version.id(),
                record["status"].as_str().unwrap_or("failed"),
                record["elapsed_ms"],
                record["usage"]["completion_tokens"]
            );
        }
        drop(scratch);
        self.database.temporary_files.cleanup().await
    }

    async fn extract_page(
        &self,
        page: i64,
        scratch: &Path,
        pages: &mut ReportPages,
        record: &mut Value,
        source_name: &mut Option<String>,
    ) -> Result<String, AppError> {
        let evidence = pages.evidence(&self.database.cpu, self.input, page).await?;
        record["report_collection_date"] = json!(evidence.report_collection_date);
        let image = worker::render_page(self.input, scratch, page, self.pdf).await?;
        let decoded = ocr::extract(
            &self.database.cpu,
            self.config,
            page,
            image,
            &evidence,
            self.catalog.clone(),
            self.version,
        )
        .await?;
        let status = decoded.reply.status_code;
        let mut envelope: Value = serde_json::from_str(&decoded.reply.response_body)?;
        let raw = envelope["raw_response_body"].take();
        let raw = raw.as_str().ok_or(AppError::Internal)?;
        if let Ok(body) = serde_json::from_str::<Value>(raw) {
            record["usage"] = body["usage"].clone();
            record["finish_reason"] = body["choices"][0]["finish_reason"].clone();
            if body["model"].is_string() {
                record["model"] = body["model"].clone();
            }
        }
        record["status_code"] = json!(status);
        record["content"] = envelope["content"].clone();
        if !(200..300).contains(&status) {
            record["error"] = envelope["error"]["code"].clone();
        } else {
            envelope["raw_response_body"] = json!(raw);
            let mut output: ocr::ExtractionResponse = serde_json::from_value(envelope)?;
            let accepted =
                pages.accept(&mut output, page, self.count, &evidence, &decoded.dates)?;
            if source_name.is_none() {
                source_name.clone_from(&output.source_name);
            }
            let mut candidates = Vec::new();
            for item in accepted.candidates {
                let mut candidate = serde_json::to_value(&item)?;
                candidate["resolved_metric_id"] = json!(crate::laboratory::resolved_report_metric(
                    &item,
                    source_name.as_deref()
                ));
                candidates.push(candidate);
            }
            record["candidates"] = json!(candidates);
            record["status"] = json!(accepted.status);
            record["warnings"] = json!(output.warnings);
            record["diagnostics"] = json!(accepted.diagnostics);
            record["report_collection_date"] = json!(decoded.dates.collection);
        }
        Ok(raw.to_owned())
    }
}
