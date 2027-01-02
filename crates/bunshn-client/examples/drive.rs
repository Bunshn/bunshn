//! Dev tool: end-to-end driver. Adds a project, sends a prompt, prints streamed events and
//! allows any approval. `cargo run -p bunshn-client --example drive --features smol -- \
//!   [--data-dir DIR] --path PROJECT_DIR [--model haiku] [--prompt TEXT] [--hold]
//!   [--provider claude|opencode|codex|grok|antigravity] [--mode default|edits|plan|bypass] [--wait SECS]
//!   [--new TITLE] [--agent ID] [--scripts on|off]`
//! (`--hold` leaves the first approval pending; `--wait` pauses before each approval, for
//! recordings; `--provider` switches the thread's harness, so pass it on the first run only;
//! `--new` runs in a new thread with that title instead of the project's default thread;
//! `--scripts` sets the server's switch for code mode first)

use anyhow::{Result, bail};
use bunshn_client::{ClientRx, ClientTx, connect, default_data_dir, load_pairing};
use bunshn_protocol::{
    ApprovalDecision, ClientMsg, Event, PermissionMode, Provider, Request, Response, ServerMsg,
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
    let mut new_title = None;
    let mut agent = None;
    let mut scripts = None;
    let (mut provider, mut mode, mut wait) = (None, PermissionMode::Default, 0u64);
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
            ("--provider", Some(v)) => {
                provider = Some(match v.as_str() {
                    "claude" => Provider::ClaudeCode,
                    "opencode" => Provider::OpenCode,
                    "codex" => Provider::Codex,
                    "grok" => Provider::Grok,
                    "antigravity" => Provider::Antigravity,
                    _ => bail!("unknown provider {v}"),
                })
            }
            ("--mode", Some(v)) => {
                mode = match v.as_str() {
                    "default" => PermissionMode::Default,
                    "edits" => PermissionMode::AcceptEdits,
                    "plan" => PermissionMode::Plan,
                    "bypass" => PermissionMode::BypassPermissions,
                    _ => bail!("unknown mode {v}"),
                }
            }
            ("--wait", Some(v)) => wait = v.parse()?,
            ("--new", v) => new_title = v,
            ("--agent", v) => agent = v,
            ("--scripts", Some(v)) => scripts = Some(v == "on"),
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
        "Run the shell command `echo bunshn-e2e` with the Bash tool, then say done.".into()
    });
    let pairing = load_pairing(&dir)?;
    smol::block_on(async {
        let (mut tx, mut rx, _) = connect(&pairing, None).await?;
        if let Some(on) = scripts {
            call(&mut tx, &mut rx, 14, Request::SetCodeMode { on }).await?;
        }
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
        let thread_id = match new_title {
            Some(title) => {
                let Response::Thread(t) = call(
                    &mut tx,
                    &mut rx,
                    10,
                    Request::CreateThread {
                        project_id: p.id.clone(),
                        title,
                        provider: provider.unwrap_or(Provider::ClaudeCode),
                        model: model.clone(),
                        permission_mode: mode,
                    },
                )
                .await?
                else {
                    bail!("unexpected response")
                };
                // Created with its harness already; switching would add a "Switched to" note.
                provider = None;
                t.id
            }
            None => p.default_thread_id,
        };
        if let Some(provider) = provider {
            call(
                &mut tx,
                &mut rx,
                11,
                Request::SetThreadProvider {
                    thread_id: thread_id.clone(),
                    provider,
                    model: model.clone(),
                },
            )
            .await?;
        }
        call(
            &mut tx,
            &mut rx,
            2,
            Request::SetThreadOptions {
                thread_id: thread_id.clone(),
                model,
                permission_mode: mode,
            },
        )
        .await?;
        if let Some(agent) = agent {
            let list = Request::ListAgents {
                thread_id: thread_id.clone(),
            };
            println!("{:?}", call(&mut tx, &mut rx, 12, list).await?);
            let req = Request::SetThreadAgent {
                thread_id: thread_id.clone(),
                agent: Some(agent),
            };
            call(&mut tx, &mut rx, 13, req).await?;
        }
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
                            if wait > 0 {
                                smol::Timer::after(std::time::Duration::from_secs(wait)).await;
                            }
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
