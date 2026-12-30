use crate::ui::{PromptDefault, StdUi};
use console::style;
use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

pub async fn execute(
    installer: &mut zb_io::Installer,
    yes: bool,
    force: bool,
    ui: &mut StdUi,
) -> Result<(), zb_core::Error> {
    ui.heading("Fetching installed Homebrew packages...")
        .map_err(ui_error)?;

    let brew = zb_io::installer::homebrew::find_homebrew()?;
    migrate_packages(installer, &brew, yes, force, ui).await
}

async fn migrate_packages(
    installer: &mut zb_io::Installer,
    brew: &Path,
    yes: bool,
    force: bool,
    ui: &mut StdUi,
) -> Result<(), zb_core::Error> {
    let mut packages = zb_io::get_homebrew_packages(brew, |count| {
        // Best effort: a failed progress line should not stop the migration.
        let _ = ui.info(format!(
            "brew info could not look up all leaves at once, checking {count} one by one..."
        ));
    })?;

    if packages.formulas.is_empty()
        && packages.non_core_formulas.is_empty()
        && packages.casks.is_empty()
        && packages.unresolved.is_empty()
    {
        ui.println("No Homebrew packages installed.")
            .map_err(ui_error)?;
        return Ok(());
    }

    ui.println(format!(
        "{} core formulas, {} non-core formulas, {} casks found",
        style(packages.formulas.len()).green(),
        style(packages.non_core_formulas.len()).yellow(),
        style(packages.casks.len()).green()
    ))
    .map_err(ui_error)?;
    ui.blank_line().map_err(ui_error)?;

    if !packages.non_core_formulas.is_empty() {
        ui.note("Formulas from non-core taps cannot be migrated to zerobrew:")
            .map_err(ui_error)?;
        for pkg in &packages.non_core_formulas {
            ui.bullet(format!("{} ({})", pkg.name, pkg.tap))
                .map_err(ui_error)?;
        }
        ui.blank_line().map_err(ui_error)?;
    }

    if !packages.unresolved.is_empty() {
        print_unresolved(ui, &packages.unresolved)?;
    }

    if !packages.casks.is_empty() {
        ui.note("Casks cannot be migrated to zerobrew (only CLI formulas are supported):")
            .map_err(ui_error)?;
        for cask in &packages.casks {
            ui.bullet(&cask.name).map_err(ui_error)?;
        }
        ui.blank_line().map_err(ui_error)?;
    }

    if packages.formulas.is_empty() {
        ui.println("No core formulas to migrate.")
            .map_err(ui_error)?;
        return Ok(());
    }

    // `brew leaves` hides a formula the user installed while another one depends
    // on it. Uninstalling the dependent exposes it, so look again after each round.
    let mut seen = HashSet::new();
    loop {
        seen.extend(packages.formulas.iter().map(|f| f.name.clone()));
        seen.extend(packages.unresolved.iter().cloned());

        if !migrate_formulas(installer, brew, &packages, yes, force, ui).await? {
            return Ok(());
        }

        packages = zb_io::get_newly_exposed_formulas(brew, &seen)?;
        ui.blank_line().map_err(ui_error)?;
        if packages.formulas.is_empty() {
            if !packages.unresolved.is_empty() {
                print_unresolved(ui, &packages.unresolved)?;
            }
            return Ok(());
        }
        ui.heading("Found more formulas, which the uninstalled ones depended on")
            .map_err(ui_error)?;
    }
}

