use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::fs;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::Command;
use zb_core::{BuildPlan, Error};

use super::environment::build_env;
use super::source::download_and_extract_source;

const SHIM_RUBY: &str = include_str!("shim.rb");

pub struct BuildExecutor {
    prefix: PathBuf,
    work_root: PathBuf,
}

impl BuildExecutor {
    pub fn new(prefix: PathBuf) -> Self {
        let work_root = prefix.join("tmp").join("build");
        Self { prefix, work_root }
    }

    pub async fn execute(
        &self,
        plan: &BuildPlan,
        formula_rb_path: &Path,
        installed_deps: &HashMap<String, DepInfo>,
    ) -> Result<(), Error> {
        let work_dir = self.work_root.join(&plan.formula_name);
        self.prepare_work_dir(&work_dir).await?;

        let source_root = download_and_extract_source(
            &plan.formula_name,
            &plan.source_url,
            plan.source_checksum.as_deref(),
            &work_dir,
            plan.nounzip,
        )
        .await?;

        let shim_path = work_dir.join("zerobrew_shim.rb");
        fs::write(&shim_path, SHIM_RUBY)
            .await
            .map_err(Error::file("failed to write ruby shim"))?;

        fs::create_dir_all(&plan.cellar_path)
            .await
            .map_err(Error::file("failed to create cellar directory"))?;

        let mut env = build_env(plan, &self.prefix);
        env.insert(
            "ZEROBREW_FORMULA_FILE".into(),
            formula_rb_path.display().to_string(),
        );

        let deps_json = serde_json::to_string(installed_deps).unwrap_or_else(|_| "{}".into());
        env.insert("ZEROBREW_INSTALLED_DEPS".into(), deps_json);

        let ruby = find_ruby().await?;
        run_build(&ruby, &shim_path, &source_root, &env).await?;

        self.cleanup_work_dir(&work_dir).await;
        Ok(())
    }

    async fn prepare_work_dir(&self, work_dir: &Path) -> Result<(), Error> {
        if work_dir.exists() {
            let _ = fs::remove_dir_all(work_dir).await;
        }
        fs::create_dir_all(work_dir)
            .await
            .map_err(Error::file("failed to create work directory"))
    }

