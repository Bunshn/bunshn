use std::path::{Path, PathBuf};

use tern_client::{ClientRx, ClientTx, Welcome, connect, load_pairing};
use tern_protocol::{
    ClientMsg, Event, Pairing, Request, Response, Role, ServerMsg, Thread, ThreadStatus,
};
use tern_server::{Config, Server};

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tern-test-{label}-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn start(data_dir: &Path) -> Server {
    Server::start(Config {
        data_dir: data_dir.to_path_buf(),
        addr: "127.0.0.1:0".parse().unwrap(),
    })
    .await
    .unwrap()
}

/// Send a request, then read until its response and `n_events` events have arrived.
async fn call(
    tx: &mut ClientTx,
    rx: &mut ClientRx,
    id: u64,
    req: Request,
    n_events: usize,
) -> (Response, Vec<(u64, Event)>) {
    tx.send(&ClientMsg::Request { id, req }).await.unwrap();
    let (mut response, mut events) = (None, Vec::new());
    while response.is_none() || events.len() < n_events {
        match rx.recv().await.unwrap() {
            ServerMsg::Response { id: rid, result } => {
                assert_eq!(rid, id);
                response = Some(result.unwrap());
            }
            ServerMsg::Event { seq, event } => events.push((seq, event)),
            other => panic!("unexpected {other:?}"),
        }
    }
    (response.unwrap(), events)
}

async fn recv_events(rx: &mut ClientRx, n: usize) -> Vec<(u64, Event)> {
    let mut out = Vec::new();
    while out.len() < n {
        let ServerMsg::Event { seq, event } = rx.recv().await.unwrap() else {
            panic!("not an event")
        };
        out.push((seq, event));
    }
    out
}

