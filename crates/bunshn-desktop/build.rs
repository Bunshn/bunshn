//! Embeds the app icon (resource 1: GPUI uses it for the window and taskbar, `tray.rs` for
//! the tray) and the name and version Windows shows for the program in Windows builds.

fn main() {
    println!("cargo:rerun-if-changed=bunshn-desktop.rc");
    println!("cargo:rerun-if-changed=assets/icon/bunshn.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Drawing nests deeply, and unoptimised code needs more than the 1 MB that a program gets.
        if std::env::var("PROFILE").as_deref() == Ok("debug")
            && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        {
            println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        }
        let numbers = concat!(
            "NUMBERS=",
            env!("CARGO_PKG_VERSION_MAJOR"),
            ",",
            env!("CARGO_PKG_VERSION_MINOR"),
            ",",
            env!("CARGO_PKG_VERSION_PATCH"),
            ",0"
        );
        let version = concat!("VERSION=\"", env!("CARGO_PKG_VERSION"), "\"");
        embed_resource::compile("bunshn-desktop.rc", [numbers, version])
            .manifest_optional()
            .expect("embedding the app icon and version");
    }
}
