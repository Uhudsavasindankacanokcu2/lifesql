pub mod importers;
pub mod json;
pub mod mcp;
pub mod redact;
pub mod search;
pub mod selftest;
pub mod sha256;
pub mod sql;
pub mod sqlite3;
pub mod timeline;

#[cfg(test)]
mod tests {
    #[test]
    fn selftest_suite_passes() {
        let n = crate::selftest::run_selftest().expect("lifesql selftest");
        assert!(n >= 21);
    }
}
