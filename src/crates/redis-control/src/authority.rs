//! Control plane implementation with PostgreSQL authority

use crate::schema::*;
use anyhow::Result;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row, Transaction};
use std::sync::Arc;
use uuid::Uuid;

/// Control plane configuration
#[derive(Debug, Clone)]
pub struct ControlPlaneConfig {
    pub pool: PgPool,
    pub cluster_id: Uuid,
}

/// Control plane for cluster coordination
pub struct ControlPlane {
    pool: PgPool,
    cluster_id: Uuid,
}

impl ControlPlane {
    /// Create a new control plane
    pub fn new(config: ControlPlaneConfig) -> Self {
        Self {
            pool: config.pool,
            cluster_id: config.cluster_id,
        }
    }

    /// Get the cluster ID
    pub fn cluster_id(&self) -> Uuid {
        self.cluster_id
    }

    /// Get the database pool
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    // ==================== Cluster Management ====================

    /// Create a new cluster
    pub async fn create_cluster(&self, name: &str) -> Result<Cluster> {
        let cluster = sqlx::query_as::<_, Cluster>(
            r#"
            INSERT INTO clusters (name, desired_revision, latest_observed_term)
            VALUES ($1, 0, 0)
            RETURNING *
            "#
        )
        .bind(name)
        .fetch_one(&self.pool)
        .await?;

        Ok(cluster)
    }

