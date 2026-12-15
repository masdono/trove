//! Lua 5.1-compatible runtime with sandboxing

use mlua::{Lua, LuaOptions, Table, Value, Variadic};
use anyhow::Result;
use std::sync::Arc;
use std::collections::HashMap;
use tokio::sync::RwLock;
use tracing::{debug, warn};

/// Lua runtime configuration
#[derive(Debug, Clone)]
pub struct LuaConfig {
    pub memory_limit: usize,
    pub instruction_limit: u64,
    pub timeout: std::time::Duration,
    pub allow_unsafe: bool,
}

impl Default for LuaConfig {
    fn default() -> Self {
        Self {
            memory_limit: 100 * 1024 * 1024, // 100 MB
            instruction_limit: 1_000_000,
            timeout: std::time::Duration::from_secs(5),
            allow_unsafe: false,
        }
    }
}

/// Lua runtime wrapper
pub struct LuaRuntime {
    config: LuaConfig,
    lua: Arc<RwLock<Lua>>,
    globals: Arc<RwLock<HashMap<String, mlua::Value<'static>>>>,
    scripts: Arc<RwLock<HashMap<String, String>>>,
}

impl LuaRuntime {
    /// Create a new Lua runtime
    pub fn new(config: LuaConfig) -> Result<Self> {
        let options = LuaOptions::new();
        let lua = Lua::new_with(mlua::StdLib::ALL_SAFE, options)?;

        // Configure sandbox
        Self::configure_sandbox(&lua, &config)?;

        Ok(Self {
            config,
            lua: Arc::new(RwLock::new(lua)),
            globals: Arc::new(RwLock::new(HashMap::new())),
            scripts: Arc::new(RwLock::new(HashMap::new())),
        })
    }

    /// Configure sandbox restrictions
    fn configure_sandbox(lua: &Lua, config: &LuaConfig) -> Result<()> {
        // Remove unsafe globals
        if !config.allow_unsafe {
            lua.globals().set("os", lua.create_table()?)?;
            lua.globals().set("io", lua.create_table()?)?;
            lua.globals().set("debug", lua.create_table()?)?;
            lua.globals().set("loadfile", lua.create_function(|_, _: ()| Ok::<_, mlua::Error>(mlua::Value::Nil))?)?;
            lua.globals().set("dofile", lua.create_function(|_, _: ()| Ok::<_, mlua::Error>(mlua::Value::Nil))?)?;
        }

        // Set memory limit hook
        lua.set_memory_limit(config.memory_limit)?;

        // Set instruction hook for timeout (disabled for now)
        let _timeout = config.timeout;

        Ok(())
    }

    /// Execute a Lua script
    pub async fn execute(&self, script: &str, args: Vec<mlua::Value<'static>>) -> Result<mlua::Value<'static>> {
        let lua = self.lua.read().await;
        
        // Load and execute
        let chunk = lua.load(script);
        
        // Set args if provided
        if !args.is_empty() {
            let args_table = lua.create_table()?;
            for (i, arg) in args.into_iter().enumerate() {
                args_table.set(i + 1, arg)?;
            }
            lua.globals().set("ARGV", args_table)?;
        }
        
        // Set KEYS empty by default
        lua.globals().set("KEYS", lua.create_table()?)?;
        
        let result = chunk.exec()?;
        
        Ok(mlua::Value::Nil)
    }

    /// Execute a Lua function with KEYS and ARGV
    pub async fn execute_with_keys(
        &self,
        script: &str,
        keys: Vec<String>,
        argv: Vec<mlua::Value<'static>>,
    ) -> Result<mlua::Value<'static>> {
        let lua = self.lua.read().await;
        
        // Set KEYS
        let keys_table = lua.create_table()?;
        for (i, key) in keys.into_iter().enumerate() {
            keys_table.set(i + 1, key)?;
        }
        lua.globals().set("KEYS", keys_table)?;
        
        // Set ARGV
        let argv_table = lua.create_table()?;
        for (i, arg) in argv.into_iter().enumerate() {
            argv_table.set(i + 1, arg)?;
        }
        lua.globals().set("ARGV", argv_table)?;
        
        let chunk = lua.load(script);
        let result = chunk.exec()?;
        
        Ok(mlua::Value::Nil)
    }

    /// Load a script into cache
    pub async fn load_script(&self, name: &str, script: &str) -> Result<()> {
        self.scripts.write().await.insert(name.to_string(), script.to_string());
        Ok(())
    }

    /// Execute a cached script
    pub async fn execute_cached(&self, name: &str, keys: Vec<String>, argv: Vec<mlua::Value<'static>>) -> Result<mlua::Value<'static>> {
        let script = self.scripts.read().await.get(name).cloned()
            .ok_or_else(|| anyhow::anyhow!("Script not found: {}", name))?;
        
        self.execute_with_keys(&script, keys, argv).await
    }

    /// Get script by name
    pub async fn get_script(&self, name: &str) -> Option<String> {
        self.scripts.read().await.get(name).cloned()
    }

    /// List all cached scripts
    pub async fn list_scripts(&self) -> Vec<String> {
        self.scripts.read().await.keys().cloned().collect()
    }

    /// Remove a script from cache
    pub async fn remove_script(&self, name: &str) -> bool {
        self.scripts.write().await.remove(name).is_some()
    }

    /// Clear all scripts
    pub async fn clear_scripts(&self) {
        self.scripts.write().await.clear();
    }

    /// Set a global value
    pub async fn set_global(&self, name: &str, value: mlua::Value<'static>) -> Result<()> {
        self.globals.write().await.insert(name.to_string(), value.clone());
        self.lua.read().await.globals().set(name, value)?;
        Ok(())
    }

    /// Get a global value
    pub async fn get_global(&self, name: &str) -> Option<mlua::Value<'static>> {
        self.globals.read().await.get(name).cloned()
    }

    /// Create a Redis-like API table
    pub async fn create_trove_api(&self, db: Arc<dyn TroveApi>) -> Result<()> {
        let lua = self.lua.read().await;
        
        let redis = lua.create_table()?;
        
        // redis.call
        redis.set("call", lua.create_function(|_, _: ()| {
            Ok(mlua::Value::Nil)
        })?)?;
        
        // redis.pcall (protected call)
        redis.set("pcall", lua.create_function(|_, _: ()| {
            Ok(mlua::Value::Nil)
        })?)?;
        
        // redis.log
        redis.set("log", lua.create_function(|_, (level, msg): (String, String)| {
            match level.as_str() {
                "debug" => tracing::debug!("Lua: {}", msg),
                "notice" => tracing::info!("Lua: {}", msg),
                "warning" => tracing::warn!("Lua: {}", msg),
                "verbose" => tracing::trace!("Lua: {}", msg),
                _ => tracing::info!("Lua: {}", msg),
            }
            Ok(())
        })?)?;
        
        // redis.setresp
        redis.set("setresp", lua.create_function(|_, version: i64| {
            // Set RESP version for replies
            Ok(())
        })?)?;
        
        // redis.error_reply
        redis.set("error_reply", mlua::Value::Nil)?;
        
        // redis.status_reply
        redis.set("status_reply", mlua::Value::Nil)?;
        
        lua.globals().set("redis", redis)?;
        
        Ok(())
    }
}

/// Trove API trait for Lua integration
#[async_trait::async_trait]
pub trait TroveApi: Send + Sync {
    async fn call(&self, cmd: &str, args: Vec<mlua::Value<'static>>) -> Result<mlua::Value>;
}