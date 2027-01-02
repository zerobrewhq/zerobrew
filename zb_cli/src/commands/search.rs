use zb_io::SearchQuery;

/// Print the formulas whose name or alias matches `query`, one per line.
/// Finding none is an error, so scripts can test the exit status.
pub async fn execute(installer: &zb_io::Installer, query: &str) -> Result<(), zb_core::Error> {
    let parsed = SearchQuery::parse(query)?;
    let formulas = installer.search_formulas(&parsed).await?;

    if formulas.is_empty() {
        return Err(zb_core::Error::ExecutionError {
            message: format!("no formulas found for '{query}'"),
        });
    }

    for formula in formulas {
        println!("{formula}");
    }

    Ok(())
}