async fn welcome(pairing: &Pairing, last_seq: Option<u64>) -> (ClientTx, ClientRx, Welcome) {
    connect(pairing, last_seq).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn end_to_end() {
    let data = temp_dir("data");
    let project_dir = temp_dir("project");
    let server = start(&data).await;
    let pairing = server.pairing().clone();
    assert_eq!(load_pairing(&data).unwrap(), pairing);

    // Fresh server: Welcome carries an empty snapshot.
    let (mut tx, mut rx, w) = welcome(&pairing, None).await;
    assert_eq!(w.seq, 0);
    let snap = w.snapshot.expect("snapshot on first connect");
    assert!(snap.projects.is_empty() && snap.threads.is_empty());

    let (resp, events) = call(
        &mut tx,
        &mut rx,
        1,
        Request::AddProject {
            path: project_dir.to_string_lossy().into(),
        },
        1,
    )
    .await;
    let Response::Project(project) = resp else {
        panic!("expected project")
    };
    assert_eq!(events, vec![(1, Event::ProjectAdded(project.clone()))]);

    // Same path again is rejected and logs nothing.
    tx.send(&ClientMsg::Request {
        id: 2,
        req: Request::AddProject {
            path: project.path.clone(),
        },
    })
    .await
    .unwrap();
    let ServerMsg::Response { result, .. } = rx.recv().await.unwrap() else {
        panic!()
    };
    assert!(result.is_err());

    let (resp, events) = call(
        &mut tx,
        &mut rx,
        3,
        Request::CreateThread {
            project_id: project.id.clone(),
            title: "first".into(),
        },
        1,
    )
    .await;
    let Response::Thread(thread) = resp else {
        panic!("expected thread")
    };
    assert_eq!(thread.status, ThreadStatus::Idle);
    assert_eq!(events, vec![(2, Event::ThreadCreated(thread.clone()))]);

    let (resp, events) = call(
        &mut tx,
        &mut rx,
        4,
        Request::SendPrompt {
            thread_id: thread.id.clone(),
            text: "hello".into(),
        },
        3,
    )
    .await;
    assert_eq!(resp, Response::Ok);
    let msg = |role, text: &str| Event::MessageAppended {
        thread_id: thread.id.clone(),
        role,
        text: text.into(),
    };
    assert_eq!(events[0], (3, msg(Role::User, "hello")));
    assert_eq!(events[1], (4, msg(Role::Assistant, "echo: hello")));
    let (5, Event::ThreadUpdated(Thread { updated_at, .. })) = events[2] else {
        panic!("expected ThreadUpdated")
    };
    assert!(updated_at >= thread.updated_at);

    // GetMessages returns the stored history in order.
    let (resp, _) = call(
        &mut tx,
        &mut rx,
        50,
        Request::GetMessages {
            thread_id: thread.id.clone(),
        },
        0,
    )
    .await;
    let Response::Messages(msgs) = resp else {
        panic!("expected messages")
    };
    let got: Vec<_> = msgs.iter().map(|m| (m.role, m.text.as_str())).collect();
    assert_eq!(
        got,
        vec![(Role::User, "hello"), (Role::Assistant, "echo: hello")]
    );
    assert!(msgs.iter().all(|m| m.thread_id == thread.id) && msgs[0].id < msgs[1].id);

    // Unknown thread is a NotFound error.
    tx.send(&ClientMsg::Request {
        id: 5,
        req: Request::SendPrompt {
            thread_id: tern_protocol::ThreadId("nope".into()),
            text: "x".into(),
        },
    })
    .await
    .unwrap();
    let ServerMsg::Response { result: Err(e), .. } = rx.recv().await.unwrap() else {
        panic!()
    };
    assert_eq!(e.code, tern_protocol::ErrorCode::NotFound);

    tx.send(&ClientMsg::Request {
        id: 51,
        req: Request::GetMessages {
            thread_id: tern_protocol::ThreadId("nope".into()),
        },
    })
    .await
    .unwrap();
    let ServerMsg::Response { result: Err(e), .. } = rx.recv().await.unwrap() else {
        panic!()
    };
    assert_eq!(e.code, tern_protocol::ErrorCode::NotFound);

    // A second client sees live events from the first.
    let (_tx2, mut rx2, w2) = welcome(&pairing, Some(5)).await;
    assert!(w2.snapshot.is_none() && w2.seq == 5);
    call(
        &mut tx,
        &mut rx,
        6,
        Request::CreateThread {
            project_id: project.id.clone(),
            title: "second".into(),
        },
        1,
    )
    .await;
    let live = recv_events(&mut rx2, 1).await;
    assert_eq!(live[0].0, 6);

    // Reconnect with last_seq: only the missed events, no snapshot.
    let (_t, mut r, w) = welcome(&pairing, Some(1)).await;
    assert!(w.snapshot.is_none());
    assert_eq!(w.seq, 6);
    let replay = recv_events(&mut r, 5).await;
    assert_eq!(
        replay.iter().map(|e| e.0).collect::<Vec<_>>(),
        vec![2, 3, 4, 5, 6]
    );
    assert!(matches!(replay[0].1, Event::ThreadCreated(_)));

    // Fully caught up: nothing to replay.
    let (_t, _r, w) = welcome(&pairing, Some(6)).await;
    assert!(w.snapshot.is_none());

    // Unknown seq (ahead of the log) falls back to a snapshot.
    let (_t, _r, w) = welcome(&pairing, Some(999)).await;
    let snap = w.snapshot.expect("snapshot");
    assert_eq!((snap.projects.len(), snap.threads.len()), (1, 2));

    // State and identity survive a restart.
    drop((tx, rx, _tx2, rx2));
    server.shutdown().await;
    let server = start(&data).await;
    let again = server.pairing();
    assert_eq!(
        (&again.cert_sha256, &again.token),
        (&pairing.cert_sha256, &pairing.token)
    );
    let (_t, _r, w) = welcome(again, None).await;
    assert_eq!(w.seq, 6);
    assert_eq!(w.snapshot.unwrap().threads.len(), 2);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_bad_credentials() {
    let data = temp_dir("auth");
    let server = start(&data).await;
    let good = server.pairing().clone();

    let bad_token = Pairing {
        token: "wrong".into(),
        ..good.clone()
    };
    let err = connect(&bad_token, None)
        .await
        .err()
        .expect("bad token must fail");
    assert!(format!("{err:#}").contains("bad token"), "{err:#}");

    let bad_fp = Pairing {
        cert_sha256: "00".repeat(32),
        ..good.clone()
    };
    let err = connect(&bad_fp, None)
        .await
        .err()
        .expect("wrong fingerprint must fail");
    assert!(format!("{err:#}").contains("handshake"), "{err:#}");

    server.shutdown().await;
}