    async fn cleanup_work_dir(&self, work_dir: &Path) {
        let _ = fs::remove_dir_all(work_dir).await;
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DepInfo {
    pub cellar_path: String,
}

async fn find_ruby() -> Result<PathBuf, Error> {
    for candidate in ["ruby", "/usr/bin/ruby"] {
        let result = Command::new(candidate).arg("--version").output().await;

        if let Ok(output) = result
            && output.status.success()
        {
            return Ok(PathBuf::from(candidate));
        }
    }

    Err(Error::ExecutionError {
        message: "ruby not found — required for building from source".into(),
    })
}

async fn run_build(
    ruby: &Path,
    shim_path: &Path,
    source_root: &Path,
    env: &HashMap<String, String>,
) -> Result<(), Error> {
    let mut child = Command::new(ruby)
        .arg(shim_path)
        .current_dir(source_root)
        .envs(env)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(Error::exec("failed to execute ruby shim"))?;

    let stdout = child.stdout.take().ok_or_else(|| Error::ExecutionError {
        message: "failed to capture ruby shim stdout".to_string(),
    })?;
    let stderr = child.stderr.take().ok_or_else(|| Error::ExecutionError {
        message: "failed to capture ruby shim stderr".to_string(),
    })?;

    let stdout_task = tokio::spawn(stream_output_and_capture_tail(stdout, false));
    let stderr_task = tokio::spawn(stream_output_and_capture_tail(stderr, true));

    let status = child
        .wait()
        .await
        .map_err(Error::exec("failed waiting for ruby shim"))?;

    let stdout_tail = stdout_task
        .await
        .map_err(Error::exec("failed to join stdout task"))?
        .map_err(Error::exec("failed reading stdout"))?;
    let stderr_tail = stderr_task
        .await
        .map_err(Error::exec("failed to join stderr task"))?
        .map_err(Error::exec("failed reading stderr"))?;

    if !status.success() {
        let mut msg = format!("source build failed (exit code: {:?})", status.code());
        let tail = if !stderr_tail.is_empty() {
            stderr_tail
        } else {
            stdout_tail
        };
        if !tail.is_empty() {
            msg.push('\n');
            msg.push_str(&tail.join("\n"));
        }
        return Err(Error::ExecutionError { message: msg });
    }

    Ok(())
}

async fn stream_output_and_capture_tail<R>(
    reader: R,
    stderr: bool,
) -> Result<Vec<String>, std::io::Error>
where
    R: AsyncRead + Unpin,
{
    const TAIL_LINES: usize = 40;
    let mut tail = VecDeque::with_capacity(TAIL_LINES);
    let mut lines = BufReader::new(reader).lines();

    while let Some(line) = lines.next_line().await? {
        if stderr {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }

        if tail.len() == TAIL_LINES {
            tail.pop_front();
        }
        tail.push_back(line);
    }

    Ok(tail.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn run_build_supports_mv_in_formula_install() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(source_root.join("themes")).unwrap();
        std::fs::write(source_root.join("themes/default.omp.json"), "{}").unwrap();

        let shim_path = tmp.path().join("shim.rb");
        std::fs::write(&shim_path, SHIM_RUBY).unwrap();

        let formula_path = tmp.path().join("foo.rb");
        std::fs::write(
            &formula_path,
            r#"
class Foo < Formula
  def install
    mv "themes", prefix
  end
end
"#,
        )
        .unwrap();

        let prefix = tmp.path().join("prefix");
        let cellar = prefix.join("Cellar");
        std::fs::create_dir_all(&cellar).unwrap();

        let mut env = HashMap::new();
        env.insert("ZEROBREW_PREFIX".to_string(), prefix.display().to_string());
        env.insert("ZEROBREW_CELLAR".to_string(), cellar.display().to_string());
        env.insert("ZEROBREW_FORMULA_NAME".to_string(), "foo".to_string());
        env.insert("ZEROBREW_FORMULA_VERSION".to_string(), "1.0.0".to_string());
        env.insert(
            "ZEROBREW_FORMULA_FILE".to_string(),
            formula_path.display().to_string(),
        );
        env.insert("ZEROBREW_INSTALLED_DEPS".to_string(), "{}".to_string());

        run_build(&ruby, &shim_path, &source_root, &env)
            .await
            .unwrap();

        assert!(
            prefix
                .join("Cellar")
                .join("foo")
                .join("1.0.0")
                .join("themes")
                .join("default.omp.json")
                .exists()
        );
    }

    #[tokio::test]
    async fn run_build_includes_stderr_tail_in_error() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let shim_path = tmp.path().join("shim.rb");
        std::fs::write(&shim_path, SHIM_RUBY).unwrap();

        let formula_path = tmp.path().join("foo.rb");
        std::fs::write(
            &formula_path,
            r#"
class Foo < Formula
  def install
    system "sh", "-c", "echo boom-from-stderr 1>&2; exit 7"
  end
end
"#,
        )
        .unwrap();

        let prefix = tmp.path().join("prefix");
        let cellar = prefix.join("Cellar");
        std::fs::create_dir_all(&cellar).unwrap();

        let mut env = HashMap::new();
        env.insert("ZEROBREW_PREFIX".to_string(), prefix.display().to_string());
        env.insert("ZEROBREW_CELLAR".to_string(), cellar.display().to_string());
        env.insert("ZEROBREW_FORMULA_NAME".to_string(), "foo".to_string());
        env.insert("ZEROBREW_FORMULA_VERSION".to_string(), "1.0.0".to_string());
        env.insert(
            "ZEROBREW_FORMULA_FILE".to_string(),
            formula_path.display().to_string(),
        );
        env.insert("ZEROBREW_INSTALLED_DEPS".to_string(), "{}".to_string());

        let err = run_build(&ruby, &shim_path, &source_root, &env)
            .await
            .unwrap_err();

        let message = err.to_string();
        assert!(message.contains("source build failed"));
        assert!(message.contains("boom-from-stderr"));
    }

    fn sha256_hex_file(path: &Path) -> String {
        use sha2::{Digest, Sha256};
        let bytes = std::fs::read(path).unwrap();
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hasher
            .finalize()
            .iter()
            .fold(String::with_capacity(64), |mut s, b| {
                use std::fmt::Write;
                let _ = write!(s, "{b:02x}");
                s
            })
    }

    fn file_url(path: &Path) -> String {
        format!("file://{}", path.canonicalize().unwrap().display())
    }

    async fn run_shim_formula(
        ruby: &Path,
        source_root: &Path,
        prefix: &Path,
        formula_rb: &str,
    ) -> Result<(), Error> {
        let tmp = source_root.parent().unwrap();
        let shim_path = tmp.join("shim.rb");
        std::fs::write(&shim_path, SHIM_RUBY).unwrap();

        let formula_path = tmp.join("formula.rb");
        std::fs::write(&formula_path, formula_rb).unwrap();

        let cellar = prefix.join("Cellar");
        std::fs::create_dir_all(&cellar).unwrap();

        let mut env = HashMap::new();
        env.insert("ZEROBREW_PREFIX".to_string(), prefix.display().to_string());
        env.insert("ZEROBREW_CELLAR".to_string(), cellar.display().to_string());
        env.insert("ZEROBREW_FORMULA_NAME".to_string(), "foo".to_string());
        env.insert("ZEROBREW_FORMULA_VERSION".to_string(), "1.0.0".to_string());
        env.insert(
            "ZEROBREW_FORMULA_FILE".to_string(),
            formula_path.display().to_string(),
        );
        env.insert("ZEROBREW_INSTALLED_DEPS".to_string(), "{}".to_string());

        run_build(ruby, &shim_path, source_root, &env).await
    }

    #[tokio::test]
    async fn run_build_rejects_resource_checksum_mismatch() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let resource_dir = tmp.path().join("resource_content");
        std::fs::create_dir_all(&resource_dir).unwrap();
        std::fs::write(resource_dir.join("file.txt"), "resource-bytes").unwrap();

        let archive = tmp.path().join("resource.tar.gz");
        std::process::Command::new("tar")
            .args([
                "czf",
                archive.to_str().unwrap(),
                "-C",
                tmp.path().to_str().unwrap(),
                "resource_content",
            ])
            .status()
            .unwrap()
            .success()
            .then_some(())
            .expect("tar failed to create resource archive");

        let resource_url = file_url(&archive);
        let formula = format!(
            r#"
class Foo < Formula
  resource "dep" do
    url "{resource_url}"
    sha256 "0000000000000000000000000000000000000000000000000000000000000000"
  end

  def install
    resource("dep").stage do |_r|
      File.write(prefix + "done", "ok")
    end
  end
end
"#
        );

        let prefix = tmp.path().join("prefix");
        let err = run_shim_formula(&ruby, &source_root, &prefix, &formula)
            .await
            .unwrap_err();

        assert!(err.to_string().contains("checksum mismatch"));
    }

