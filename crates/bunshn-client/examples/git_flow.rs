//! Dev tool: headless end-to-end run of the M4 git flow against a running server. Builds a temp
//! git repo with a local bare `origin` under `--work`, then: adds the project, creates a thread,
//! moves it to a worktree, runs a haiku turn that writes a file, reads git status, generates a
//! commit message, commits, pushes and creates a pull request. The repo's origin is pointed at a
//! GitHub URL after the push, so without `gh` or credentials the PR ends in the compare URL.
//!
//! `cargo run -p bunshn-client --example git_flow --features smol -- --data-dir DIR --work WORKDIR`

// Tests and helpers start what they need (clippy.toml).
#![allow(clippy::disallowed_methods)]

use std::{path::Path, process::Command};

use anyhow::{Result, bail};
use bunshn_client::{ClientRx, ClientTx, connect, load_pairing};
use bunshn_protocol::{
    ApprovalDecision, ClientMsg, Event, PermissionMode, Provider, Request, Response, ServerMsg,
    Workspace,
};

async fn call(tx: &mut ClientTx, rx: &mut ClientRx, id: u64, req: Request) -> Result<Response> {
    tx.send(&ClientMsg::Request { id, req }).await?;
    loop {
        if let ServerMsg::Response { id: rid, result } = rx.recv().await?
            && rid == id
        {
            return result.map_err(|e| anyhow::anyhow!("{}", e.message));
        }
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").current_dir(dir).args(args).output()?;
    if !out.status.success() {
        bail!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn main() -> Result<()> {
    let (mut dir, mut work) = (None, None);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match (a.as_str(), args.next()) {
            ("--data-dir", v) => dir = v,
            ("--work", v) => work = v,
            _ => bail!("usage: git_flow --data-dir D --work W"),
        }
    }
    let (Some(dir), Some(work)) = (dir, work) else {
        bail!("--data-dir and --work are required")
    };
    let work = Path::new(&work);
    let (repo, bare) = (work.join("repo"), work.join("origin.git"));
    std::fs::create_dir_all(&repo)?;
    std::fs::create_dir_all(&bare)?;
    git(&bare, &["init", "-q", "--bare", "-b", "main"])?;
    git(&repo, &["init", "-q", "-b", "main"])?;
    git(&repo, &["config", "user.name", "Bunshn E2E"])?;
    git(&repo, &["config", "user.email", "e2e@example.com"])?;
    git(&repo, &["config", "commit.gpgsign", "false"])?;
    std::fs::write(repo.join("README.md"), "# e2e\n")?;
    git(&repo, &["add", "."])?;
    git(&repo, &["commit", "-qm", "init"])?;
    git(&repo, &["remote", "add", "origin", &bare.to_string_lossy()])?;
    git(&repo, &["push", "-q", "-u", "origin", "main"])?;
    println!("repo {} with origin {}", repo.display(), bare.display());

    let pairing = load_pairing(Path::new(&dir))?;
    smol::block_on(async {
        let (mut tx, mut rx, _) = connect(&pairing, None).await?;
        let mut id = 0u64;
        let mut next = || {
            id += 1;
            id
        };
        let Response::Project(p) = call(
            &mut tx,
            &mut rx,
            next(),
            Request::AddProject {
                path: repo.to_string_lossy().into_owned(),
            },
        )
        .await?
        else {
            bail!("expected project")
        };
        println!("project {} ({})", p.name, p.id.0);

        let Response::Thread(t) = call(
            &mut tx,
            &mut rx,
            next(),
            Request::CreateThread {
                project_id: p.id.clone(),
                title: "Add hello file".into(),
                provider: Provider::ClaudeCode,
                model: Some("haiku".into()),
                permission_mode: PermissionMode::AcceptEdits,
            },
        )
        .await?
        else {
            bail!("expected thread")
        };
        let thread_id = t.id.clone();
        println!(
            "thread {} workspace={:?} branch={:?}",
            thread_id.0, t.workspace, t.branch
        );

        let Response::Thread(t) = call(
            &mut tx,
            &mut rx,
            next(),
            Request::CreateWorktree {
                thread_id: thread_id.clone(),
                base: None,
            },
        )
        .await?
        else {
            bail!("expected thread")
        };
        let Workspace::Worktree { path, branch } = &t.workspace else {
            bail!("thread is not in a worktree")
        };
        println!("worktree {path} on branch {branch}");

        let Response::Branches(b) = call(
            &mut tx,
            &mut rx,
            next(),
            Request::ListBranches {
                thread_id: thread_id.clone(),
            },
        )
        .await?
        else {
            bail!("expected branches")
        };
        println!("branches {b:?}");

        call(
            &mut tx,
            &mut rx,
            next(),
            Request::SendPrompt {
                thread_id: thread_id.clone(),
                text: "Create a file named hello.txt in the current directory containing exactly: hi. Use the Write tool, then say done.".into(),
            },
        )
        .await?;
        loop {
            if let ServerMsg::Event { event, .. } = rx.recv().await? {
                match event {
                    Event::ApprovalRequested { approval_id, .. } => {
                        call(
                            &mut tx,
                            &mut rx,
                            next(),
                            Request::AnswerApproval {
                                approval_id,
                                decision: ApprovalDecision::AllowOnce,
                                message: None,
                            },
                        )
                        .await?;
                    }
                    Event::TurnCompleted { ok, error, .. } => {
                        println!("turn completed ok={ok} error={error:?}");
                        if !ok {
                            bail!("turn failed");
                        }
                        break;
                    }
                    Event::GitStatusChanged { status, .. } => println!(
                        "event GitStatusChanged dirty={:?}",
                        status
                            .dirty_files
                            .iter()
                            .map(|f| &f.path)
                            .collect::<Vec<_>>()
                    ),
                    _ => {}
                }
            }
        }

        let Response::GitStatus(st) = call(
            &mut tx,
            &mut rx,
            next(),
            Request::GetGitStatus {
                thread_id: thread_id.clone(),
            },
        )
        .await?
        else {
            bail!("expected status")
        };
        println!("status {st:#?}");
        if st.dirty_files.is_empty() {
            bail!("the turn left no changed file");
        }

        let msg = match call(
            &mut tx,
            &mut rx,
            next(),
            Request::GenerateCommitMessage {
                thread_id: thread_id.clone(),
            },
        )
        .await
        {
            Ok(Response::CommitMessage(m)) => {
                println!("generated message: {m:?}");
                m
            }
            other => {
                println!("generate failed ({other:?}); using a fallback message");
                "Add hello.txt".to_owned()
            }
        };
        call(
            &mut tx,
            &mut rx,
            next(),
            Request::Commit {
                thread_id: thread_id.clone(),
                message: msg,
                paths: None,
            },
        )
        .await?;
        println!("committed");
        call(
            &mut tx,
            &mut rx,
            next(),
            Request::Push {
                thread_id: thread_id.clone(),
            },
        )
        .await?;
        println!("pushed");
        // Pretend origin is GitHub so a pull request can be formed (no network is used).
        git(
            &repo,
            &[
                "config",
                "remote.origin.url",
                "https://github.com/acme/widgets.git",
            ],
        )?;
        let r = call(
            &mut tx,
            &mut rx,
            next(),
            Request::CreatePullRequest {
                thread_id: thread_id.clone(),
                title: "Add hello file".into(),
                body: "Created by the e2e run.".into(),
                base: None,
                draft: false,
            },
        )
        .await?;
        println!("pull request: {r:?}");
        let Response::PullRequest { url, number } = r else {
            bail!("expected pull request")
        };
        if number.is_some() || !url.contains("/compare/") {
            bail!("expected a compare URL, got {url} {number:?}");
        }
        let Response::GitStatus(st) = call(
            &mut tx,
            &mut rx,
            next(),
            Request::GetGitStatus { thread_id },
        )
        .await?
        else {
            bail!("expected status")
        };
        println!(
            "final: branch={:?} upstream={:?} ahead={} behind={} dirty={}",
            st.branch,
            st.upstream,
            st.ahead,
            st.behind,
            st.dirty_files.len()
        );
        tx.close();
        Ok(())
    })
}
