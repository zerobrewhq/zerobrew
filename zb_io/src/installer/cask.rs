use std::collections::HashSet;
use std::path::Path;

use serde_json::Value;
use zb_core::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaskBinary {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCask {
    pub install_name: String,
    pub token: String,
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub binaries: Vec<CaskBinary>,
}

pub fn resolve_cask(token: &str, cask: &Value) -> Result<ResolvedCask, Error> {
    let mut url = required_string(cask, "url")?;
    let mut sha256 = required_string(cask, "sha256")?;
    let version = required_string(cask, "version")?;

    let variation = select_platform_variation(cask);
    if let Some(variation) = variation {
        if let Some(variation_url) = variation.get("url").and_then(Value::as_str) {
            url = variation_url.to_string();
        }
        if let Some(variation_sha) = variation.get("sha256").and_then(Value::as_str) {
            sha256 = variation_sha.to_string();
        }
    }

    let artifact_source = variation
        .filter(|v| v.get("artifacts").is_some_and(Value::is_array))
        .unwrap_or(cask);
    let sources = binary_entries(artifact_source)
        .filter_map(|entry| entry.as_str().or_else(|| entry.get(0)?.as_str()))
        .collect::<HashSet<_>>();
    let unsupported = artifact_entries(artifact_source).find(|&(kind, value)| match kind {
        "pkg" | "preflight_steps" => true,
        "postflight_steps" => !only_binary_permissions(value, &sources),
        _ => false,
    });
    if let Some((kind, _)) = unsupported {
        return Err(unsupported_cask(
            token,
            &format!("requires an unsupported '{kind}' artifact"),
        ));
    }

    if sources
        .iter()
        .any(|path| path.starts_with("$APPDIR") || Path::new(path).is_absolute())
    {
        return Err(unsupported_cask(
            token,
            "has an unsupported binary source path",
        ));
    }

    if sha256 == "no_check" {
        return Err(Error::InvalidArgument {
            message: format!("cask '{token}' uses an unsupported checksum mode: no_check"),
        });
    }

    let binaries = parse_binary_artifacts(artifact_source)?;
    if binaries.is_empty() {
        let types: Vec<_> = artifact_entries(artifact_source)
            .map(|(kind, _)| kind)
            .collect();
        let found = if types.is_empty() {
            "none".to_string()
        } else {
            types.join(", ")
        };
        return Err(unsupported_cask(
            token,
            &format!("has no binary artifacts (found: {found})"),
        ));
    }

    Ok(ResolvedCask {
        install_name: format!("cask:{token}"),
        token: token.to_string(),
        version,
        url,
        sha256,
        binaries,
    })
}

fn unsupported_cask(token: &str, reason: &str) -> Error {
    Error::InvalidArgument {
        message: format!(
            "cask '{token}' {reason}. Use Homebrew's 'brew install --cask {token}' instead"
        ),
    }
}

fn required_string(value: &Value, field: &str) -> Result<String, Error> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| Error::InvalidArgument {
            message: format!("failed to parse cask JSON: missing string field '{field}'"),
        })
}

fn select_platform_variation(cask: &Value) -> Option<&Value> {
    let variations = cask.get("variations")?;
    preferred_variation_keys()
        .iter()
        .find_map(|key| variations.get(key))
}

fn preferred_variation_keys() -> &'static [&'static str] {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        &["x86_64_linux", "arm64_linux"]
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        &["arm64_linux", "x86_64_linux"]
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        &[
            "arm64_tahoe",
            "arm64_sequoia",
            "arm64_sonoma",
            "arm64_ventura",
            "arm64_monterey",
            "arm64_big_sur",
        ]
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        &[
            "tahoe", "sequoia", "sonoma", "ventura", "monterey", "big_sur", "catalina",
        ]
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        &[]
    }
}

fn artifact_entries(cask: &Value) -> impl Iterator<Item = (&str, &Value)> {
    cask.get("artifacts")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_object())
        .flat_map(|obj| obj.iter())
        .map(|(kind, value)| (kind.as_str(), value))
}

fn only_binary_permissions(groups: &Value, sources: &HashSet<&str>) -> bool {
    fn all(value: &Value, check: impl Fn(&Value) -> bool) -> bool {
        value
            .as_array()
            .is_some_and(|items| !items.is_empty() && items.iter().all(check))
    }

    // Both staging paths already make binaries executable.
    all(groups, |group| {
        all(&group["steps"], |step| {
            step["type"] == "set_permissions"
                && matches!(step["permissions"].as_str(), Some("0755" | "+x"))
                && all(&step["paths"], |path| {
                    path["base"] == "staged_path"
                        && path["path"].as_str().is_some_and(|p| sources.contains(p))
                })
        })
    })
}

fn binary_entries(cask: &Value) -> impl Iterator<Item = &Value> {
    artifact_entries(cask)
        .filter(|(kind, _)| *kind == "binary")
        .filter_map(|(_, value)| {
            let entries = value.as_array()?.as_slice();
            // Homebrew also publishes a single renamed binary without the outer list.
            if let [Value::String(source), Value::Object(options)] = entries
                && options.len() == 1
                && let Some(Value::String(target)) = options.get("target")
                && Path::new(source).file_name().is_some()
                && Path::new(target).file_name().is_some()
            {
                return Some(std::slice::from_ref(value));
            }
            Some(entries)
        })
        .flatten()
}

