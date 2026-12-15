//! Redis CLI entry point

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "redis-cli", version, about = "Redis CLI client")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Connect to a Redis server
    Connect {
        #[arg(short, long, default_value = "127.0.0.1:6379")]
        host: String,
    },
    /// Run a command
    Exec {
        #[arg(short, long, default_value = "127.0.0.1:6379")]
        host: String,
        #[arg(required = true)]
        cmd: String,
        #[arg(required = true)]
        args: Vec<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    
    match cli.command {
        Commands::Connect { host } => {
            println!("Connecting to {}...", host);
            // TODO: Implement connection
        }
        Commands::Exec { host, cmd, args } => {
            println!("Executing {} {:?} on {}", cmd, args, host);
            // TODO: Implement command execution
        }
    }
    
    Ok(())
}