pub mod audit;
pub mod bench;
pub mod config;
pub mod events;
pub mod confirm;
pub mod control;
pub mod http;
pub mod image;
pub mod keys;
pub mod macros;
pub mod marks;
pub mod mcp;
pub mod platform;
pub mod policy;
pub mod ratelimit;
pub mod signing;
pub mod stdio;
pub mod timeutil;
pub mod tools;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
pub(crate) fn test_tmp() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("test-tmp")
}
