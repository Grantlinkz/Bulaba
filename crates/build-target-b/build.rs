use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ui_dir = manifest_dir.join("..").join("..").join("ui");
    let dist_index = ui_dir
        .join("dist")
        .join("target-b-companion")
        .join("index.html");
    let dist_js = ui_dir
        .join("dist")
        .join("target-b-companion")
        .join("assets")
        .join("main.js");

    println!("cargo:rerun-if-changed=../../ui/package.json");
    println!("cargo:rerun-if-changed=../../ui/scripts/build.mjs");
    println!("cargo:rerun-if-changed=../../ui/target-b-companion/index.html");
    println!("cargo:rerun-if-changed=../../ui/target-b-companion/src/main.ts");
    println!("cargo:rerun-if-changed=../../ui/target-b-companion/src/companionController.ts");
    println!("cargo:rerun-if-changed=../../ui/target-b-companion/src/ipc.ts");

    if !dist_index.exists() || !dist_js.exists() {
        let npm_bin = if cfg!(windows) { "npm.cmd" } else { "npm" };
        if !ui_dir.join("node_modules").exists() {
            let install_status = Command::new(npm_bin)
                .arg("ci")
                .current_dir(&ui_dir)
                .status()
                .expect("failed to invoke npm ci for Target B UI");
            assert!(install_status.success(), "npm ci failed for Target B UI");
        }

        let build_status = Command::new(npm_bin)
            .args(["run", "build"])
            .current_dir(&ui_dir)
            .status()
            .expect("failed to invoke npm run build for Target B UI");
        assert!(
            build_status.success(),
            "npm run build failed for Target B UI"
        );
    }

    tauri_build::build();
}