    #[tokio::test]
    async fn run_build_accepts_matching_resource_checksum() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let resource_dir = tmp.path().join("resource_content");
        std::fs::create_dir_all(&resource_dir).unwrap();
        std::fs::write(resource_dir.join("file.txt"), "resource-bytes").unwrap();

        let archive = tmp.path().join("resource.tar.gz");
        std::process::Command::new("tar")
            .args([
                "czf",
                archive.to_str().unwrap(),
                "-C",
                tmp.path().to_str().unwrap(),
                "resource_content",
            ])
            .status()
            .unwrap()
            .success()
            .then_some(())
            .expect("tar failed to create resource archive");

        let resource_url = file_url(&archive);
        let resource_sha = sha256_hex_file(&archive);
        let formula = format!(
            r#"
class Foo < Formula
  resource "dep" do
    url "{resource_url}"
    sha256 "{resource_sha}"
  end

  def install
    resource("dep").stage do |_r|
      File.write(prefix + "done", "ok")
    end
  end
end
"#
        );

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, &formula)
            .await
            .unwrap();

        assert!(
            prefix
                .join("Cellar")
                .join("foo")
                .join("1.0.0")
                .join("done")
                .exists()
        );
    }

    #[tokio::test]
    async fn run_build_rejects_patch_checksum_mismatch() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();
        std::fs::write(source_root.join("hello.txt"), "hello\n").unwrap();

        let patch = tmp.path().join("change.patch");
        std::fs::write(
            &patch,
            "--- a/hello.txt\n+++ b/hello.txt\n@@ -1 +1 @@\n-hello\n+world\n",
        )
        .unwrap();

        let patch_url = file_url(&patch);
        let formula = format!(
            r#"
class Foo < Formula
  patch :p0 do
    url "{patch_url}"
    sha256 "0000000000000000000000000000000000000000000000000000000000000000"
  end

  def install
    File.write(prefix + "done", File.read("hello.txt"))
  end
end
"#
        );

        let prefix = tmp.path().join("prefix");
        let err = run_shim_formula(&ruby, &source_root, &prefix, &formula)
            .await
            .unwrap_err();

        assert!(err.to_string().contains("checksum mismatch"));
    }

    #[tokio::test]
    async fn run_build_supports_class_level_build_options_and_cd() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();
        std::fs::write(source_root.join("main.go"), "package main\n").unwrap();

        // Mirrors https://github.com/xo/homebrew-xo/blob/master/Formula/usql.rb
        let formula = r#"
$tags = %w(most)

class Foo < Formula
  option "with-odbc", "Build with ODBC support"

  if build.with? "odbc" then
    $tags << "odbc"
    depends_on "unixodbc"
  end

  $tags << "no-extra" if build.without? "extra"

  def install
    (buildpath/"src/example.com/foo").install buildpath.children
    cd "src/example.com/foo" do
      File.write(prefix + "tags", $tags.join(" "))
      raise "source not installed" unless File.exist?("main.go")
      File.write(prefix + "cwd", Dir.pwd)
    end
    File.write(prefix + "after", Dir.pwd)
  end
end
"#;

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        let keg = prefix.join("Cellar").join("foo").join("1.0.0");
        assert_eq!(
            std::fs::read_to_string(keg.join("tags")).unwrap(),
            "most no-extra"
        );
        let cwd = std::fs::read_to_string(keg.join("cwd")).unwrap();
        assert!(cwd.ends_with("src/example.com/foo"), "cwd: {cwd}");
        let after = std::fs::read_to_string(keg.join("after")).unwrap();
        assert!(!after.ends_with("src/example.com/foo"), "after: {after}");
    }

    #[tokio::test]
    async fn run_build_with_env_applies_symbol_key_and_pathname_then_restores() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let formula = r#"
class Foo < Formula
  def install
    before = ENV["HOME"]
    seen = with_env(HOME: buildpath) { ENV["HOME"] }
    raise "HOME not set from Pathname" unless seen == buildpath.to_s
    raise "HOME not restored" unless ENV["HOME"] == before

    positional = with_env({ "ZB_WITH_ENV_POS" => "from-hash" }) { ENV["ZB_WITH_ENV_POS"] }
    raise "positional hash not applied" unless positional == "from-hash"
    raise "positional hash not removed" unless ENV["ZB_WITH_ENV_POS"].nil?

    File.write(prefix + "ok", "ok")
  end
