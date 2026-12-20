#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Err(err) = build_target_b::run() {
        tracing::error!(error = %err, "build-target-b exited with error");
        std::process::exit(1);
    }
}
