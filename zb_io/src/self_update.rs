//! Updating zerobrew's own binaries from its GitHub Releases.
//!
//! This follows the standalone installer: the same release assets, picked by
//! OS and architecture, and every download is checked against the release's
//! `SHA256SUMS`, and the new `zb` has to run, before anything on disk is
//! replaced.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use zb_core::Error;

use tempfile::TempPath;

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
    /// release when it is newer than `current_version`. Nothing is replaced
    /// when either version cannot be parsed.
    ///
    /// All downloads are verified, and the new `zb` must run `--version`,
    /// before any file is replaced. Each file is written next to its target
    /// and renamed over it, so a running binary is never modified in place.
    /// `zb` is renamed last: if the run stops halfway, `zb` still reports the
    /// old version and running `zb self-update` again finishes the job.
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
        match is_newer(&latest, &current) {
            Some(true) => {}
            Some(false) => return Ok(SelfUpdate::UpToDate { current, latest }),
            None => {
                return Err(Error::ExecutionError {
                    message: format!(
                        "cannot compare zb {current} with the latest release {latest}; \
                         nothing was replaced"
                    ),
                });
            }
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
            staged.push((name, stage(dir, name, &bytes)?, target));
        }

        // A release build can need a newer system than the one it lands on
        // (glibc, for example), so make sure it runs before swapping it in.
        let new_zb = staged
            .iter()
            .find(|(name, ..)| *name == "zb")
            .map(|(_, file, _)| file.to_path_buf())
            .expect("zb is always staged");
        check_runs(new_zb).await?;

        // Swap zb last, so an interrupted run is finished by the next one.
        staged.sort_by_key(|(name, ..)| *name == "zb");
        let mut replaced = Vec::new();
        for (_, file, target) in staged {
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

/// Rewrites the man pages of a standalone install with those of `zb`, as
/// the installer writes them, and returns their directory.
///
/// The installer puts them in `share/man/man1` beside the `bin` directory
/// holding `zb`. Nothing is done, and `None` returned, when no `zb.1` is
/// there. The old pages are only removed once `zb man` has written the new
/// ones.
pub fn refresh_man_pages(zb: &Path) -> Result<Option<PathBuf>, Error> {
    let Some(man_dir) = zb
        .parent()
        .and_then(Path::parent)
        .map(|root| root.join("share").join("man").join("man1"))
    else {
        return Ok(None);
    };
    if !man_dir.join("zb.1").is_file() {
        return Ok(None);
    }

    let context = format!("cannot update the man pages in {}", man_dir.display());
    let generated = tempfile::tempdir().map_err(Error::file(&context))?;
    let output = output_of(
        zb,
        [
            OsStr::new("man"),
            OsStr::new("--out-dir"),
            generated.path().as_os_str(),
        ],
    )
    .map_err(Error::exec(&context))?;
    if !output.status.success() || !generated.path().join("zb.1").is_file() {
        return Err(Error::ExecutionError {
            message: format!(
                "{context}: `zb man` failed ({}): {}",
                output.status,
                first_line(&output.stderr)
            ),
        });
    }

    // Remove the pages of the old version, as the installer does.
    for entry in fs::read_dir(&man_dir).map_err(Error::file(&context))? {
        let entry = entry.map_err(Error::file(&context))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == "zb.1" || (name.starts_with("zb-") && name.ends_with(".1")) {
            fs::remove_file(entry.path()).map_err(Error::file(&context))?;
        }
    }
    for entry in fs::read_dir(generated.path()).map_err(Error::file(&context))? {
        let path = entry.map_err(Error::file(&context))?.path();
        if let Some(name) = path
            .file_name()
            .filter(|_| path.extension() == Some(OsStr::new("1")))
        {
            fs::copy(&path, man_dir.join(name)).map_err(Error::file(&context))?;
        }
    }
    Ok(Some(man_dir))
}

/// Runs the staged `zb --version`, failing when it cannot start or exits
/// with an error.
async fn check_runs(zb: PathBuf) -> Result<(), Error> {
    let context = "the new zb does not run on this system; nothing was replaced";
    let output = tokio::task::spawn_blocking(move || output_of(&zb, ["--version"]))
        .await
        .map_err(Error::exec(context))?
        .map_err(Error::exec(context))?;
    if output.status.success() {
        return Ok(());
    }
    Err(Error::ExecutionError {
        message: format!(
            "{context} ({}): {}",
            output.status,
            first_line(&output.stderr)
        ),
    })
}

/// The first non-empty line of a command's error output.
fn first_line(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// Runs `program` and collects its output. A file that was just written can
/// briefly be "busy" on Linux while another thread's fork still holds the
/// write handle, so that error is retried a few times.
fn output_of<I, S>(program: &Path, args: I) -> io::Result<Output>
where
    I: IntoIterator<Item = S> + Clone,
    S: AsRef<OsStr>,
{
    let mut attempts = 0;
    loop {
        match Command::new(program).args(args.clone()).output() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 10 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

/// Writes `bytes` to an executable temporary file in `dir`, closed so it can
/// be run.
fn stage(dir: &Path, name: &str, bytes: &[u8]) -> Result<TempPath, Error> {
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
    Ok(file.into_temp_path())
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

/// Whether version `latest` is newer than `current`, or `None` when either
/// does not parse.
///
/// The dot-separated numbers are compared, as semver orders versions: build
/// metadata (`0.4.0+dev`) is ignored, and a pre-release (`0.5.0-dev`) comes
/// before the release with the same numbers.
fn is_newer(latest: &str, current: &str) -> Option<bool> {
    let (latest, latest_pre) = parse_version(latest)?;
    let (current, current_pre) = parse_version(current)?;
    Some(match latest.cmp(&current) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => current_pre && !latest_pre,
    })
}

/// Splits a version into its numbers and whether it is a pre-release.
fn parse_version(version: &str) -> Option<(Vec<u64>, bool)> {
    let version = version.split_once('+').map_or(version, |(v, _)| v);
    let (numbers, pre_release) = match version.split_once('-') {
        Some((numbers, _)) => (numbers, true),
        None => (version, false),
    };
    let numbers = numbers
        .split('.')
        .map(|n| n.parse().ok())
        .collect::<Option<Vec<u64>>>()?;
    Some((numbers, pre_release))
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

    /// A `bin` directory inside a temporary install root.
    fn bin_dir() -> (TempDir, PathBuf) {
        let root = TempDir::new().unwrap();
        let bin = root.path().join("bin");
        fs::create_dir(&bin).unwrap();
        (root, bin)
    }

    fn install(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, format!("old {name}")).unwrap();
        path
    }

    /// A stand-in release binary: a shell script running `body`.
    fn script(body: &str) -> Vec<u8> {
        format!("#!/bin/sh\n{body}\n").into_bytes()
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
        assert_eq!(is_newer("0.4.10", "0.4.9"), Some(true));
        assert_eq!(is_newer("0.5.0", "0.4.2"), Some(true));
        assert_eq!(is_newer("0.4.2", "0.4.2"), Some(false));
        assert_eq!(is_newer("0.4.2", "0.5.0"), Some(false));
    }

    #[test]
    fn compares_dev_and_pre_release_versions() {
        // Build metadata is ignored.
        assert_eq!(is_newer("0.4.0", "0.4.0+dev"), Some(false));
        assert_eq!(is_newer("0.4.1", "0.4.0+dev"), Some(true));
        // A pre-release is older than its release only.
        assert_eq!(is_newer("0.4.2", "0.5.0-dev"), Some(false));
        assert_eq!(is_newer("0.5.0", "0.5.0-dev"), Some(true));
        assert_eq!(is_newer("0.5.0-rc.1", "0.5.0"), Some(false));
        assert_eq!(is_newer("0.5.0-dev+abc", "0.4.2"), Some(true));
    }

    #[test]
    fn does_not_compare_versions_that_do_not_parse() {
        assert_eq!(is_newer("0.5.0", "nightly"), None);
        assert_eq!(is_newer("latest", "0.4.2"), None);
        assert_eq!(is_newer("0.5.0", ""), None);
        assert_eq!(is_newer("0.5.0", "0.4.x"), None);
    }

    #[test]
    fn detects_homebrew_cellar() {
        assert!(installed_by_homebrew(Path::new(
            "/opt/homebrew/Cellar/zerobrew/0.4.2/bin/zb"
        )));
        assert!(!installed_by_homebrew(Path::new("/home/me/.local/bin/zb")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn replaces_zb_and_installed_siblings() {
        let zb = script("echo zb 0.5.0");
        let (zb, zbx) = (zb.as_slice(), b"new zbx".as_slice());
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
        let (_root, dir) = bin_dir();
        let exe = install(&dir, "zb");
        let zbx_path = install(&dir, "zbx");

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
                // zb is swapped last.
                replaced: vec![zbx_path.clone(), exe.clone()],
            }
        );
        assert_eq!(fs::read(&exe).unwrap(), zb);
        assert_eq!(fs::read(&zbx_path).unwrap(), zbx);
        // zb-brew was not installed, so it is not added.
        assert!(!dir.join("zb-brew").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&exe).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        // No temporary files are left behind.
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }

    #[tokio::test]
    async fn leaves_binaries_alone_when_up_to_date() {
        let server = release("v0.4.2", &[], "").await;
        let (_root, dir) = bin_dir();
        let exe = install(&dir, "zb");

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
    async fn keeps_dev_builds_of_the_latest_release_or_newer() {
        for (tag, current) in [("v0.4.0", "0.4.0+dev"), ("v0.4.2", "0.5.0-dev")] {
            let server = release(tag, &[], "").await;
            let (_root, dir) = bin_dir();
            let exe = install(&dir, "zb");

            let updater = SelfUpdater::new(format!("{}/releases", server.uri()));
            let outcome = updater
                .update(&exe, current, "linux", "x86_64")
                .await
                .unwrap();

            assert_eq!(
                outcome,
                SelfUpdate::UpToDate {
                    current: current.into(),
                    latest: tag.trim_start_matches('v').into()
                }
            );
            assert_eq!(fs::read_to_string(&exe).unwrap(), "old zb");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        }
    }

    #[tokio::test]
    async fn replaces_nothing_when_a_version_does_not_parse() {
        let server = release("v0.5.0", &[], "").await;
        let (_root, dir) = bin_dir();
        let exe = install(&dir, "zb");

        let updater = SelfUpdater::new(format!("{}/releases", server.uri()));
        let err = updater
            .update(&exe, "nightly", "linux", "x86_64")
            .await
            .unwrap_err();

        assert!(
            matches!(&err, Error::ExecutionError { message } if message.contains("cannot compare")),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old zb");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn replaces_nothing_when_the_new_zb_does_not_run() {
        let zb = script("echo 'GLIBC_2.34 not found' >&2; exit 1");
        let (zb, zbx) = (zb.as_slice(), b"new zbx".as_slice());
        let sums = format!(
            "{}  zb-linux-x64\n{}  zbx-linux-x64\n",
            sha256(zb),
            sha256(zbx)
        );
        let server = release(
            "v0.5.0",
            &[("zb-linux-x64", zb), ("zbx-linux-x64", zbx)],
            &sums,
        )
        .await;
        let (_root, dir) = bin_dir();
        let exe = install(&dir, "zb");
        let zbx_path = install(&dir, "zbx");

        let updater = SelfUpdater::new(format!("{}/releases", server.uri()));
        let err = updater
            .update(&exe, "0.4.2", "linux", "x86_64")
            .await
            .unwrap_err();

        assert!(
            matches!(&err, Error::ExecutionError { message } if message.contains("GLIBC_2.34")),
            "{err}"
        );
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old zb");
        assert_eq!(fs::read_to_string(&zbx_path).unwrap(), "old zbx");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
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
        let (_root, dir) = bin_dir();
        let exe = install(&dir, "zb");
        let zbx_path = install(&dir, "zbx");

        let updater = SelfUpdater::new(format!("{}/releases", server.uri()));
        let err = updater
            .update(&exe, "0.4.2", "linux", "x86_64")
            .await
            .unwrap_err();

        assert!(matches!(err, Error::ChecksumMismatch { .. }));
        assert_eq!(fs::read_to_string(&exe).unwrap(), "old zb");
        assert_eq!(fs::read_to_string(&zbx_path).unwrap(), "old zbx");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    }

    /// A `zb` in `bin` whose `zb man --out-dir DIR` runs `body` with DIR in
    /// `$3`, and `share/man/man1` holding the given pages.
    #[cfg(unix)]
    fn install_with_man_pages(body: &str, pages: &[&str]) -> (TempDir, PathBuf, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let (root, bin) = bin_dir();
        let zb = bin.join("zb");
        fs::write(&zb, script(body)).unwrap();
        fs::set_permissions(&zb, fs::Permissions::from_mode(0o755)).unwrap();
        let man_dir = root.path().join("share/man/man1");
        if !pages.is_empty() {
            fs::create_dir_all(&man_dir).unwrap();
        }
        for page in pages {
            fs::write(man_dir.join(page), "old").unwrap();
        }
        (root, zb, man_dir)
    }

    #[cfg(unix)]
    #[test]
    fn refreshes_installed_man_pages() {
        let (_root, zb, man_dir) = install_with_man_pages(
            r#"printf new > "$3/zb.1"; printf new > "$3/zb-install.1""#,
            &["zb.1", "zb-removed.1", "other.1"],
        );

        assert_eq!(refresh_man_pages(&zb).unwrap(), Some(man_dir.clone()));

        assert_eq!(fs::read_to_string(man_dir.join("zb.1")).unwrap(), "new");
        assert_eq!(
            fs::read_to_string(man_dir.join("zb-install.1")).unwrap(),
            "new"
        );
        // Pages of the old version go; pages of other tools stay.
        assert!(!man_dir.join("zb-removed.1").exists());
        assert_eq!(fs::read_to_string(man_dir.join("other.1")).unwrap(), "old");
    }

    #[cfg(unix)]
    #[test]
    fn leaves_man_pages_alone_when_none_are_installed() {
        let (root, zb, _) = install_with_man_pages("exit 1", &[]);

        assert_eq!(refresh_man_pages(&zb).unwrap(), None);
        assert!(!root.path().join("share").exists());
    }

    #[cfg(unix)]
    #[test]
    fn keeps_old_man_pages_when_zb_man_fails() {
        let (_root, zb, man_dir) =
            install_with_man_pages("echo broken >&2; exit 1", &["zb.1", "zb-install.1"]);

        let err = refresh_man_pages(&zb).unwrap_err();

        assert!(err.to_string().contains("broken"), "{err}");
        assert_eq!(fs::read_to_string(man_dir.join("zb.1")).unwrap(), "old");
        assert_eq!(
            fs::read_to_string(man_dir.join("zb-install.1")).unwrap(),
            "old"
        );
    }
}
