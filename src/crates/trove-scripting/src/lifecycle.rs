//! Script lifecycle management (EVALSHA, SCRIPT LOAD, etc.)

use crate::runtime::{LuaRuntime, LuaConfig};
use anyhow::Result;
use std::sync::Arc;
use std::collections::HashMap;
use tokio::sync::RwLock;
use sha2::{Sha256, Digest};

/// Script configuration
#[derive(Debug, Clone)]
pub struct ScriptConfig {
    pub max_scripts: usize,
    pub max_script_size: usize,
}

impl Default for ScriptConfig {
    fn default() -> Self {
        Self {
            max_scripts: 10000,
            max_script_size: 1024 * 1024, // 1 MB
        }
    }
}

/// Cached script entry
#[derive(Debug, Clone)]
struct CachedScript {
    sha: String,
    script: String,
    created_at: chrono::DateTime<chrono::Utc>,
    access_count: u64,
}

/// Script manager for lifecycle
pub struct ScriptManager {
    runtime: Arc<LuaRuntime>,
    config: ScriptConfig,
    cache: Arc<RwLock<HashMap<String, CachedScript>>>,
}

impl ScriptManager {
    /// Create a new script manager
    pub fn new(runtime: Arc<LuaRuntime>, config: ScriptConfig) -> Self {
        Self {
            runtime,
            config,
            cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Load a script (SCRIPT LOAD)
    pub async fn load_script(&self, script: &str) -> Result<String> {
        if script.len() > self.config.max_script_size {
            return Err(anyhow::anyhow!("Script too large"));
        }

        // Compute SHA256
        let mut hasher = Sha256::new();
        hasher.update(script.as_bytes());
        let sha = format!("{:x}", hasher.finalize());

        // Check if already cached
        if self.cache.read().await.contains_key(&sha) {
            return Ok(sha);
        }

        // Check cache size
        if self.cache.read().await.len() >= self.config.max_scripts {
            self.evict_oldest().await;
        }

        // Load into runtime
        self.runtime.load_script(&sha, script).await?;

        // Cache it
        let entry = CachedScript {
            sha: sha.clone(),
            script: script.to_string(),
            created_at: chrono::Utc::now(),
            access_count: 0,
        };
        self.cache.write().await.insert(sha.clone(), entry);

        Ok(sha)
    }

    /// Execute script by SHA (EVALSHA)
    pub async fn execute_sha(
        &self,
        sha: &str,
        keys: Vec<String>,
        argv: Vec<mlua::Value<'static>>,
    ) -> Result<mlua::Value<'static>> {
        // Check cache
        let script = {
            let mut cache = self.cache.write().await;
            if let Some(entry) = cache.get_mut(sha) {
                entry.access_count += 1;
                entry.script.clone()
            } else {
                return Err(anyhow::anyhow!("NOSCRIPT No matching script. Please use EVAL."));
            }
        };

        // Execute
        self.runtime.execute_with_keys(&script, keys, argv).await
    }

    /// Check if script exists (SCRIPT EXISTS)
    pub async fn script_exists(&self, shas: &[String]) -> Vec<bool> {
        let cache = self.cache.read().await;
        shas.iter().map(|sha| cache.contains_key(sha)).collect()
    }

    /// Flush script cache (SCRIPT FLUSH)
    pub async fn flush_scripts(&self) -> Result<()> {
        self.cache.write().await.clear();
        self.runtime.clear_scripts().await;
        Ok(())
    }

    /// Kill running script (SCRIPT KILL)
    pub async fn kill_script(&self) -> Result<()> {
        // TODO: Implement script killing via instruction hook
        Ok(())
    }

    /// Get script info
    pub async fn script_info(&self, sha: &str) -> Option<ScriptInfo> {
        let cache = self.cache.read().await;
        cache.get(sha).map(|entry| ScriptInfo {
            sha: entry.sha.clone(),
            script: entry.script.clone(),
            created_at: entry.created_at,
            access_count: entry.access_count,
        })
    }

    /// List all scripts
    pub async fn list_scripts(&self) -> Vec<ScriptInfo> {
        let cache = self.cache.read().await;
        cache.values().map(|entry| ScriptInfo {
            sha: entry.sha.clone(),
            script: entry.script.clone(),
            created_at: entry.created_at,
            access_count: entry.access_count,
        }).collect()
    }

    /// Evict oldest script
    async fn evict_oldest(&self) {
        let mut cache = self.cache.write().await;
        if let Some(oldest_key) = cache
            .iter()
            .min_by_key(|(_, v)| v.created_at)
            .map(|(k, _)| k.clone())
        {
            cache.remove(&oldest_key);
        }
    }
}

/// Script information
#[derive(Debug, Clone)]
pub struct ScriptInfo {
    pub sha: String,
    pub script: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub access_count: u64,
}