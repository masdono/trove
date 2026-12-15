//! Trove server entry point

use anyhow::Result;
use clap::Parser;

#[derive(Parser)]
#[command(name = "trove-server", version, about = "Trove server")]
struct Args {
    /// Configuration file path
    #[arg(short, long)]
    config: Option<String>,
    
    /// Bind address
    #[arg(short, long, default_value = "127.0.0.1:6379")]
    bind: String,
    
    /// Data directory
    #[arg(short, long, default_value = "./data")]
    data_dir: String,
    
    /// Log level
    #[arg(long, default_value = "info")]
    log_level: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    
    // Initialize tracing
    tracing_subscriber::fmt()
        .with_env_filter(args.log_level)
        .init();
    
    println!("Starting Trove server on {}", args.bind);
    println!("Data directory: {}", args.data_dir);
    
    // TODO: Initialize and run the server
    // let server = trove_core::TroveServer::new()?;
    // server.run().await?;
    
    Ok(())
}