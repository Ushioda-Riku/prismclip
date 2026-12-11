fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/prismclip.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_manifest_file("app.manifest");
        if std::path::Path::new("assets/prismclip.ico").exists() {
            res.set_icon("assets/prismclip.ico");
        }
        res.set("ProductName", "PrismClip");
        res.set("FileDescription", "PrismClip - Native Windows 11 Fluent 2 Clipboard HUD");
        res.set("LegalCopyright", "PrismClip");
        if let Err(e) = res.compile() {
            println!("cargo:warning=winresource compile skipped: {e}");
        }
    }
}
