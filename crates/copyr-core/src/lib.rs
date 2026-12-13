//! Core immutable clipboard models and pure functional history transitions.

/// Workspace crate identifier used by integration sanity checks.
pub const CRATE_NAME: &str = "copyr-core";

#[cfg(test)]
mod tests {
    use super::CRATE_NAME;

    #[test]
    fn crate_identity_is_stable() {
        assert_eq!(CRATE_NAME, "copyr-core");
    }
}
