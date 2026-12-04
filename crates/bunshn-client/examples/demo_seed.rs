//! Dev tool: seed a running bunshn-server with demo projects and threads.
//! `cargo run -p bunshn-client --example demo_seed --features smol -- [--data-dir DIR]`

use anyhow::{Result, bail};
use bunshn_client::{ClientRx, ClientTx, connect, default_data_dir, load_pairing};
use bunshn_protocol::{ClientMsg, Request, Response, ServerMsg};

async fn call(tx: &mut ClientTx, rx: &mut ClientRx, id: u64, req: Request) -> Result<Response> {
    tx.send(&ClientMsg::Request { id, req }).await?;
    loop {
        if let ServerMsg::Response { id: rid, result } = rx.recv().await?
            && rid == id
        {
            return result.map_err(|e| anyhow::anyhow!("{e:?}"));
        }
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = match (args.next().as_deref(), args.next()) {
        (Some("--data-dir"), Some(d)) => d.into(),
        _ => default_data_dir().expect("no data dir"),
    };
    let pairing = load_pairing(&dir)?;
    smol::block_on(async {
        let (mut tx, mut rx, _) = connect(&pairing, None).await?;
        let mut id = 0;
        let seed = [
            (
                "D:\\Projects\\Bunshn",
                &[
                    "Fix WS reconnect race",
                    "Shell tool approvals",
                    "Composer as Textarea",
                ][..],
            ),
            (
                "D:\\GodotProjects\\escape-from-tonbridge",
                &["Fix chunk loader stutter", "Enemy AI pathing"][..],
            ),
        ];
        for (path, threads) in seed {
            id += 1;
            let Response::Project(p) = call(
                &mut tx,
                &mut rx,
                id,
                Request::AddProject { path: path.into() },
            )
            .await?
            else {
                bail!("unexpected response")
            };
            for title in threads {
                id += 1;
                let Response::Thread(_) = call(
                    &mut tx,
                    &mut rx,
                    id,
                    Request::CreateThread {
                        project_id: p.id.clone(),
                        title: (*title).into(),
                        provider: bunshn_protocol::Provider::ClaudeCode,
                        model: None,
                        permission_mode: bunshn_protocol::PermissionMode::Default,
                    },
                )
                .await?
                else {
                    bail!("unexpected response")
                };
            }
        }
        tx.close();
        println!("seeded {id} requests");
        Ok(())
    })
}
