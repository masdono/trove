//! Server implementation

mod data_plane;
mod management;
mod probe;
mod console;

pub use data_plane::DataPlaneServer;
pub use management::ManagementServer;
pub use probe::ProbeServer;
pub use console::ConsoleServer;

use crate::config::{AppConfig, ServerConfig, DatabaseConfig, ClusterConfig};
use anyhow::Result;
use std::sync::Arc;
use tokio::sync::broadcast;
use tracing::info;

pub struct Server {
    config: ServerConfig,
    database_config: DatabaseConfig,
    cluster_config: ClusterConfig,
    shutdown_tx: broadcast::Sender<()>,
}

impl Server {
    pub async fn new(
        config: ServerConfig,
        database_config: DatabaseConfig,
        cluster_config: ClusterConfig,
    ) -> Result<Self> {
        let (shutdown_tx, _) = broadcast::channel(1);
        
        Ok(Self {
            config,
            database_config,
            cluster_config,
            shutdown_tx,
        })
    }

    pub async fn run(&self) -> Result<()> {
        info!("Starting Redis-Svelte server");
        info!("Data plane: {}", self.config.bind_address);
        info!("Management: {}", self.config.management_bind);
        info!("Probes: {}", self.config.probe_bind);

        // Initialize core components
        let core = Arc::new(self.initialize_core().await?);

        // Start servers
        let data_plane = DataPlaneServer::new(core.clone(), self.config.bind_address);
        let management = ManagementServer::new(core.clone(), self.config.management_bind, self.config.enable_console);
        let probe = ProbeServer::new(core.clone(), self.config.probe_bind);

        // Run all servers
        let (dp_result, mgmt_result, probe_result) = tokio::join!(
            data_plane.run(),
            management.run(),
            probe.run(),
        );

        dp_result?;
        mgmt_result?;
        probe_result?;

        Ok(())
    }

    async fn initialize_core(&self) -> Result<Core> {
        // TODO: Initialize actual core components
        // - Keyspace
        // - Journal
        // - Expiry manager
        // - Eviction manager
        // - Consensus
        // - Control plane
        // - Scripting engine
        
        Ok(Core::new())
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(());
    }
}

pub struct Core {
    // Core components will be added here
}

impl Core {
    fn new() -> Self {
        Self {}
    }
}