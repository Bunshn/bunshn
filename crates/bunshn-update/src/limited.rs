//! Asking GitHub's API, which answers only so many requests from one address: its headers say
//! when it answers again.

use std::{
    fmt,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, anyhow};
use bunshn_protocol::Refusal;
use ring::rand::{SecureRandom as _, SystemRandom};

use crate::{EVERY, run};

/// GitHub refused because of its limit on requests, and said until when.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limited {
    /// When to ask again.
    pub again: SystemTime,
}

impl fmt::Display for Limited {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GitHub is limiting requests from this network for now")
    }
}

impl std::error::Error for Limited {}

/// What a `curl` command of the API gets. The error is a `Limited` if that is why; `before` is how
/// many in a row were so before.
pub(crate) async fn get(mut cmd: async_process::Command, before: u32) -> Result<Vec<u8>> {
    // Before the text, also of an answer that is an error to curl.
    cmd.args(["--dump-header", "-"]);
    // Not what a proxy says to `CONNECT`: nothing proves who that is. Since curl 7.54 (2017).
    cmd.arg("--suppress-connect-headers");
    let (out, end) = run(cmd).await?;
    let (head, body) = split(&out);
    match end {
        Ok(()) => Ok(body.to_vec()),
        Err(e) => {
            let head = String::from_utf8_lossy(head);
            Err(again(&refusal(&head), before).map_or(e, |again| anyhow!(Limited { again })))
        }
    }
}

fn again(refusal: &Refusal<'_>, before: u32) -> Option<SystemTime> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let mut random = [0; 2];
    SystemRandom::new().fill(&mut random).ok()?;
    let at = refusal.again(now.as_secs(), EVERY, before, u16::from_ne_bytes(random))?;
    UNIX_EPOCH.checked_add(Duration::from_secs(at))
}

/// The headers of the last answer in what curl printed, and the text after them. A redirect and a
/// proxy have headers of their own before those.
fn split(out: &[u8]) -> (&[u8], &[u8]) {
    let (mut head, mut rest) = (&out[..0], out);
    while rest.starts_with(b"HTTP/") {
        let mut end = 0;
        for line in rest.split_inclusive(|b| *b == b'\n') {
            end += line.len();
            if line.trim_ascii().is_empty() {
                break;
            }
        }
        (head, rest) = rest.split_at(end);
    }
    (head, rest)
}

fn refusal(head: &str) -> Refusal<'_> {
    let mut lines = head.lines();
    let status = lines.next().and_then(|l| l.split(' ').nth(1)?.parse().ok());
    let mut refusal = Refusal {
        status: status.unwrap_or_default(),
        ..Default::default()
    };
    for (name, value) in lines.filter_map(|l| l.split_once(':')) {
        let value = Some(value.trim());
        match name.to_ascii_lowercase().as_str() {
            "retry-after" => refusal.retry_after = value,
            "x-ratelimit-remaining" => refusal.remaining = value,
            "x-ratelimit-reset" => refusal.reset = value,
            _ => {}
        }
    }
    refusal
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read as _, Write as _},
        net::TcpListener,
    };

    use super::*;
    use crate::{Source, Version};

    /// A web server that answers `answer`, once.
    fn serve(answer: String) -> (String, std::thread::JoinHandle<()>) {
        let web = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", web.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let (mut to, _) = web.accept().unwrap();
            let mut asked = Vec::new();
            let mut buf = [0; 1024];
            while !asked.ends_with(b"\r\n\r\n") {
                let n = to.read(&mut buf).unwrap();
                assert!(n > 0, "curl hung up");
                asked.extend_from_slice(&buf[..n]);
            }
            to.write_all(answer.as_bytes()).unwrap();
        });
        (address, served)
    }

    /// What a look finds when GitHub answers `answer`, asked with the system's real curl.
    fn look(answer: String) -> Result<Option<Version>> {
        let (feed, served) = serve(answer);
        let source = Source {
            keys: String::new(),
            feed: Some(feed),
        };
        let found = futures_lite::future::block_on(source.find(Version::parse("0.5.0").unwrap()));
        served.join().unwrap();
        found
    }

    fn answer(status: &str, headers: &str, body: &str) -> String {
        let len = body.len();
        format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {len}\r\n{headers}\r\n{body}"
        )
    }

    #[test]
    fn a_look_that_meets_the_limit_says_when_to_look_again() {
        let now = SystemTime::now();
        let reset = now.duration_since(UNIX_EPOCH).unwrap().as_secs() + 1800;
        let headers = format!("X-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: {reset}\r\n");
        let e = look(answer("403 rate limit exceeded", &headers, "{}")).unwrap_err();
        let limited = e.downcast_ref::<Limited>().expect("a limit");
        let wait = limited.again.duration_since(now).unwrap();
        assert!((1790..=2110).contains(&wait.as_secs()), "{wait:?}");
    }

    #[test]
    fn another_refusal_reads_as_before() {
        for headers in ["", "X-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 1\r\n"] {
            let e = look(answer("403 Forbidden", headers, "{}")).unwrap_err();
            assert!(e.downcast_ref::<Limited>().is_none());
            assert!(e.to_string().contains("403"), "{e}");
        }
    }

    /// What a proxy says before there is a connection to GitHub, anyone on the way can say.
    #[test]
    fn a_proxy_does_not_speak_for_github() {
        let (proxy, served) = serve(answer("403 Forbidden", "Retry-After: 1\r\n", ""));
        let mut cmd = crate::curl("https://github.invalid/", false).unwrap();
        cmd.args(["--noproxy", "", "--proxy", &proxy]);
        let e = futures_lite::future::block_on(get(cmd, 0)).unwrap_err();
        served.join().unwrap();
        assert!(e.downcast_ref::<Limited>().is_none(), "{e}");
        assert!(e.to_string().contains("403"), "{e}");
    }

    #[test]
    fn an_answer_is_read_without_its_headers() {
        // An empty line in the list is no end of the headers.
        let body = "{\"tag_name\":\"v0.6.0\",\r\n\r\n\"assets\":[{\"name\":\"bunshn-0.6.0-macos-update.txt\"}]}";
        let found = look(answer("200 OK", "X-RateLimit-Remaining: 0\r\n", body)).unwrap();
        assert_eq!(found, Version::parse("0.6.0"));
    }

    #[test]
    fn the_last_answer_counts() {
        let out = b"HTTP/1.1 200 Connection established\r\nRetry-After: 9\r\n\r\n\
            HTTP/2 301 \r\nretry-after: 8\r\n\r\n\
            HTTP/2 403 \r\nX-RateLimit-Remaining: 0\r\nx-ratelimit-reset:77 \r\n\r\nHTTP is a word";
        let (head, body) = split(out);
        let r = refusal(std::str::from_utf8(head).unwrap());
        assert_eq!((r.status, r.retry_after), (403, None));
        assert_eq!((r.remaining, r.reset), (Some("0"), Some("77")));
        assert_eq!(body, b"HTTP is a word");
        // Cut off, or no headers at all.
        assert_eq!(split(b"HTTP/2 403 \r\nretry-after: 5").1, b"");
        assert_eq!(split(b"[]"), (&b""[..], &b"[]"[..]));
    }

    #[test]
    fn it_reads_as_a_sentence() {
        let limited = Limited {
            again: UNIX_EPOCH + Duration::from_secs(1),
        };
        let words = limited.to_string();
        assert_eq!(
            words,
            "GitHub is limiting requests from this network for now"
        );
    }
}
