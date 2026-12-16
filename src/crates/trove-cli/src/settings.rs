//! Settings from a TOML file, the environment and flags; the later one wins

use anyhow::{anyhow, bail, ensure, Context, Result};
use config::{FileFormat, Source, ValueKind};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;
use tracing::Level;

const MAX_PASSWORD: usize = 16 * 1024;
/// For other programs, not settings of the server
const IGNORED: [&str; 2] = ["TROVE_CLI_PASSWORD", "TROVE_TEST_DATABASE_URL"];

#[derive(clap::Parser, Debug, Default)]
#[command(name = "trove-server", version, about = "Trove server")]
pub struct Flags {
    /// Settings file (TOML)
    #[arg(long)]
    pub config: Option<PathBuf>,

    /// Address and port to listen on
    #[arg(long)]
    pub bind: Option<OsString>,

    /// Folder for the data
    #[arg(long)]
    pub data_dir: Option<OsString>,

    /// Check the settings and exit
    #[arg(long)]
    pub check_config: bool,
}

#[derive(Clone, Default)]
pub struct PasswordHash(OnceLock<[u8; 32]>);

/// A short password can be guessed from its hash, so it is not shown.
impl std::fmt::Debug for PasswordHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("(hidden)")
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    /// The file these settings come from, as an absolute path
    pub config_file: Option<PathBuf>,
    pub bind_address: SocketAddr,
    pub data_directory: PathBuf,
    pub password_file: Option<PathBuf>,
    /// Hash of the password once the file was read: it may be a pipe, which can be read only once.
    /// `password_file` must not change after that.
    pub password_hash: PasswordHash,
    pub allow_unauthenticated: bool,
    /// 0: no limit
    pub max_memory: usize,
    pub max_clients: usize,
    pub max_request_bytes: usize,
    pub log_level: Level,
    /// A client that accepts no byte for this long is disconnected. Only tests change it.
    pub stall_timeout: Duration,
    /// Whether expired keys are removed in the background. Only tests change it.
    pub sweep: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            config_file: None,
            bind_address: SocketAddr::from(([127, 0, 0, 1], 6379)),
            data_directory: "/var/lib/trove".into(),
            password_file: None,
            password_hash: PasswordHash::default(),
            allow_unauthenticated: false,
            max_memory: 0,
            max_clients: 10_000,
            max_request_bytes: 1 << 30,
            log_level: Level::INFO,
            stall_timeout: Duration::from_secs(60),
            sweep: true,
        }
    }
}

impl Settings {
    pub fn load(flags: &Flags, env: impl Iterator<Item = (OsString, OsString)>) -> Result<Self> {
        let mut settings = Self::default();
        if let Some(path) = &flags.config {
            settings.read_file(path).with_context(|| format!("settings file {}", path.display()))?;
            settings.config_file = Some(std::path::absolute(path)?);
        }
        for (name, value) in env {
            let name = name.to_string_lossy();
            if let Some(key) = name.strip_prefix("TROVE_").filter(|_| !IGNORED.contains(&&*name)) {
                let key = if key.contains(|c: char| c == '.' || c.is_lowercase()) { "" } else { key };
                settings.set(&key.to_lowercase().replace("__", "."), value).with_context(|| name.to_string())?;
            }
        }
        if let Some(bind) = &flags.bind {
            settings.set("server.bind_address", bind.clone()).context("--bind")?;
        }
        if let Some(dir) = &flags.data_dir {
            settings.set("server.data_directory", dir.clone()).context("--data-dir")?;
        }
        settings.password_sha256()?;
        Ok(settings)
    }

    fn read_file(&mut self, path: &PathBuf) -> Result<()> {
        let text = std::fs::read_to_string(path)?;
        // Only the first line of the error, which has the position: the others quote the file.
        let sections = config::File::from_str(&text, FileFormat::Toml)
            .collect()
            .map_err(|e| anyhow!("{}", e.to_string().lines().next().unwrap_or_default()))?;
        for (section, value) in sections {
            let ValueKind::Table(values) = value.kind else { bail!("{section}: unknown setting") };
            ensure!(["server", "security", "limits", "logging"].contains(&&*section), "{section}: unknown section");
            for (name, value) in values {
                let key = format!("{section}.{name}");
                self.set_from_file(&key, value).context(key)?;
            }
        }
        Ok(())
    }

    fn set_from_file(&mut self, key: &str, value: config::Value) -> Result<()> {
        let (number, switch) = (key.starts_with("limits."), key == "security.allow_unauthenticated");
        let right_type = match value.kind {
            ValueKind::I64(_) => number,
            ValueKind::Boolean(_) => switch,
            ValueKind::String(_) => !number && !switch,
            _ => false,
        };
        self.set(key, value.into_string().context("wrong type")?.into())?;
        ensure!(right_type, "wrong type");
        Ok(())
    }

    /// Errors do not repeat the value.
    fn set(&mut self, key: &str, value: OsString) -> Result<()> {
        let text = || value.to_str().context("not valid UTF-8");
        match key {
            "server.bind_address" => self.bind_address = text()?.parse()?,
            "server.data_directory" => {
                ensure!(!value.is_empty(), "must not be empty");
                self.data_directory = value.into();
            }
            "security.password_file" => self.password_file = Some(value.into()),
            "security.allow_unauthenticated" => self.allow_unauthenticated = text()?.parse()?,
            "limits.max_memory" => self.max_memory = text()?.parse()?,
            "limits.max_clients" => {
                self.max_clients = text()?.parse()?;
                ensure!(self.max_clients > 0, "must be at least 1");
            }
            "limits.max_request_bytes" => {
                self.max_request_bytes = text()?.parse()?;
                ensure!((64 << 10..=1 << 30).contains(&self.max_request_bytes), "must be from 65536 to 1073741824");
            }
            "logging.level" => self.log_level = text()?.parse().ok().context("must be error, warn, info, debug or trace")?,
            _ => bail!("unknown setting"),
        }
        Ok(())
    }

    /// Hash of the password, None if none is needed. Fails if the server must not start this way.
    pub fn password_sha256(&self) -> Result<Option<[u8; 32]>> {
        let Some(path) = &self.password_file else {
            ensure!(
                self.allow_unauthenticated || self.bind_address.ip().is_loopback(),
                "{} can be reached from other machines: set security.password_file, or security.allow_unauthenticated = true to allow everyone",
                self.bind_address
            );
            return Ok(None);
        };
        if let Some(hash) = self.password_hash.0.get() {
            return Ok(Some(*hash));
        }
        let password = read_password(path)?;
        Ok(Some(*self.password_hash.0.get_or_init(|| Sha256::digest(&password).into())))
    }
}

/// The content of a password file without one final line end
pub fn read_password(path: &Path) -> Result<Vec<u8>> {
    let read = || {
        let mut password = Vec::new();
        // Enough to see that it is too long, with a line end behind it
        File::open(path)?.take(MAX_PASSWORD as u64 + 3).read_to_end(&mut password)?;
        if password.last() == Some(&b'\n') {
            password.pop();
            if password.last() == Some(&b'\r') {
                password.pop();
            }
        }
        ensure!(!password.is_empty(), "is empty");
        ensure!(password.len() <= MAX_PASSWORD, "is longer than 16 KiB");
        Ok(password)
    };
    read().with_context(|| format!("password file {}", path.display()))
}
