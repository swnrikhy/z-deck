fn main() {
    // Lets tunnel.rs find the dev-layout sidecar
    // (src-tauri/binaries/wireproxy-<target-triple>) when running
    // from a source checkout instead of a packaged app.
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=Z_DECK_TARGET_TRIPLE={target}");
    tauri_build::build()
}
