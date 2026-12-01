use futures_util::{SinkExt, StreamExt};
use tern_protocol::{ClientMsg, DEFAULT_ADDR, ServerMsg};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let listener = TcpListener::bind(DEFAULT_ADDR).await?;
    println!("tern-server listening on ws://{DEFAULT_ADDR}");
    loop {
        let (stream, _) = listener.accept().await?;
        tokio::spawn(async move {
            if let Err(e) = handle(stream).await {
                eprintln!("connection error: {e}");
            }
        });
    }
}

async fn handle(stream: TcpStream) -> anyhow::Result<()> {
    let mut ws = tokio_tungstenite::accept_async(stream).await?;
    while let Some(msg) = ws.next().await {
        let Message::Text(text) = msg? else { continue };
        let reply = match serde_json::from_str::<ClientMsg>(&text) {
            Ok(ClientMsg::Ping) => ServerMsg::Pong,
            // TODO: route to an agent provider (Codex / Claude) and stream deltas back.
            Ok(ClientMsg::SendPrompt { thread_id, text }) => ServerMsg::AgentDelta {
                thread_id,
                text: format!("echo: {text}"),
            },
            Err(e) => ServerMsg::Error { message: e.to_string() },
        };
        ws.send(Message::text(serde_json::to_string(&reply)?)).await?;
    }
    Ok(())
}