end
"#;

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        let ok = prefix.join("Cellar").join("foo").join("1.0.0").join("ok");
        assert_eq!(std::fs::read_to_string(ok).unwrap(), "ok");
    }

    #[tokio::test]
    async fn run_build_with_env_unsets_nil_and_restores_after_raise() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let formula = r#"
class Foo < Formula
  def install
    ENV["ZB_WITH_ENV_NIL"] = "original"
    ENV["ZB_WITH_ENV_FALSE"] = "original"

    begin
      with_env(ZB_WITH_ENV_NIL: nil, ZB_WITH_ENV_FALSE: false) do
        File.write(prefix + "nil-inside", ENV["ZB_WITH_ENV_NIL"].nil? ? "unset" : "set")
        File.write(prefix + "false-inside", ENV["ZB_WITH_ENV_FALSE"].to_s)
        raise "boom"
      end
    rescue RuntimeError => e
      raise "unexpected error" unless e.message == "boom"
    end

    File.write(prefix + "nil-after", ENV["ZB_WITH_ENV_NIL"].to_s)
    File.write(prefix + "false-after", ENV["ZB_WITH_ENV_FALSE"].to_s)
  end
end
"#;

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        let keg = prefix.join("Cellar").join("foo").join("1.0.0");
        assert_eq!(
            std::fs::read_to_string(keg.join("nil-inside")).unwrap(),
            "unset"
        );
        assert_eq!(
            std::fs::read_to_string(keg.join("false-inside")).unwrap(),
            "false"
        );
        assert_eq!(
            std::fs::read_to_string(keg.join("nil-after")).unwrap(),
            "original"
        );
        assert_eq!(
            std::fs::read_to_string(keg.join("false-after")).unwrap(),
            "original"
        );
    }

    #[tokio::test]
    async fn run_build_with_env_restores_scoped_key_and_keeps_other_env_edits() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let formula = r#"
class Foo < Formula
  def install
    ENV["ZB_SCOPED"] = "before"
    ENV["ZB_OTHER"] = "keep"

    with_env(ZB_SCOPED: "temp") do
      ENV.append("ZB_SCOPED", "more")
      ENV.append_path("ZB_OTHER", "/opt/zb-extra")
      File.write(prefix + "scoped-inside", ENV["ZB_SCOPED"])
      File.write(prefix + "other-inside", ENV["ZB_OTHER"])
    end

    File.write(prefix + "scoped-after", ENV["ZB_SCOPED"])
    File.write(prefix + "other-after", ENV["ZB_OTHER"])
  end
end
"#;

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        let keg = prefix.join("Cellar").join("foo").join("1.0.0");
        // The scoped key saw the with_env value plus the append...
        assert_eq!(
            std::fs::read_to_string(keg.join("scoped-inside")).unwrap(),
            "temp more"
        );
        // ...but ensure restored it to the pre-call value.
        assert_eq!(
            std::fs::read_to_string(keg.join("scoped-after")).unwrap(),
            "before"
        );
        // Keys not in the hash keep edits made inside the block.
        assert_eq!(
            std::fs::read_to_string(keg.join("other-inside")).unwrap(),
            "keep:/opt/zb-extra"
        );
        assert_eq!(
            std::fs::read_to_string(keg.join("other-after")).unwrap(),
            "keep:/opt/zb-extra"
        );
    }

    /// Installs a fake "executable" (a /bin/sh script) into bin/ that echoes
    /// back its argv and $SHELL, then reads stdin to EOF.
    const FAKE_COMPLETION_TOOL: &str = r#"
class Foo < Formula
  def install
    FileUtils.mkdir_p(prefix + "bin")
    File.write(prefix + "bin" + "foo", <<~SH)
      #!/bin/sh
      echo "args:$*"
      echo "shell-env:$SHELL"
      cat
    SH
    FileUtils.chmod(0o755, prefix + "bin" + "foo")
    __COMPLETION_CALL__
    File.write(prefix + "installed", "ok")
  end
