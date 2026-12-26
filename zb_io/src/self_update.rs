//! Updating zerobrew's own binaries from its GitHub Releases.
//!
//! This follows the standalone installer: the same release assets, picked by
//! OS and architecture, and every download is checked against the release's
//! `SHA256SUMS` before anything on disk is replaced.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use zb_core::Error;

use crate::checksum::verify_sha256_bytes;

/// Base URL of zerobrew's GitHub Releases, as the installer uses it.
pub const DEFAULT_RELEASES_URL: &str = "https://github.com/zerobrewhq/zerobrew/releases";

/// Binaries a release ships. `zb` is always updated; the others only when
/// they are installed beside it.
const RELEASE_BINARIES: [&str; 3] = ["zb", "zbx", "zb-brew"];

/// Release asset suffix for a platform, as `std::env::consts` names it.
/// Matches `resolve_release_asset` in `install.sh`.
pub fn platform_suffix(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("darwin-arm64"),
        ("macos", "x86_64") => Some("darwin-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        ("linux", "x86_64") => Some("linux-x64"),
        _ => None,
    }
}

/// Whether `exe` (a canonical path) lives in a Homebrew Cellar, where
/// `brew upgrade` owns it.
pub fn installed_by_homebrew(exe: &Path) -> bool {
    exe.components().any(|c| c.as_os_str() == "Cellar")
}

#[derive(Debug, PartialEq, Eq)]
pub enum SelfUpdate {
    /// The running version is the latest release, or newer.
    UpToDate { current: String, latest: String },
    /// The binaries were replaced with those of `to`.
    Updated {
        from: String,
        to: String,
        replaced: Vec<PathBuf>,
    },
}

pub struct SelfUpdater {
    client: reqwest::Client,
    releases_url: String,
}

impl Default for SelfUpdater {
    fn default() -> Self {
        Self::new(DEFAULT_RELEASES_URL)
    }
}

impl SelfUpdater {
    pub fn new(releases_url: impl Into<String>) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("zerobrew/0.1")
            .use_preconfigured_tls((*crate::network::tls::shared_tls_config()).clone())
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(300))
            .build()
            .expect("failed to build HTTP client");
        Self {
            client,
            releases_url: releases_url.into().trim_end_matches('/').to_string(),
        }
    }

    /// Tag of the latest release, read from where `releases/latest` redirects
    /// to. This avoids the GitHub API and its unauthenticated rate limit.
    pub async fn latest_tag(&self) -> Result<String, Error> {
        let url = format!("{}/latest", self.releases_url);
        let response = self
            .client
            .head(&url)
            .send()
            .await
            .map_err(Error::network("cannot look up the latest release"))?;
        let final_url = response.url().as_str();
        final_url
            .split_once("/releases/tag/")
            .map(|(_, tag)| tag.trim_end_matches('/'))
            .filter(|tag| !tag.is_empty() && !tag.contains('/'))
            .map(str::to_string)
            .ok_or_else(|| Error::NetworkFailure {
                message: format!("cannot find the latest release tag (ended at {final_url})"),
            })
    }

    /// Replaces `exe`, and `zbx` / `zb-brew` beside it, with the latest
    /// release when it is newer than `current_version`.
    ///
    /// All downloads are verified before any file is replaced. Each file is
    /// written next to its target and renamed over it, so a running binary is
    /// never modified in place.
    pub async fn update(
        &self,
        exe: &Path,
        current_version: &str,
        os: &str,
        arch: &str,
    ) -> Result<SelfUpdate, Error> {
        let suffix = platform_suffix(os, arch).ok_or_else(|| Error::ExecutionError {
            message: format!("no prebuilt zerobrew release for {os}/{arch}"),
        })?;
        let tag = self.latest_tag().await?;
        let latest = tag.trim_start_matches('v').to_string();
        let current = current_version.trim_start_matches('v').to_string();
        if !is_newer(&latest, &current) {
            return Ok(SelfUpdate::UpToDate { current, latest });
        }

        let sums = self.fetch_text(&tag, "SHA256SUMS").await?;
        let sums = parse_checksums(&sums);
        let dir = exe.parent().ok_or_else(|| Error::FileError {
            message: format!("cannot locate the directory of {}", exe.display()),
        })?;

        let mut staged = Vec::new();
        for name in RELEASE_BINARIES {
            let target = if name == "zb" {
                exe.to_path_buf()
            } else {
                let sibling = dir.join(name);
                // A missing sibling stays missing; a symlink is not ours to replace.
                match fs::symlink_metadata(&sibling) {
                    Ok(meta) if meta.is_file() => sibling,
                    _ => continue,
                }
            };
            let asset = format!("{name}-{suffix}");
            let expected = sums
                .get(asset.as_str())
                .ok_or_else(|| Error::NetworkFailure {
                    message: format!("release {tag} lists no checksum for {asset}"),
                })?;
            let bytes = self.fetch_bytes(&tag, &asset).await?;
            verify_sha256_bytes(&bytes, Some(expected))?;
            staged.push((stage(dir, name, &bytes)?, target));
        }

        let mut replaced = Vec::new();
        for (file, target) in staged {
            file.persist(&target).map_err(|e| Error::FileError {
                message: format!("cannot replace {}: {}", target.display(), e.error),
            })?;
            replaced.push(target);
        }
        Ok(SelfUpdate::Updated {
            from: current,
            to: latest,
            replaced,
        })
    }

    async fn fetch_bytes(&self, tag: &str, asset: &str) -> Result<Vec<u8>, Error> {
        let url = format!("{}/download/{tag}/{asset}", self.releases_url);
        let response = self
            .client
            .get(&url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(Error::network(&format!("cannot download {asset}")))?;
        let bytes = response
            .bytes()
            .await
            .map_err(Error::network(&format!("cannot download {asset}")))?;
        Ok(bytes.to_vec())
    }

    async fn fetch_text(&self, tag: &str, asset: &str) -> Result<String, Error> {
        let bytes = self.fetch_bytes(tag, asset).await?;
        String::from_utf8(bytes).map_err(Error::network(&format!("cannot read {asset}")))
    }
}

