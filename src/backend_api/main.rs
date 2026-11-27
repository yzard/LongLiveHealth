use clap::Parser;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let cli = longlivehealth::cli::Cli::parse();
    let logs = tracing_subscriber::fmt().with_target(false);
    if matches!(
        cli.command,
        longlivehealth::cli::Command::OcrExtract(_)
            | longlivehealth::cli::Command::ReconcileReport(_)
    ) {
        logs.with_writer(std::io::stderr).init();
    } else {
        logs.init();
    }
    match longlivehealth::cli::run(cli).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
