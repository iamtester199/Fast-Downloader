fn main() {
    slint_build::compile("ui/main.slint").unwrap();
    // Program icon for the .exe (Explorer, taskbar, Alt-Tab). Non-fatal: a
    // machine without the resource compiler still builds, just without it.
    println!("cargo:rerun-if-changed=assets/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/app.ico");
        if let Err(e) = res.compile() {
            println!("cargo:warning=program icon not embedded: {e}");
        }
    }
}
