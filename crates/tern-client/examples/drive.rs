//! Dev tool: end-to-end driver. Adds a project, sends a prompt, prints streamed events and
//! allows any approval. `cargo run -p tern-client --example drive --features smol -- \
//!   [--data-dir DIR] --path PROJECT_DIR [--model haiku] [--prompt TEXT] [--hold]` (`--hold` leaves the first approval pending)

use anyhow::{Result, bail};
use tern_client::{ClientRx, ClientTx, connect, default_data_dir, load_pairing};
use tern_protocol::{
    ApprovalDecision, ClientMsg, Event, PermissionMode, Request, Response, ServerMsg,
};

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
    let (mut dir, mut path, mut model, mut prompt) = (None, None, Some("haiku".to_owned()), None);
    let mut hold = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--hold" {
            hold = true;
            continue;
        }
        match (a.as_str(), args.next()) {
            ("--data-dir", v) => dir = v,
            ("--path", v) => path = v,
            ("--model", v) => model = v,
            ("--prompt", v) => prompt = v,
            _ => bail!("usage: drive [--data-dir D] --path P [--model M] [--prompt T]"),
        }
    }
    let dir = dir
        .map(Into::into)
        .or_else(default_data_dir)
        .expect("no data dir");
    let Some(path) = path else {
        bail!("--path required")
    };
    let prompt = prompt.unwrap_or_else(|| {
        "Run the shell command `echo tern-e2e` with the Bash tool, then say done.".into()
    });
    let pairing = load_pairing(&dir)?;
    smol::block_on(async {
        let (mut tx, mut rx, _) = connect(&pairing, None).await?;
        let p = match call(
            &mut tx,
            &mut rx,
            1,
            Request::AddProject { path: path.clone() },
        )
        .await
        {
            Ok(Response::Project(p)) => p,
            // Already added: reuse it, so several turns can run on one thread.
            _ => {
                let Response::Projects(ps) =
                    call(&mut tx, &mut rx, 9, Request::ListProjects).await?
                else {
                    bail!("unexpected response")
                };
                let norm = |s: &str| s.replace('\\', "/").to_lowercase();
                let Some(p) = ps.into_iter().find(|p| norm(&p.path) == norm(&path)) else {
                    bail!("project not found")
                };
                p
            }
        };
        let thread_id = p.default_thread_id;
        call(
            &mut tx,
            &mut rx,
            2,
            Request::SetThreadOptions {
                thread_id: thread_id.clone(),
                model,
                permission_mode: PermissionMode::Default,
            },
        )
        .await?;
        call(
            &mut tx,
            &mut rx,
            3,
            Request::SendPrompt {
                thread_id: thread_id.clone(),
                text: prompt,
            },
        )
        .await?;
        let mut next = 4;
        loop {
            match rx.recv().await? {
                ServerMsg::Ephemeral(e) => println!("delta {e:?}"),
                ServerMsg::Event { event, .. } => {
                    println!("{event:?}");
                    match event {
                        Event::ApprovalRequested { .. } if hold => return Ok(()),
                        Event::ApprovalRequested { approval_id, .. } => {
                            call(
                                &mut tx,
                                &mut rx,
                                next,
                                Request::AnswerApproval {
                                    approval_id,
                                    decision: ApprovalDecision::AllowOnce,
                                    message: None,
                                },
                            )
                            .await?;
                            next += 1;
                        }
                        Event::TurnCompleted { ok, .. } => {
                            if let Response::Timeline(t) =
                                call(&mut tx, &mut rx, next, Request::GetTimeline { thread_id })
                                    .await?
                            {
                                println!("timeline: {t:#?}");
                            }
                            tx.close();
                            if !ok {
                                bail!("turn failed");
                            }
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    })
}
