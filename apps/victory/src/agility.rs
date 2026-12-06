//! The Windows D3D12 loader reads both exports from the process executable.

use std::ffi::c_char;

use anyhow::{Context, Result, ensure};

#[unsafe(no_mangle)]
static D3D12SDKVersion: u32 = 620;

#[repr(transparent)]
struct SdkPath(*const c_char);

// SAFETY: the exported pointer refers to an immutable static C string.
unsafe impl Sync for SdkPath {}

#[unsafe(no_mangle)]
static D3D12SDKPath: SdkPath = SdkPath(c".\\D3D12\\".as_ptr());

/// The Agility core embedded in this executable when the package was
/// built with one beside the build script; empty in a tree without it.
#[cfg(agility_embedded)]
const EMBEDDED: &[u8] = include_bytes!("../agility/D3D12Core.dll");
#[cfg(not(agility_embedded))]
const EMBEDDED: &[u8] = &[];

/// Self-extracts the embedded core next to the executable when the
/// packaged D3D12 folder is missing one. An opt-out
/// (`VICTORY_AGILITY_EMBED=0`) and an in-box runtime leave it alone.
fn self_extract(executable: &std::path::Path) -> Result<()> {
    if EMBEDDED.is_empty() || std::env::var_os("VICTORY_AGILITY_EMBED").is_some_and(|v| v == "0") {
        return Ok(());
    }
    let dir = executable.with_file_name("D3D12");
    let target = dir.join("D3D12Core.dll");
    if target.is_file() { return Ok(()); }
    std::fs::create_dir_all(&dir).context("creating the Agility runtime folder")?;
    std::fs::write(&target, EMBEDDED).context("extracting the embedded Agility runtime")?;
    tracing::info!(path = %target.display(), "Agility SDK: extracted the embedded runtime");
    Ok(())
}

pub fn check_runtime() -> Result<()> {
    let executable = std::env::current_exe().context("locate victory.exe for Agility SDK")?;
    self_extract(&executable)?;
    let runtime = executable.with_file_name("D3D12").join("D3D12Core.dll");
    ensure!(
        runtime.is_file(),
        "Agility SDK build requires {} from Microsoft.Direct3D.D3D12 1.620.2 (x64). See Getting started in README.md.",
        runtime.display()
    );
    tracing::info!(path = %runtime.display(), "Agility SDK 620 requested");
    Ok(())
}
