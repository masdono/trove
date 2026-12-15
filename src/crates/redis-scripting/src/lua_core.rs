//! Lua core

/// Lua core engine wrapper
pub struct LuaCore {
    pub version: &'static str,
}

impl LuaCore {
    pub fn new() -> Self {
        Self { version: "5.1" }
    }
}

impl Default for LuaCore {
    fn default() -> Self {
        Self::new()
    }
}