fn parse_binary_artifacts(cask: &Value) -> Result<Vec<CaskBinary>, Error> {
    if !cask.get("artifacts").is_some_and(Value::is_array) {
        return Err(Error::InvalidArgument {
            message: "failed to parse cask JSON: missing artifacts array".to_string(),
        });
    }

    binary_entries(cask)
        .map(|entry| {
            let (source, target) = parse_binary_entry(entry)?;
            Ok(CaskBinary { source, target })
        })
        .collect()
}

fn parse_binary_entry(entry: &Value) -> Result<(String, String), Error> {
    if let Some(path) = entry.as_str() {
        return Ok((path.to_string(), basename(path)?));
    }

    let array = entry.as_array().ok_or_else(|| Error::InvalidArgument {
        message: "unsupported cask binary artifact shape".to_string(),
    })?;
    let source = array
        .first()
        .and_then(Value::as_str)
        .ok_or_else(|| Error::InvalidArgument {
            message: "unsupported cask binary source".to_string(),
        })?;

    let target = array
        .get(1)
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("target"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| basename(source).unwrap_or_else(|_| source.to_string()));

    if target.contains('/') || target.contains('$') || target.contains('~') {
        return Err(Error::InvalidArgument {
            message: format!("unsupported cask binary target path '{target}'"),
        });
    }

    Ok((source.to_string(), target))
}

