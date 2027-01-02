//! Which addresses the Preview tool opens: for now only pages on this computer, and never a port of
//! Bunshn's own. Everything else is the browser's.

use url::{Host, Url};

/// What is typed into the address box. The error is for the user.
pub fn typed(text: &str, closed: &[u16]) -> Result<Url, &'static str> {
    const NONE: &str = "Type an address, such as localhost:3000";
    let text = text.trim();
    let port = text.strip_prefix(':').unwrap_or(text);
    let whole = if text.is_empty() {
        return Err(NONE);
    } else if port.bytes().all(|b| b.is_ascii_digit()) {
        format!("http://localhost:{port}")
    } else if text.contains("://") {
        text.to_owned()
    } else {
        format!("http://{text}")
    };
    let mut url = Url::parse(&whole).map_err(|_| NONE)?;
    // What a server prints when it listens everywhere: a browser opens it as this computer.
    let everywhere = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_unspecified(),
        Some(Host::Ipv6(ip)) => ip.is_unspecified(),
        _ => false,
    };
    if everywhere {
        let _ = url.set_host(Some("localhost"));
    }
    match go(url.as_str(), closed) {
        Go::Here => Ok(url),
        Go::Browser(_) => Err("Preview opens only pages on this computer, such as localhost:3000"),
        Go::No if here(&url) && url.port().is_some_and(|p| closed.contains(&p)) => {
            Err("This address cannot be opened: it is used by Bunshn itself")
        }
        Go::No => Err(NONE),
    }
}

/// The name of this computer itself. Chromium never looks up `*.localhost`.
fn here(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => {
            let name = name.strip_suffix('.').unwrap_or(name);
            name == "localhost" || name.ends_with(".localhost")
        }
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// Another way to write this computer's address, or one that only looks like the web's.
fn disguised(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_unspecified(),
        Some(Host::Ipv6(ip)) => {
            let inner = ip
                .to_ipv4()
                .is_some_and(|ip| ip.is_loopback() || ip.is_unspecified());
            ip.is_unspecified() || inner
        }
        _ => false,
    }
}

/// Where a page goes that wants to be at an address.
#[derive(Debug, PartialEq, Eq)]
pub enum Go {
    Here,
    Browser(String),
    No,
}

/// `closed`: the ports of this computer that no page gets.
pub fn go(address: &str, closed: &[u16]) -> Go {
    let Ok(url) = Url::parse(address) else {
        return Go::No;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Go::No;
    }
    if here(&url) {
        let named = !url.username().is_empty() || url.password().is_some();
        let port = url.port_or_known_default();
        return match named || port.is_none_or(|p| closed.contains(&p)) {
            true => Go::No,
            false => Go::Here,
        };
    }
    if disguised(&url) {
        return Go::No;
    }
    Go::Browser(url.into())
}

/// Whether a frame within a page may show it. What a page made itself has no address of its own.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn frame(address: &str, closed: &[u16]) -> bool {
    let made = ["about:blank", "about:srcdoc", "data:", "blob:"];
    made.iter().any(|m| address.starts_with(m)) || go(address, closed) == Go::Here
}

/// The port of an address such as `127.0.0.1:7878`, if that is on this computer.
pub fn own_port(addr: &str) -> Option<u16> {
    let url = Url::parse(&format!("http://{addr}")).ok()?;
    (here(&url) || disguised(&url))
        .then(|| url.port())
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLOSED: [u16; 2] = [7878, 51000];

    #[test]
    fn what_is_typed_becomes_an_address_on_this_computer() {
        for (text, want) in [
            ("3000", "http://localhost:3000/"),
            (":3000", "http://localhost:3000/"),
            (" localhost:5173 ", "http://localhost:5173/"),
            ("localhost", "http://localhost/"),
            (
                "127.0.0.1:8000/docs?a=b#c",
                "http://127.0.0.1:8000/docs?a=b#c",
            ),
            ("[::1]:8000", "http://[::1]:8000/"),
            ("0.0.0.0:8000", "http://localhost:8000/"),
            ("http://[::]:8000", "http://localhost:8000/"),
            ("https://app.localhost:7001", "https://app.localhost:7001/"),
        ] {
            let got = typed(text, &CLOSED).map(String::from);
            assert_eq!(got.as_deref(), Ok(want), "{text}");
        }
        for text in [
            "",
            " ",
            "7878",
            "localhost:7878",
            "127.1:7878",
            "0x7f000001:51000",
            "0.0.0.0:7878",
            "example.org",
            "https://example.org",
            "192.168.1.4:3000",
            "file:///c:/x",
            "file://localhost/c:/x",
            "ftp://localhost/",
            "javascript:alert(1)",
            "99999",
            "a b",
            "me:secret@localhost:3000",
            "http://localhost@example.org",
        ] {
            assert!(typed(text, &CLOSED).is_err(), "{text}");
        }
    }

    #[test]
    fn a_page_goes_on_here_or_in_the_browser_or_not_at_all() {
        for here in [
            "http://localhost:3000/a",
            "https://LOCALHOST./",
            "http://127.9.8.7:1/",
            "http://a.b.localhost:3000/",
            "http://[::1]:3000/",
            "http://2130706433:3000/",
        ] {
            assert_eq!(go(here, &CLOSED), Go::Here, "{here}");
            assert!(frame(here, &CLOSED));
        }
        for away in [
            "https://example.org/login",
            "http://localhost.example.org/",
            "http://notlocalhost:3000/",
            "http://localhost@example.org/",
            "http://192.168.1.4/",
            "http://128.0.0.1/",
        ] {
            assert_eq!(go(away, &CLOSED), Go::Browser(away.into()), "{away}");
            assert!(!frame(away, &CLOSED));
        }
        for no in [
            "http://localhost:7878/",
            "http://127.0.0.1:51000/",
            "http://x.localhost:7878/",
            "http://[::1]:7878/",
            "http://[::ffff:127.0.0.1]:3000/",
            "http://0.0.0.0:3000/",
            "http://0:7878/",
            "http://me@localhost:3000/",
            "file:///C:/Windows/win.ini",
            "ms-settings:",
            "mailto:a@example.org",
            "javascript:alert(1)",
            "view-source:http://localhost:3000/",
            "edge://settings",
            "nothing",
            "",
        ] {
            assert_eq!(go(no, &CLOSED), Go::No, "{no}");
            assert!(!frame(no, &CLOSED), "{no}");
        }
        assert!(frame("about:srcdoc", &CLOSED) && frame("blob:http://localhost/1", &CLOSED));
    }

    #[test]
    fn bunshns_own_ports_are_those_on_this_computer() {
        assert_eq!(own_port("127.0.0.1:7878"), Some(7878));
        assert_eq!(own_port("[::1]:51000"), Some(51000));
        assert_eq!(own_port("0.0.0.0:51000"), Some(51000));
        assert_eq!(own_port("192.168.1.4:7878"), None);
        assert_eq!(own_port("box.example.org:7878"), None);
    }
}
