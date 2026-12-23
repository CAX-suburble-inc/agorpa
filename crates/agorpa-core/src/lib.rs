//! Shared decision logic for AGORPA. No operating-system-specific code belongs here.

pub mod crash;
pub mod helper;
pub mod memory;
pub mod names;
pub mod pressure;
pub mod rules;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
