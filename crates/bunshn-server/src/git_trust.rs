//! A repository's own settings (`.git/config`) can name programs that git starts by itself, such
//! as a filter for `git status`. An unpacked folder brings these with it, and an agent can write
//! them. So Bunshn's git does not run in such a repository until the user has said yes to exactly
//! these settings: the lock is in `git::Quiet::of`, the question is asked in `Core::run_turn`.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Mutex,
};

use anyhow::{Result, bail};
use bunshn_client::words::PROJECT_ASK;
use bunshn_protocol::TurnId;
use serde_json::json;

use crate::{
    Core,
    checkpoint::{MAX_OUTPUT, Output, run_with},
    git,
    marketplaces::elsewhere,
    near::{self, Near as _},
    skill_ask::Asked,
    skill_check::{git_folders, hash_of},
    store::{Store, ThreadCtx, lock},
};

/// What the ids here begin with, in the table and among the answers of `project_trust.rs`.
pub const ID: &str = "git:";

/// The ids the user has said yes to: for good, or until the server restarts.
static YES: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Settings that `git config` listed, each with whether the repository itself has it.
pub struct Setting {
    pub own: bool,
    pub key: String,
    pub value: String,
}

/// The programs that a repository's own settings name.
pub struct Named {
    /// Names exactly these settings in this repository.
    pub id: String,
    /// `key = value`, one each.
    pub lines: Vec<String>,
}

/// Whether the repository of `cwd` is on another computer, though `cwd` is not. Windows would sign
/// the user in there.
fn leads_away(cwd: &Path) -> bool {
    if elsewhere(&cwd.to_string_lossy()) {
        return false;
    }
    let mut dots = cwd.ancestors().map(|d| d.join(".git"));
    let Some(dot) = dots.find(|g| near::symlink_metadata(g).is_ok()) else {
        return false;
    };
    let names = |file: &Path| {
        let text = near::read_to_string(file).unwrap_or_default();
        text.trim().trim_start_matches("gitdir:").trim().to_owned()
    };
    let git = match dot.is_a_file() {
        true => {
            let named = names(&dot);
            if elsewhere(&named) {
                return true;
            }
            dot.with_file_name(named)
        }
        false => dot,
    };
    near::away(&git).is_some() || elsewhere(&names(&git.join("commondir")))
}

/// What a repository's own files say, read for a look that nobody asked for.
pub(crate) struct Own {
    pub remote: Option<String>,
    /// Whether git can count in it: a partial clone would fetch what it misses.
    pub counts: bool,
}

/// `None` if the files of the repository of `cwd` could send git elsewhere, or cannot be read:
/// an include, borrowed objects, a path to another computer, a `.git` that git would pass over.
/// Git is not run in the repository to find out, only to parse its settings files.
pub(crate) fn own(cwd: &Path) -> Option<Own> {
    near::opened([cwd.to_path_buf()], || {
        if leads_away(cwd) {
            return None;
        }
        read_own(cwd)
    })
}

