use futures_lite::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use serde::{Serialize, de::DeserializeOwned};

/// Maximum payload size of one frame (16 MiB).
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("frame of {0} bytes exceeds the {MAX_FRAME} byte limit")]
    TooLarge(usize),
    #[error("truncated or inconsistent frame")]
    Malformed,
    #[error("codec: {0}")]
    Codec(#[from] postcard::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Encode `msg` as a complete frame (length prefix + payload).
pub fn encode<T: Serialize>(msg: &T) -> Result<Vec<u8>, FrameError> {
    let mut buf = postcard::to_extend(msg, vec![0u8; 4])?;
    let len = buf.len() - 4;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    buf[..4].copy_from_slice(&(len as u32).to_le_bytes());
    Ok(buf)
}

/// Decode one complete frame produced by [`encode`].
pub fn decode<T: DeserializeOwned>(frame: &[u8]) -> Result<T, FrameError> {
    let (prefix, payload) = frame
        .split_first_chunk::<4>()
        .ok_or(FrameError::Malformed)?;
    let len = u32::from_le_bytes(*prefix) as usize;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    if payload.len() != len {
        return Err(FrameError::Malformed);
    }
    Ok(postcard::from_bytes(payload)?)
}

pub async fn write_frame<T, W>(w: &mut W, msg: &T) -> Result<(), FrameError>
where
    T: Serialize,
    W: AsyncWrite + Unpin,
{
    let frame = encode(msg)?;
    w.write_all(&frame).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_frame<T, R>(r: &mut R) -> Result<T, FrameError>
where
    T: DeserializeOwned,
    R: AsyncRead + Unpin,
{
    decode_payload(&read_payload(r).await?)
}

/// [`read_frame`] from a peer that has yet to prove itself: only the first `max` bytes are read,
/// and a frame that is not complete by then fails.
pub async fn read_frame_within<T, R>(r: &mut R, max: u64) -> Result<T, FrameError>
where
    T: DeserializeOwned,
    R: AsyncRead + Unpin,
{
    read_frame(&mut r.take(max)).await
}

/// Decode a payload from [`read_payload`].
pub fn decode_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, FrameError> {
    Ok(postcard::from_bytes(payload)?)
}

/// The next frame's undecoded payload.
pub async fn read_payload<R: AsyncRead + Unpin>(r: &mut R) -> Result<Vec<u8>, FrameError> {
    let mut prefix = [0u8; 4];
    r.read_exact(&mut prefix).await?;
    let len = u32::from_le_bytes(prefix) as usize;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    // Grow with the bytes that arrive: a peer that only claims a large frame (before it
    // authenticates, say) gets nothing reserved for it.
    let mut payload = Vec::new();
    (&mut *r).take(len as u64).read_to_end(&mut payload).await?;
    if payload.len() != len {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
    }
    Ok(payload)
}

/// The request id of a `ServerMsg::Response` payload this build cannot decode in full (a newer
/// server appended a field or variant), so the request can still be answered with an error.
pub fn response_id(payload: &[u8]) -> Option<u64> {
    // postcard writes the variant index, then the fields in order: `Response` is variant 1.
    match postcard::take_from_bytes::<(u32, u64)>(payload) {
        Ok(((1, id), _)) => Some(id),
        _ => None,
    }
}

/// The protocol version in a `ServerMsg::Welcome` payload this build cannot decode in full.
pub fn welcome_protocol(payload: &[u8]) -> Option<u32> {
    // `Welcome` is variant 0: `server_version`, then `protocol_version`.
    match postcard::take_from_bytes::<(u32, String, u32)>(payload) {
        Ok(((0, _, v), _)) => Some(v),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ApprovalDecision, ApprovalId, ClientMsg, EphemeralEvent, Event, Message, Request, Response,
        Role, ServerMsg, ThreadId, TurnId, Usage,
    };
    use futures_lite::future::block_on;
    use futures_lite::io::Cursor;

    fn sample() -> ClientMsg {
        ClientMsg::Request {
            id: 7,
            req: Request::SendPrompt {
                thread_id: ThreadId("t1".into()),
                text: "hi".into(),
                attachments: Vec::new(),
            },
        }
    }

    #[test]
    fn sync_round_trip() {
        let frame = encode(&sample()).unwrap();
        assert_eq!(
            u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize,
            frame.len() - 4
        );
        assert_eq!(decode::<ClientMsg>(&frame).unwrap(), sample());
    }

    #[test]
    fn unreadable_response_keeps_its_id() {
        let msg = ServerMsg::Response {
            id: 300,
            result: Ok(Response::Ok),
        };
        let payload = encode(&msg).unwrap()[4..].to_vec();
        assert_eq!(response_id(&payload), Some(300));
        // A result this build cannot read: `Ok` of an unknown (appended) `Response` variant.
        let payload = [1, 0xac, 0x02, 0, 0xff, 0xff, 0xff, 0xff, 0x0f];
        assert!(postcard::from_bytes::<ServerMsg>(&payload).is_err());
        assert_eq!(response_id(&payload), Some(300));
        // Not a response: Welcome is variant 0.
        assert_eq!(response_id(&[0, 1, 2]), None);
    }

    #[test]
    fn new_variants_round_trip() {
        let msg = ServerMsg::Response {
            id: 3,
            result: Ok(Response::Messages(vec![Message {
                id: 1,
                thread_id: ThreadId("t1".into()),
                role: Role::Assistant,
                text: "hi".into(),
                created_at: 5,
                message_id: Some("m".into()),
                attachments: Vec::new(),
            }])),
        };
        assert_eq!(decode::<ServerMsg>(&encode(&msg).unwrap()).unwrap(), msg);
        let req = ClientMsg::Request {
            id: 4,
            req: Request::GetMessages {
                thread_id: ThreadId("t1".into()),
            },
        };
        assert_eq!(decode::<ClientMsg>(&encode(&req).unwrap()).unwrap(), req);
    }

    #[test]
    fn m1_types_round_trip() {
        let events = [
            Event::TurnCompleted {
                thread_id: ThreadId("t".into()),
                turn_id: TurnId("u".into()),
                ok: true,
                error: None,
                usage: Some(Usage {
                    input_tokens: 1,
                    output_tokens: 2,
                    cost_usd: 0.5,
                    context_used: Some(3),
                    context_window: None,
                }),
            },
            Event::ApprovalRequested {
                thread_id: ThreadId("t".into()),
                approval_id: ApprovalId("a".into()),
                tool_name: "Bash".into(),
                input_summary: "ls".into(),
                input_json: "{}".into(),
                call_id: Some("c".into()),
            },
        ];
        for event in events {
            let msg = ServerMsg::Event { seq: 1, event };
            assert_eq!(decode::<ServerMsg>(&encode(&msg).unwrap()).unwrap(), msg);
        }
        let msg = ServerMsg::Ephemeral(EphemeralEvent::TextDelta {
            thread_id: ThreadId("t".into()),
            message_id: "m".into(),
            text: "x".into(),
        });
        assert_eq!(decode::<ServerMsg>(&encode(&msg).unwrap()).unwrap(), msg);
        let req = ClientMsg::Request {
            id: 1,
            req: Request::AnswerApproval {
                approval_id: ApprovalId("a".into()),
                decision: ApprovalDecision::AllowAlways,
                message: None,
            },
        };
        assert_eq!(decode::<ClientMsg>(&encode(&req).unwrap()).unwrap(), req);
    }

    #[test]
    fn async_round_trip() {
        block_on(async {
            let mut buf = Vec::new();
            write_frame(&mut buf, &sample()).await.unwrap();
            write_frame(&mut buf, &sample()).await.unwrap();
            let mut r = Cursor::new(buf);
            assert_eq!(read_frame::<ClientMsg, _>(&mut r).await.unwrap(), sample());
            assert_eq!(read_frame::<ClientMsg, _>(&mut r).await.unwrap(), sample());
            assert!(read_frame::<ClientMsg, _>(&mut r).await.is_err());
        });
    }

    #[test]
    fn rejects_oversize_on_read() {
        block_on(async {
            let mut buf = ((MAX_FRAME + 1) as u32).to_le_bytes().to_vec();
            buf.extend_from_slice(&[0; 8]);
            let err = read_frame::<ClientMsg, _>(&mut Cursor::new(buf)).await;
            assert!(matches!(err, Err(FrameError::TooLarge(_))));
        });
    }

    #[test]
    fn a_short_frame_is_an_eof_not_a_reservation() {
        block_on(async {
            // Claims 16 MiB, sends 3 bytes.
            let mut buf = (MAX_FRAME as u32).to_le_bytes().to_vec();
            buf.extend_from_slice(&[1, 2, 3]);
            let err = read_frame::<ClientMsg, _>(&mut Cursor::new(buf)).await;
            assert!(
                matches!(&err, Err(FrameError::Io(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof)
            );
        });
    }

    #[test]
    fn rejects_oversize_on_encode() {
        let big = Request::AddProject {
            path: "x".repeat(MAX_FRAME + 1),
        };
        assert!(matches!(encode(&big), Err(FrameError::TooLarge(_))));
    }

    #[test]
    fn rejects_malformed() {
        assert!(matches!(
            decode::<ClientMsg>(&[1, 0]),
            Err(FrameError::Malformed)
        ));
        let mut frame = encode(&sample()).unwrap();
        frame.pop();
        assert!(matches!(
            decode::<ClientMsg>(&frame),
            Err(FrameError::Malformed)
        ));
    }
}
