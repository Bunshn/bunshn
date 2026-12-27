//! Replaces `Bunshn.app` on macOS (`app.rs`).

fn main() -> anyhow::Result<()> {
    let args = std::env::args().skip(1);
    // The contract of all programs of a release: the version before asks this one.
    if std::env::args().nth(1).is_some_and(|a| a == "--version") {
        println!("bunshn-updater {}", bunshn_update::CURRENT);
        return Ok(());
    }
    bunshn_update::updater(args)
}