fn read_own(cwd: &Path) -> Option<Own> {
    let mut dots = cwd.ancestors().map(|d| d.join(".git"));
    let dot = dots.find(|g| near::symlink_metadata(g).is_ok())?;
    // Before the `.git`, git takes each folder for a repository of its own if it looks like one.
    let bare = |d: &Path| {
        ["HEAD", "objects", "refs"]
            .iter()
            .all(|n| near::symlink_metadata(d.join(n)).is_ok())
    };
    if cwd
        .ancestors()
        .take_while(|d| !dot.starts_with(d) || d.join(".git") != dot)
        .any(bare)
    {
        return None;
    }
    // Only a file that is not there is empty: one that cannot be read says anything.
    let text = |file: &Path| match near::read_to_string(file) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
        Err(_) => None,
    };
    // As git reads a path: only the line's end comes off. One with more space around it is odd.
    let named = |said: &str| {
        let path = said.trim_end_matches(['\r', '\n']);
        (path == path.trim()).then(|| path.to_owned())
    };
    let git = match dot.is_a_file() {
        true => dot.with_file_name(named(text(&dot)?.strip_prefix("gitdir: ")?)?),
        false => dot,
    };
    let common = git.join(named(&text(&git.join("commondir"))?)?);
    let objects = common.join("objects");
    let alternates = objects.join("info").join("alternates");
    let configs = [
        common.join("config"),
        common.join("config.worktree"),
        git.join("config.worktree"),
    ];
    let looked = [
        &objects,
        &alternates,
        &common.join("refs"),
        &git.join("HEAD"),
    ];
    if configs
        .iter()
        .chain(looked)
        .any(|f| near::away(f).is_some())
    {
        return None;
    }
    // A `.git` that is none makes git look further up, or at the folder itself.
    let head = text(&git.join("HEAD"))?;
    let is_head = match head.strip_prefix("ref:") {
        Some(to) => to.trim_start().starts_with("refs/"),
        None => head.len() >= 40 && head.bytes().take(40).all(|b| b.is_ascii_hexdigit()),
    };
    let whole = near::metadata(&objects).is_ok() && near::metadata(common.join("refs")).is_ok();
    if !is_head || !whole || !text(&alternates)?.trim().is_empty() {
        return None;
    }
    let mut own = Own {
        remote: None,
        counts: true,
    };
    for file in configs.iter().filter(|f| near::symlink_metadata(f).is_ok()) {
        for (key, value) in parsed(file)? {
            // Keys that git opens as a path, and whatever brings more settings.
            let path = matches!(
                key.as_str(),
                "core.worktree" | "core.excludesfile" | "core.attributesfile"
            );
            let odd = key == "extensions.refstorage" && value != "files" && value != "reftable";
            let slashed = value.replace('\\', "/");
            // `//host`, and Windows' `\??\UNC\host`.
            let away = path && (slashed.contains("//") || slashed.contains("/??/"));
            if key.starts_with("include") || odd || away {
                return None;
            }
            own.counts &= key != "extensions.partialclone" && !key.ends_with(".promisor");
            if key == "remote.origin.url" && !value.is_empty() {
                own.remote = Some(value);
            }
        }
    }
    Some(own)
}

/// The settings in one file, as git parses them, without what it includes.
fn parsed(file: &Path) -> Option<Vec<(String, String)>> {
    let file = file.to_string_lossy();
    let args = ["config", "--file", &file, "--no-includes", "--list", "-z"];
    // From a folder that is in no repository of anybody's.
    let out = git::run_git(&std::env::temp_dir(), &args, git::LOCAL).ok()?;
    if !out.ok {
        return None;
    }
    let settings = out.stdout.split(|b| *b == 0).filter(|s| !s.is_empty());
    let pair = |s: &[u8]| {
        let text = String::from_utf8_lossy(s);
        let (key, value) = text.split_once('\n').unwrap_or((&text, ""));
        (key.to_owned(), value.to_owned())
    };
    Some(settings.map(pair).collect())
}

/// All settings that hold in `cwd`. `config` itself starts none of the programs.
pub fn settings(cwd: &Path) -> Result<Vec<Setting>> {
    settings_in(cwd, &[])
}

/// The list of settings, and whether it says whose each one is.
fn listed(mut list: impl FnMut(&[&str]) -> Result<Output>) -> Result<(Output, bool)> {
    let scoped_args = ["config", "--list", "-z", "--show-scope"];
    // A git before 2.26 does not know the option and ends with this, as for any wrong usage.
    const USAGE: Option<i32> = Some(129);
    let mut out = list(&scoped_args)?;
    // Any other failure says nothing about git's age: once more, then it is an error. Without the
    // scopes every setting counts as the repository's, the user's own too.
    if !out.ok && out.code != USAGE {
        out = list(&scoped_args)?;
    }
    let scoped = out.code != USAGE;
    if !scoped {
        out = list(&["config", "--list", "-z"])?;
    }
    if !out.ok {
        bail!("the git settings could not be read: {}", out.stderr.trim());
    }
    Ok((out, scoped))
}

