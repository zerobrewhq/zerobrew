use std::{env, fs};

use console::style;
use zb_core::Error;
use zb_io::self_update::{SelfUpdate, SelfUpdater, installed_by_homebrew, refresh_man_pages};

pub async fn execute() -> Result<(), Error> {
    let exe = env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(Error::file("cannot locate zb"))?;
    if installed_by_homebrew(&exe) {
        return Err(Error::ExecutionError {
            message: format!(
                "{} is managed by Homebrew; run `brew upgrade zerobrew` instead",
                exe.display()
            ),
        });
    }

    println!(
        "{} Checking for a new zerobrew release...",
        style("==>").cyan().bold()
    );
    let outcome = SelfUpdater::default()
        .update(
            &exe,
            env!("CARGO_PKG_VERSION"),
            env::consts::OS,
            env::consts::ARCH,
        )
        .await?;
    match outcome {
        SelfUpdate::UpToDate { current, latest } => {
            println!(
                "zb {} is up to date (latest release: {}).",
                style(current).green().bold(),
                latest
            );
        }
        SelfUpdate::Updated { from, to, replaced } => {
            for path in &replaced {
                println!("    {} Replaced {}", style("✓").green(), path.display());
            }
            match refresh_man_pages(&exe) {
                Ok(Some(man_dir)) => {
                    println!(
                        "    {} Updated the man pages in {}",
                        style("✓").green(),
                        man_dir.display()
                    );
                }
                Ok(None) => {}
                Err(e) => {
                    eprintln!(
                        "{} {e}; rerun the installer to update them",
                        style("warning:").yellow().bold()
                    );
                }
            }
            println!(
                "{} Updated zerobrew from {} to {}",
                style("==>").cyan().bold(),
                style(from).yellow(),
                style(to).green().bold()
            );
        }
    }
    Ok(())
}
