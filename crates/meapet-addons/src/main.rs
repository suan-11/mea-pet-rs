use meapet_addons::{voice, Registry, Result};
use std::path::PathBuf;

const HELP: &str = "meapet-addons [--data-dir DIR] COMMAND
  list
  check-cli FILE             Test API 3 fixtures and detect installed executables without running them
  approve-cli ID SHA256      Approve only this reviewed CLI revision
  install FILE_OR_HTTPS [SHA256]
  update ID FILE_OR_HTTPS [SHA256]
  check
  apply-update ID SHA256
  enable|disable|prefer|fallback|rollback|remove ID
  onnx [ARCHIVE_OR_HTTPS]     Install the pinned AISHELL-3 model
  vits ARCHIVE_OR_HTTPS SHA256
Remote plugins require an independently obtained SHA256. No executable plugin code is loaded.";

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let data = if args.first().map(String::as_str) == Some("--data-dir") {
        if args.len() < 3 || args[1].is_empty() {
            return Err(HELP.into());
        }
        let data = PathBuf::from(&args[1]);
        args.drain(..2);
        data
    } else {
        meapet_config::resolve_default_data_dir()
    };
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    match args.as_slice() {
        [] | ["--help"] | ["-h"] => {
            println!("{HELP}");
            return Ok(());
        }
        ["check-cli", file] => {
            println!(
                "{}",
                serde_json::to_string_pretty(&meapet_addons::check_cli(std::path::Path::new(
                    file
                ))?)?
            );
            return Ok(());
        }
        ["onnx"] | ["onnx", _] => {
            let dest = voice::install(
                &data,
                args.get(1).copied().unwrap_or(voice::ONNX_URL),
                voice::ONNX_SHA,
                true,
            )
            .await?;
            println!("{}", dest.display());
            return Ok(());
        }
        ["vits", source, sha] => {
            println!(
                "{}",
                voice::install(&data, source, sha, false).await?.display()
            );
            return Ok(());
        }
        _ => {}
    }
    let mut registry = Registry::open(&data)?;
    match args.as_slice() {
        ["list"] => {}
        ["check"] => {
            println!(
                "{}",
                serde_json::to_string_pretty(&registry.check_updates()?)?
            );
            return Ok(());
        }
        ["apply-update", id, sha] => registry.apply_update(id, sha)?,
        ["prefer", id] => registry.set_preferred(id, true)?,
        ["fallback", id] => registry.set_preferred(id, false)?,
        ["install", source] | ["install", source, _] => {
            registry.import(source, None, args.get(2).copied()).await?
        }
        ["update", id, source] | ["update", id, source, _] => {
            registry
                .import(source, Some(id), args.get(3).copied())
                .await?
        }
        ["approve-cli", id, sha] => registry.approve_cli(id, sha)?,
        ["enable", id] => registry.set_enabled(id, true)?,
        ["disable", id] => registry.set_enabled(id, false)?,
        ["rollback", id] => registry.rollback(id)?,
        ["remove", id] => registry.remove(id)?,
        _ => return Err(HELP.into()),
    }
    println!("{}", serde_json::to_string_pretty(&registry.list()?)?);
    Ok(())
}
