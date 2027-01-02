//! The addresses on this computer that a command printed, such as those of a development server.
//! The app offers them for its Preview. What a command prints is anybody's: only an address that
//! names this computer counts, and it is put together anew from its parts.

/// How many addresses of one command are offered, and the longest.
const MAX: usize = 8;
const LONGEST: usize = 300;

/// What a server calls this computer, and how that is opened in a browser.
const HOSTS: [(&str, &str); 5] = [
    ("localhost", "localhost"),
    ("127.0.0.1", "127.0.0.1"),
    ("0.0.0.0", "localhost"),
    ("[::1]", "[::1]"),
    ("[::]", "localhost"),
];

/// The addresses in `text`, one for each port: the first, which is where a server says it began.
pub fn of(text: &str) -> Vec<String> {
    let mut found: Vec<(u16, String)> = Vec::new();
    for line in text.lines() {
        for (port, address) in in_line(line) {
            if found.len() < MAX && !found.iter().any(|(p, _)| *p == port) {
                found.push((port, address));
            }
        }
        if found.len() == MAX {
            break;
        }
    }
    found.into_iter().map(|(_, a)| a).collect()
}

fn in_line(line: &str) -> Vec<(u16, String)> {
    let low = line.to_ascii_lowercase();
    let hosts = HOSTS.iter().flat_map(|(said, host)| {
        let at = low.match_indices(said);
        at.filter_map(|(i, _)| at_host(&low[..i], &line[i + said.len()..], host))
            .collect::<Vec<_>>()
    });
    let mut all: Vec<_> = hosts.collect();
    if all.is_empty() {
        all.extend(port_alone(&low));
    }
    all
}

/// The address with its host between `before` and `after`.
fn at_host(before: &str, after: &str, host: &str) -> Option<(u16, String)> {
    let (scheme, usual) = if before.ends_with("https://") {
        ("https", Some(443))
    } else if before.ends_with("http://") {
        ("http", Some(80))
    } else {
        // `my-localhost`, `postgres://me@localhost:5432`, `tcp://localhost:9000`.
        let parts = |c: char| c.is_alphanumeric() || "-_.@/:\\".contains(c);
        if before.ends_with(parts) {
            return None;
        }
        ("http", None)
    };
    let (port, rest) = match after.strip_prefix(':') {
        Some(rest) => number(rest)?,
        None => (usual?, after),
    };
    // `localhost.example.org`, `localhost:80a`, `localhost:80@example.org`.
    let goes_on = |c: char| c.is_alphanumeric() || "-_@:\\".contains(c);
    let dotted = |r: &str| r.strip_prefix('.').is_some_and(|r| r.starts_with(goes_on));
    if rest.starts_with(goes_on) || dotted(rest) {
        return None;
    }
    let path = match rest.starts_with(['/', '?']) {
        true => {
            let end = |c: char| !c.is_ascii_graphic() || "\"'`<>()[]{}|\\,".contains(c);
            // Not to the end of a line that never ends, for each address in it.
            let mut near = rest.char_indices().take(LONGEST + 1);
            let path = &rest[..near.find(|(_, c)| end(*c)).map_or(rest.len(), |(i, _)| i)];
            if path.len() > LONGEST {
                return None;
            }
            path.trim_end_matches(['.', ':', ';', '!'])
        }
        false => "",
    };
    let slash = if path.starts_with('/') { "" } else { "/" };
    let address = format!("{scheme}://{host}:{port}{slash}{path}");
    (address.len() <= LONGEST).then_some((port, address))
}

/// "Example app listening on port 3000".
fn port_alone(low: &str) -> Option<(u16, String)> {
    ["listen", "running", "started", "serving"]
        .iter()
        .any(|w| low.contains(w))
        .then_some(())?;
    let after = low.split_once("port ")?.1;
    let (port, rest) = number(after.trim_start_matches(':'))?;
    let whole = !rest.starts_with(|c: char| c.is_alphanumeric());
    whole.then(|| (port, format!("http://localhost:{port}/")))
}

/// The port at the start of `s`, and what follows it.
fn number(s: &str) -> Option<(u16, &str)> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let port = s[..end].parse().ok().filter(|p| *p > 0)?;
    Some((port, &s[end..]))
}

#[cfg(test)]
mod tests {
    use super::of;

    #[test]
    fn what_servers_say_when_they_begin() {
        let said = [
            (
                "  ➜  Local:   http://localhost:5173/",
                "http://localhost:5173/",
            ),
            (
                "- Local:        http://localhost:3000",
                "http://localhost:3000/",
            ),
            (
                "Running on http://127.0.0.1:5000 (Press CTRL+C)",
                "http://127.0.0.1:5000/",
            ),
            (
                "Serving HTTP on 0.0.0.0 port 8000 (http://0.0.0.0:8000/) ...",
                "http://localhost:8000/",
            ),
            (
                "Serving HTTP on :: port 8001 (http://[::]:8001/) ...",
                "http://localhost:8001/",
            ),
            (
                "Now listening on: https://localhost:7001",
                "https://localhost:7001/",
            ),
            (
                "Example app listening on port 3001",
                "http://localhost:3001/",
            ),
            ("ready on localhost:4321.", "http://localhost:4321/"),
            (
                "Open http://localhost:8888/lab?token=a1, then",
                "http://localhost:8888/lab?token=a1",
            ),
            ("HTTP://LOCALHOST:81/Docs/", "http://localhost:81/Docs/"),
        ];
        for (line, address) in said {
            assert_eq!(of(line), [address], "{line}");
        }
    }

    #[test]
    fn what_is_no_page_on_this_computer_is_not_offered() {
        for line in [
            "https://example.org/?to=localhost",
            "http://localhost.example.org:80/",
            "http://localhost:80@example.org/",
            "http://localhost:80\\@example.org/",
            "http://me@localhost:3000/",
            "postgres://me@localhost:5432/db",
            "tcp://127.0.0.1:9000",
            "http://my-localhost:3000",
            "http://192.168.1.4:3000/",
            "http://10.127.0.0.1:3000/",
            "localhost:99999",
            "localhost:0",
            "localhost is this computer",
            "the port 22 is closed",
            "",
        ] {
            assert!(of(line).is_empty(), "{line}: {:?}", of(line));
        }
    }

    #[test]
    fn each_port_comes_once_and_not_without_end() {
        let log = "http://localhost:3000\nGET http://localhost:3000/a 200\nhttp://127.0.0.1:3000";
        assert_eq!(of(log), ["http://localhost:3000/"]);
        let many: String = (1..100).map(|p| format!("localhost:{p}\n")).collect();
        assert_eq!(of(&many).len(), 8);
        let long = format!("http://localhost:1/{}", "a".repeat(1000));
        assert!(of(&long).is_empty());
        // One line of addresses without a gap is read once, not again from each of them. Short
        // enough for a slow machine, and reading it again each time still takes far longer.
        let began = std::time::Instant::now();
        assert_eq!(of(&"http://localhost:1/".repeat(10_000)).len(), 1);
        assert!(began.elapsed() < std::time::Duration::from_secs(5));
    }
}
