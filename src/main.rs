use clap::Parser;

#[tokio::main]
async fn main() {
    let args = ald::cli::Cli::parse();
    if let Err(err) = ald::app::run(args).await {
        eprintln!("ald: error: {err:#}");
        std::process::exit(1);
    }
}
