//! Common Redis protocol types and command structures

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;
use std::collections::HashMap;

/// Redis command representation
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    pub args: Vec<CommandArg>,
}

impl Command {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            args: Vec::new(),
        }
    }

    pub fn arg(mut self, arg: impl Into<CommandArg>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn get_name(&self) -> &str {
        &self.name
    }

    pub fn get_arg(&self, index: usize) -> Option<&CommandArg> {
        self.args.get(index)
    }

    pub fn get_string_arg(&self, index: usize) -> Option<&str> {
        self.args.get(index).and_then(|a| a.as_str())
    }

    pub fn get_int_arg(&self, index: usize) -> Option<i64> {
        self.args.get(index).and_then(|a| a.as_int())
    }
}

/// Command argument types
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CommandArg {
    String(String),
    Integer(i64),
    Float(f64),
    Bytes(Bytes),
}

impl CommandArg {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            CommandArg::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            CommandArg::Integer(i) => Some(*i),
            CommandArg::String(s) => s.parse().ok(),
            _ => None,
        }
    }

    pub fn as_float(&self) -> Option<f64> {
        match self {
            CommandArg::Float(f) => Some(*f),
            CommandArg::String(s) => s.parse().ok(),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            CommandArg::Bytes(b) => Some(b),
            CommandArg::String(s) => Some(s.as_bytes()),
            _ => None,
        }
    }
}

impl From<String> for CommandArg {
    fn from(s: String) -> Self {
        CommandArg::String(s)
    }
}

impl From<&str> for CommandArg {
    fn from(s: &str) -> Self {
        CommandArg::String(s.to_string())
    }
}

impl From<i64> for CommandArg {
    fn from(i: i64) -> Self {
        CommandArg::Integer(i)
    }
}

impl From<f64> for CommandArg {
    fn from(f: f64) -> Self {
        CommandArg::Float(f)
    }
}

impl From<Bytes> for CommandArg {
    fn from(b: Bytes) -> Self {
        CommandArg::Bytes(b)
    }
}

impl From<Vec<u8>> for CommandArg {
    fn from(v: Vec<u8>) -> Self {
        CommandArg::Bytes(Bytes::from(v))
    }
}

/// Key-value pair for Redis data structures
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyValue {
    pub key: Bytes,
    pub value: Bytes,
    pub expiry: Option<u64>, // Absolute timestamp in milliseconds
    pub version: u64,        // Version for optimistic locking
}

/// Redis database selector
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DatabaseIndex(pub u8);

impl DatabaseIndex {
    pub const DEFAULT: DatabaseIndex = DatabaseIndex(0);
    pub const MAX: DatabaseIndex = DatabaseIndex(15);

    pub fn new(index: u8) -> Option<Self> {
        if index <= 15 {
            Some(DatabaseIndex(index))
        } else {
            None
        }
    }
}

impl From<u8> for DatabaseIndex {
    fn from(index: u8) -> Self {
        DatabaseIndex(index.min(15))
    }
}

impl From<DatabaseIndex> for u8 {
    fn from(idx: DatabaseIndex) -> u8 {
        idx.0
    }
}

/// Client information
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub id: u64,
    pub name: Option<String>,
    pub addr: String,
    pub fd: i64,
    pub age: u64,
    pub idle: u64,
    pub flags: String,
    pub db: DatabaseIndex,
    pub sub_count: usize,
    pub psub_count: usize,
    pub multi_count: usize,
    pub qbuf: usize,
    pub qbuf_free: usize,
    pub obl: usize,
    pub oll: usize,
    pub omem: usize,
    pub events: String,
    pub cmd: String,
    pub user: Option<String>,
    pub resp_version: u8,
}

/// Server information for INFO command
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub redis_version: String,
    pub redis_git_sha1: String,
    pub redis_git_dirty: i32,
    pub redis_build_id: String,
    pub redis_mode: String,
    pub os: String,
    pub arch_bits: i32,
    pub multiplexing_api: String,
    pub atomicvar_api: String,
    pub gcc_version: String,
    pub process_id: u64,
    pub run_id: String,
    pub tcp_port: u16,
    pub uptime_in_seconds: u64,
    pub uptime_in_days: u64,
    pub hz: i32,
    pub configured_hz: i32,
    pub lru_clock: u64,
    pub executable: String,
    pub config_file: String,
}

