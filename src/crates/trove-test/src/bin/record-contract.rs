//! Records COMMAND and COMMAND DOCS of the reference server into `src/contract/commands-7.2.17.json`
//! (or into the file named by the first argument). Needs Docker.

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/../../contract/commands-7.2.17.json").to_string());
    std::fs::write(&path, trove_test::oracle::record_commands().await?)?;
    println!("recorded {path}");
    Ok(())
}
