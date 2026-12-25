//! The messages that must mean the same to every version ever released, byte for byte: a client
//! and a server of different protocols update each other with them. There is no way to
//! regenerate `frozen.txt`: a line there never changes, also when `PROTOCOL_VERSION` does
//! (`packaging/release/protocol.mjs` checks that against the last release). New lines only for
//! new messages.

use bunshn_protocol::{ClientMsg, ServerMsg, UpdateAsk, UpdateState, UpdateStep, decode, encode};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Exhaustive, so that a new variant does not compile until it is looked at here.
fn ask_name(ask: &UpdateAsk) -> &'static str {
    match ask {
        UpdateAsk::Look => "Look",
        UpdateAsk::WhenIdle => "WhenIdle",
        UpdateAsk::Now => "Now",
        UpdateAsk::Cancel => "Cancel",
    }
}

fn step_name(step: &UpdateStep) -> &'static str {
    match step {
        UpdateStep::Newest => "Newest",
        UpdateStep::Available => "Available",
        UpdateStep::Waiting => "Waiting",
        UpdateStep::Downloading => "Downloading",
        UpdateStep::Restarting => "Restarting",
        UpdateStep::ByHand => "ByHand",
        UpdateStep::Failed => "Failed",
    }
}

fn names<T>(all: &[T], name: fn(&T) -> &'static str) -> String {
    all.iter().map(name).collect::<Vec<_>>().join(",")
}

#[test]
fn frozen_messages_keep_their_bytes() {
    use UpdateAsk as A;
    use UpdateStep as S;
    let mut got = Vec::new();
    let asks = [A::Look, A::WhenIdle, A::Now, A::Cancel];
    for ask in asks {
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
    // An appended variant is a message that released peers cannot read, though no line above
    // changes: the variants are frozen too (`protocol.mjs` checks these lines against the
    // source).
    for (name, variants) in [
        ("UpdateAsk", names(&asks, ask_name)),
        ("UpdateStep", names(&steps, step_name)),
    ] {
        got.push(format!("enum {name} {variants}"));
    }
    // Nothing decodes past the last one.
    let mut past = encode(&ClientMsg::Update {
        token: "token".into(),
        ask: A::Cancel,
    })
    .unwrap();
    *past.last_mut().unwrap() = asks.len() as u8;
    assert!(decode::<ClientMsg>(&past).is_err(), "UpdateAsk has grown");
    let mut past = encode(&bare).unwrap();
    // The step stands before the empty words.
    let at = past.len() - 2;
    past[at] = steps.len() as u8;
    assert!(decode::<ServerMsg>(&past).is_err(), "UpdateStep has grown");
    let want: Vec<&str> = include_str!("frozen.txt").lines().collect();
    assert_eq!(
        got, want,
        "a frozen message changed: released peers cannot read it"
    );
}