/// Memory information
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryInfo {
    pub used_memory: u64,
    pub used_memory_human: String,
    pub used_memory_rss: u64,
    pub used_memory_rss_human: String,
    pub used_memory_peak: u64,
    pub used_memory_peak_human: String,
    pub used_memory_peak_perc: String,
    pub used_memory_overhead: u64,
    pub used_memory_startup: u64,
    pub used_memory_dataset: u64,
    pub used_memory_dataset_perc: String,
    pub allocator_allocated: u64,
    pub allocator_active: u64,
    pub allocator_resident: u64,
    pub total_system_memory: u64,
    pub total_system_memory_human: String,
    pub used_memory_lua: u64,
    pub used_memory_scripts: u64,
    pub number_of_cached_scripts: u64,
    pub maxmemory: u64,
    pub maxmemory_human: String,
    pub maxmemory_policy: String,
    pub allocator_frag_ratio: f64,
    pub allocator_frag_bytes: u64,
    pub allocator_rss_ratio: f64,
    pub mem_fragmentation_ratio: f64,
    pub mem_fragmentation_bytes: u64,
    pub mem_not_counted_for_evict: u64,
    pub mem_replication_backlog: u64,
    pub mem_clients_slaves: u64,
    pub mem_clients_normal: u64,
    pub mem_aof_buffer: u64,
    pub mem_allocator: String,
}

/// Replication information
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplicationInfo {
    pub role: String,
    pub master_host: Option<String>,
    pub master_port: Option<u16>,
    pub master_link_status: String,
    pub master_last_io_seconds_ago: i64,
    pub master_sync_in_progress: i32,
    pub slave_repl_offset: i64,
    pub master_repl_offset: i64,
    pub repl_backlog_active: i32,
    pub repl_backlog_size: u64,
    pub repl_backlog_first_byte_offset: i64,
    pub repl_backlog_histlen: u64,
    pub connected_slaves: u32,
    pub min_slaves: u32,
    pub min_slaves_max_lag: u32,
}

/// CPU information
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CpuInfo {
    pub used_cpu_sys: f64,
    pub used_cpu_user: f64,
    pub used_cpu_sys_children: f64,
    pub used_cpu_user_children: f64,
    pub used_cpu_sys_main_thread: f64,
    pub used_cpu_user_main_thread: f64,
}

/// Cluster information
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClusterInfo {
    pub cluster_enabled: i32,
}

/// Keyspace information
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyspaceInfo {
    pub db: DatabaseIndex,
    pub keys: u64,
    pub expires: u64,
    pub avg_ttl: u64,
}

/// Persistence information
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistenceInfo {
    pub loading: i32,
    pub rdb_changes_since_last_save: u64,
    pub rdb_bgsave_in_progress: i32,
    pub rdb_last_save_time: u64,
    pub rdb_last_bgsave_status: String,
    pub rdb_last_bgsave_time_sec: i64,
    pub rdb_current_bgsave_time_sec: i64,
    pub rdb_last_cow_size: u64,
    pub aof_enabled: i32,
    pub aof_rewrite_in_progress: i32,
    pub aof_rewrite_scheduled: i32,
    pub aof_last_rewrite_time_sec: i64,
    pub aof_current_rewrite_time_sec: i64,
    pub aof_last_bgrewrite_status: String,
    pub aof_last_write_status: String,
    pub aof_last_cow_size: u64,
    pub aof_current_size: u64,
    pub aof_base_size: u64,
    pub aof_pending_rewrite: i32,
    pub aof_buffer_length: u64,
    pub aof_rewrite_buffer_length: u64,
    pub aof_pending_bio_fsync: u64,
    pub aof_delayed_fsync: u64,
}

