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

    let tracked_inputs = [
        "../../ui/package.json",
        "../../ui/package-lock.json",
        "../../ui/scripts/build.mjs",
        "../../ui/shared/src/components.ts",
        "../../ui/shared/src/logger.ts",
        "../../ui/shared/src/types.ts",
        "../../ui/target-b-companion/index.html",
        "../../ui/target-b-companion/src/main.ts",
        "../../ui/target-b-companion/src/companionController.ts",
        "../../ui/target-b-companion/src/ipc.ts",
    ];
    for input in &tracked_inputs {
        println!("cargo:rerun-if-changed={input}");
    }

    let oldest_dist_mtime = [
        dist_index.metadata().and_then(|m| m.modified()).ok(),
        dist_js.metadata().and_then(|m| m.modified()).ok(),
    ]
    .into_iter()
    .collect::<Option<Vec<_>>>()
    .and_then(|mtimes| mtimes.into_iter().min());

    let inputs_newer = oldest_dist_mtime.is_some_and(|dist_mtime| {
        tracked_inputs.iter().any(|rel| {
            let path = manifest_dir.join(rel);
            path.metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|mtime| mtime > dist_mtime)
        })
    });

    if !dist_index.exists() || !dist_js.exists() || inputs_newer {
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
