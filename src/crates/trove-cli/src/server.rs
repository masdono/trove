//! Trove server entry point

use clap::Parser;
use std::io::IsTerminal;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use tokio::signal::unix::{signal, SignalKind};
use trove_cli::{Flags, Server, Settings};

fn main() {
    let flags = Flags::try_parse().unwrap_or_else(|e| {
        let _ = e.print();
        std::process::exit(i32::from(e.use_stderr()));
    });
    let code = run(&flags).unwrap_or_else(|e| {
        eprintln!("trove-server: {e:#}");
        1
    });
    std::process::exit(code);
}

fn run(flags: &Flags) -> anyhow::Result<i32> {
    let settings = Settings::load(flags, std::env::vars_os())?;
    if flags.check_config {
        println!("The settings are valid");
        return Ok(0);
    }
    tracing_subscriber::fmt()
        .with_max_level(settings.log_level)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();

    let started = Arc::new(OnceLock::<Stop>::new());
    stop_on_signals(started.clone())?;
    let runtime = tokio::runtime::Runtime::new()?;
    let ip = settings.bind_address.ip();
    let server = {
        let _inside = runtime.enter();
        Server::open(settings)
    };
    let code = server.map(|mut server| {
        let _ = started.set(Box::new(server.stopper()));
        // The port is open, so clients can connect. Logged first because a log that blocks must not
        // keep a server that has run commands from `wait`.
        tracing::info!("ready on {}", SocketAddr::new(ip, server.port));
        let _inside = runtime.enter();
        server.accept();
        runtime.block_on(server.wait())
    });
    // Dropping it would wait for a sync that hangs.
    runtime.shutdown_background();
    code
}

type Stop = Box<dyn Fn() + Send + Sync>;

/// A thread with a runtime of its own: a command that hangs blocks a worker of the main one.
fn stop_on_signals(started: Arc<OnceLock<Stop>>) -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_io().build()?;
    let (mut terminate, mut interrupt) = {
        let _inside = runtime.enter();
        (signal(SignalKind::terminate())?, signal(SignalKind::interrupt())?)
    };
    std::thread::Builder::new().name("signals".into()).spawn(move || {
        runtime.block_on(async {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
        });
        // If it is not set, no command has run yet, recovery may be interrupted at any point, and
        // the main thread cannot set it any more.
        let stop = started.get_or_init(|| std::process::exit(1));
        stop();
        tracing::info!("stopping");
    })?;
    Ok(())
}
