fn main() {
    // Lets tunnel.rs find the dev-layout sidecar
    // (src-tauri/binaries/wireproxy-<target-triple>) when running
    // from a source checkout instead of a packaged app.
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=Z_DECK_TARGET_TRIPLE={target}");
    // Stamp the CI build number (GitHub Actions run number; the
    // macOS release tag is build-<run>) for the automatic update
    // check. Local builds stamp 0 and never claim an update.
    let build = std::env::var("GITHUB_RUN_NUMBER")
        .ok()
        .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_else(|| "0".to_string());
    println!("cargo:rustc-env=Z_DECK_BUILD={build}");
    println!("cargo:rerun-if-env-changed=GITHUB_RUN_NUMBER");
    tauri_build::build()
}