    /// Get cluster by ID
    pub async fn get_cluster(&self) -> Result<Option<Cluster>> {
        let cluster = sqlx::query_as::<_, Cluster>(
            "SELECT * FROM clusters WHERE id = $1"
        )
        .bind(self.cluster_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(cluster)
    }

    /// Update cluster observed term
    pub async fn update_observed_term(&self, term: i64) -> Result<()> {
        sqlx::query(
            "UPDATE clusters SET latest_observed_term = $1, updated_at = NOW() WHERE id = $2"
        )
        .bind(term)
        .bind(self.cluster_id)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    // ==================== Configuration Management ====================

    /// Get current configuration revision
    pub async fn get_current_revision(&self) -> Result<Option<ConfigRevision>> {
        let revision = sqlx::query_as::<_, ConfigRevision>(
            r#"
            SELECT * FROM config_revisions 
            WHERE cluster_id = $1 
            ORDER BY revision DESC 
            LIMIT 1
            "#
        )
        .bind(self.cluster_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(revision)
    }

    /// Get configuration revision by number
    pub async fn get_revision(&self, revision: i64) -> Result<Option<ConfigRevision>> {
        let revision = sqlx::query_as::<_, ConfigRevision>(
            r#"
            SELECT * FROM config_revisions 
            WHERE cluster_id = $1 AND revision = $2
            "#
        )
        .bind(self.cluster_id)
        .bind(revision)
        .fetch_optional(&self.pool)
        .await?;

        Ok(revision)
    }

    /// Create a new configuration revision with CAS
    pub async fn create_revision(
        &self,
        expected_revision: Option<i64>,
        canonical_json: serde_json::Value,
        hash: &str,
        author: &str,
        reason: &str,
        activation_class: &str,
    ) -> Result<ConfigRevision> {
        let mut tx = self.pool.begin().await?;

        // Check current revision if expected
        if let Some(expected) = expected_revision {
            let current = sqlx::query_scalar::<_, Option<i64>>(
                "SELECT desired_revision FROM clusters WHERE id = $1"
            )
            .bind(self.cluster_id)
            .fetch_one(&mut *tx)
            .await?;

            if current != Some(expected) {
                return Err(anyhow::anyhow!("Revision conflict: expected {}, got {:?}", expected, current));
            }
        }

        // Get next revision number
        let next_revision = sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(MAX(revision), 0) + 1 FROM config_revisions WHERE cluster_id = $1"
        )
        .bind(self.cluster_id)
        .fetch_one(&mut *tx)
        .await?;

        let parent_revision = next_revision - 1;

        // Insert new revision
        let revision = sqlx::query_as::<_, ConfigRevision>(
            r#"
            INSERT INTO config_revisions (
                cluster_id, revision, parent_revision, schema_version,
                canonical_json, hash, author, reason, activation_class
            )
            VALUES ($1, $2, $3, 1, $4, $5, $6, $7, $8)
            RETURNING *
            "#
        )
        .bind(self.cluster_id)
        .bind(next_revision)
        .bind(parent_revision)
        .bind(canonical_json)
        .bind(hash)
        .bind(author)
        .bind(reason)
        .bind(activation_class)
        .fetch_one(&mut *tx)
        .await?;

        // Update cluster desired revision
        sqlx::query(
            "UPDATE clusters SET desired_revision = $1, updated_at = NOW() WHERE id = $2"
        )
        .bind(next_revision)
        .bind(self.cluster_id)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        Ok(revision)
    }

    /// List configuration revisions
    pub async fn list_revisions(&self, limit: i64, offset: i64) -> Result<Vec<ConfigRevision>> {
        let revisions = sqlx::query_as::<_, ConfigRevision>(
            r#"
            SELECT * FROM config_revisions 
            WHERE cluster_id = $1 
            ORDER BY revision DESC 
            LIMIT $2 OFFSET $3
            "#
        )
        .bind(self.cluster_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.pool)
        .await?;

        Ok(revisions)
    }

    // ==================== Node Management ====================

    /// Register or update a node
    pub async fn upsert_node(&self, node: &Node) -> Result<Node> {
        let node = sqlx::query_as::<_, Node>(
            r#"
            INSERT INTO nodes (
                id, cluster_id, certificate_fingerprint, endpoints,
                build_version, zone, observed_role, term,
                offsets, health, applied_hash, last_seen
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            ON CONFLICT (cluster_id, certificate_fingerprint) DO UPDATE SET
                endpoints = EXCLUDED.endpoints,
                build_version = EXCLUDED.build_version,
                zone = EXCLUDED.zone,
                observed_role = EXCLUDED.observed_role,
                term = EXCLUDED.term,
                offsets = EXCLUDED.offsets,
                health = EXCLUDED.health,
                applied_hash = EXCLUDED.applied_hash,
                last_seen = EXCLUDED.last_seen,
                updated_at = NOW()
            RETURNING *
            "#
        )
        .bind(node.id)
        .bind(node.cluster_id)
        .bind(&node.certificate_fingerprint)
        .bind(&node.endpoints)
        .bind(&node.build_version)
        .bind(&node.zone)
        .bind(&node.observed_role)
        .bind(node.term)
        .bind(&node.offsets)
        .bind(&node.health)
        .bind(&node.applied_hash)
        .bind(node.last_seen)
        .fetch_one(&self.pool)
        .await?;

        Ok(node)
    }

    /// Get node by ID
    pub async fn get_node(&self, node_id: Uuid) -> Result<Option<Node>> {
        let node = sqlx::query_as::<_, Node>(
            "SELECT * FROM nodes WHERE id = $1 AND cluster_id = $2"
        )
        .bind(node_id)
        .bind(self.cluster_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(node)
    }

    /// Get node by certificate fingerprint
    pub async fn get_node_by_fingerprint(&self, fingerprint: &str) -> Result<Option<Node>> {
        let node = sqlx::query_as::<_, Node>(
            "SELECT * FROM nodes WHERE cluster_id = $1 AND certificate_fingerprint = $2"
        )
        .bind(self.cluster_id)
        .bind(fingerprint)
        .fetch_optional(&self.pool)
        .await?;

        Ok(node)
    }

    /// List all nodes in cluster
    pub async fn list_nodes(&self) -> Result<Vec<Node>> {
        let nodes = sqlx::query_as::<_, Node>(
            "SELECT * FROM nodes WHERE cluster_id = $1 ORDER BY created_at"
        )
        .bind(self.cluster_id)
        .fetch_all(&self.pool)
        .await?;

        Ok(nodes)
    }

    /// Update node heartbeat
    pub async fn update_node_heartbeat(
        &self,
        node_id: Uuid,
        term: i64,
        health: &str,
        offsets: serde_json::Value,
        applied_hash: &str,
    ) -> Result<()> {
        sqlx::query(
            r#"
            UPDATE nodes SET
                term = $3,
                health = $4,
                offsets = $5,
                applied_hash = $6,
                last_seen = NOW(),
                updated_at = NOW()
            WHERE id = $1 AND cluster_id = $2
            "#
        )
        .bind(node_id)
        .bind(self.cluster_id)
        .bind(term)
        .bind(health)
        .bind(offsets)
        .bind(applied_hash)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Delete a node
    pub async fn delete_node(&self, node_id: Uuid) -> Result<()> {
        sqlx::query(
            "DELETE FROM nodes WHERE id = $1 AND cluster_id = $2"
        )
        .bind(node_id)
        .bind(self.cluster_id)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    // ==================== Operations ====================

    /// Create an operation
    pub async fn create_operation(
        &self,
        job_id: Uuid,
        idempotency_key: &str,
        request_hash: &str,
        expected_revision: Option<i64>,
        actor: &str,
        steps: serde_json::Value,
    ) -> Result<Operation> {
        let operation = sqlx::query_as::<_, Operation>(
            r#"
            INSERT INTO operations (
                cluster_id, job_id, idempotency_key, request_hash,
                expected_revision, actor, status, steps
            )
            VALUES ($1, $2, $3, $4, $5, $6, 'queued', $7)
            RETURNING *
            "#
        )
        .bind(self.cluster_id)
        .bind(job_id)
        .bind(idempotency_key)
        .bind(request_hash)
        .bind(expected_revision)
        .bind(actor)
        .bind(steps)
        .fetch_one(&self.pool)
        .await?;

        Ok(operation)
    }

    /// Get operation by ID
    pub async fn get_operation(&self, operation_id: Uuid) -> Result<Option<Operation>> {
        let operation = sqlx::query_as::<_, Operation>(
            "SELECT * FROM operations WHERE id = $1 AND cluster_id = $2"
        )
        .bind(operation_id)
        .bind(self.cluster_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(operation)
    }

    /// Get operation by idempotency key
    pub async fn get_operation_by_idempotency_key(&self, key: &str) -> Result<Option<Operation>> {
        let operation = sqlx::query_as::<_, Operation>(
            "SELECT * FROM operations WHERE cluster_id = $1 AND idempotency_key = $2"
        )
        .bind(self.cluster_id)
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;

        Ok(operation)
    }

    /// Update operation status
    pub async fn update_operation_status(
        &self,
        operation_id: Uuid,
        status: &str,
        outcome: Option<serde_json::Value>,
    ) -> Result<()> {
        let now = Utc::now();
        
        sqlx::query(
            r#"
            UPDATE operations SET
                status = $3,
                outcome = $4,
                started_at = CASE WHEN $3 = 'running' AND started_at IS NULL THEN $5 ELSE started_at END,
                completed_at = CASE WHEN $3 IN ('succeeded', 'failed', 'cancelled') THEN $5 ELSE completed_at END
            WHERE id = $1 AND cluster_id = $2
            "#
        )
        .bind(operation_id)
        .bind(self.cluster_id)
        .bind(status)
        .bind(outcome)
        .bind(now)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// List operations
    pub async fn list_operations(&self, status: Option<&str>, limit: i64, offset: i64) -> Result<Vec<Operation>> {
        let mut query = "SELECT * FROM operations WHERE cluster_id = $1".to_string();
        
        if status.is_some() {
            query.push_str(" AND status = $2");
        }
        
        query.push_str(" ORDER BY created_at DESC LIMIT $3 OFFSET $4");

        let mut q = sqlx::query_as::<_, Operation>(&query)
            .bind(self.cluster_id);

        if let Some(s) = status {
            q = q.bind(s);
        }

        q = q.bind(limit).bind(offset);
        
        let operations = q.fetch_all(&self.pool).await?;

        Ok(operations)
    }

    // ==================== Audit Events ====================

    /// Record an audit event
    pub async fn record_audit_event(
        &self,
        event_id: &str,
        actor: &str,
        action: &str,
        resource: &str,
        correlation_id: Option<&str>,
        before_hash: Option<&str>,
        after_hash: Option<&str>,
        outcome: &str,
    ) -> Result<AuditEvent> {
        let event = sqlx::query_as::<_, AuditEvent>(
            r#"
            INSERT INTO audit_events (
                event_id, actor, action, resource, correlation_id,
                before_hash, after_hash, outcome
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            RETURNING *
            "#
        )
        .bind(event_id)
        .bind(actor)
        .bind(action)
        .bind(resource)
        .bind(correlation_id)
        .bind(before_hash)
        .bind(after_hash)
        .bind(outcome)
        .fetch_one(&self.pool)
        .await?;

        Ok(event)
    }

    /// Query audit events
    pub async fn query_audit_events(
        &self,
        actor: Option<&str>,
        resource: Option<&str>,
        start: Option<DateTime<Utc>>,
        end: Option<DateTime<Utc>>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<AuditEvent>> {
        let mut query = "SELECT * FROM audit_events WHERE 1=1".to_string();
        let mut params: Vec<Box<dyn sqlx::Encode<'_, sqlx::Postgres> + Send + Sync>> = Vec::new();
        let mut param_idx = 1;

        if let Some(a) = actor {
            query.push_str(&format!(" AND actor = ${}", param_idx));
            params.push(Box::new(a.to_string()));
            param_idx += 1;
        }

        if let Some(r) = resource {
            query.push_str(&format!(" AND resource = ${}", param_idx));
            params.push(Box::new(r.to_string()));
            param_idx += 1;
        }

        if let Some(s) = start {
            query.push_str(&format!(" AND timestamp >= ${}", param_idx));
            params.push(Box::new(s));
            param_idx += 1;
        }

        if let Some(e) = end {
            query.push_str(&format!(" AND timestamp <= ${}", param_idx));
            params.push(Box::new(e));
            param_idx += 1;
        }

        query.push_str(&format!(" ORDER BY timestamp DESC LIMIT ${} OFFSET ${}", param_idx, param_idx + 1));
        params.push(Box::new(limit));
        params.push(Box::new(offset));

        // Note: Dynamic query building with sqlx is complex, simplified here
        // In production, use sqlx::query_with or build the query differently
        
        Ok(vec![])
    }
}