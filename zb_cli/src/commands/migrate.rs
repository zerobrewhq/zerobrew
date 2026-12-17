use crate::ui::{PromptDefault, StdUi, Ui};
use console::style;
use std::collections::{HashSet, VecDeque};
use std::io::Write;
use std::process::Command;
use zb_io::installer::install::PlannedInstall;

pub async fn execute(
    installer: &mut zb_io::Installer,
    yes: bool,
    force: bool,
    ui: &mut StdUi,
) -> Result<(), zb_core::Error> {
    ui.heading("Fetching installed Homebrew packages...")
        .map_err(ui_error)?;

    let brew = zb_io::installer::homebrew::find_homebrew()?;
    let packages = zb_io::get_homebrew_packages(&brew, |count| {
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
        return Ok(());
    }

    ui.blank_line().map_err(ui_error)?;
    ui.heading(format!(
        "Migrating {} formulas to zerobrew...",
        style(packages.formulas.len()).green().bold()
    ))
    .map_err(ui_error)?;

    let mut formula_names: Vec<String> = packages.formulas.iter().map(|f| f.name.clone()).collect();

    let (mut plan, planning_failures) = installer.plan_best_effort(&formula_names, false).await;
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

    let unsupported = unsupported_post_install(&formula_names, &plan.items);
    if !unsupported.is_empty() {
        formula_names.retain(|name| !unsupported.iter().any(|u| &u.name == name));
        retain_needed_items(&mut plan.items, &formula_names);
        print_unsupported(ui, &unsupported)?;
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

    if !unsupported.is_empty() {
        print_unsupported(ui, &unsupported)?;
    }

    if success_count == 0 {
        ui.println("No formulas were successfully migrated. Skipping uninstall from Homebrew.")
            .map_err(ui_error)?;
        return Ok(());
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
        return Ok(());
    }

    ui.blank_line().map_err(ui_error)?;
    ui.heading("Uninstalling from Homebrew...")
        .map_err(ui_error)?;

    if successfully_installed.is_empty() {
        return Ok(());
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

    let status = Command::new(&brew)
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
            if let Ok(output) = Command::new(&brew).args(["list", "--formula"]).output()
                && output.status.success()
            {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let still_installed: std::collections::HashSet<&str> = stdout.lines().collect();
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

    Ok(())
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

/// A formula left on Homebrew because a post-install step it needs is one
/// zerobrew cannot run yet.
#[derive(Debug, PartialEq, Eq)]
struct UnsupportedPostInstall {
    /// The Homebrew leaf that stays on Homebrew.
    name: String,
    /// The formula with the step: the leaf itself or one of its dependencies.
    formula: String,
    /// Homebrew's name for the step type.
    step: String,
}

/// The first post-install step of `formula` that zerobrew cannot run here.
/// An unsupported step fails when it is reached unless one of its guards
/// rules it out, so a step guarded to the other platform is ignored. Path
/// guards are only known after the install, so a step behind one counts.
fn unsupported_post_install_step(formula: &zb_core::Formula) -> Option<&str> {
    formula
        .post_install_steps
        .iter()
        .find(|step| {
            matches!(step.action, zb_core::StepAction::Unsupported { .. })
                && step.guards.iter().all(|guard| match guard {
                    zb_core::Guard::On(zb_core::Platform::Macos) => cfg!(target_os = "macos"),
                    zb_core::Guard::On(zb_core::Platform::Linux) => cfg!(target_os = "linux"),
                    _ => true,
                })
        })
        .map(|step| step.action.kind())
}

/// The plan item for `name`, matched on its install name or formula name.
fn find_item<'a>(items: &'a [PlannedInstall], name: &str) -> Option<&'a PlannedInstall> {
    items
        .iter()
        .find(|item| item.install_name == name || item.formula.name == name)
}

/// The dependencies of `item` that are part of the plan. Dependencies
/// already installed in zerobrew are not in it, and do not run post-install.
fn planned_dependencies<'a>(
    items: &'a [PlannedInstall],
    item: &PlannedInstall,
) -> Vec<&'a PlannedInstall> {
    let from_source = matches!(item.method, zb_core::InstallMethod::Source(_));
    item.formula
        .install_dependencies(from_source)
        .iter()
        .filter_map(|dep| find_item(items, dep))
        .collect()
}

/// The leaves whose post-install would fail, because they or a dependency
/// installed with them have a step zerobrew cannot run yet. Installing them
/// would leave a half-set-up keg, so they stay on Homebrew.
fn unsupported_post_install(
    leaves: &[String],
    items: &[PlannedInstall],
) -> Vec<UnsupportedPostInstall> {
    let mut found = Vec::new();
    for leaf in leaves {
        let Some(root) = find_item(items, leaf) else {
            continue;
        };
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from([root]);
        while let Some(item) = queue.pop_front() {
            if !seen.insert(item.install_name.as_str()) {
                continue;
            }
            if let Some(step) = unsupported_post_install_step(&item.formula) {
                found.push(UnsupportedPostInstall {
                    name: leaf.clone(),
                    formula: item.formula.name.clone(),
                    step: step.to_string(),
                });
                break;
            }
            queue.extend(planned_dependencies(items, item));
        }
    }
    found
}

/// Drop the plan items that none of `leaves` needs any more.
fn retain_needed_items(items: &mut Vec<PlannedInstall>, leaves: &[String]) {
    let mut needed = HashSet::new();
    let mut queue: VecDeque<&PlannedInstall> = leaves
        .iter()
        .filter_map(|leaf| find_item(items, leaf))
        .collect();
    while let Some(item) = queue.pop_front() {
        if needed.insert(item.install_name.clone()) {
            queue.extend(planned_dependencies(items, item));
        }
    }
    items.retain(|item| needed.contains(&item.install_name));
}

fn print_unsupported<O: Write, E: Write>(
    ui: &mut Ui<O, E>,
    unsupported: &[UnsupportedPostInstall],
) -> Result<(), zb_core::Error> {
    ui.note(format!(
        "Left {} formula(s) on Homebrew: their post-install has a step zerobrew cannot run yet:",
        unsupported.len()
    ))
    .map_err(ui_error)?;
    for u in unsupported {
        let line = if u.formula == u.name {
            format!("{} (`{}`)", u.name, u.step)
        } else {
            format!("{} (needs {}: `{}`)", u.name, u.formula, u.step)
        };
        ui.bullet(line).map_err(ui_error)?;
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

    let installed_names: std::collections::HashSet<String> =
        installed_kegs.into_iter().map(|k| k.name).collect();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn formula(name: &str, deps: &[&str], steps: &str) -> zb_core::Formula {
        let json = format!(
            r#"{{"name": "{name}", "versions": {{"stable": "1.0"}},
                "dependencies": {deps}, "bottle": {{"stable": {{"files": {{}}}}}},
                "post_install_steps": [{steps}]}}"#,
            deps = serde_json::to_string(deps).unwrap(),
        );
        serde_json::from_str(&json).unwrap()
    }

    fn item(name: &str, deps: &[&str], steps: &str) -> PlannedInstall {
        PlannedInstall {
            install_name: name.to_string(),
            formula: formula(name, deps, steps),
            method: zb_core::InstallMethod::Bottle(zb_core::SelectedBottle {
                tag: "all".into(),
                url: format!("https://example.invalid/{name}.tar.gz"),
                sha256: String::new(),
                cellar: None,
            }),
        }
    }

    fn names(leaves: &[&str]) -> Vec<String> {
        leaves.iter().map(|s| s.to_string()).collect()
    }

    const SUPPORTED: &str = r#"{"type": "mkdir_p", "path": {"path": "{{HOMEBREW_PREFIX}}/var/x"}}"#;
    const BOOTSTRAP: &str = r#"{"type": "bootstrap_cpython", "abi_version": "3.11"}"#;

    fn unsupported(name: &str, formula: &str, step: &str) -> UnsupportedPostInstall {
        UnsupportedPostInstall {
            name: name.into(),
            formula: formula.into(),
            step: step.into(),
        }
    }

    #[test]
    fn leaf_with_an_unsupported_step_stays_on_homebrew() {
        let items = vec![
            item("python@3.11", &[], &format!("{SUPPORTED}, {BOOTSTRAP}")),
            item("postgresql@15", &[], r#"{"type": "init_data_dir"}"#),
            item("jq", &[], SUPPORTED),
            item("tree", &[], ""),
        ];
        let found = unsupported_post_install(
            &names(&["python@3.11", "postgresql@15", "jq", "tree"]),
            &items,
        );
        assert_eq!(
            found,
            vec![
                unsupported("python@3.11", "python@3.11", "bootstrap_cpython"),
                unsupported("postgresql@15", "postgresql@15", "init_data_dir"),
            ]
        );
    }

    #[test]
    fn leaf_whose_dependency_has_an_unsupported_step_stays_on_homebrew() {
        // tool -> pyyaml -> python@3.11, two levels down.
        let items = vec![
            item("python@3.11", &[], BOOTSTRAP),
            item("pyyaml", &["python@3.11"], SUPPORTED),
            item("tool", &["pyyaml"], ""),
            item("jq", &["oniguruma"], ""),
            item("oniguruma", &[], SUPPORTED),
        ];
        let found = unsupported_post_install(&names(&["tool", "jq"]), &items);
        assert_eq!(
            found,
            vec![unsupported("tool", "python@3.11", "bootstrap_cpython")]
        );
    }

    #[test]
    fn dependencies_already_in_zerobrew_are_not_checked() {
        // python@3.11 is installed already, so it is not in the plan and its
        // post-install does not run again.
        let items = vec![item("tool", &["python@3.11"], "")];
        assert!(unsupported_post_install(&names(&["tool"]), &items).is_empty());
    }

    #[test]
    fn steps_guarded_to_the_other_platform_are_ignored() {
        // A known type with missing fields is unsupported but keeps its guards.
        let (here, there) = if cfg!(target_os = "macos") {
            ("macos", "linux")
        } else {
            ("linux", "macos")
        };
        let guarded = |platform: &str| {
            format!(
                r#"{{"type": "mkdir_p", "guards": [{{"condition": "on", "value": "{platform}"}}]}}"#
            )
        };
        let items = vec![
            item("elsewhere", &[], &guarded(there)),
            item("here", &[], &guarded(here)),
            item(
                "on_path",
                &[],
                r#"{"type": "mkdir_p", "guards": [{"condition": "if_exists", "path": "/nope"}]}"#,
            ),
        ];
        let found = unsupported_post_install(&names(&["elsewhere", "here", "on_path"]), &items);
        assert_eq!(
            found,
            vec![
                unsupported("here", "here", "mkdir_p"),
                unsupported("on_path", "on_path", "mkdir_p"),
            ]
        );
    }

    #[test]
    fn dependencies_only_the_skipped_leaves_need_are_dropped() {
        let mut items = vec![
            item("python@3.11", &["sqlite"], BOOTSTRAP),
            item("sqlite", &[], ""),
            item("readline", &[], ""),
            item("tool", &["python@3.11", "readline"], ""),
            item("jq", &["oniguruma", "readline"], ""),
            item("oniguruma", &[], ""),
        ];
        retain_needed_items(&mut items, &names(&["jq"]));
        let kept: Vec<&str> = items.iter().map(|i| i.install_name.as_str()).collect();
        assert_eq!(kept, ["readline", "jq", "oniguruma"]);
    }

    #[test]
    fn unsupported_formulas_are_listed_with_their_step() {
        let mut out = Vec::new();
        let mut ui = Ui::with_writers(&mut out, std::io::sink());
        print_unsupported(
            &mut ui,
            &[
                unsupported("python@3.11", "python@3.11", "bootstrap_cpython"),
                unsupported("tool", "python@3.11", "bootstrap_cpython"),
            ],
        )
        .unwrap();
        let out = console::strip_ansi_codes(&String::from_utf8(out).unwrap()).into_owned();
        assert!(out.contains("Left 2 formula(s) on Homebrew"), "{out}");
        assert!(out.contains("python@3.11 (`bootstrap_cpython`)"), "{out}");
        assert!(
            out.contains("tool (needs python@3.11: `bootstrap_cpython`)"),
            "{out}"
        );
    }
}
