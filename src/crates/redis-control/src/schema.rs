//! Database schema definitions

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

/// Cluster table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Cluster {
    pub id: Uuid,
    pub name: String,
    pub desired_revision: i64,
    pub latest_observed_term: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Configuration revision table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ConfigRevision {
    pub cluster_id: Uuid,
    pub revision: i64,
    pub parent_revision: Option<i64>,
    pub schema_version: i32,
    pub canonical_json: serde_json::Value,
    pub hash: String,
    pub author: String,
    pub reason: String,
    pub activation_class: String,
    pub created_at: DateTime<Utc>,
}

/// Node/observation table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Node {
    pub id: Uuid,
    pub cluster_id: Uuid,
    pub certificate_fingerprint: String,
    pub endpoints: serde_json::Value,
    pub build_version: String,
    pub zone: String,
    pub observed_role: String,
    pub term: i64,
    pub offsets: serde_json::Value,
    pub health: String,
    pub applied_hash: String,
    pub last_seen: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Operations table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Operation {
    pub id: Uuid,
    pub cluster_id: Uuid,
    pub job_id: Uuid,
    pub idempotency_key: String,
    pub request_hash: String,
    pub expected_revision: Option<i64>,
    pub actor: String,
    pub status: String,
    pub steps: serde_json::Value,
    pub outcome: Option<serde_json::Value>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// Audit events table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AuditEvent {
    pub id: Uuid,
    pub event_id: String,
    pub actor: String,
    pub action: String,
    pub resource: String,
    pub correlation_id: Option<String>,
    pub before_hash: Option<String>,
    pub after_hash: Option<String>,
    pub outcome: String,
    pub timestamp: DateTime<Utc>,
}

/// Users table (management users)
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub password_hash: Option<String>,
    pub roles: Vec<String>,
    pub clusters: Vec<Uuid>,
    pub mfa_enabled: bool,
    pub mfa_secret: Option<String>,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_login: Option<DateTime<Utc>>,
}

/// Sessions table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Session {
    pub id: Uuid,
    pub user_id: Uuid,
    pub token_hash: String,
    pub ip: String,
    pub user_agent: String,
    pub created_at: DateTime<Utc>,
    pub last_activity: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

/// Service accounts table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ServiceAccount {
    pub id: Uuid,
    pub name: String,
    pub owner: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

/// Service account tokens
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ServiceAccountToken {
    pub id: Uuid,
    pub account_id: Uuid,
    pub token_hash: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

/// Alert rules table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AlertRule {
    pub id: Uuid,
    pub cluster_id: Uuid,
    pub name: String,
    pub metric: String,
    pub condition: String,
    pub warning_threshold: f64,
    pub critical_threshold: f64,
    pub duration: i64,
    pub severity: String,
    pub enabled: bool,
    pub channels: Vec<String>,
    pub runbook_url: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Alerts table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Alert {
    pub id: Uuid,
    pub rule_id: Uuid,
    pub cluster_id: Uuid,
    pub resource: String,
    pub severity: String,
    pub status: String,
    pub value: f64,
    pub threshold: f64,
    pub message: String,
    pub started_at: DateTime<Utc>,
    pub acknowledged_at: Option<DateTime<Utc>>,
    pub acknowledged_by: Option<String>,
    pub resolved_at: Option<DateTime<Utc>>,
}

/// Backups table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Backup {
    pub id: Uuid,
    pub cluster_id: Uuid,
    pub status: String,
    pub backup_type: String,
    pub size: i64,
    pub manifest: Option<serde_json::Value>,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
}