/// Stats information
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatsInfo {
    pub total_connections_received: u64,
    pub total_commands_processed: u64,
    pub instantaneous_ops_per_sec: u64,
    pub total_net_input_bytes: u64,
    pub total_net_output_bytes: u64,
    pub instantaneous_input_kbps: f64,
    pub instantaneous_output_kbps: f64,
    pub rejected_connections: u64,
    pub sync_full: u64,
    pub sync_partial_ok: u64,
    pub sync_partial_err: u64,
    pub expired_keys: u64,
    pub expired_stale_perc: f64,
    pub expired_time_cap_reached_count: u64,
    pub evicted_keys: u64,
    pub keyspace_hits: u64,
    pub keyspace_misses: u64,
    pub pubsub_channels: u64,
    pub pubsub_patterns: u64,
    pub latest_fork_usec: u64,
    pub migrate_cached_sockets: u64,
    pub slave_expires_tracked_keys: u64,
    pub active_defrag_hits: u64,
    pub active_defrag_misses: u64,
    pub active_defrag_key_hits: u64,
    pub active_defrag_key_misses: u64,
}

/// Error kinds for Redis protocol
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ErrorKind {
    /// Generic error
    Err,
    /// Wrong number of arguments
    WrongNumberOfArgs,
    /// Invalid argument
    InvalidArgument,
    /// Key not found
    KeyNotFound,
    /// Wrong type
    WrongType,
    /// Out of range
    OutOfRange,
    /// No permission
    NoPermission,
    /// No authentication
    NoAuth,
    /// Authentication failed
    AuthFailed,
    /// Busy (script timeout)
    Busy,
    /// No script
    NoScript,
    /// Read-only replica
    ReadOnly,
    /// Loading data
    Loading,
    /// Master down
    MasterDown,
    /// Cluster down
    ClusterDown,
    /// Ask redirect
    Ask,
    /// Moved redirect
    Moved,
    /// Try again
    TryAgain,
    /// Cross slot keys
    CrossSlot,
    /// Max memory reached
    Oom,
    /// Script killed
    ScriptKilled,
    /// Function not found
    FunctionNotFound,
    /// Function already exists
    FunctionAlreadyExists,
}

impl ErrorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorKind::Err => "ERR",
            ErrorKind::WrongNumberOfArgs => "ERR wrong number of arguments",
            ErrorKind::InvalidArgument => "ERR invalid argument",
            ErrorKind::KeyNotFound => "ERR key not found",
            ErrorKind::WrongType => "WRONGTYPE Operation against a key holding the wrong kind of value",
            ErrorKind::OutOfRange => "ERR index out of range",
            ErrorKind::NoPermission => "NOPERM this user has no permissions to run this command",
            ErrorKind::NoAuth => "NOAUTH Authentication required",
            ErrorKind::AuthFailed => "WRONGPASS invalid username-password pair",
            ErrorKind::Busy => "BUSY Redis is busy running a script",
            ErrorKind::NoScript => "NOSCRIPT No matching script",
            ErrorKind::ReadOnly => "READONLY You can't write against a read only replica",
            ErrorKind::Loading => "LOADING Redis is loading the dataset in memory",
            ErrorKind::MasterDown => "MASTERDOWN Link with MASTER is down",
            ErrorKind::ClusterDown => "CLUSTERDOWN The cluster is down",
            ErrorKind::Ask => "ASK",
            ErrorKind::Moved => "MOVED",
            ErrorKind::TryAgain => "TRYAGAIN",
            ErrorKind::CrossSlot => "CROSSSLOT Keys in request don't hash to the same slot",
            ErrorKind::Oom => "OOM command not allowed when used memory > 'maxmemory'",
            ErrorKind::ScriptKilled => "SCRIPT KILLED",
            ErrorKind::FunctionNotFound => "ERR function not found",
            ErrorKind::FunctionAlreadyExists => "ERR function already exists",
        }
    }
}

/// Redis command flags
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandFlags(u64);

