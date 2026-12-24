#[cfg(target_os = "macos")]
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let mut native = cc::Build::new();
    for file in ["src/desktop.m", "src/menu.m", "src/vision.m"] {
        println!("cargo:rerun-if-changed={file}");
        native.file(file);
    }
    native
        .flag("-fobjc-arc")
        .flag("-fblocks")
        .compile("dittors_cocoa");
    for framework in [
        "AppKit",
        "Foundation",
        "Carbon",
        "ApplicationServices",
        "CoreGraphics",
        "CoreText",
        "UniformTypeIdentifiers",
        "Vision",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
