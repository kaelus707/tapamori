fn main() {
    const ICON: &str = "assets/tapamori.ico";
    println!("cargo:rerun-if-env-changed=CI");
    println!("cargo:rerun-if-changed={ICON}");

    // shortcut: icon embedded only in CI (no rc.exe locally), set CI=1 with a Windows SDK to embed locally
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var_os("CI").is_some()
    {
        winresource::WindowsResource::new()
            .set_icon(ICON)
            .compile()
            .expect("failed to embed Tapamori icon");
    }
}
