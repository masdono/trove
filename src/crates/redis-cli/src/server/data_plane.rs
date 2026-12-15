//! Data plane server (RESP protocol)

use crate::server::Core;
use anyhow::Result;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tracing::{info, warn, error};

pub struct DataPlaneServer {
    core: Arc<Core>,
    addr: SocketAddr,
}

impl DataPlaneServer {
    pub fn new(core: Arc<Core>, addr: SocketAddr) -> Self {
        Self { core, addr }
    }

    pub async fn run(&self) -> Result<()> {
        let listener = TcpListener::bind(self.addr).await?;
        info!("Data plane listening on {}", self.addr);

        loop {
            match listener.accept().await {
                Ok((socket, addr)) => {
                    let core = self.core.clone();
                    tokio::spawn(async move {
                        if let Err(e) = Self::handle_connection(core, socket, addr).await {
                            warn!("Connection error from {}: {}", addr, e);
                        }
                    });
                }
                Err(e) => {
                    error!("Accept error: {}", e);
                    tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
                }
            }
        }
    }

    async fn handle_connection(
        _core: Arc<Core>,
        _socket: tokio::net::TcpStream,
        _addr: SocketAddr,
    ) -> Result<()> {
        // TODO: Implement RESP protocol handling
        // - Use redis-protocol crate for encoding/decoding
        // - Implement command dispatch
        // - Handle authentication
        // - Route to appropriate handler
        Ok(())
    }
}