/// Migrate one set of formulas, returning whether any was uninstalled from Homebrew.
async fn migrate_formulas(
    installer: &mut zb_io::Installer,
    brew: &Path,
    packages: &zb_io::HomebrewMigrationPackages,
    yes: bool,
    force: bool,
    ui: &mut StdUi,
) -> Result<bool, zb_core::Error> {
    ui.println(format!(
        "The following {} formulas will be migrated:",
        packages.formulas.len()
    ))
    .map_err(ui_error)?;
    for pkg in &packages.formulas {
        ui.bullet(&pkg.name).map_err(ui_error)?;
    }
    ui.blank_line().map_err(ui_error)?;

    if !yes
        && !ui
            .prompt_yes_no("Continue with migration? [y/N]", PromptDefault::No)
            .map_err(ui_error)?
    {
        ui.println("Aborted.").map_err(ui_error)?;
        return Ok(false);
    }

    ui.blank_line().map_err(ui_error)?;
    ui.heading(format!(
        "Migrating {} formulas to zerobrew...",
        style(packages.formulas.len()).green().bold()
    ))
    .map_err(ui_error)?;

    let formula_names: Vec<String> = packages.formulas.iter().map(|f| f.name.clone()).collect();

    let (plan, planning_failures) = installer.plan_best_effort(&formula_names, false).await;
    if !planning_failures.is_empty() {
        ui.note(format!(
            "Skipped {} formula(s) that could not be planned:",
            planning_failures.len()
        ))
        .map_err(ui_error)?;
        for failure in &planning_failures {
            ui.bullet(format!("{} ({})", failure.name, failure.error))
                .map_err(ui_error)?;
        }
        ui.blank_line().map_err(ui_error)?;
    }

    if !plan.items.is_empty() {
        crate::commands::install::execute_formula_plan(
            installer,
            &formula_names,
            plan,
            false, // no_link
            ui,
        )
        .await
        .ok();
    }

    let (successfully_installed, failed_installed) =
        check_install_status(installer, &formula_names)?;
    let success_count = successfully_installed.len();

    ui.blank_line().map_err(ui_error)?;
    ui.heading(format!(
        "Migrated {} of {} formulas to zerobrew",
        style(success_count).green().bold(),
        packages.formulas.len()
    ))
    .map_err(ui_error)?;

    if !failed_installed.is_empty() {
        ui.note(format!(
            "Failed to migrate {} formula(s):",
            failed_installed.len()
        ))
        .map_err(ui_error)?;
        for name in &failed_installed {
            ui.bullet(name).map_err(ui_error)?;
        }
        ui.blank_line().map_err(ui_error)?;
    }

    if !packages.unresolved.is_empty() {
        print_unresolved(ui, &packages.unresolved)?;
    }

    if success_count == 0 {
        ui.println("No formulas were successfully migrated. Skipping uninstall from Homebrew.")
            .map_err(ui_error)?;
        return Ok(false);
    }

    ui.blank_line().map_err(ui_error)?;
    if !yes
        && !ui
            .prompt_yes_no(
                &format!(
                    "Uninstall {} formula(s) from Homebrew? [y/N]",
                    style(success_count).green()
                ),
                PromptDefault::No,
            )
            .map_err(ui_error)?
    {
        ui.println("Skipped uninstall from Homebrew.")
            .map_err(ui_error)?;
        return Ok(false);
    }

    ui.blank_line().map_err(ui_error)?;
    ui.heading("Uninstalling from Homebrew...")
        .map_err(ui_error)?;

    if successfully_installed.is_empty() {
        return Ok(false);
    }

    ui.step_start(format!(
        "uninstalling {} formulas combined",
        successfully_installed.len()
    ))
    .map_err(ui_error)?;

    let mut args = vec!["uninstall"];
    if force {
        args.push("--force");
    }
    for target in &successfully_installed {
        args.push(target);
    }

    let status = Command::new(brew)
        .args(&args)
        .status()
        .map_err(|e| format!("Failed to run brew uninstall: {}", e));

    let uninstall_failed = match status {
        Ok(s) if s.success() => {
            ui.step_ok().map_err(ui_error)?;
            Vec::new()
        }
        res => {
            ui.step_fail().map_err(ui_error)?;
            if let Err(e) = res {
                ui.error(e).map_err(ui_error)?;
            }
            let mut actually_failed = successfully_installed.clone();
            if let Ok(output) = Command::new(brew).args(["list", "--formula"]).output()
                && output.status.success()
            {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let still_installed: HashSet<&str> = stdout.lines().collect();
                actually_failed.retain(|target| still_installed.contains(target.as_str()));
            }
            actually_failed
        }
    };

    let uninstalled = successfully_installed.len() - uninstall_failed.len();
    ui.blank_line().map_err(ui_error)?;
    ui.heading(format!(
        "Uninstalled {} of {} formula(s) from Homebrew",
        style(uninstalled).green().bold(),
        success_count
    ))
    .map_err(ui_error)?;

    if !uninstall_failed.is_empty() {
        ui.note(format!(
            "Failed to uninstall {} formula(s) from Homebrew:",
            uninstall_failed.len()
        ))
        .map_err(ui_error)?;
        for name in &uninstall_failed {
            ui.bullet(name).map_err(ui_error)?;
        }
        ui.println("You may need to uninstall these manually with:")
            .map_err(ui_error)?;
        ui.println("    brew uninstall --force <formula>")
            .map_err(ui_error)?;
    }

    Ok(uninstalled > 0)
}

fn print_unresolved(ui: &mut StdUi, names: &[String]) -> Result<(), zb_core::Error> {
    ui.note(format!(
        "Skipped {} formula(s) that `brew info` could not find (removed from homebrew-core?):",
        names.len()
    ))
    .map_err(ui_error)?;
    for name in names {
        ui.bullet(name).map_err(ui_error)?;
    }
    ui.blank_line().map_err(ui_error)
}