end
"#;

    async fn run_completions_formula(formula: &str, keg_files: &[&str]) -> tempfile::TempDir {
        let ruby = find_ruby().await.expect("ruby required");
        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        let keg = prefix.join("Cellar").join("foo").join("1.0.0");
        for rel in keg_files {
            assert!(keg.join(rel).exists(), "missing completion file {rel}");
        }
        tmp
    }

    #[tokio::test]
    async fn run_build_generate_completions_writes_all_shells() {
        if find_ruby().await.is_err() {
            return;
        }
        let formula = FAKE_COMPLETION_TOOL.replace(
            "__COMPLETION_CALL__",
            r#"generate_completions_from_executable(bin/"foo", "completions", shells: [:bash, :zsh, :fish])"#,
        );
        let tmp = run_completions_formula(
            &formula,
            &[
                "etc/bash_completion.d/foo",
                "share/zsh/site-functions/_foo",
                "share/fish/vendor_completions.d/foo.fish",
                "installed",
            ],
        )
        .await;

        let keg = tmp.path().join("prefix/Cellar/foo/1.0.0");
        let bash = std::fs::read_to_string(keg.join("etc/bash_completion.d/foo")).unwrap();
        assert!(bash.contains("args:completions bash"), "bash args: {bash}");
        assert!(bash.contains("shell-env:bash"), "bash SHELL env: {bash}");
        let zsh = std::fs::read_to_string(keg.join("share/zsh/site-functions/_foo")).unwrap();
        assert!(zsh.contains("args:completions zsh"), "zsh args: {zsh}");
        let fish =
            std::fs::read_to_string(keg.join("share/fish/vendor_completions.d/foo.fish")).unwrap();
        assert!(fish.contains("args:completions fish"), "fish args: {fish}");
    }

    #[tokio::test]
    async fn run_build_generate_completions_default_shells_and_pwsh() {
        if find_ruby().await.is_err() {
            return;
        }
        // No shells: given -> defaults [:bash, :zsh, :fish].
        let formula = FAKE_COMPLETION_TOOL.replace(
            "__COMPLETION_CALL__",
            r#"generate_completions_from_executable(bin/"foo", "completions")"#,
        );
        run_completions_formula(
            &formula,
            &[
                "etc/bash_completion.d/foo",
                "share/zsh/site-functions/_foo",
                "share/fish/vendor_completions.d/foo.fish",
            ],
        )
        .await;

        // :cobra defaults include pwsh, and the argv parameter is "powershell"
        // while $SHELL stays "pwsh".
        let formula = FAKE_COMPLETION_TOOL.replace(
            "__COMPLETION_CALL__",
            r#"generate_completions_from_executable(bin/"foo", shell_parameter_format: :cobra)"#,
        );
        let tmp = run_completions_formula(
            &formula,
            &[
                "etc/bash_completion.d/foo",
                "share/zsh/site-functions/_foo",
                "share/fish/vendor_completions.d/foo.fish",
                "share/pwsh/completions/_foo.ps1",
            ],
        )
        .await;
        let keg = tmp.path().join("prefix/Cellar/foo/1.0.0");
        let cobra = std::fs::read_to_string(keg.join("etc/bash_completion.d/foo")).unwrap();
        assert!(
            cobra.contains("args:completion bash"),
            "cobra bash args: {cobra}"
        );
        let pwsh = std::fs::read_to_string(keg.join("share/pwsh/completions/_foo.ps1")).unwrap();
        assert!(
            pwsh.contains("args:completion powershell"),
            "cobra pwsh args: {pwsh}"
        );
        assert!(pwsh.contains("shell-env:pwsh"), "pwsh SHELL env: {pwsh}");
    }

    #[tokio::test]
    async fn run_build_generate_completions_shell_parameter_formats() {
        if find_ruby().await.is_err() {
            return;
        }
        let formula = FAKE_COMPLETION_TOOL.replace(
            "__COMPLETION_CALL__",
            r#"
    generate_completions_from_executable(bin/"foo", shell_parameter_format: :arg, shells: [:bash], base_name: "arged")
    generate_completions_from_executable(bin/"foo", shell_parameter_format: :flag, shells: [:zsh], base_name: "flagged")
    generate_completions_from_executable(bin/"foo", shell_parameter_format: "--selected-shell=", shells: [:pwsh], base_name: "prefixed")
    generate_completions_from_executable(bin/"foo", shell_parameter_format: :none, shells: [:fish], base_name: "plain")
    generate_completions_from_executable(bin/"foo", shell_parameter_format: :clap, shells: [:bash], base_name: "clapped")
    generate_completions_from_executable(bin/"foo", shells: ["bash"], base_name: "string-shell")"#,
        );
        let tmp = run_completions_formula(
            &formula,
            &[
                "etc/bash_completion.d/arged",
                "share/zsh/site-functions/_flagged",
                "share/pwsh/completions/_prefixed.ps1",
                "share/fish/vendor_completions.d/plain.fish",
                "etc/bash_completion.d/clapped",
                "etc/bash_completion.d/string-shell",
            ],
        )
        .await;

        let keg = tmp.path().join("prefix/Cellar/foo/1.0.0");
        let read = |p: &str| std::fs::read_to_string(keg.join(p)).unwrap();
        assert!(read("etc/bash_completion.d/arged").contains("args:--shell=bash"));
        assert!(read("share/zsh/site-functions/_flagged").contains("args:--zsh"));
        // A String prefix uses the raw shell symbol, not the powershell mapping.
        assert!(
            read("share/pwsh/completions/_prefixed.ps1").contains("args:--selected-shell=pwsh")
        );
        // :none and :clap add no argv; :clap passes the shell via COMPLETE.
        let plain = read("share/fish/vendor_completions.d/plain.fish");
        assert!(
            plain.contains("args:\n"),
            "none should add no argv: {plain}"
        );
        assert!(read("etc/bash_completion.d/clapped").contains("args:\n"));
        // String shells are accepted (to_sym).
        assert!(read("etc/bash_completion.d/string-shell").contains("args:bash"));
    }

    #[tokio::test]
    async fn run_build_generate_completions_base_name_outside_bin() {
        if find_ruby().await.is_err() {
            return;
        }
        // Executable outside bin/ -> base_name falls back to the formula name.
        let formula = r##"
class Foo < Formula
  def install
    FileUtils.mkdir_p(buildpath + "tools")
    File.write(buildpath + "tools" + "gen", "#!/bin/sh\necho \"args:$*\"\n")
    FileUtils.chmod(0o755, buildpath + "tools" + "gen")
    generate_completions_from_executable(buildpath + "tools" + "gen", shells: [:bash])
  end
end
"##;
        run_completions_formula(formula, &["etc/bash_completion.d/foo"]).await;
    }

    #[tokio::test]
    async fn run_build_generate_completions_failure_aborts_install() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let formula = r##"