/// The value that holds for `key`, as `git config --get` gives it.
pub fn value<'a>(settings: &'a [Setting], key: &str) -> Option<&'a str> {
    let found = settings.iter().rev().find(|s| s.key == key);
    found.map(|s| s.value.trim())
}

/// An error where git would go to another computer ([`leads_away`]).
pub(crate) fn stays_here(cwd: &Path) -> Result<()> {
    if near::opened([cwd.to_path_buf()], || leads_away(cwd)) {
        bail!("git does not run here: {}", near::WHY);
    }
    Ok(())
}

/// [`settings`] as a git with `env` reads them: which of them hold can depend on it.
pub fn settings_in(cwd: &Path, env: &[(&str, &Path)]) -> Result<Vec<Setting>> {
    stays_here(cwd)?;
    let list = |args: &[&str]| {
        let mut cmd = git::command(cwd, args);
        // Byte for byte: in the user's locale git on Linux leaves out a name that is not text there.
        cmd.env("LC_ALL", "C").envs(env.iter().copied());
        run_with(cmd, None, git::LOCAL)
    };
    let (out, scoped) = listed(list)?;
    // What is longer was cut off.
    if out.stdout.len() >= MAX_OUTPUT {
        bail!("git config: the settings are too long to read");
    }
    let mut parts = out.stdout.split(|b| *b == 0);
    let mut all = Vec::new();
    loop {
        let own = match scoped {
            true => match parts.next() {
                Some(scope) => matches!(scope, b"local" | b"worktree"),
                None => break,
            },
            false => true,
        };
        let Some(setting) = parts.next().filter(|s| !s.is_empty()) else {
            break;
        };
        let end = setting.iter().position(|b| *b == b'\n');
        let (key, value) = setting.split_at(end.unwrap_or(setting.len()));
        let value = String::from_utf8_lossy(value);
        let value = value.trim_start_matches('\n').to_owned();
        let name = String::from_utf8_lossy(key).into_owned();
        // A name that is changed in reading would not be the one turned off, or asked about.
        let changed = name.as_bytes() != key;
        if changed && (name.starts_with("hook.") || (own && unknown(&name, &value))) {
            bail!("a name in the git configuration is not UTF-8");
        }
        all.push(Setting {
            own,
            key: name,
            value,
        });
    }
    Ok(all)
}

/// Sections of git, and of tools that keep their notes there, in which no setting has git start a
/// program that Bunshn's git comes to. Hooks are turned off, but for the user's own commit and push;
/// the tools of `difftool`, `mergetool` and `guitool` start only from commands Bunshn does not run.
const ANY: &str = "add advice am apply attr author bash blame branchless bugtraq bundle checkout clean clone color column \
    commit commitgraph committer difftool gitbutler github help oh-my-zsh tgit extensions feature fetch format fsck git-town gitflow \
    gitweb grep gui guitool hook i18n index init log mailmap maintenance mergetool notes pack \
    pager pretty pull push rebase receive reftable remotes repack rerere revert showbranch \
    sideband sparse splitindex stash status svn svn-remote tag transfer url user versionsort \
    windows worktree";

