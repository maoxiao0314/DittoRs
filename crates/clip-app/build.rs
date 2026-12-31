use std::{env, fs, io, path::Path};

fn main() -> io::Result<()> {
    println!("cargo::rerun-if-changed=../../CHANGELOG.md");
    let dir = env::var_os("OUT_DIR").ok_or(io::ErrorKind::NotFound)?;
    let version = env!("CARGO_PKG_VERSION");
    let tag = format!("v{version}");
    let mut notes = String::new();
    let mut found = false;
    let mut fence = None;
    for line in include_str!("../../CHANGELOG.md").lines() {
        if let Some(marker) = fence {
            if line.trim() == marker {
                fence = None;
            }
        } else if let Some(header) = line.strip_prefix("## ") {
            if found {
                break;
            }
            found = header.split_whitespace().next() == Some(tag.as_str());
            continue;
        } else {
            fence = ["```", "~~~"]
                .into_iter()
                .find(|m| line.trim_start().starts_with(m));
        }
        if found {
            notes.push_str(line);
            notes.push('\n');
        }
    }
    fs::write(Path::new(&dir).join("release-notes.md"), notes)?;
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }

    println!("cargo::rerun-if-changed=dittors.rc");
    println!("cargo::rerun-if-changed=../../assets/dittors.ico");
    println!("cargo::rerun-if-changed=../../assets/paused.ico");
    println!("cargo::rerun-if-env-changed=RC_PATH");

    // GPUI supplies the only RT_MANIFEST. Both resource compilers use the same icon and version.
    let input = Path::new(&dir).join("dittors.rc");
    let resource = include_str!("dittors.rc")
        .replace("@VERSION@", version)
        .replace("@NUMERIC@", &format!("{},0", version.replace('.', ",")));
    fs::write(&input, resource)?;
    compile(&input)
}

#[cfg(windows)]
fn compile(input: &Path) -> io::Result<()> {
    winresource::WindowsResource::new()
        .set_resource_file(&input.to_string_lossy())
        .compile_for("dittors")
}

// Cargo selects build dependencies for the host, so a Linux cross build uses LLVM directly.
#[cfg(not(windows))]
fn compile(input: &Path) -> io::Result<()> {
    let output = input.with_extension("res");
    let status =
        std::process::Command::new(env::var_os("RC_PATH").unwrap_or_else(|| "llvm-rc".into()))
            .args(["/C", "65001", "/FO"])
            .arg(&output)
            .arg("--")
            .arg(input)
            .status()?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "resource compiler exited with {status}"
        )));
    }
    println!("cargo:rustc-link-arg-bin=dittors={}", output.display());
    Ok(())
}