class Foo < Formula
  def install
    FileUtils.mkdir_p(prefix + "bin")
    File.write(prefix + "bin" + "foo", "#!/bin/sh\nexit 3\n")
    FileUtils.chmod(0o755, prefix + "bin" + "foo")
    generate_completions_from_executable(bin/"foo", shells: [:bash])
    File.write(prefix + "installed", "should-not-exist")
  end
end
"##;

        let prefix = tmp.path().join("prefix");
        let err = run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("failed"),
            "error should report the failing command: {err}"
        );
        let keg = prefix.join("Cellar").join("foo").join("1.0.0");
        assert!(!keg.join("installed").exists(), "install must not continue");
        assert!(
            !keg.join("etc/bash_completion.d/foo").exists(),
            "no completion file on failure"
        );
    }

    #[tokio::test]
    async fn run_build_generate_completions_unspawnable_binary_fails_clearly() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        // ENOENT: the executable does not exist at all.
        let formula = r#"
class Foo < Formula
  def install
    generate_completions_from_executable(bin/"nope", shells: [:bash])
  end
end
"#;
        let prefix = tmp.path().join("prefix");
        let err = run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("failed"),
            "ENOENT should surface as a clear failure: {err}"
        );

        // EACCES: the file exists but is not executable.
        let formula = r##"
class Foo < Formula
  def install
    FileUtils.mkdir_p(prefix + "bin")
    File.write(prefix + "bin" + "foo", "#!/bin/sh\n")
    generate_completions_from_executable(bin/"foo", shells: [:bash])
  end
end
"##;
        let prefix = tmp.path().join("prefix2");
        let err = run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("failed"),
            "EACCES should surface as a clear failure: {err}"
        );
    }

    #[tokio::test]
    async fn run_build_generate_completions_stdin_is_dev_null() {
        if find_ruby().await.is_err() {
            return;
        }
        // FAKE_COMPLETION_TOOL's script ends with `cat`: with stdin at
        // /dev/null it reads EOF immediately instead of hanging on the
        // terminal, and the completion file holds only the echoed lines.
        let formula = FAKE_COMPLETION_TOOL.replace(
            "__COMPLETION_CALL__",
            r#"generate_completions_from_executable(bin/"foo", shells: [:bash])"#,
        );
        let tmp = run_completions_formula(&formula, &["etc/bash_completion.d/foo"]).await;
        let keg = tmp.path().join("prefix/Cellar/foo/1.0.0");
        let bash = std::fs::read_to_string(keg.join("etc/bash_completion.d/foo")).unwrap();
        assert!(bash.contains("args:bash"), "cat saw EOF, no hang: {bash}");
    }

    #[tokio::test]
    async fn run_build_which_returns_first_executable_on_path() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let formula = r##"
class Foo < Formula
  def install
    first = buildpath + "first"
    second = buildpath + "second"
    [first, second].each do |dir|
      (dir + "zb-tool").write("#!/bin/sh\n")
      File.chmod(0755, (dir + "zb-tool").to_s)
    end
    (first + "zb-plain").write("")
    (first + "zb-dir").mkpath

    path = [first, second].join(File::PATH_SEPARATOR)
    found = which("zb-tool", path)
    raise "not a Pathname: #{found.inspect}" unless found.is_a?(Pathname)
    raise "first match should win: #{found}" unless found == first + "zb-tool"
    raise "array path" unless which("zb-tool", [second.to_s]) == second + "zb-tool"
    raise "non-executable file matched" unless which("zb-plain", path).nil?
    raise "directory matched" unless which("zb-dir", path).nil?
    raise "missing command matched" unless which("zb-missing", path).nil?

    from_env = with_env(PATH: second) { which("zb-tool") }
    raise "default PATH not used: #{from_env.inspect}" unless from_env == second + "zb-tool"

    File.write(prefix + "ok", "ok")
  end
end
"##;

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        let ok = prefix.join("Cellar").join("foo").join("1.0.0").join("ok");
        assert_eq!(std::fs::read_to_string(ok).unwrap(), "ok");
    }

    #[tokio::test]
    async fn run_build_formula_opt_helpers_and_openssl_perl_check() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let formula = r##"
class Foo < Formula
  def install
    opt = Pathname.new(ENV["ZEROBREW_PREFIX"]) + "opt" + "perl"
    raise "prefix" unless formula_opt_prefix("perl") == opt
    raise "tap name" unless formula_opt_prefix("homebrew/core/perl") == opt
    raise "bin" unless formula_opt_bin("perl") == opt + "bin"
    raise "lib" unless formula_opt_lib("perl") == opt + "lib"
    raise "libexec" unless formula_opt_libexec("perl") == opt + "libexec"
    raise "include" unless formula_opt_include("perl") == opt + "include"

    perl = formula_opt_bin("perl") + "perl"
    perl.write("#!/bin/sh\n")
    File.chmod(0755, perl.to_s)

    # The check at the start of openssl@3's install.
    with_env(PATH: formula_opt_bin("perl")) do
      ENV["PERL"] = formula_opt_bin("perl")/"perl" if which("perl") == formula_opt_bin("perl")/"perl"
      File.write(prefix + "perl", ENV["PERL"])
    end
  end
