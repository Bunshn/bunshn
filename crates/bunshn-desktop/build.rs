//! Embeds the app icon (resource 1: GPUI uses it for the window and taskbar, `tray.rs` for
//! the tray) in Windows builds.

fn main() {
    println!("cargo:rerun-if-changed=bunshn-desktop.rc");
    println!("cargo:rerun-if-changed=assets/icon/bunshn.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("bunshn-desktop.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("embedding the app icon");
    }
}
