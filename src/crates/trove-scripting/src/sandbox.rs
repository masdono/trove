//! Lua sandbox for security

use mlua::{Lua, Table, Value};
use anyhow::Result;

/// Sandbox configuration
#[derive(Debug, Clone)]
pub struct SandboxConfig {
    pub allow_os: bool,
    pub allow_io: bool,
    pub allow_debug: bool,
    pub allow_package: bool,
    pub allowed_modules: Vec<String>,
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            allow_os: false,
            allow_io: false,
            allow_debug: false,
            allow_package: false,
            allowed_modules: vec![
                "cjson".to_string(),
                "cmsgpack".to_string(),
                "bit".to_string(),
                "struct".to_string(),
            ],
        }
    }
}

/// Apply sandbox to Lua state
pub fn apply_sandbox(lua: &Lua, config: &SandboxConfig) -> Result<()> {
    // Remove or restrict dangerous globals
    if !config.allow_os {
        // Provide safe os table with only safe functions
        let os = lua.create_table()?;
        os.set("time", lua.create_function(|_, ()| {
            Ok(std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs())
        })?)?;
        os.set("date", lua.create_function(|_, fmt: Option<String>| {
            let fmt = fmt.unwrap_or_else(|| "%c".to_string());
            let now = chrono::Local::now();
            Ok(now.format(&fmt).to_string())
        })?)?;
        os.set("clock", lua.create_function(|_, ()| {
            Ok(std::time::Instant::now().elapsed().as_secs_f64())
        })?)?;
        lua.globals().set("os", os)?;
    } else {
        lua.globals().set("os", mlua::Value::Nil)?;
    }

    if !config.allow_io {
        lua.globals().set("io", mlua::Value::Nil)?;
    }

    if !config.allow_debug {
        lua.globals().set("debug", mlua::Value::Nil)?;
    }

    if !config.allow_package {
        // Restrict package loading
        let package = lua.create_table()?;
        package.set("loaded", lua.create_table()?)?;
        package.set("preload", lua.create_table()?)?;
        
        // Allow only whitelisted modules
        let preload = package.get::<&str, Table>("preload")?;
        for module in &config.allowed_modules {
            // These would need to be pre-registered
            preload.set(module.as_str(), mlua::Value::Nil)?;
        }
        
        lua.globals().set("package", package)?;
    }

    // Remove dangerous functions
    lua.globals().set("loadfile", mlua::Value::Nil)?;
    lua.globals().set("dofile", mlua::Value::Nil)?;
    lua.globals().set("load", mlua::Value::Nil)?;

    // Restrict math.randomseed for determinism
    let math = lua.globals().get::<&str, Table>("math")?;
    math.set("randomseed", lua.create_function(|_, _: ()| {
        // Fixed seed for deterministic behavior
        Ok(())
    })?)?;

    Ok(())
}

/// Create a safe table for Trove API
pub fn create_script_table(lua: &Lua) -> Result<Table> {
    let redis = lua.create_table()?;

    // redis.call - will be populated by runtime
    redis.set("call", mlua::Value::Nil)?;

    // redis.pcall
    redis.set("pcall", mlua::Value::Nil)?;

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
    redis.set("setresp", lua.create_function(|_, _version: i64| {
        Ok(())
    })?)?;

    // redis.error_reply
    redis.set("error_reply", mlua::Value::Nil)?;

    // redis.status_reply
    redis.set("status_reply", lua.create_function(|_, msg: String| {
        Ok(msg)
    })?)?;

    // redis.sha1hex
    redis.set("sha1hex", lua.create_function(|_, data: String| {
        use sha1::{Sha1, Digest};
        let mut hasher = Sha1::new();
        hasher.update(data.as_bytes());
        Ok(format!("{:x}", hasher.finalize()))
    })?)?;

    Ok(redis)
}

/// Preload allowed modules
pub fn preload_modules(lua: &Lua, config: &SandboxConfig) -> Result<()> {
    let package = lua.globals().get::<&str, Table>("package")?;
    let preload = package.get::<&str, Table>("preload")?;

    for module in &config.allowed_modules {
        // These modules would be implemented as Rust functions exposed to Lua
        // For now, we just register them as available
        preload.set(module.as_str(), mlua::Value::Nil)?;
    }

    Ok(())
}