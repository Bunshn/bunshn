//! Dev tool: asks a running server to update itself now, as a phone does.
//! `cargo run -p bunshn-client --example ask_update --features smol -- DATA_DIR`

use anyhow::{Context as _, Result};
use bunshn_client::{ask_update, load_pairing, open_quic};
use bunshn_protocol::UpdateAsk;

fn main() -> Result<()> {
    let dir = std::env::args().nth(1).context("DATA_DIR")?;
    let pairing = load_pairing(dir.as_ref())?;
    smol::block_on(async {
        let (mut tx, mut rx) = open_quic(&pairing).await?;
        let state = ask_update(&mut tx, &mut rx, &pairing.token.0, UpdateAsk::Now).await?;
        println!("{state:?}");
        Ok(())
    })
}