end
"##;

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        let keg = prefix.join("Cellar").join("foo").join("1.0.0");
        assert_eq!(
            std::fs::read_to_string(keg.join("perl")).unwrap(),
            prefix.join("opt/perl/bin/perl").display().to_string()
        );
    }

    #[tokio::test]
    async fn run_build_supports_openssl_install_helpers() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let formula = r##"
class Foo < Formula
  def install
    arch = Hardware::CPU.arch
    expected = Hardware::CPU.arm? ? :arm64 : :x86_64
    raise "arch: #{arch.inspect}" unless arch == expected
    raise "arch_64_bit" unless Hardware::CPU.arch_64_bit == arch
    raise "bottle? should be false" if build.bottle?
    raise "pkgetc: #{pkgetc}" unless pkgetc == etc + "foo"
    hosts = []
    on_macos { hosts << :macos }
    on_linux { hosts << :linux }
    raise "on_macos/on_linux: #{hosts.inspect}" unless hosts == [OS.mac? ? :macos : :linux]

    pkgetc.mkpath
    touch %w[certs private].map { |subdir| (pkgetc + subdir).tap(&:mkpath) + ".keepme" }
    mkdir_p prefix + "made-by-fileutils"
    File.write(prefix + "arch", arch.to_s)
  end
end
"##;

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        let keg = prefix.join("Cellar").join("foo").join("1.0.0");
        let expected_arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "x86_64"
        };
        assert_eq!(
            std::fs::read_to_string(keg.join("arch")).unwrap(),
            expected_arch
        );
        assert!(keg.join("made-by-fileutils").is_dir());
        assert!(prefix.join("etc/foo/certs/.keepme").is_file());
        assert!(prefix.join("etc/foo/private/.keepme").is_file());
    }

    #[tokio::test]
    async fn run_build_mkdir_with_block_chdirs_into_new_directory() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        // FileUtils.mkdir ignores a block, so `mkdir "build" do ... end`
        // (cmusfm, pax, sigrok-cli) used to skip the block entirely and
        // record an empty keg as installed.
        let formula = r##"
class Foo < Formula
  def install
    before = Dir.pwd
    mkdir "build" do
      raise "not in build: #{Dir.pwd}" unless Dir.pwd == File.join(before, "build")
      raise "buildpath moved" unless buildpath.to_s == before
      File.write("inside.txt", "built")
    end
    raise "cwd not restored" unless Dir.pwd == before
    raise "block file missing" unless File.read("build/inside.txt") == "built"

    mkdir "deep/nested/dir"
    raise "parents not created" unless File.directory?("deep/nested/dir")

    mkdir(buildpath + "abs") do
      File.write("abs.txt", "abs")
    end
    raise "absolute mkdir failed" unless File.read("abs/abs.txt") == "abs"

    File.write(prefix + "ok", "ok")
  end
end
"##;

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        assert_eq!(
            std::fs::read_to_string(source_root.join("build/inside.txt")).unwrap(),
            "built"
        );
        let ok = prefix.join("Cellar").join("foo").join("1.0.0").join("ok");
        assert_eq!(std::fs::read_to_string(ok).unwrap(), "ok");
    }

    #[tokio::test]
    async fn run_build_etc_and_pkgetc_install_writes_default_over_user_config() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(source_root.join("conf.d")).unwrap();
        std::fs::write(source_root.join("foo.conf"), "new config\n").unwrap();
        std::fs::write(source_root.join("same.conf"), "same\n").unwrap();
        std::fs::write(source_root.join("fresh.conf"), "fresh\n").unwrap();
        std::fs::write(source_root.join("default.ini"), "new ini\n").unwrap();
        std::fs::write(source_root.join("tool.conf"), "new tool\n").unwrap();
        std::fs::write(source_root.join("conf.d/a.conf"), "new a\n").unwrap();

        let formula = r##"
class Foo < Formula
  def install
    (etc + "foo.conf").write("user config\n")
    (etc + "same.conf").write("same\n")
    (etc + "conf.d" + "a.conf").write("user a\n")
    etc.install "foo.conf", "same.conf", "fresh.conf", "conf.d"

    (pkgetc + "foo.ini").write("user ini\n")
    pkgetc.install "default.ini" => "foo.ini"
    pkgetc.install "fresh.conf"

    (bin + "tool.conf").write("old tool\n")
    bin.install "tool.conf"
  end