/// Elsewhere only these, from `git help config`, are known to be harmless: whatever else is there,
/// or comes with a later git, is asked about.
const NAMES: &[(&str, &str)] = &[
    (
        "core",
        "abbrev alternaterefsprefixes attributesfile autocrlf bare bigfilethreshold \
         checkroundtripencoding checkstat commentchar commentstring commitgraph compression \
         configlocktimeout createobject deltabasecachelimit eol excludesfile filemode \
         filesreflocktimeout fscache fsmonitorhookversion fsync fsyncmethod \
         fsyncobjectfiles hidedotfiles hookspath ignorecase ignorestat lockfilepid \
         logallrefupdates longpaths loosecompression maxtreedepth multipackindex notesref \
         packedgitlimit packedgitwindowsize packedrefstimeout pager precomposeunicode \
         prefersymlinkrefs preloadindex protecthfs protectntfs quotepath repositoryformatversion \
         safecrlf sha1dcbackend sharedrepository sparsecheckout sparsecheckoutcone splitindex \
         symlinks trustctime untrackedcache usereplacerefs warnambiguousrefs \
         whitespace worktree wslcompat",
    ),
    (
        "branch",
        "autosetupmerge autosetuprebase deletemerged description merge mergeoptions pushremote \
         rebase remote sort",
    ),
    (
        "remote",
        "advertisedas fetch followremotehead lfsdefault lfspushdefault lfspushurl lfsurl mirror \
         negotiationinclude negotiationrestrict partialclonefilter promisor \
         prune prunetags push pushdefault pushurl puttykeyfile serveroption skipdefaultupdate \
         skipfetchall tagopt url",
    ),
    (
        "submodule",
        "active alternateerrorstrategy alternatelocation branch fetchjobs \
         fetchrecursesubmodules gitdir ignore path propagatebranches recurse shallow url",
    ),
    (
        "diff",
        "algorithm autorefreshindex binary cachetextconv colormoved colormovedws context dirstat \
         dstprefix funcname guitool ignoresubmodules indentheuristic interhunkcontext \
         mnemonicprefix noprefix orderfile relative renamelimit renames srcprefix statgraphwidth \
         statnamewidth submodule suppressblankempty tool trustexitcode wordregex wserrorhighlight \
         xfuncname",
    ),
    (
        "merge",
        "autostash branchdesc conflictstyle defaulttoupstream directoryrenames ff guitool log \
         name recursive renamelimit renames renormalize stat suppressdest tool verbosity \
         verifysignatures",
    ),
    ("filter", "required"),
    (
        "credential",
        "azreposcredentialtype githubaccountfiltering githubauthmodes gitlabauthmodes guiprompt \
         interactive protectprotocol provider sanitizeprompt usehttppath username",
    ),
    ("credentialcache", "ignoresighup"),
    // Not a proxy, cookies, certificates or sign-in: these send what the user has elsewhere.
    (
        "http",
        "extraheader keepalivecount keepaliveidle keepaliveinterval lowspeedlimit lowspeedtime \
         maxrequests maxretries maxretrytime minsessions noepsv postbuffer retryafter sslbackend \
         useragent version",
    ),
    ("credentialstore", "locktimeoutms"),
    (
        "gpg",
        "allowedsignersfile format mintrustlevel revocationfile",
    ),
    (
        "lfs",
        "access allowincompletepush concurrenttransfers fetchexclude fetchinclude fetchrecentcommitsdays \
         fetchrecentrefsdays locksverify pruneoffsetdays pushurl repositoryformatversion setlockablereadonly storage \
         url",
    ),
    (
        "gc",
        "aggressivedepth aggressivewindow auto autodetach autopacklimit bigpackthreshold cruftpacks \
         logexpiry rerereresolved rerereunresolved \
         packrefs pruneexpire reflogexpire reflogexpireunreachable worktreepruneexpire \
         writecommitgraph",
    ),
    ("interactive", "singlekey"),
    ("protocol", "version"),
    ("sendemail", "cc suppresscc thread to"),
    ("trailer", "ifexists ifmissing key separators where"),
    ("uploadpack", "allowanysha1inwant allowfilter hiderefs"),
];