fn basename(path: &str) -> Result<String, Error> {
    let name = Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| Error::InvalidArgument {
            message: format!("invalid cask binary path '{path}'"),
        })?;
    Ok(name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_cask_uses_platform_variation_url_and_sha() {
        let cask = serde_json::json!({
            "token": "test",
            "version": "1.0.0",
            "url": "https://example.com/darwin.zip",
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "artifacts": [{ "binary": [["op"]] }],
            "variations": {
                "x86_64_linux": {
                    "url": "https://example.com/linux.zip",
                    "sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                }
            }
        });

        let _resolved = resolve_cask("test", &cask).unwrap();
        #[cfg(target_os = "linux")]
        {
            assert_eq!(_resolved.url, "https://example.com/linux.zip");
            assert_eq!(
                _resolved.sha256,
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            );
        }
    }

    #[test]
    fn resolve_cask_parses_binary_targets() {
        let cask = serde_json::json!({
            "token": "test",
            "version": "1.0.0",
            "url": "https://example.com/test.zip",
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "artifacts": [{
                "binary": [
                    ["bin/tool"],
                    ["bin/tool2", {"target": "tool-two"}]
                ]
            }, { "binary": ["bin/tool3", "bin/tool4"] }]
        });

        let resolved = resolve_cask("test", &cask).unwrap();
        assert_eq!(resolved.binaries.len(), 4);
        assert_eq!(resolved.binaries[0].target, "tool");
        assert_eq!(resolved.binaries[1].target, "tool-two");
        assert_eq!(resolved.binaries[2].target, "tool3");
        assert_eq!(resolved.binaries[3].target, "tool4");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn resolve_cask_uses_the_linux_binary_target() {
        let cask = serde_json::json!({
            "version": "1.0.0",
            "url": "https://example.com/neovide.zip",
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "artifacts": [{ "binary": ["Neovide.app/Contents/MacOS/neovide"] }],
            "variations": { "x86_64_linux": {
                "artifacts": [{ "binary": ["neovide.AppImage", { "target": "neovide" }] }]
            } }
        });

        let resolved = resolve_cask("neovide-app", &cask).unwrap();
        assert_eq!(resolved.binaries.len(), 1);
        assert_eq!(resolved.binaries[0].source, "neovide.AppImage");
        assert_eq!(resolved.binaries[0].target, "neovide");
    }

    #[test]
    fn resolve_cask_rejects_invalid_binary_pairs() {
        for pair in [
            serde_json::json!(["", { "target": "tool" }]),
            serde_json::json!(["bin/tool", { "other": "tool" }]),
            serde_json::json!(["bin/tool", { "target": "tool", "other": true }]),
            serde_json::json!(["bin/tool", { "target": 42 }]),
            serde_json::json!(["bin/tool", { "target": "" }]),
            serde_json::json!(["bin/tool", { "target": "../tool" }]),
        ] {
            let cask = serde_json::json!({
                "version": "1.0.0",
                "url": "https://example.com/test.zip",
                "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "artifacts": [{ "binary": pair }]
            });
            assert!(resolve_cask("test", &cask).is_err());
        }
    }

    #[test]
    fn resolve_cask_missing_required_field_is_invalid_argument() {
        let cask = serde_json::json!({
            "token": "test",
            "version": "1.0.0",
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "artifacts": [{ "binary": [["op"]] }]
        });

        let err = resolve_cask("test", &cask).unwrap_err();
        assert!(matches!(err, Error::InvalidArgument { .. }));
    }

    #[test]
    fn resolve_cask_missing_artifacts_array_is_invalid_argument() {
        let cask = serde_json::json!({
            "token": "test",
            "version": "1.0.0",
            "url": "https://example.com/test.zip",
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        });

        let err = resolve_cask("test", &cask).unwrap_err();
        assert!(matches!(err, Error::InvalidArgument { .. }));
        assert!(err.to_string().contains("missing artifacts array"));
    }

    #[test]
    fn resolve_cask_rejects_unsupported_install_steps() {
        for kind in ["pkg", "preflight_steps", "postflight_steps"] {
            let cask = serde_json::json!({
                "version": "1.0.0",
                "url": "https://example.com/test.zip",
                "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "artifacts": [{ "binary": ["bin/tool"] }, { (kind): [] }]
            });

            let msg = resolve_cask("test", &cask).unwrap_err().to_string();
            assert!(msg.contains(kind), "got: {msg}");
            assert!(msg.contains("brew install --cask test"), "got: {msg}");
        }
    }

    #[test]
    fn resolve_cask_allows_only_postflight_permissions_on_staged_binaries() {
        let permission = |mode: &str, base: &str, path: &str| {
            serde_json::json!({
                "type": "set_permissions", "permissions": mode,
                "paths": [{ "base": base, "path": path }]
            })
        };
        let resolve = |step: Value| {
            let cask = serde_json::json!({
                "version": "1.0.0",
                "url": "https://example.com/test.zip",
                "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "artifacts": [
                    { "postflight_steps": [{ "steps": [
                        permission("0755", "staged_path", "tool2"), step
                    ] }] },
                    { "binary": [["bin/tool", { "target": "renamed" }], "tool2"] }
                ]
            });
            resolve_cask("test", &cask)
        };

        assert!(resolve(permission("+x", "staged_path", "bin/tool")).is_ok());
        let mut run = permission("+x", "staged_path", "bin/tool");
        run["type"] = "run".into();
        for step in [
            run,
            serde_json::json!({ "type": "set_permissions", "permissions": "+x", "paths": [] }),
            permission("0644", "staged_path", "bin/tool"),
            permission("+x", "appdir", "bin/tool"),
            permission("+x", "staged_path", "renamed"),
        ] {
            let msg = resolve(step).unwrap_err().to_string();
            assert!(msg.contains("postflight_steps"), "got: {msg}");
        }
    }

    #[test]
    fn resolve_cask_rejects_app_and_absolute_binary_sources() {
        for entry in [
            serde_json::json!(["$APPDIR/Hex Fiend.app/Contents/Resources/hexf"]),
            serde_json::json!(["/Applications/Tool.app/bin/tool", { "target": "tool" }]),
            serde_json::json!([["/opt/tool", { "target": "tool" }]]),
        ] {
            let cask = serde_json::json!({
                "version": "1.0.0",
                "url": "https://example.com/test.dmg",
                "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "artifacts": [{ "binary": ["tool"] }, { "binary": entry }]
            });

            let msg = resolve_cask("test", &cask).unwrap_err().to_string();
            assert!(msg.contains("binary"), "got: {msg}");
            assert!(msg.contains("brew install --cask test"), "got: {msg}");
        }
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn resolve_cask_checks_install_steps_for_the_selected_platform() {
        let platform = preferred_variation_keys()[0];
        let binary = serde_json::json!([{ "binary": ["tool"] }]);
        let with_step =
            serde_json::json!([{ "preflight_steps": [] }, { "binary": ["other/tool"] }]);
        let mut cask = serde_json::json!({
            "version": "1.0.0",
            "url": "https://example.com/test.zip",
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "artifacts": binary,
            "variations": { (platform): { "artifacts": with_step } }
        });

        let msg = resolve_cask("test", &cask).unwrap_err().to_string();
        assert!(msg.contains("preflight_steps"), "got: {msg}");

        cask["artifacts"] = with_step;
        cask["variations"][platform]["artifacts"] = binary;
        assert_eq!(
            resolve_cask("test", &cask).unwrap().binaries[0].source,
            "tool"
        );

        cask["variations"][platform]["artifacts"] = serde_json::json!([{ "font": ["Tool.ttf"] }]);
        let msg = resolve_cask("test", &cask).unwrap_err().to_string();
        assert!(msg.contains("found: font"), "got: {msg}");
    }

    #[test]
    fn resolve_cask_no_binary_artifacts_lists_found_types() {
        let cask = serde_json::json!({
            "token": "ghostty",
            "version": "1.0.0",
            "url": "https://example.com/Ghostty.dmg",
            "sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "artifacts": [
                { "app": ["Ghostty.app"] },
                { "zap": [{ "trash": ["~/.config/ghostty/"] }] }
            ]
        });

        let err = resolve_cask("ghostty", &cask).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("no binary artifacts"), "got: {msg}");
        assert!(msg.contains("app"), "got: {msg}");
        assert!(msg.contains("zap"), "got: {msg}");
        assert!(msg.contains("brew install --cask ghostty"), "got: {msg}");
    }
}