/// Notification channels table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct NotificationChannel {
    pub id: Uuid,
    pub cluster_id: Uuid,
    pub name: String,
    pub channel_type: String,
    pub config: serde_json::Value,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Deliveries table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Delivery {
    pub id: Uuid,
    pub alert_id: Uuid,
    pub channel_id: Uuid,
    pub status: String,
    pub response: Option<String>,
    pub attempts: i32,
    pub next_retry: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// Silences table
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Silence {
    pub id: Uuid,
    pub cluster_id: Uuid,
    pub rule_id: Option<Uuid>,
    pub resource: Option<String>,
    pub reason: String,
    pub author: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
}

/// PostgreSQL schema DDL
pub const SCHEMA_DDL: &str = r#"
-- Enable UUID extension
CREATE EXTENSION IF NOT EXISTS "uuid-ossp";

-- Clusters table
CREATE TABLE IF NOT EXISTS clusters (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    name VARCHAR(255) NOT NULL UNIQUE,
    desired_revision BIGINT NOT NULL DEFAULT 0,
    latest_observed_term BIGINT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- Configuration revisions table
CREATE TABLE IF NOT EXISTS config_revisions (
    cluster_id UUID NOT NULL REFERENCES clusters(id) ON DELETE CASCADE,
    revision BIGINT NOT NULL,
    parent_revision BIGINT,
    schema_version INTEGER NOT NULL DEFAULT 1,
    canonical_json JSONB NOT NULL,
    hash VARCHAR(64) NOT NULL,
    author VARCHAR(255) NOT NULL,
    reason TEXT NOT NULL,
    activation_class VARCHAR(50) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (cluster_id, revision)
);

CREATE INDEX IF NOT EXISTS idx_config_revisions_cluster_created 
    ON config_revisions(cluster_id, created_at DESC);

-- Nodes/observations table
CREATE TABLE IF NOT EXISTS nodes (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    cluster_id UUID NOT NULL REFERENCES clusters(id) ON DELETE CASCADE,
    certificate_fingerprint VARCHAR(64) NOT NULL,
    endpoints JSONB NOT NULL,
    build_version VARCHAR(50) NOT NULL,
    zone VARCHAR(100) NOT NULL DEFAULT 'default',
    observed_role VARCHAR(50) NOT NULL DEFAULT 'unknown',
    term BIGINT NOT NULL DEFAULT 0,
    offsets JSONB NOT NULL DEFAULT '{}',
    health VARCHAR(50) NOT NULL DEFAULT 'unknown',
    applied_hash VARCHAR(64) NOT NULL DEFAULT '',
    last_seen TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE(cluster_id, certificate_fingerprint)
);

CREATE INDEX IF NOT EXISTS idx_nodes_cluster_last_seen 
    ON nodes(cluster_id, last_seen DESC);

-- Operations table
CREATE TABLE IF NOT EXISTS operations (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    cluster_id UUID NOT NULL REFERENCES clusters(id) ON DELETE CASCADE,
    job_id UUID NOT NULL,
    idempotency_key VARCHAR(255) NOT NULL,
    request_hash VARCHAR(64) NOT NULL,
    expected_revision BIGINT,
    actor VARCHAR(255) NOT NULL,
    status VARCHAR(50) NOT NULL DEFAULT 'queued',
    steps JSONB NOT NULL DEFAULT '[]',
    outcome JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    started_at TIMESTAMPTZ,
    completed_at TIMESTAMPTZ,
    UNIQUE(cluster_id, idempotency_key)
);

CREATE INDEX IF NOT EXISTS idx_operations_cluster_status 
    ON operations(cluster_id, status, created_at DESC);

-- Audit events table
CREATE TABLE IF NOT EXISTS audit_events (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    event_id VARCHAR(255) NOT NULL UNIQUE,
    actor VARCHAR(255) NOT NULL,
    action VARCHAR(100) NOT NULL,
    resource VARCHAR(255) NOT NULL,
    correlation_id VARCHAR(255),
    before_hash VARCHAR(64),
    after_hash VARCHAR(64),
    outcome VARCHAR(50) NOT NULL,
    timestamp TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_audit_events_timestamp 
    ON audit_events(timestamp DESC);

CREATE INDEX IF NOT EXISTS idx_audit_events_actor_resource 
    ON audit_events(actor, resource, timestamp DESC);

-- Users table
CREATE TABLE IF NOT EXISTS users (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    email VARCHAR(255) NOT NULL UNIQUE,
    name VARCHAR(255) NOT NULL,
    password_hash VARCHAR(255),
    roles TEXT[] NOT NULL DEFAULT ARRAY['viewer'],
    clusters UUID[] NOT NULL DEFAULT '{}',
    mfa_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    mfa_secret VARCHAR(255),
    status VARCHAR(50) NOT NULL DEFAULT 'active',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_login TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_users_email ON users(email);
CREATE INDEX IF NOT EXISTS idx_users_status ON users(status);

-- Sessions table
CREATE TABLE IF NOT EXISTS sessions (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    token_hash VARCHAR(64) NOT NULL,
    ip VARCHAR(45) NOT NULL,
    user_agent TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_activity TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sessions_user_id ON sessions(user_id);
CREATE INDEX IF NOT EXISTS idx_sessions_token_hash ON sessions(token_hash);
CREATE INDEX IF NOT EXISTS idx_sessions_expires_at ON sessions(expires_at);

-- Service accounts table
CREATE TABLE IF NOT EXISTS service_accounts (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    name VARCHAR(255) NOT NULL,
    owner VARCHAR(255) NOT NULL,
    scopes TEXT[] NOT NULL DEFAULT '{}',
    expires_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    revoked_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_service_accounts_owner ON service_accounts(owner);

-- Service account tokens
CREATE TABLE IF NOT EXISTS service_account_tokens (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    account_id UUID NOT NULL REFERENCES service_accounts(id) ON DELETE CASCADE,
    token_hash VARCHAR(64) NOT NULL,
    name VARCHAR(255) NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    expires_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_service_account_tokens_account ON service_account_tokens(account_id);
CREATE INDEX IF NOT EXISTS idx_service_account_tokens_hash ON service_account_tokens(token_hash);

-- Alert rules table
CREATE TABLE IF NOT EXISTS alert_rules (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    cluster_id UUID NOT NULL REFERENCES clusters(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    metric VARCHAR(255) NOT NULL,
    condition VARCHAR(50) NOT NULL,
    warning_threshold DOUBLE PRECISION NOT NULL,
    critical_threshold DOUBLE PRECISION NOT NULL,
    duration BIGINT NOT NULL,
    severity VARCHAR(50) NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    channels TEXT[] NOT NULL DEFAULT '{}',
    runbook_url TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_alert_rules_cluster ON alert_rules(cluster_id);

-- Alerts table
CREATE TABLE IF NOT EXISTS alerts (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    rule_id UUID NOT NULL REFERENCES alert_rules(id) ON DELETE CASCADE,
    cluster_id UUID NOT NULL REFERENCES clusters(id) ON DELETE CASCADE,
    resource VARCHAR(255) NOT NULL,
    severity VARCHAR(50) NOT NULL,
    status VARCHAR(50) NOT NULL DEFAULT 'pending',
    value DOUBLE PRECISION NOT NULL,
    threshold DOUBLE PRECISION NOT NULL,
    message TEXT NOT NULL,
    started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    acknowledged_at TIMESTAMPTZ,
    acknowledged_by VARCHAR(255),
    resolved_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_alerts_cluster_status ON alerts(cluster_id, status);
CREATE INDEX IF NOT EXISTS idx_alerts_rule ON alerts(rule_id);

-- Backups table
CREATE TABLE IF NOT EXISTS backups (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    cluster_id UUID NOT NULL REFERENCES clusters(id) ON DELETE CASCADE,
    status VARCHAR(50) NOT NULL DEFAULT 'pending',
    backup_type VARCHAR(50) NOT NULL,
    size BIGINT NOT NULL DEFAULT 0,
    manifest JSONB,
    started_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    completed_at TIMESTAMPTZ,
    error TEXT
);

CREATE INDEX IF NOT EXISTS idx_backups_cluster ON backups(cluster_id);

-- Notification channels table
CREATE TABLE IF NOT EXISTS notification_channels (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    cluster_id UUID NOT NULL REFERENCES clusters(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    channel_type VARCHAR(50) NOT NULL,
    config JSONB NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_notification_channels_cluster ON notification_channels(cluster_id);

-- Deliveries table
CREATE TABLE IF NOT EXISTS deliveries (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    alert_id UUID NOT NULL REFERENCES alerts(id) ON DELETE CASCADE,
    channel_id UUID NOT NULL REFERENCES notification_channels(id) ON DELETE CASCADE,
    status VARCHAR(50) NOT NULL,
    response TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_retry TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    completed_at TIMESTAMPTZ
);

CREATE INDEX IF NOT EXISTS idx_deliveries_alert ON deliveries(alert_id);

-- Silences table
CREATE TABLE IF NOT EXISTS silences (
    id UUID PRIMARY KEY DEFAULT uuid_generate_v4(),
    cluster_id UUID NOT NULL REFERENCES clusters(id) ON DELETE CASCADE,
    rule_id UUID REFERENCES alert_rules(id) ON DELETE SET NULL,
    resource VARCHAR(255),
    reason TEXT NOT NULL,
    author VARCHAR(255) NOT NULL,
    starts_at TIMESTAMPTZ NOT NULL,
    ends_at TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_silences_cluster ON silences(cluster_id);
"#;