end
"##;

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        // A different existing config is kept; the new one lands beside it.
        let etc = prefix.join("etc");
        assert_eq!(
            std::fs::read_to_string(etc.join("foo.conf")).unwrap(),
            "user config\n"
        );
        assert_eq!(
            std::fs::read_to_string(etc.join("foo.conf.default")).unwrap(),
            "new config\n"
        );
        // An identical existing config gets no .default, and neither does
        // a file that was not there before.
        assert_eq!(
            std::fs::read_to_string(etc.join("same.conf")).unwrap(),
            "same\n"
        );
        assert!(!etc.join("same.conf.default").exists());
        assert_eq!(
            std::fs::read_to_string(etc.join("fresh.conf")).unwrap(),
            "fresh\n"
        );
        assert!(!etc.join("fresh.conf.default").exists());
        // Directory sources are protected inside the subdirectory too.
        assert_eq!(
            std::fs::read_to_string(etc.join("conf.d/a.conf")).unwrap(),
            "user a\n"
        );
        assert_eq!(
            std::fs::read_to_string(etc.join("conf.d/a.conf.default")).unwrap(),
            "new a\n"
        );
        // pkgetc behaves the same, including the renamed (hash) form.
        let pkgetc = etc.join("foo");
        assert_eq!(
            std::fs::read_to_string(pkgetc.join("foo.ini")).unwrap(),
            "user ini\n"
        );
        assert_eq!(
            std::fs::read_to_string(pkgetc.join("foo.ini.default")).unwrap(),
            "new ini\n"
        );
        assert_eq!(
            std::fs::read_to_string(pkgetc.join("fresh.conf")).unwrap(),
            "fresh\n"
        );
        assert!(!pkgetc.join("fresh.conf.default").exists());
        // Outside etc/pkgetc, install still overwrites as before.
        let keg_bin = prefix.join("Cellar/foo/1.0.0/bin");
        assert_eq!(
            std::fs::read_to_string(keg_bin.join("tool.conf")).unwrap(),
            "new tool\n"
        );
        assert!(!keg_bin.join("tool.conf.default").exists());
    }

    #[tokio::test]
    async fn run_build_env_compiler_helpers() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let formula = r##"
class Foo < Formula
  def install
    ENV.delete("CC")
    raise "cc fallback: #{ENV.cc.inspect}" unless ENV.cc == "cc"
    ENV["CC"] = ""
    raise "empty cc fallback: #{ENV.cc.inspect}" unless ENV.cc == "cc"
    ENV["CC"] = "my-cc"
    raise "cc from env" unless ENV.cc == "my-cc"

    ENV["CFLAGS"] = "-O2"
    ENV["CPPFLAGS"] = "-I/opt/include"
    ENV["LDFLAGS"] = "-L/opt/lib"
    raise "cflags" unless ENV.cflags == "-O2"
    raise "cppflags" unless ENV.cppflags == "-I/opt/include"
    raise "ldflags" unless ENV.ldflags == "-L/opt/lib"

    %w[CFLAGS CPPFLAGS LDFLAGS].each { |key| ENV.delete(key) }
    flags = [ENV.cflags, ENV.cppflags, ENV.ldflags]
    raise "flags default to empty: #{flags.inspect}" unless flags == ["", "", ""]

    File.write(prefix + "ok", "ok")
  end
end
"##;

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, formula)
            .await
            .unwrap();

        let ok = prefix.join("Cellar").join("foo").join("1.0.0").join("ok");
        assert_eq!(std::fs::read_to_string(ok).unwrap(), "ok");
    }

    #[tokio::test]
    async fn run_build_buildpath_stays_put_inside_resource_stage() {
        let Some(ruby) = find_ruby().await.ok() else {
            return;
        };

        let tmp = tempfile::tempdir().unwrap();
        let source_root = tmp.path().join("source");
        std::fs::create_dir_all(&source_root).unwrap();

        let resource_dir = tmp.path().join("resource_content");
        std::fs::create_dir_all(&resource_dir).unwrap();
        std::fs::write(resource_dir.join("file.txt"), "resource-bytes").unwrap();

        let archive = tmp.path().join("resource.tar.gz");
        std::process::Command::new("tar")
            .args([
                "czf",
                archive.to_str().unwrap(),
                "-C",
                tmp.path().to_str().unwrap(),
                "resource_content",
            ])
            .status()
            .unwrap()
            .success()
            .then_some(())
            .expect("tar failed to create resource archive");

        let resource_url = file_url(&archive);
        let resource_sha = sha256_hex_file(&archive);
        let formula = format!(
            r#"
class Foo < Formula
  resource "dep" do
    url "{resource_url}"
    sha256 "{resource_sha}"
  end

  def install
    before = buildpath
    resource("dep").stage do |_r|
      raise "buildpath moved into resource: #{{buildpath}}" unless buildpath == before
      raise "expected to be in the resource dir" if Dir.pwd == before.to_s
      File.write(buildpath + "from-resource.txt", File.read("file.txt"))
    end
    raise "cwd not restored" unless Dir.pwd == before.to_s
    File.write(prefix + "ok", "ok")
  end
end
"#
        );

        let prefix = tmp.path().join("prefix");
        run_shim_formula(&ruby, &source_root, &prefix, &formula)
            .await
            .unwrap();

        assert_eq!(
            std::fs::read_to_string(source_root.join("from-resource.txt")).unwrap(),
            "resource-bytes"
        );
        let ok = prefix.join("Cellar").join("foo").join("1.0.0").join("ok");
        assert_eq!(std::fs::read_to_string(ok).unwrap(), "ok");
    }
}
