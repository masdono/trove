//! Database migrations

use crate::schema::SCHEMA_DDL;
use anyhow::Result;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// Migration record
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Migration {
    pub id: Uuid,
    pub name: String,
    pub applied_at: chrono::DateTime<chrono::Utc>,
}

/// Run all pending migrations
pub async fn run_migrations(pool: &PgPool) -> Result<()> {
    // One transaction, and one node at a time: nodes may start together on an empty database.
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('trove_migrations'))").execute(&mut *tx).await?;

    // Create migrations table if not exists
    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS schema_migrations (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            name VARCHAR(255) NOT NULL UNIQUE,
            applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
        )
        "#
    )
    .execute(&mut *tx)
    .await?;

    // Get applied migrations
    let applied: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM schema_migrations ORDER BY applied_at"
    )
    .fetch_all(&mut *tx)
    .await?;

    // Define migrations
    let migrations = vec![
        ("initial_schema", SCHEMA_DDL),
        ("add_monitoring_tables", MONITORING_DDL),
        ("add_user_tables", USER_DDL),
        ("add_alert_tables", ALERT_DDL),
        ("add_backup_tables", BACKUP_DDL),
    ];

    for (name, ddl) in migrations {
        if applied.contains(&name.to_string()) {
            tracing::info!("Migration '{}' already applied", name);
            continue;
        }

        tracing::info!("Applying migration: {}", name);
        
        // raw_sql: the DDL holds several statements, which a prepared query rejects
        sqlx::raw_sql(ddl).execute(&mut *tx).await?;
        
        // Record migration
        sqlx::query(
            "INSERT INTO schema_migrations (name) VALUES ($1)"
        )
        .bind(name)
        .execute(&mut *tx)
        .await?;
        
        tracing::info!("Migration '{}' applied", name);
    }

    tx.commit().await?;
    Ok(())
}

/// Get applied migrations
pub async fn get_applied_migrations(pool: &PgPool) -> Result<Vec<Migration>> {
    let migrations = sqlx::query_as::<_, Migration>(
        "SELECT id, name, applied_at FROM schema_migrations ORDER BY applied_at"
    )
    .fetch_all(pool)
    .await?;

    Ok(migrations)
}

/// Monitoring tables DDL
const MONITORING_DDL: &str = r#"
-- Metrics tables (for built-in metrics storage)
CREATE TABLE IF NOT EXISTS metrics_samples (
    id BIGSERIAL PRIMARY KEY,
    cluster_id UUID NOT NULL,
    node_id UUID,
    metric_name VARCHAR(255) NOT NULL,
    labels JSONB NOT NULL DEFAULT '{}',
    value DOUBLE PRECISION NOT NULL,
    timestamp TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_metrics_cluster_time 
    ON metrics_samples(cluster_id, timestamp DESC);

CREATE INDEX IF NOT EXISTS idx_metrics_name_time 
    ON metrics_samples(metric_name, timestamp DESC);

-- Metrics aggregation tables
CREATE TABLE IF NOT EXISTS metrics_aggregated (
    id BIGSERIAL PRIMARY KEY,
    cluster_id UUID NOT NULL,
    metric_name VARCHAR(255) NOT NULL,
    labels JSONB NOT NULL DEFAULT '{}',
    aggregation VARCHAR(50) NOT NULL, -- avg, sum, min, max, count
    interval_seconds INTEGER NOT NULL, -- 5, 60, 3600
    value DOUBLE PRECISION NOT NULL,
    sample_count BIGINT NOT NULL,
    bucket_start TIMESTAMPTZ NOT NULL,
    bucket_end TIMESTAMPTZ NOT NULL,
    UNIQUE(cluster_id, metric_name, labels, aggregation, interval_seconds, bucket_start)
);

CREATE INDEX IF NOT EXISTS idx_metrics_agg_cluster_time 
    ON metrics_aggregated(cluster_id, bucket_start DESC);
"#;

/// User tables DDL
const USER_DDL: &str = r#"
-- Users table (already in main schema)
-- Sessions table (already in main schema)
-- Service accounts (already in main schema)
"#;

/// Alert tables DDL
const ALERT_DDL: &str = r#"
-- Alert rules (already in main schema)
-- Alerts (already in main schema)
-- Notification channels (already in main schema)
-- Deliveries (already in main schema)
-- Silences (already in main schema)
"#;

/// Backup tables DDL
const BACKUP_DDL: &str = r#"
-- Backups (already in main schema)
"#;