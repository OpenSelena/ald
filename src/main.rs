use clap::Parser;

#[tokio::main]
async fn main() {
    let args = ald::cli::Cli::parse();
    if let Err(err) = ald::app::run(args).await {
        if let Some(ec) = err.downcast_ref::<ald::app::ExitCodeError>() {
            std::process::exit(ec.0);
        }
        eprintln!("ald: error: {err:#}");
        std::process::exit(1);
    }
}
