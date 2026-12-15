fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/viz.m");
        cc::Build::new().file("src/viz.m").flag("-fobjc-arc").flag("-fmodules").compile("waddle_viz");
        for f in ["Foundation", "AVFoundation", "CoreMedia", "CoreVideo", "CoreGraphics", "CoreText", "Accelerate"] {
            println!("cargo:rustc-link-lib=framework={f}");
        }
    }
    tauri_build::build()
}