/// Whether a setting of a repository itself is not known to be harmless.
pub(crate) fn unknown(key: &str, value: &str) -> bool {
    let (section, rest) = key.split_once('.').unwrap_or((key, ""));
    let name = rest.rsplit('.').next().unwrap_or_default();
    let harmless = match (section, name) {
        ("http", "sslverify") => {
            ["true", "yes", "on", "1"].contains(&value.to_ascii_lowercase().as_str())
        }
        // Exactly empty, these name nothing. Elsewhere git can start something for an empty or
        // blank value, or read it as no.
        ("credential", "helper") | ("filter", "clean" | "smudge" | "process")
            if value.is_empty() =>
        {
            true
        }
        // Git lists what an include brings in, so that is looked at like the rest.
        ("include", "path") => true,
        // Refused before this: `conditional`.
        ("includeif", "path") => true,
        ("filter", "clean" | "smudge" | "process") => [
            "git-lfs clean -- %f",
            "git-lfs clean %f",
            "git-lfs smudge -- %f",
            "git-lfs smudge %f",
            "git-lfs smudge --skip -- %f",
            "git-lfs filter-process",
            "git-lfs filter-process --skip",
        ]
        .contains(&value),
        // Git's own helpers have a plain name.
        ("credential", "helper") => [
            "manager",
            "manager-core",
            "store",
            "cache",
            "osxkeychain",
            "libsecret",
            "wincred",
        ]
        .contains(&value),
        // An alias does not stand in for a command of git's own, but git can start these too.
        ("alias", _) => !["credential-", "remote-", "merge-"]
            .iter()
            .any(|p| rest.starts_with(p)),
        // Addresses like `ext::program`.
        ("protocol", "allow") => value == "never",
        ("submodule", "update") => !value.starts_with('!'),
        // Else it names a program. These are git's words for yes and no.
        ("core", "fsmonitor") => ["true", "false", "yes", "no", "on", "off", "1", "0"]
            .contains(&value.to_ascii_lowercase().as_str()),
        // A tool's own note: git's names have no hyphen here.
        ("branch" | "remote", _) if name.contains('-') => true,
        _ => {
            ANY.split_whitespace().any(|s| s == section)
                || NAMES
                    .iter()
                    .any(|(s, names)| *s == section && names.split_whitespace().any(|n| n == name))
        }
    };
    !harmless
}

/// A setting by which the repository takes in a file only under a condition. What it then holds
/// depends on where and on what git runs, so no check made beforehand covers it.
fn conditional(settings: &[Setting]) -> Option<&str> {
    let mut own = settings.iter().filter(|s| s.own);
    own.find(|s| s.key.starts_with("includeif.") && s.key.ends_with(".path"))
        .map(|s| s.key.as_str())
}

/// An error for [`conditional`]: there is nothing to ask.
fn unconditional(settings: &[Setting]) -> Result<()> {
    if let Some(key) = conditional(settings) {
        bail!(
            "this repository's own git settings take in another file only under a condition \
             ({key}), which Bunshn cannot check, so it does not run git here. Take that setting \
             out of the repository's git config, or work in a terminal"
        );
    }
    Ok(())
}

/// Those of `settings` of the repository of `cwd` that need the user's yes. `None`: none does.
pub fn named(cwd: &Path, settings: &[Setting]) -> Option<Named> {
    let own = || settings.iter().filter(|s| s.own);
    // With one alias that counts, show them all.
    let alias = |s: &Setting| s.key.starts_with("alias.");
    let aliased = own().any(|s| alias(s) && unknown(&s.key, &s.value));
    let named = own().filter(|s| unknown(&s.key, &s.value) || (aliased && alias(s)));
    let lines: Vec<_> = named.map(|s| format!("{} = {}", s.key, s.value)).collect();
    if lines.is_empty() {
        return None;
    }
    // Every worktree of a repository has its settings.
    let mut dirs = cwd.ancestors();
    let git = dirs.find_map(|dir| {
        let git = dir.join(".git");
        git_folders(dir)
            .map(|(_, common)| common)
            .or_else(|| git.is_there().then_some(git))
    });
    let place = git.unwrap_or_else(|| cwd.to_path_buf());
    let place = place.real_path().unwrap_or(place);
    let what = [(
        place.to_string_lossy().into_owned(),
        lines.join("\0").into_bytes(),
    )];
    Some(Named {
        id: format!("{ID}{}", hash_of(b"git", &what)),
        lines,
    })
}

fn allowed(id: &str) -> bool {
    let yes = YES.lock().unwrap_or_else(|p| p.into_inner());
    yes.as_ref().is_some_and(|yes| yes.contains(id))
}

/// The user has said yes to `id`.
pub fn allow(id: &str) {
    let mut yes = YES.lock().unwrap_or_else(|p| p.into_inner());
    yes.get_or_insert_default().insert(id.to_owned());
}

