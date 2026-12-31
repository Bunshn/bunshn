//! A minimal HTTP/1.1 client for a local agent server on 127.0.0.1 (OpenCode's `serve`): JSON
//! requests with `Connection: close`, and a Server-Sent Events stream. Plain TCP only.

use crate::limited::{self, Lines};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use tokio::{
    io::{AsyncBufRead, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
};

const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Where the server listens and how to authenticate.
#[derive(Clone)]
pub struct Endpoint {
    pub port: u16,
    /// `Authorization` header value, e.g. `Basic …`.
    pub auth: String,
}

/// The port in the line with which `opencode serve --hostname 127.0.0.1 --port 0` says that it
/// listens. It picks the port itself: one picked for it could be taken before it gets there.
pub fn listening_port(line: &str) -> Option<u16> {
    let (_, at) = line.split_once("listening on http://127.0.0.1:")?;
    let digits = at.split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok().filter(|port| *port != 0)
}

impl Endpoint {
    fn head(&self, method: &str, path: &str, extra: &[(&str, &str)], len: Option<usize>) -> String {
        let mut h = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: {}\r\nAccept: */*\r\n",
            self.port, self.auth
        );
        for (k, v) in extra {
            h.push_str(&format!("{k}: {v}\r\n"));
        }
        if let Some(n) = len {
            h.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {n}\r\n"
            ));
        }
        h
    }

    /// Send a request and return the JSON body (`Null` when empty). A non-2xx status is an error
    /// carrying the body.
    pub async fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> Result<Value> {
        // A wedged agent server must not hang the caller (an approval answer runs on the
        // client's connection); every call here returns quickly (prompts return once queued).
        tokio::time::timeout(
            REQUEST_TIMEOUT,
            self.request_inner(method, path, body, headers),
        )
        .await
        .with_context(|| format!("{method} {path}: no reply in {REQUEST_TIMEOUT:?}"))?
    }

    async fn request_inner(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> Result<Value> {
        let body = body.map(Value::to_string);
        let mut req = self.head(method, path, headers, body.as_ref().map(String::len));
        req.push_str("Connection: close\r\n\r\n");
        let mut s = TcpStream::connect(("127.0.0.1", self.port))
            .await
            .with_context(|| format!("connect to 127.0.0.1:{}", self.port))?;
        s.write_all(req.as_bytes()).await?;
        if let Some(b) = &body {
            s.write_all(b.as_bytes()).await?;
        }
        let mut r = BufReader::new(s);
        let (status, chunked) = read_head(&mut r).await?;
        let raw = read_body(&mut r).await?;
        let raw = if chunked { dechunk(&raw) } else { raw };
        let text = String::from_utf8_lossy(&raw);
        if !(200..300).contains(&status) {
            bail!("{method} {path}: HTTP {status}: {}", text.trim());
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&text).with_context(|| format!("{method} {path}: bad JSON"))
    }

    /// Open `GET path` as an event stream and call `on_event` with each `data:` payload parsed
    /// as JSON, until the stream ends. Returns once the response headers arrived through `ready`.
    pub async fn events(
        &self,
        path: &str,
        ready: tokio::sync::oneshot::Sender<()>,
        mut on_event: impl FnMut(Value),
    ) -> Result<()> {
        let mut req = self.head("GET", path, &[("Accept", "text/event-stream")], None);
        req.push_str("\r\n");
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).await?;
        s.write_all(req.as_bytes()).await?;
        let mut r = BufReader::new(s);
        let (status, chunked) = read_head(&mut r).await?;
        if status != 200 {
            bail!("GET {path}: HTTP {status}");
        }
        let _ = ready.send(());
        let mut sse = Sse::default();
        if chunked {
            loop {
                let Some(size) = Lines::new(&mut r).next_line().await? else {
                    break;
                };
                let Ok(n) = usize::from_str_radix(size.trim().split(';').next().unwrap_or(""), 16)
                else {
                    continue;
                };
                if n == 0 {
                    break;
                }
                let buf = read_chunk(&mut r, n).await?;
                let mut crlf = [0; 2];
                r.read_exact(&mut crlf).await?;
                sse.feed(&buf, &mut on_event)?;
            }
        } else {
            let mut buf = [0u8; 8192];
            loop {
                let n = r.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                sse.feed(&buf[..n], &mut on_event)?;
            }
        }
        Ok(())
    }
}

/// The status code and whether the body is chunked.
async fn read_head(r: &mut (impl AsyncBufRead + Unpin)) -> Result<(u16, bool)> {
    let mut lines = Lines::new(r);
    let line = lines.next_line().await?.unwrap_or_default();
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .with_context(|| format!("bad status line: {}", line.trim()))?;
    let mut chunked = false;
    while let Some(line) = lines.next_line().await? {
        let l = line.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':')
            && k.eq_ignore_ascii_case("transfer-encoding")
            && v.trim().eq_ignore_ascii_case("chunked")
        {
            chunked = true;
        }
    }
    Ok((status, chunked))
}

/// All that `r` still sends, up to the limit.
async fn read_body(r: &mut (impl AsyncBufRead + Unpin)) -> Result<Vec<u8>> {
    let mut raw = Vec::new();
    r.take(limited::MAX as u64 + 1)
        .read_to_end(&mut raw)
        .await?;
    if raw.len() > limited::MAX {
        return Err(limited::too_long(limited::MAX).into());
    }
    Ok(raw)
}

/// A chunk of the `n` bytes that the other side names.
async fn read_chunk(r: &mut (impl AsyncBufRead + Unpin), n: usize) -> Result<Vec<u8>> {
    if n > limited::MAX {
        return Err(limited::too_long(limited::MAX).into());
    }
    let mut buf = vec![0; n];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}

/// Decode a complete chunked body.
fn dechunk(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(pos) = raw.windows(2).position(|w| w == b"\r\n") {
        let size = String::from_utf8_lossy(&raw[..pos]);
        let Ok(n) = usize::from_str_radix(size.trim().split(';').next().unwrap_or(""), 16) else {
            break;
        };
        raw = &raw[pos + 2..];
        if n == 0 || raw.len() < n {
            break;
        }
        out.extend_from_slice(&raw[..n]);
        raw = raw.get(n + 2..).unwrap_or_default();
    }
    out
}

/// Splits an event stream into lines and gathers `data:` fields until a blank line.
#[derive(Default)]
struct Sse {
    partial: Vec<u8>,
    data: String,
}

impl Sse {
    fn feed(&mut self, bytes: &[u8], on_event: &mut impl FnMut(Value)) -> Result<()> {
        self.partial.extend_from_slice(bytes);
        while let Some(pos) = self.partial.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.partial.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    match serde_json::from_str(&self.data) {
                        Ok(v) => on_event(v),
                        Err(_) => eprintln!("sse: unparseable event: {:.120}", self.data),
                    }
                    self.data.clear();
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(d.strip_prefix(' ').unwrap_or(d));
            }
        }
        // An event may come as many lines, and a line in many pieces.
        if self.partial.len() + self.data.len() > limited::MAX {
            return Err(limited::too_long(limited::MAX).into());
        }
        Ok(())
    }
}

/// Standard base64 (for Basic auth).
pub fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in input.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Percent-encode a header or path value that may hold non-ASCII (a directory).
pub fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_port_is_read_where_opencode_says_it_listens() {
        let port = |line| listening_port(line);
        // 2.6.7, and before.
        assert_eq!(
            port("server listening on http://127.0.0.1:65135"),
            Some(65135)
        );
        let old = "opencode server listening on http://127.0.0.1:4096/";
        assert_eq!(port(old), Some(4096));
        // Only a server that nobody else can reach.
        assert_eq!(port("server listening on http://0.0.0.0:4096"), None);
        assert_eq!(port("server listening on http://127.0.0.1:0"), None);
        assert_eq!(port("listening for changes"), None);
    }

    #[test]
    fn base64_matches() {
        assert_eq!(base64(b"opencode:pw"), "b3BlbmNvZGU6cHc=");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
    }

    #[test]
    fn dechunks_and_splits_events() {
        assert_eq!(dechunk(b"3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n"), b"abcde");
        let mut got = Vec::new();
        let mut sse = Sse::default();
        sse.feed(b"data: {\"a\":1}\n\n: heartbeat\n\nda", &mut |v| {
            got.push(v)
        })
        .unwrap();
        sse.feed(b"ta: {\"b\":2}\r\n\r\n", &mut |v| got.push(v))
            .unwrap();
        assert_eq!(
            got,
            vec![serde_json::json!({"a":1}), serde_json::json!({"b":2})]
        );
    }

    fn endless() -> BufReader<tokio::io::Repeat> {
        BufReader::new(tokio::io::repeat(b'x'))
    }

    #[tokio::test]
    async fn a_head_line_a_body_and_a_chunk_have_a_limit() {
        assert!(read_head(&mut endless()).await.is_err());
        assert!(read_body(&mut endless()).await.is_err());
        assert!(read_chunk(&mut endless(), usize::MAX).await.is_err());
        assert_eq!(read_chunk(&mut endless(), 2).await.unwrap(), b"xx");
    }

    #[test]
    fn an_event_has_a_limit() {
        let line = [b"data: ".as_slice(), &vec![b'x'; 1 << 20], b"\n"].concat();
        // As one line without end, and as many lines of one event.
        for piece in [&vec![b'x'; 1 << 20], &line] {
            let mut sse = Sse::default();
            assert!((0..10).any(|_| sse.feed(piece, &mut |_| {}).is_err()));
        }
    }
}
