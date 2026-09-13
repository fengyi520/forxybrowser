fn main() {
    tauri_build::build();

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
