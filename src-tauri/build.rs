fn main() {
    tauri_build::build();

    // tauri_build only tracks tauri.conf.json; without these, icon art changes
    // don't rerun this script and the exe keeps stale embedded RT_ICONs.
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/icon-source.png");
    println!("cargo:rerun-if-changed=icons/32x32.png");
    println!("cargo:rerun-if-changed=icons/128x128.png");
    println!("cargo:rerun-if-changed=icons/128x128@2x.png");
    println!("cargo:rerun-if-changed=icons/icon.icns");
    println!("cargo:rerun-if-changed=icons/icon.png");

    // `cargo test` harness exes don't inherit the app manifest that tauri-build
    // embeds into the bin target. Without the Common-Controls v6 assembly
    // dependency, Windows binds TaskDialogIndirect (used by the dialog plugin)
    // against the v5 stub in System32 and the test binary dies at startup with
    // STATUS_ENTRYPOINT_NOT_FOUND (0xc0000139). Embed a minimal v6 manifest
    // into test targets so unit tests can run.
    #[cfg(windows)]
    {
        let manifest = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
            .join("test.manifest");
        println!("cargo:rerun-if-changed={}", manifest.display());
        println!("cargo:rustc-link-arg-tests=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg-tests=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
}
