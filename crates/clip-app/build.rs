use std::{env, io};

fn main() -> io::Result<()> {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }

    const ICON: &str = "../../assets/dittors.ico";
    println!("cargo::rerun-if-changed={ICON}");
    println!("cargo::rerun-if-env-changed=RC_PATH");

    // GPUI supplies RT_MANIFEST #1 (PerMonitorV2). Linking a second copy conflicts on MSVC.
    winresource::WindowsResource::new()
        .set_icon(ICON)
        .set("ProductName", "DittoRS")
        .set("FileDescription", "DittoRS Clipboard Manager")
        .set("InternalName", "dittors")
        .set("OriginalFilename", "dittors.exe")
        .compile_for("dittors")
}