// FIXME: Abstract this return type to a more structured type (e.g., a struct)
fn check_install_status(
    installer: &zb_io::Installer,
    formula_names: &[String],
) -> Result<(Vec<String>, Vec<String>), zb_core::Error> {
    let mut successfully_installed = Vec::new();
    let mut failed_installed = Vec::new();

    let installed_kegs =
        installer
            .list_installed()
            .map_err(|e| zb_core::Error::StoreCorruption {
                message: format!("Failed to verify installation status: {}", e),
            })?;

    let installed_names: HashSet<String> = installed_kegs.into_iter().map(|k| k.name).collect();
    for name in formula_names {
        if !installed_names.contains(name) {
            failed_installed.push(name.clone());
        } else {
            successfully_installed.push(name.clone());
        }
    }

    Ok((successfully_installed, failed_installed))
}

fn ui_error(err: std::io::Error) -> zb_core::Error {
    zb_core::Error::StoreCorruption {
        message: format!("failed to write CLI output: {err}"),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    use zb_io::{ApiClient, BlobCache, Cellar, Database, Installer, Linker, Store};

    fn bottle(name: &str) -> Vec<u8> {
        let content = format!("#!/bin/sh\necho {name}");
        let mut header = tar::Header::new_gnu();
        header.set_path(format!("{name}/1.0.0/bin/{name}")).unwrap();
        header.set_size(content.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        builder.append(&header, content.as_bytes()).unwrap();
        builder.into_inner().unwrap().finish().unwrap()
    }

    async fn serve_formula(server: &MockServer, name: &str, dependencies: &[&str]) {
        use sha2::{Digest, Sha256};
        let bottle = bottle(name);
        let sha256: String = Sha256::digest(&bottle)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let tag = if cfg!(target_os = "linux") {
            "x86_64_linux"
        } else if cfg!(target_arch = "x86_64") {
            "sonoma"
        } else {
            "arm64_sonoma"
        };
        let url = format!("{}/bottles/{name}.tar.gz", server.uri());
        let formula = serde_json::json!({
            "name": name,
            "versions": { "stable": "1.0.0" },
            "dependencies": dependencies,
            "bottle": { "stable": { "files": { tag: { "url": url, "sha256": sha256 } } } }
        });
        Mock::given(method("GET"))
            .and(path(format!("/{name}.json")))
            .respond_with(ResponseTemplate::new(200).set_body_json(formula))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/bottles/{name}.tar.gz")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bottle))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn migrates_requested_formulas_exposed_by_the_uninstall() {
        let server = MockServer::start().await;
        serve_formula(&server, "jq", &["oniguruma"]).await;
        serve_formula(&server, "oniguruma", &[]).await;

        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("zerobrew");
        let prefix = tmp.path().join("prefix");
        fs::create_dir_all(root.join("db")).unwrap();
        let mut installer = Installer::new(
            ApiClient::with_base_url(server.uri()).unwrap(),
            BlobCache::new(&root.join("cache")).unwrap(),
            Store::new(&root).unwrap(),
            Cellar::new(&root).unwrap(),
            Linker::new(&prefix).unwrap(),
            Database::open(&root.join("db/zb.sqlite3")).unwrap(),
            prefix,
            root.join("locks"),
        );

        // Fake brew: jq and oniguruma were installed on request, leftover was
        // not, and jq depends on the other two.
        let kegs = tmp.path().join("kegs");
        fs::create_dir(&kegs).unwrap();
        for name in ["jq", "oniguruma", "leftover"] {
            fs::write(kegs.join(name), "").unwrap();
        }
        let brew = tmp.path().join("brew");
        fs::write(
            &brew,
            r#"#!/bin/sh
cd "$(dirname "$0")/kegs" || exit 1
case "$1 $2" in
  "leaves "*)
    if [ -e jq ]; then echo jq; exit; fi
    [ "$2" = --installed-on-request ] || ls leftover
    [ ! -e oniguruma ] || echo oniguruma ;;
  "info --json=v1")
    shift 2
    printf '['
    sep=''
    for n in "$@"; do printf '%s{"name":"%s","tap":"homebrew/core"}' "$sep" "$n"; sep=','; done
    printf ']' ;;
  "list --cask") ;;
  "uninstall "*) shift; rm "$@" ;;
  *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&brew, fs::Permissions::from_mode(0o755)).unwrap();

        migrate_packages(&mut installer, &brew, true, false, &mut StdUi::new())
            .await
            .unwrap();

        assert!(installer.is_installed("jq"));
        assert!(installer.is_installed("oniguruma"));
        assert!(!installer.is_installed("leftover"));
        let left: Vec<_> = fs::read_dir(&kegs)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["leftover"]);
    }
}
