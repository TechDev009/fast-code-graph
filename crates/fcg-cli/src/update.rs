use std::process::Command;

use fcg_core::FcgError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallMethod {
    Brew,
    Cargo,
    Standalone,
}

fn detect_install_method() -> InstallMethod {
    if let Ok(exe) = std::env::current_exe() {
        let lower = exe.to_string_lossy().to_ascii_lowercase();
        if lower.contains("/cellar/")
            || lower.contains("/homebrew/")
            || lower.contains("/linuxbrew/")
        {
            return InstallMethod::Brew;
        }
        if lower.contains("/.cargo/bin/") || lower.contains("\\.cargo\\bin\\") {
            return InstallMethod::Cargo;
        }
    }
    InstallMethod::Standalone
}

fn has_command(cmd: &str) -> bool {
    Command::new(cmd)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

pub fn run_update(check_only: bool, method_override: &str) -> Result<(), FcgError> {
    let current = env!("CARGO_PKG_VERSION");
    let method = match method_override.to_ascii_lowercase().as_str() {
        "brew" | "homebrew" => InstallMethod::Brew,
        "cargo" => InstallMethod::Cargo,
        "auto" | "" => {
            let detected = detect_install_method();
            if detected == InstallMethod::Standalone {
                if has_command("brew") {
                    InstallMethod::Brew
                } else if has_command("cargo") {
                    InstallMethod::Cargo
                } else {
                    InstallMethod::Standalone
                }
            } else {
                detected
            }
        }
        other => {
            return Err(FcgError::InvalidInput(format!(
                "unsupported update method `{other}` (use `auto`, `brew`, or `cargo`)"
            )));
        }
    };

    println!("fcg current version: v{current}");

    match method {
        InstallMethod::Brew => {
            if check_only {
                println!("checking Homebrew for updates (`brew outdated TechDev009/tap/fcg`)...");
                let status = Command::new("brew")
                    .args(["outdated", "TechDev009/tap/fcg"])
                    .status()?;
                // `brew outdated` exits 0 when up-to-date and may exit 1 when an update is available.
                if status.code().is_some_and(|c| c != 0 && c != 1) {
                    return Err(FcgError::InvalidInput(
                        "brew outdated returned an unexpected error".into(),
                    ));
                }
                return Ok(());
            }
            println!("upgrading via Homebrew (`brew upgrade TechDev009/tap/fcg`)...");
            let status = Command::new("brew")
                .args(["upgrade", "TechDev009/tap/fcg"])
                .status()?;
            if !status.success() {
                return Err(FcgError::InvalidInput(
                    "brew upgrade failed; try `brew update && brew upgrade TechDev009/tap/fcg`"
                        .into(),
                ));
            }
        }
        InstallMethod::Cargo => {
            if check_only {
                println!("checking crates.io (`cargo search fcg-cli --limit 1`)...");
                let status = Command::new("cargo")
                    .args(["search", "fcg-cli", "--limit", "1"])
                    .status()?;
                if !status.success() {
                    return Err(FcgError::InvalidInput(
                        "cargo search returned a non-zero status".into(),
                    ));
                }
                return Ok(());
            }
            println!("upgrading via Cargo (`cargo install fcg-cli --locked`)...");
            let status = Command::new("cargo")
                .args(["install", "fcg-cli", "--locked"])
                .status()?;
            if !status.success() {
                return Err(FcgError::InvalidInput(
                    "cargo install fcg-cli failed".into(),
                ));
            }
        }
        InstallMethod::Standalone => {
            println!("installed as a standalone binary (neither Homebrew nor Cargo detected).");
            println!("upgrade using one of:");
            println!("  brew upgrade TechDev009/tap/fcg");
            println!("  cargo install fcg-cli --locked");
            println!("  # or re-run the bundled install.sh / install.ps1 script from the release");
        }
    }

    Ok(())
}
