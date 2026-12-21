//! Resolve the `@@HOMEBREW_JAVA@@` placeholder from a keg's runtime dependencies.
//!
//! Mirrors Homebrew's `Keg#openjdk_dep_name_if_applicable` and
//! `Keg#prepare_relocation_to_locations`: when a bottle's `INSTALL_RECEIPT.json`
//! lists an `openjdk` or versioned `openjdk@<version>` runtime dependency,
//! `@@HOMEBREW_JAVA@@` is relocated to that dependency's JDK home under the
//! zerobrew prefix. Otherwise the placeholder is left untouched.

use std::fs;
use std::path::Path;

use serde::Deserialize;

#[derive(Deserialize)]
struct InstallReceipt {
    #[serde(default)]
    runtime_dependencies: Vec<RuntimeDependency>,
}

#[derive(Deserialize)]
struct RuntimeDependency {
    full_name: String,
}

/// Whether `name` matches Homebrew's `Version.formula_optionally_versioned_regex(:openjdk)`
/// (`^openjdk(?:@\d[\d.]*)?$`).
pub(crate) fn is_openjdk_formula(name: &str) -> bool {
    if name == "openjdk" {
        return true;
    }
    let Some(version) = name.strip_prefix("openjdk@") else {
        return false;
    };
    let mut bytes = version.bytes();
    matches!(bytes.next(), Some(b) if b.is_ascii_digit())
        && bytes.all(|b| b.is_ascii_digit() || b == b'.')
}

/// Return the first `openjdk` or `openjdk@<version>` runtime dependency listed
/// in `keg_path/INSTALL_RECEIPT.json`, if any.
pub(crate) fn openjdk_dep_name(keg_path: &Path) -> Option<String> {
    let raw = fs::read_to_string(keg_path.join("INSTALL_RECEIPT.json")).ok()?;
    let receipt: InstallReceipt = serde_json::from_str(&raw).ok()?;
    receipt
        .runtime_dependencies
        .into_iter()
        .map(|dep| dep.full_name)
        .find(|name| is_openjdk_formula(name))
}

fn java_home_path(prefix: &str, openjdk_dep: &str, is_macos: bool) -> String {
    if is_macos {
        format!("{prefix}/opt/{openjdk_dep}/libexec/openjdk.jdk/Contents/Home")
    } else {
        format!("{prefix}/opt/{openjdk_dep}/libexec")
    }
}

/// Compute the target `JAVA_HOME` path for `@@HOMEBREW_JAVA@@` relocation in
/// `keg_path`, or `None` when the keg has no `openjdk` runtime dependency.
pub(crate) fn java_home_for_keg(keg_path: &Path, prefix: &str) -> Option<String> {
    let dep = openjdk_dep_name(keg_path)?;
    Some(java_home_path(prefix, &dep, cfg!(target_os = "macos")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn matches_openjdk_and_versioned_variants_only() {
        assert!(is_openjdk_formula("openjdk"));
        assert!(is_openjdk_formula("openjdk@17"));
        assert!(is_openjdk_formula("openjdk@21"));
        assert!(is_openjdk_formula("openjdk@1.8"));

        assert!(!is_openjdk_formula(""));
        assert!(!is_openjdk_formula("openjdk@"));
        assert!(!is_openjdk_formula("openjdk@.1"));
        assert!(!is_openjdk_formula("openjdk@latest"));
        assert!(!is_openjdk_formula("openjdk@21-rc"));
        assert!(!is_openjdk_formula("openjdk-tools"));
        assert!(!is_openjdk_formula("my-openjdk"));
        assert!(!is_openjdk_formula("openjdk@21/../evil"));
    }

    #[test]
    fn resolves_first_openjdk_runtime_dependency_from_receipt() {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("INSTALL_RECEIPT.json"),
            r#"{
                "runtime_dependencies": [
                    {"full_name": "openssl@3", "version": "3.4.0"},
                    {"full_name": "openjdk@17", "version": "17.0.14"},
                    {"full_name": "openjdk", "version": "26.0.1"}
                ]
            }"#,
        )
        .unwrap();

        assert_eq!(openjdk_dep_name(tmp.path()).as_deref(), Some("openjdk@17"));
    }

    #[test]
    fn returns_none_when_receipt_missing_invalid_or_has_no_openjdk() {
        let tmp = TempDir::new().unwrap();
        assert_eq!(openjdk_dep_name(tmp.path()), None);

        fs::write(tmp.path().join("INSTALL_RECEIPT.json"), "not json").unwrap();
        assert_eq!(openjdk_dep_name(tmp.path()), None);

        fs::write(
            tmp.path().join("INSTALL_RECEIPT.json"),
            r#"{"runtime_dependencies": [{"full_name": "gettext"}]}"#,
        )
        .unwrap();
        assert_eq!(openjdk_dep_name(tmp.path()), None);
    }

    #[test]
    fn formats_macos_and_linux_java_homes() {
        assert_eq!(
            java_home_path("/opt/zerobrew", "openjdk", true),
            "/opt/zerobrew/opt/openjdk/libexec/openjdk.jdk/Contents/Home"
        );
        assert_eq!(
            java_home_path("/opt/zerobrew", "openjdk@21", true),
            "/opt/zerobrew/opt/openjdk@21/libexec/openjdk.jdk/Contents/Home"
        );
        assert_eq!(
            java_home_path("/opt/zerobrew", "openjdk", false),
            "/opt/zerobrew/opt/openjdk/libexec"
        );
        assert_eq!(
            java_home_path("/opt/zerobrew", "openjdk@21", false),
            "/opt/zerobrew/opt/openjdk@21/libexec"
        );
    }
}