impl CommandFlags {
    pub const WRITE: CommandFlags = CommandFlags(1 << 0);
    pub const READONLY: CommandFlags = CommandFlags(1 << 1);
    pub const DENYOOM: CommandFlags = CommandFlags(1 << 2);
    pub const ADMIN: CommandFlags = CommandFlags(1 << 3);
    pub const PUBSUB: CommandFlags = CommandFlags(1 << 4);
    pub const NOSCRIPT: CommandFlags = CommandFlags(1 << 5);
    pub const RANDOM: CommandFlags = CommandFlags(1 << 6);
    pub const SORT_FOR_SCRIPT: CommandFlags = CommandFlags(1 << 7);
    pub const LOADING: CommandFlags = CommandFlags(1 << 8);
    pub const STALE: CommandFlags = CommandFlags(1 << 9);
    pub const SKIP_MONITOR: CommandFlags = CommandFlags(1 << 10);
    pub const SKIP_SLOWLOG: CommandFlags = CommandFlags(1 << 11);
    pub const ASKING: CommandFlags = CommandFlags(1 << 12);
    pub const FAST: CommandFlags = CommandFlags(1 << 13);
    pub const NO_AUTH: CommandFlags = CommandFlags(1 << 14);
    pub const MAY_REPLICATE: CommandFlags = CommandFlags(1 << 15);
    pub const ALLOW_STALE: CommandFlags = CommandFlags(1 << 16);
    pub const NO_MONITOR: CommandFlags = CommandFlags(1 << 17);
    pub const NO_SLOWLOG: CommandFlags = CommandFlags(1 << 18);
    pub const NO_CLUSTER: CommandFlags = CommandFlags(1 << 19);
    pub const BLOCKING: CommandFlags = CommandFlags(1 << 20);
    pub const MOVABLE_KEYS: CommandFlags = CommandFlags(1 << 21);

    pub const fn new(bits: u64) -> Self {
        CommandFlags(bits)
    }

    pub fn bits(&self) -> u64 {
        self.0
    }

    pub fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl std::ops::BitOr for CommandFlags {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        CommandFlags(self.0 | other.0)
    }
}

impl std::ops::BitOrAssign for CommandFlags {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl std::ops::BitAnd for CommandFlags {
    type Output = Self;
    fn bitand(self, other: Self) -> Self {
        CommandFlags(self.0 & other.0)
    }
}

impl Default for CommandFlags {
    fn default() -> Self {
        CommandFlags(0)
    }
}

/// Command metadata for inventory
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandMetadata {
    pub name: String,
    pub summary: String,
    pub complexity: String,
    pub arguments: Vec<CommandArgument>,
    pub since: String,
    pub group: String,
    pub flags: CommandFlags,
    pub acl_categories: Vec<String>,
    pub tips: Vec<String>,
}

/// Command argument metadata
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandArgument {
    pub name: String,
    pub type_: String,
    pub key_spec_index: Option<usize>,
    pub optional: bool,
    pub flags: Vec<String>,
    pub sub_arguments: Option<Vec<CommandArgument>>,
}

/// ACL user configuration
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AclUser {
    pub name: String,
    pub enabled: bool,
    pub passwords: Vec<String>, // Hashed passwords
    pub flags: Vec<String>,
    pub commands: String, // Command rules string
    pub keys: Vec<String>, // Key patterns
    pub channels: Vec<String>, // Channel patterns
    pub selectors: Vec<AclSelector>,
}

/// ACL selector for key/command matching
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AclSelector {
    pub commands: String,
    pub keys: Vec<String>,
    pub channels: Vec<String>,
}

/// ACL category
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AclCategory {
    Keyspace,
    Read,
    Write,
    Set,
    SortedSet,
    List,
    Hash,
    String,
    Bitmap,
    HyperLogLog,
    Geo,
    Stream,
    PubSub,
    Admin,
    Fast,
    Slow,
    Blocking,
    Dangerous,
    Connection,
    Transaction,
    Scripting,
    Function,
}

impl AclCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            AclCategory::Keyspace => "keyspace",
            AclCategory::Read => "read",
            AclCategory::Write => "write",
            AclCategory::Set => "set",
            AclCategory::SortedSet => "sortedset",
            AclCategory::List => "list",
            AclCategory::Hash => "hash",
            AclCategory::String => "string",
            AclCategory::Bitmap => "bitmap",
            AclCategory::HyperLogLog => "hyperloglog",
            AclCategory::Geo => "geo",
            AclCategory::Stream => "stream",
            AclCategory::PubSub => "pubsub",
            AclCategory::Admin => "admin",
            AclCategory::Fast => "fast",
            AclCategory::Slow => "slow",
            AclCategory::Blocking => "blocking",
            AclCategory::Dangerous => "dangerous",
            AclCategory::Connection => "connection",
            AclCategory::Transaction => "transaction",
            AclCategory::Scripting => "scripting",
            AclCategory::Function => "function",
        }
    }
}