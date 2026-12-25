//! The messages that must mean the same to every version ever released, byte for byte: a client
//! and a server of different protocols update each other with them. There is no way to
//! regenerate `frozen.txt`: a line there never changes, also when `PROTOCOL_VERSION` does
//! (`packaging/release/protocol.mjs` checks that against the last release). New lines only for
//! new messages.

use bunshn_protocol::{ClientMsg, ServerMsg, UpdateAsk, UpdateState, UpdateStep, encode};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn frozen_messages_keep_their_bytes() {
    use UpdateAsk as A;
    use UpdateStep as S;
    let mut got = Vec::new();
    for ask in [A::Look, A::WhenIdle, A::Now, A::Cancel] {
        let msg = ClientMsg::Update {
            token: "token".into(),
            ask,
        };
        got.push(format!(
            "ClientMsg::Update>{ask:?} {}",
            hex(&encode(&msg).unwrap())
        ));
    }
    let steps = [
        S::Newest,
        S::Available,
        S::Waiting,
        S::Downloading,
        S::Restarting,
        S::ByHand,
        S::Failed,
    ];
    for step in steps {
        let msg = ServerMsg::Update(UpdateState {
            version: "0.5.0".into(),
            protocol: 10,
            next: Some("0.6.0".into()),
            next_protocol: Some(11),
            step,
            words: "why".into(),
        });
        got.push(format!(
            "ServerMsg::Update>{step:?} {}",
            hex(&encode(&msg).unwrap())
        ));
    }
    let bare = ServerMsg::Update(UpdateState {
        version: "0.5.0".into(),
        protocol: 10,
        next: None,
        next_protocol: None,
        step: S::Newest,
        words: String::new(),
    });
    got.push(format!(
        "ServerMsg::Update>bare {}",
        hex(&encode(&bare).unwrap())
    ));
    let want: Vec<&str> = include_str!("frozen.txt").lines().collect();
    assert_eq!(
        got, want,
        "a frozen message changed: released peers cannot read it"
    );
}
