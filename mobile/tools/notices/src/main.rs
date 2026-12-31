//! Writes the licences of the Rust code in the app to the folder given: `Rust-crates.txt` and
//! `Rust-std.txt`. Only what is linked counts, not what runs while building. Fails if a crate has
//! no licence text. Run by `scripts/android.sh`.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    env, fs,
    path::Path,
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};

const RULE: &str =
    "================================================================================";

fn main() -> Result<()> {
    let out = env::args().nth(1).context("which folder?")?;
    let out = Path::new(&out);
    fs::write(out.join("Rust-crates.txt"), crates()?)?;
    let root = run("rustc", &["--print", "sysroot"])?;
    let std = Path::new(root.trim()).join("share/doc/rust/COPYRIGHT-library.html");
    let html = fs::read_to_string(&std).with_context(|| std.display().to_string())?;
    fs::write(out.join("Rust-std.txt"), plain(&html))?;
    Ok(())
}

#[allow(clippy::disallowed_methods)]
fn run(program: &str, args: &[&str]) -> Result<String> {
    let done = Command::new(program).args(args).output()?;
    let why = String::from_utf8_lossy(&done.stderr);
    ensure!(done.status.success(), "{program} {args:?}: {why}");
    Ok(String::from_utf8(done.stdout)?)
}

/// Each crate with its licence, then each distinct text once, under the crates it came with.
fn crates() -> Result<String> {
    let meta = run("cargo", &["metadata", "--format-version=1", "--locked"])?;
    let meta: serde_json::Value = serde_json::from_str(&meta)?;
    let field = |p: &serde_json::Value, name: &str| p[name].as_str().unwrap_or("").to_owned();
    let packages = meta["packages"].as_array().context("no packages")?;
    let folders: BTreeMap<_, _> = packages
        .iter()
        .map(|p| {
            let name = format!("{} v{}", field(p, "name"), field(p, "version"));
            (name, field(p, "manifest_path"))
        })
        .collect();
    let tree = run(
        "cargo",
        &[
            "tree",
            "--locked",
            "--package=bunshn-mobile-core",
            "--target=aarch64-linux-android",
            "--edges=normal,no-proc-macro",
            "--prefix=none",
            "--no-dedupe",
            "--format={p}|{l}",
        ],
    )?;

    let mut list = String::new();
    let mut texts = BTreeMap::<String, BTreeSet<String>>::new();
    for line in tree.lines().collect::<BTreeSet<_>>() {
        let (package, licence) = line.split_once('|').context("cargo tree")?;
        // "name v1.2.3 (where from)"
        let name = package.splitn(3, ' ').take(2).collect::<Vec<_>>().join(" ");
        if name.starts_with("bunshn-") {
            continue;
        }
        list += &format!("{name}: {licence}\n");
        let manifest = folders
            .get(&name)
            .with_context(|| format!("where is {name}?"))?;
        let mut found = vec![];
        licences(Path::new(manifest).parent().unwrap(), &mut found)?;
        if found.is_empty() {
            // It comes without the text, which is an asset of its own. The MPL also asks to say
            // where the source is.
            ensure!(licence == "MPL-2.0", "{name} ({licence}) has no licence");
            let (name, version) = name.split_once(" v").unwrap();
            found.push(format!(
                "Used unmodified under the Mozilla Public License 2.0 (MPL-2.0.txt).\n\
                 Source: https://crates.io/crates/{name}/{version}"
            ));
        }
        for text in found {
            texts.entry(text).or_default().insert(name.clone());
        }
    }
    if list.is_empty() {
        bail!("cargo tree lists no crates");
    }
    for (text, of) in texts {
        let of = of.into_iter().collect::<Vec<_>>().join(", ");
        list += &format!("\n{RULE}\n{of}\n{RULE}\n{text}\n");
    }
    Ok(list)
}

/// The licence files in `dir`, and below it: some crates contain code of others.
fn licences(dir: &Path, found: &mut Vec<String>) -> Result<()> {
    const NAMES: [&str; 6] = [
        "license",
        "licence",
        "copying",
        "copyright",
        "notice",
        "unlicense",
    ];
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().unwrap().to_string_lossy().to_lowercase();
        if path.is_dir() {
            licences(&path, found)?;
        } else if NAMES.iter().any(|n| name.starts_with(n)) && !name.ends_with(".rs") {
            let text = String::from_utf8_lossy(&fs::read(path)?).replace('\r', "");
            found.push(text.trim().to_owned());
        }
    }
    Ok(())
}

/// The text of the standard library's notices. They repeat the same licences: each is there once.
fn plain(html: &str) -> String {
    let body = html.split_once("<body>").map_or(html, |(_, body)| body);
    let mut seen = HashSet::new();
    let mut out = String::new();
    for part in body.split("<pre>") {
        let (pre, rest) = part.split_once("</pre>").unwrap_or(("", part));
        out += match (pre.is_empty(), seen.insert(pre)) {
            (true, _) => "",
            (false, true) => pre,
            (false, false) => "(the same text as above)",
        };
        let mut tag = false;
        out.extend(rest.chars().filter(|&c| {
            let shown = !tag && c != '<';
            tag = c == '<' || tag && c != '>';
            shown
        }));
    }
    for (from, to) in [
        ("&lt;", "<"),
        ("&#60;", "<"),
        ("&#62;", ">"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#34;", "\""),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ] {
        out = out.replace(from, to);
    }
    // No more than one empty line in a row.
    let mut lines = vec![];
    for line in out.lines().map(str::trim_end) {
        if !line.is_empty() || lines.last().is_some_and(|l: &&str| !l.is_empty()) {
            lines.push(line);
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_there_once_and_without_tags() {
        let html = "<title>x</title><body>\n\n\n<p>One</p><pre>A &lt;b&gt;\n\n\nc</pre><p>Two</p>\
                    <pre>A &lt;b&gt;\n\n\nc</pre></body>";
        let text = "OneA <b>\n\ncTwo(the same text as above)";
        assert_eq!(plain(html), text);
    }
}