pub fn forget(ids: &[String]) {
    let mut yes = YES.lock().unwrap_or_else(|p| p.into_inner());
    yes.get_or_insert_default().retain(|id| !ids.contains(id));
}

/// An error if git would start a program here that the user has not said yes to.
pub fn check(cwd: &Path, settings: &[Setting]) -> Result<()> {
    unconditional(settings)?;
    match named(cwd, settings).filter(|n| !allowed(&n.id)) {
        None => Ok(()),
        Some(n) => bail!(
            "this repository's own git settings may start a program ({}), so Bunshn does not run \
             git here yet. Send a message in this project: it asks you first. If you said no before, \
             first press Ask again in Settings > Projects",
            n.lines[0].split(" = ").next().unwrap_or_default()
        ),
    }
}

/// [`check`] for a step that git takes in a folder Bunshn makes, with `settings` as git reads them
/// there. What is new holds only in such a folder: the question is asked in the project's, where it
/// never comes up.
pub fn check_made(repo: &Path, settings: &[Setting], made: &str, instead: &str) -> Result<()> {
    unconditional(settings)?;
    match named(repo, settings).filter(|n| !allowed(&n.id)) {
        None => Ok(()),
        Some(n) => bail!(
            "this repository's git settings may start a program ({}) that holds only in {made}, \
             so Bunshn does not go on. {instead} take that setting out of the repository's git config",
            n.lines[0].split(" = ").next().unwrap_or_default()
        ),
    }
}

/// Of the repositories inside a checkout, more than these are not looked at one by one.
const MOST: usize = 1000;

/// Goes through the repositories inside the checkout `cwd` that it records as links, submodules
/// among them, and on into those for which `see` says so.
fn inside(cwd: &Path, see: &mut dyn FnMut(&Path) -> Result<bool>) -> Result<()> {
    let top = git::run_git(cwd, &["rev-parse", "--show-toplevel"], git::LOCAL)?;
    if !top.ok {
        return Ok(());
    }
    let (mut next, mut seen) = (vec![PathBuf::from(top.text())], 0);
    while let Some(at) = next.pop() {
        let list = git::run_git(&at, &["ls-files", "-s", "-z"], git::LOCAL)?.stdout;
        if list.len() >= MAX_OUTPUT {
            bail!("git ls-files: too many files");
        }
        for dir in links(&list).iter().map(|l| at.join(path_of(l))) {
            if near::symlink_metadata(dir.join(".git")).is_err() {
                continue;
            }
            seen += 1;
            if seen > MOST {
                bail!("there are more than {MOST} repositories inside this one");
            }
            if see(&dir)? {
                next.push(dir);
            }
        }
    }
    Ok(())
}

/// A path as git says it.
fn path_of(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    let path = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes);
    #[cfg(not(unix))]
    let path = &*String::from_utf8_lossy(bytes);
    PathBuf::from(path)
}

/// The links to other repositories in what `ls-files -s -z` says.
pub fn links(list: &[u8]) -> Vec<&[u8]> {
    let entries = list
        .split(|b| *b == 0)
        .filter(|e| e.starts_with(b"160000 "));
    entries
        .filter_map(|e| Some(&e[e.iter().position(|b| *b == b'\t')? + 1..]))
        .collect()
}

/// [`check`] for the repositories inside too: a commit or a stash has git look into them.
pub fn check_inside(cwd: &Path) -> Result<()> {
    inside(cwd, &mut |dir| {
        check(dir, &settings(dir)?)?;
        Ok(true)
    })
}

/// What git would start in `cwd` and in the repositories inside.
fn find(cwd: &Path) -> Vec<Named> {
    // No yes opens a repository with a conditional include: it is not asked about.
    let of = |dir: &Path| {
        let settings = settings(dir).ok()?;
        named(dir, &settings).filter(|_| conditional(&settings).is_none())
    };
    let mut all: Vec<_> = of(cwd).into_iter().collect();
    // Those below one that has no yes yet come up after it.
    let _ = inside(cwd, &mut |dir| {
        let named = of(dir);
        let on = named.as_ref().is_none_or(|n| allowed(&n.id));
        all.extend(named);
        Ok(on)
    });
    all
}

