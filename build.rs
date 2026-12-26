// Embeds the app icon into the Windows executable.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon/Vantage.ico");
    println!("cargo:rerun-if-changed=assets/icon/Vantage-light.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("packaging/windows/vantage.rc", embed_resource::NONE)
            .manifest_optional()
            .ok();
    }
}
