//! A limit on what a child program sends in one message.

use std::io::{self, ErrorKind};

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt};

/// The most bytes of one message. A harness sends a whole tool result as one line, with pictures
/// and documents in base64, some of them twice: an API request holds at most 32 MB, so this is
/// several times what a real one needs. Smaller in unit tests, which go past it.
pub(crate) const MAX: usize = if cfg!(test) { 8 << 20 } else { 256 << 20 };

pub(crate) fn too_long(max: usize) -> io::Error {
    let why = format!(
        "a tool sent a message of more than {} MB, so Bunshn stopped reading it",
        max >> 20
    );
    io::Error::new(ErrorKind::InvalidData, why)
}

/// All that `from` still sends, up to [`MAX`] bytes.
pub(crate) async fn read_all(from: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut all = Vec::new();
    from.take(MAX as u64 + 1).read_to_end(&mut all).await?;
    if all.len() > MAX {
        return Err(too_long(MAX));
    }
    Ok(all)
}

/// tokio's `Lines` with a limit of [`MAX`] bytes a line. As safe to cancel.
pub(crate) struct Lines<R> {
    from: R,
    line: Vec<u8>,
}

impl<R: AsyncBufRead + Unpin> Lines<R> {
    pub(crate) fn new(from: R) -> Self {
        Self {
            from,
            line: Vec::new(),
        }
    }

    pub(crate) async fn next_line(&mut self) -> io::Result<Option<String>> {
        loop {
            let buf = self.from.fill_buf().await?;
            if buf.is_empty() {
                if self.line.is_empty() {
                    return Ok(None);
                }
                break;
            }
            let end = buf.iter().position(|b| *b == b'\n');
            let n = end.map_or(buf.len(), |i| i + 1);
            if self.line.len() + end.unwrap_or(n) > MAX {
                self.line = Vec::new();
                return Err(too_long(MAX));
            }
            self.line.extend_from_slice(&buf[..n]);
            self.from.consume(n);
            if end.is_some() {
                break;
            }
        }
        let mut line = std::mem::take(&mut self.line);
        if line.last() == Some(&b'\n') {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
        }
        String::from_utf8(line)
            .map(Some)
            .map_err(|e| io::Error::new(ErrorKind::InvalidData, e))
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{BufReader, repeat};

    use super::*;

    #[tokio::test]
    async fn all_of_it_has_a_limit() {
        assert_eq!(read_all(&b"ab"[..]).await.unwrap(), b"ab");
        assert!(read_all(repeat(b'x')).await.is_err());
    }

    #[tokio::test]
    async fn lines_up_to_the_limit_and_no_further() {
        let mut lines = Lines::new(&b"a\r\n\nb"[..]);
        for want in ["a", "", "b"] {
            assert_eq!(lines.next_line().await.unwrap().as_deref(), Some(want));
        }
        assert_eq!(lines.next_line().await.unwrap(), None);

        let full = [vec![b'x'; MAX], b"\n".to_vec()].concat();
        let line = Lines::new(&full[..]).next_line().await.unwrap().unwrap();
        assert_eq!(line.len(), MAX);
        // One that never ends.
        let endless = BufReader::new(repeat(b'x').take(u64::MAX));
        let e = Lines::new(endless).next_line().await.unwrap_err();
        assert!(e.to_string().contains("more than 8 MB"), "{e}");
    }
}