impl Core {
    /// Whether the prompt `text` waits for the user's word on what git would start. The turn goes
    /// on in `answer_skill`.
    pub(crate) async fn asks_about_git(
        &self,
        ctx: &ThreadCtx,
        turn_id: &TurnId,
        text: &str,
        once: &[String],
    ) -> bool {
        let cwd = PathBuf::from(&ctx.cwd);
        let found = tokio::task::spawn_blocking(move || find(&cwd)).await;
        let new = found.unwrap_or_default().into_iter().find(|n| {
            if allowed(&n.id) {
                return false;
            }
            let answer = lock(&self.store).project_answer(&ctx.thread, &n.id);
            if answer == Some(true) {
                allow(&n.id);
            }
            answer.is_none()
        });
        let Some(new) = new else {
            return false;
        };
        let name = Path::new(&ctx.project_path).file_name();
        let card = json!({
            "Project": name.unwrap_or_default().to_string_lossy(),
            "Settings": new.lines.join("\n"),
            "Good to know": "These are the repository's own git settings (.git/config) that Bunshn \
                does not know to be harmless. Git may start programs they name as you, without \
                asking, for example to show what has changed.\n\
                Trust: git runs here for good, with exactly these settings. Only on the server's \
                own computer.\n\
                Load once: until the server restarts.\n\
                Go on without: your prompt goes out all the same, but Bunshn shows no changes, \
                branches or commits here. The agent may still run git itself.",
            "always_allow": "Exactly these git settings, in this project",
        });
        let asked = Asked {
            ctx: ctx.clone(),
            turn_id: turn_id.clone(),
            text: text.to_owned(),
            once: once.to_vec(),
            always: vec![new.id.clone()],
            project: Some(new.id),
            blocked: false,
        };
        let summary = new.lines.join("\n");
        self.put_question(asked, PROJECT_ASK.to_owned(), summary, &card);
        true
    }
}

impl Store {
    /// The yeses for good.
    pub(crate) fn allow_git(&self) -> rusqlite::Result<()> {
        for id in self.git_yeses(None)? {
            allow(&id);
        }
        Ok(())
    }

    pub(crate) fn git_yeses(&self, project: Option<&str>) -> rusqlite::Result<Vec<String>> {
        let sql = "SELECT hash FROM project_trust WHERE hash LIKE 'git:%'
                   AND (?1 IS NULL OR project_id = ?1)";
        let mut find = self.db().prepare(sql)?;
        find.query_map([project], |r| r.get(0))?.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `listed` makes of a git that ends each call with the next of `codes`.
    fn read(codes: &[i32]) -> Result<bool> {
        let mut codes = codes.iter();
        let mut with_scopes = false;
        let (out, scoped) = listed(|args| {
            with_scopes = args.contains(&"--show-scope");
            let code = *codes.next().expect("one call too many");
            Ok(Output {
                ok: code == 0,
                code: Some(code),
                stdout: Vec::new(),
                stderr: "no".to_owned(),
            })
        })?;
        assert!(out.ok);
        // Read as what was asked for.
        assert_eq!(scoped, with_scopes);
        Ok(scoped)
    }

    #[test]
    fn a_failed_read_of_the_settings_is_not_taken_for_an_old_git() {
        assert!(read(&[0]).unwrap());
        // Tried again.
        assert!(read(&[128, 0]).unwrap());
        // Failing twice, it says so.
        let failed = read(&[128, 128, 0]).unwrap_err().to_string();
        assert!(failed.contains("could not be read"), "{failed}");
        // Only a git that does not know the option is asked without it.
        assert!(!read(&[129, 0]).unwrap());
        assert!(!read(&[128, 129, 0]).unwrap());
        assert!(read(&[129, 128]).is_err());
    }
}
