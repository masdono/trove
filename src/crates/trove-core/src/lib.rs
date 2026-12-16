//! Trove core crate: the commands, the engine that runs them, and the state of a connection

#[cfg(not(target_arch = "x86_64"))]
compile_error!("Trove runs only on x86-64: INCRBYFLOAT calculates with the 80-bit long double of that processor");

pub mod commands;
pub mod engine;
pub mod metadata;
pub mod session;
