//! Redis Functions (FUNCTION LOAD, FCALL, etc.)

use crate::runtime::{LuaRuntime, LuaConfig};
use anyhow::Result;
use std::sync::Arc;
use std::collections::HashMap;
use tokio::sync::RwLock;
use serde::{Deserialize, Serialize};

/// Function configuration
#[derive(Debug, Clone)]
pub struct FunctionConfig {
    pub max_functions: usize,
    pub max_function_size: usize,
    pub allow_unsafe: bool,
}

impl Default for FunctionConfig {
    fn default() -> Self {
        Self {
            max_functions: 1000,
            max_function_size: 1024 * 1024, // 1 MB
            allow_unsafe: false,
        }
    }
}

/// Function definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Function {
    pub name: String,
    pub code: String,
    pub description: Option<String>,
    pub flags: Vec<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub modified_at: chrono::DateTime<chrono::Utc>,
}

/// Function library
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionLibrary {
    pub name: String,
    pub functions: Vec<Function>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// Function manager
pub struct FunctionManager {
    runtime: Arc<LuaRuntime>,
    config: FunctionConfig,
    libraries: Arc<RwLock<HashMap<String, FunctionLibrary>>>,
}

impl FunctionManager {
    /// Create a new function manager
    pub fn new(runtime: Arc<LuaRuntime>, config: FunctionConfig) -> Self {
        Self {
            runtime,
            config,
            libraries: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Load a function library (FUNCTION LOAD)
    pub async fn load_library(&self, library: FunctionLibrary) -> Result<()> {
        if library.functions.is_empty() {
            return Err(anyhow::anyhow!("Library must contain at least one function"));
        }

        // Validate each function
        for func in &library.functions {
            if func.code.len() > self.config.max_function_size {
                return Err(anyhow::anyhow!("Function '{}' too large", func.name));
            }
        }

        // Compile and load into runtime
        let combined_code = library.functions.iter()
            .map(|f| f.code.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");

        self.runtime.load_script(&library.name, &combined_code).await?;

        // Store library
        self.libraries.write().await.insert(library.name.clone(), library);
        Ok(())
    }

    /// Delete a function library (FUNCTION DELETE)
    pub async fn delete_library(&self, name: &str) -> Result<bool> {
        let removed = self.libraries.write().await.remove(name).is_some();
        Ok(removed)
    }

    /// Get a function library
    pub async fn get_library(&self, name: &str) -> Option<FunctionLibrary> {
        self.libraries.read().await.get(name).cloned()
    }

    /// List all libraries
    pub async fn list_libraries(&self) -> Vec<FunctionLibrary> {
        self.libraries.read().await.values().cloned().collect()
    }

    /// Call a function (FCALL)
    pub async fn call_function(
        &self,
        library: &str,
        function: &str,
        keys: Vec<String>,
        argv: Vec<mlua::Value<'static>>,
    ) -> Result<mlua::Value<'static>> {
        // Check if library exists
        let lib = self.libraries.read().await.get(library).cloned()
            .ok_or_else(|| anyhow::anyhow!("Library not found: {}", library))?;

        // Find function
        let func = lib.functions.iter().find(|f| f.name == function)
            .ok_or_else(|| anyhow::anyhow!("Function not found: {}", function))?;

        // Execute
        self.runtime.execute_with_keys(&func.code, keys, argv).await
    }

    /// Call a read-only function (FCALL_RO)
    pub async fn call_function_ro(
        &self,
        library: &str,
        function: &str,
        keys: Vec<String>,
        argv: Vec<mlua::Value<'static>>,
    ) -> Result<mlua::Value<'static>> {
        // For read-only, we'd need to enforce read-only in the runtime
        // For now, just call the same function
        self.call_function(library, function, keys, argv).await
    }

    /// Flush all functions (FUNCTION FLUSH)
    pub async fn flush_all(&self) -> Result<()> {
        self.libraries.write().await.clear();
        Ok(())
    }
}