/// Writes `bytes` to an executable temporary file in `dir`.
fn stage(dir: &Path, name: &str, bytes: &[u8]) -> Result<tempfile::NamedTempFile, Error> {
    let context = format!("cannot write the new {name} into {}", dir.display());
    let mut file = tempfile::Builder::new()
        .prefix(&format!(".{name}.update-"))
        .tempfile_in(dir)
        .map_err(Error::file(&context))?;
    file.write_all(bytes).map_err(Error::file(&context))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o755))
            .map_err(Error::file(&context))?;
    }
    Ok(file)
}

/// Parses `sha256sum` output: `<hex>  <name>`, or `<hex> *<name>` in binary mode.
fn parse_checksums(text: &str) -> HashMap<&str, &str> {
    text.lines()
        .filter_map(|line| {
            let (hash, name) = line.trim().split_once(char::is_whitespace)?;
            let name = name.trim_start();
            let name = name.strip_prefix('*').unwrap_or(name);
            (!name.is_empty()).then_some((name, hash))
        })
        .collect()
}

/// Whether version `latest` is newer than `current`, comparing dot-separated
/// numbers. Versions that do not parse are only "newer" when they differ.
fn is_newer(latest: &str, current: &str) -> bool {
    let parse = |v: &str| -> Option<Vec<u64>> { v.split('.').map(|p| p.parse().ok()).collect() };
    match (parse(latest), parse(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => latest != current,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use tempfile::TempDir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn sha256(bytes: &[u8]) -> String {
        crate::checksum::sha256_hex(Sha256::new_with_prefix(bytes))
    }

    /// A release `tag` whose `releases/latest` redirect points at it, serving
    /// the given assets and a `SHA256SUMS` listing `sums`.
    async fn release(tag: &str, assets: &[(&str, &[u8])], sums: &str) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("HEAD"))
            .and(path("/releases/latest"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("Location", format!("{}/releases/tag/{tag}", server.uri())),
            )
            .mount(&server)
            .await;
        Mock::given(method("HEAD"))
            .and(path(format!("/releases/tag/{tag}")))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/releases/download/{tag}/SHA256SUMS")))
            .respond_with(ResponseTemplate::new(200).set_body_string(sums))
            .mount(&server)
            .await;
        for (name, body) in assets {
            Mock::given(method("GET"))
                .and(path(format!("/releases/download/{tag}/{name}")))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
                .mount(&server)
                .await;
        }
        server
    }

    fn install(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("old {name}")).unwrap();
        path
    }

    #[test]
    fn platform_suffix_matches_installer_assets() {
        assert_eq!(platform_suffix("macos", "aarch64"), Some("darwin-arm64"));
        assert_eq!(platform_suffix("macos", "x86_64"), Some("darwin-x64"));
        assert_eq!(platform_suffix("linux", "aarch64"), Some("linux-arm64"));
        assert_eq!(platform_suffix("linux", "x86_64"), Some("linux-x64"));
        assert_eq!(platform_suffix("windows", "x86_64"), None);
        assert_eq!(platform_suffix("linux", "riscv64"), None);
    }

    #[test]
    fn parses_sha256sum_output() {
        let sums = parse_checksums("aaa  zb-linux-x64\nbbb *zbx-linux-x64\n\nmalformed\n");
        assert_eq!(sums.get("zb-linux-x64"), Some(&"aaa"));
        assert_eq!(sums.get("zbx-linux-x64"), Some(&"bbb"));
        assert_eq!(sums.len(), 2);
    }

    #[test]
    fn compares_versions_numerically() {
        assert!(is_newer("0.4.10", "0.4.9"));
        assert!(is_newer("0.5.0", "0.4.2"));
        assert!(!is_newer("0.4.2", "0.4.2"));
        assert!(!is_newer("0.4.2", "0.5.0"));
    }

    #[test]
    fn detects_homebrew_cellar() {
        assert!(installed_by_homebrew(Path::new(
            "/opt/homebrew/Cellar/zerobrew/0.4.2/bin/zb"
        )));
        assert!(!installed_by_homebrew(Path::new("/home/me/.local/bin/zb")));
    }

    #[tokio::test]
    async fn replaces_zb_and_installed_siblings() {
        let (zb, zbx) = (b"new zb".as_slice(), b"new zbx".as_slice());
        let sums = format!(
            "{}  zb-linux-x64\n{}  zbx-linux-x64\n{}  zb-brew-linux-x64\n",
            sha256(zb),
            sha256(zbx),
            sha256(b"new zb-brew")
        );
        let server = release(
            "v0.5.0",
            &[("zb-linux-x64", zb), ("zbx-linux-x64", zbx)],
            &sums,
        )
        .await;
        let dir = TempDir::new().unwrap();
        let exe = install(dir.path(), "zb");
        let zbx_path = install(dir.path(), "zbx");

        let updater = SelfUpdater::new(format!("{}/releases", server.uri()));
        let outcome = updater
            .update(&exe, "0.4.2", "linux", "x86_64")
            .await
            .unwrap();

        assert_eq!(
            outcome,
            SelfUpdate::Updated {
                from: "0.4.2".into(),
                to: "0.5.0".into(),
                replaced: vec![exe.clone(), zbx_path.clone()],
            }
        );
        assert_eq!(fs::read(&exe).unwrap(), zb);
        assert_eq!(fs::read(&zbx_path).unwrap(), zbx);
        // zb-brew was not installed, so it is not added.
        assert!(!dir.path().join("zb-brew").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&exe).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        // No temporary files are left behind.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[tokio::test]
    async fn leaves_binaries_alone_when_up_to_date() {
        let server = release("v0.4.2", &[], "").await;
        let dir = TempDir::new().unwrap();
        let exe = install(dir.path(), "zb");

        let updater = SelfUpdater::new(format!("{}/releases", server.uri()));
        let outcome = updater
            .update(&exe, "0.4.2", "linux", "x86_64")
            .await
            .unwrap();

        assert_eq!(
            outcome,
            SelfUpdate::UpToDate {
                current: "0.4.2".into(),
                latest: "0.4.2".into()
            }
        );
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old zb");
    }

    #[tokio::test]
    async fn replaces_nothing_when_a_checksum_does_not_match() {
        let (zb, zbx) = (b"new zb".as_slice(), b"new zbx".as_slice());
        // zb's checksum matches; zbx's download does not.
        let sums = format!(
            "{}  zb-linux-x64\n{}  zbx-linux-x64\n",
            sha256(zb),
            sha256(b"something else")
        );
        let server = release(
            "v0.5.0",
            &[("zb-linux-x64", zb), ("zbx-linux-x64", zbx)],
            &sums,
        )
        .await;
        let dir = TempDir::new().unwrap();
        let exe = install(dir.path(), "zb");
        let zbx_path = install(dir.path(), "zbx");

        let updater = SelfUpdater::new(format!("{}/releases", server.uri()));
        let err = updater
            .update(&exe, "0.4.2", "linux", "x86_64")
            .await
            .unwrap_err();

        assert!(matches!(err, Error::ChecksumMismatch { .. }));
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old zb");
        assert_eq!(fs::read_to_string(&zbx_path).unwrap(), "old zbx");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
