//! Server configuration

use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub cluster: ClusterConfig,
    pub security: SecurityConfig,
    pub limits: LimitsConfig,
    pub persistence: PersistenceConfig,
    pub monitoring: MonitoringConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerConfig {
    pub data_directory: PathBuf,
    pub bind_address: SocketAddr,
    pub management_bind: SocketAddr,
    pub probe_bind: SocketAddr,
    pub enable_console: bool,
    pub console_path: Option<PathBuf>,
    pub worker_threads: Option<usize>,
    pub max_blocking_threads: Option<usize>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            data_directory: PathBuf::from("/var/lib/redis-svelte"),
            bind_address: "0.0.0.0:6379".parse().unwrap(),
            management_bind: "127.0.0.1:8080".parse().unwrap(),
            probe_bind: "127.0.0.1:9090".parse().unwrap(),
            enable_console: true,
            console_path: None,
            worker_threads: None,
            max_blocking_threads: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseConfig {
    pub provider: String, // postgresql, mariadb, mongodb
    pub connection_string: String,
    pub max_connections: u32,
    pub min_connections: u32,
    pub connect_timeout: u64,
    pub idle_timeout: u64,
    pub max_lifetime: u64,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            provider: "postgresql".to_string(),
            connection_string: "postgresql://redis:redis@localhost/redis_svelte".to_string(),
            max_connections: 20,
            min_connections: 5,
            connect_timeout: 30,
            idle_timeout: 600,
            max_lifetime: 1800,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterConfig {
    pub name: String,
    pub auto_join: bool,
    pub voter_policy: VoterPolicyConfig,
    pub placement: PlacementConfig,
    pub discovery: DiscoveryConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoterPolicyConfig {
    pub target: u32,
    pub minimum: u32,
    pub maximum: u32,
}

impl Default for VoterPolicyConfig {
    fn default() -> Self {
        Self {
            target: 3,
            minimum: 3,
            maximum: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlacementConfig {
    pub failure_domains: Vec<String>,
    pub one_per_domain: bool,
}

impl Default for PlacementConfig {
    fn default() -> Self {
        Self {
            failure_domains: vec![],
            one_per_domain: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveryConfig {
    pub multicast_enabled: bool,
    pub multicast_address: String,
    pub multicast_port: u16,
    pub static_seeds: Vec<String>,
    pub registry_poll_interval: u64,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            multicast_enabled: true,
            multicast_address: "239.255.0.1".to_string(),
            multicast_port: 12345,
            static_seeds: vec![],
            registry_poll_interval: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityConfig {
    pub tls: TlsConfig,
    pub auth: AuthConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TlsConfig {
    pub enabled: bool,
    pub cert_file: Option<PathBuf>,
    pub key_file: Option<PathBuf>,
    pub ca_file: Option<PathBuf>,
    pub verify_client: bool,
}

impl Default for TlsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            cert_file: None,
            key_file: None,
            ca_file: None,
            verify_client: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthConfig {
    pub enabled: bool,
    pub default_user: String,
    pub acl_file: Option<PathBuf>,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            default_user: "default".to_string(),
            acl_file: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LimitsConfig {
    pub max_memory: usize,
    pub max_clients: usize,
    pub max_databases: u8,
    pub max_key_size: usize,
    pub max_value_size: usize,
    pub client_output_buffer_limit: ClientBufferLimits,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientBufferLimits {
    pub normal: BufferLimit,
    pub replica: BufferLimit,
    pub pubsub: BufferLimit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BufferLimit {
    pub hard_limit: usize,
    pub soft_limit: usize,
    pub soft_seconds: u64,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_memory: 0, // 0 = no limit
            max_clients: 10000,
            max_databases: 16,
            max_key_size: 512 * 1024 * 1024, // 512 MB
            max_value_size: 512 * 1024 * 1024, // 512 MB
            client_output_buffer_limit: ClientBufferLimits {
                normal: BufferLimit { hard_limit: 0, soft_limit: 0, soft_seconds: 0 },
                replica: BufferLimit { hard_limit: 256 * 1024 * 1024, soft_limit: 64 * 1024 * 1024, soft_seconds: 60 },
                pubsub: BufferLimit { hard_limit: 32 * 1024 * 1024, soft_limit: 8 * 1024 * 1024, soft_seconds: 60 },
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistenceConfig {
    pub journal: JournalConfig,
    pub snapshot: SnapshotConfig,
    pub backup: BackupConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalConfig {
    pub segment_size: usize,
    pub sync_policy: String, // never, always, periodic
    pub max_segments: usize,
    pub checksum_enabled: bool,
    pub compression_enabled: bool,
}

impl Default for JournalConfig {
    fn default() -> Self {
        Self {
            segment_size: 128 * 1024 * 1024, // 128 MB
            sync_policy: "always".to_string(),
            max_segments: 100,
            checksum_enabled: true,
            compression_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotConfig {
    pub enabled: bool,
    pub interval: u64, // seconds
    pub retention: u32, // count
    pub compression_enabled: bool,
}

impl Default for SnapshotConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval: 3600, // 1 hour
            retention: 24,
            compression_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupConfig {
    pub enabled: bool,
    pub schedule: String, // cron expression
    pub retention: u32,
    pub compression_enabled: bool,
    pub encryption_enabled: bool,
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            schedule: "0 2 * * *".to_string(), // 2 AM daily
            retention: 7,
            compression_enabled: true,
            encryption_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitoringConfig {
    pub metrics: MetricsConfig,
    pub alerting: AlertingConfig,
    pub logging: LoggingConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricsConfig {
    pub enabled: bool,
    pub bind: SocketAddr,
    pub retention_high_res: u64, // seconds
    pub retention_medium_res: u64,
    pub retention_low_res: u64,
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind: "127.0.0.1:9091".parse().unwrap(),
            retention_high_res: 86400, // 24 hours at 5s
            retention_medium_res: 2592000, // 30 days at 1m
            retention_low_res: 7776000, // 90 days at 1h
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertingConfig {
    pub enabled: bool,
    pub smtp: Option<SmtpConfig>,
    pub webhooks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub from: String,
    pub tls: bool,
}

impl Default for AlertingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            smtp: None,
            webhooks: vec![],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoggingConfig {
    pub level: String,
    pub format: String, // json, text
    pub output: String, // stdout, file
    pub file: Option<PathBuf>,
    pub max_size: usize,
    pub max_files: u32,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".to_string(),
            format: "json".to_string(),
            output: "stdout".to_string(),
            file: None,
            max_size: 100 * 1024 * 1024, // 100 MB
            max_files: 10,
        }
    }
}

pub fn generate_template(output: Option<PathBuf>) -> anyhow::Result<()> {
    let config = AppConfig::default();
    let toml = toml::to_string_pretty(&config)?;
    
    if let Some(path) = output {
        std::fs::write(path, toml)?;
    } else {
        println!("{}", toml);
    }
    Ok(())
}

pub fn validate_config(path: &PathBuf) -> anyhow::Result<()> {
    let content = std::fs::read_to_string(path)?;
    let _config: AppConfig = toml::from_str(&content)?;
    println!("Configuration is valid");
    Ok(())
}

pub async fn init_cluster(name: &str, voters: &str, database: &str) -> anyhow::Result<()> {
    println!("Initializing cluster: {}", name);
    println!("Voters: {}", voters);
    println!("Database: {}", database);
    // TODO: Implement cluster initialization
    Ok(())
}

pub async fn run_migrations(database: Option<&str>) -> anyhow::Result<()> {
    println!("Running database migrations...");
    // TODO: Implement migrations
    Ok(())
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server: ServerConfig::default(),
            database: DatabaseConfig::default(),
            cluster: ClusterConfig {
                name: "redis-svelte".to_string(),
                auto_join: true,
                voter_policy: VoterPolicyConfig::default(),
                placement: PlacementConfig::default(),
                discovery: DiscoveryConfig::default(),
            },
            security: SecurityConfig {
                tls: TlsConfig::default(),
                auth: AuthConfig::default(),
            },
            limits: LimitsConfig::default(),
            persistence: PersistenceConfig {
                journal: JournalConfig::default(),
                snapshot: SnapshotConfig::default(),
                backup: BackupConfig::default(),
            },
            monitoring: MonitoringConfig {
                metrics: MetricsConfig::default(),
                alerting: AlertingConfig::default(),
                logging: LoggingConfig::default(),
            },
        }
    }
}