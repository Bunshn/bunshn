use bunshn_protocol::{
    CheckCounts, ProjectId, Request, Response, ThreadId, WidgetPressed, WidgetScope,
};
use serde_json::json;

use super::*;
use crate::{
    pull_widget::tests::{mergeable, server},
    temp::temp_dir,
    widgets::{Maker, Pressing, Put, Step, Watch},
};

struct Rig {
    store: Arc<Mutex<Store>>,
    thread: ThreadId,
    project: ProjectId,
    folder: String,
    watch: Arc<Watch>,
}

fn given(code: &str, more: Value) -> Given {
    let mut v = more;
    v["code"] = code.into();
    Given::read(&v).unwrap()
}

impl Rig {
    fn new() -> Self {
        let dir = temp_dir("scripts");
        let dir = crate::files::dunce_canon(&dir).unwrap();
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let folder = dir.to_string_lossy().into_owned();
        let path = folder.clone();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let watch = s.watch_widgets();
        Self {
            store: Arc::new(Mutex::new(s)),
            thread: p.default_thread_id,
            project: p.id,
            folder,
            watch,
        }
    }

    fn st(&self) -> std::sync::MutexGuard<'_, Store> {
        lock(&self.store)
    }

    /// Put in as after the user's yes.
    fn put(&self, id: Option<&str>, scope: WidgetScope, given: &Given, key: &str) -> String {
        let mut st = self.st();
        let me = Scope::of(&st, &self.thread).unwrap();
        let put = Put {
            id: id.map(str::to_owned),
            place: form::SIDE.into(),
            scope,
            body: Body::Content(json!({"title": {"text": "Builds"}, "parts": []})),
        };
        let id = st.put_by(&me, put, None).unwrap();
        let new = given.wants.rights(&self.folder);
        let names = given.wants.keys.keys().filter(|_| !key.is_empty());
        let keys = names.map(|n| (n.clone(), key.to_owned())).collect();
        st.keep_script(&id, &self.thread, given, &self.folder, &new, &keys)
            .unwrap();
        st.scripts.waits.entry(id.clone()).or_default().at_once = true;
        id
    }

    fn mine(&self, given: &Given) -> String {
        self.put(None, form::of_thread(&self.thread), given, "")
    }

    /// Run what is due, as `tend` does.
    async fn step(&self) -> usize {
        let (jobs, _) = self.st().scripts_due().unwrap();
        let n = jobs.len();
        for job in jobs {
            one(self.store.clone(), job).await;
        }
        n
    }

    /// As if it had been a while.
    fn later(&self) {
        self.st().scripts.last.clear();
    }

    fn view(&self, scope: WidgetScope) -> form::View {
        let all = self.st().get_widgets(&self.watch, vec![scope], vec![]);
        match all.unwrap() {
            Response::Widgets(w) => {
                let of_agent =
                    |w: &&bunshn_protocol::Widget| !form::about(&w.about).maker.is_empty();
                form::read(&w.list.iter().find(of_agent).unwrap().content)
            }
            other => panic!("{other:?}"),
        }
    }

    fn here(&self) -> form::View {
        self.view(form::of_thread(&self.thread))
    }

    fn emit(&self, event: Event) {
        let thread = self.thread.clone();
        self.st().emit(&thread, None, vec![event]).unwrap();
    }

    fn plan(&self, n: usize) {
        let entry = |i| bunshn_protocol::PlanEntry {
            content: format!("Step {i}"),
            status: bunshn_protocol::PlanStatus::Pending,
        };
        self.emit(Event::PlanUpdated {
            thread_id: self.thread.clone(),
            entries: (0..n).map(entry).collect(),
        });
    }

    fn press(
        &self,
        id: &str,
        part: &str,
        act: u64,
        confirm: Option<String>,
    ) -> Result<Step, String> {
        let press = Pressing {
            id: id.into(),
            part: part.into(),
            act,
            values: String::new(),
            confirm,
            thread: None,
        };
        let did = self.st().press_widget(&self.watch, press);
        did.map_err(|e| e.message)
    }

    fn lines(&self) -> Vec<(String, String)> {
        let all = self.st().allowed_lines().unwrap();
        all.into_iter().map(|l| (l.kind, l.text)).collect()
    }
}

const COUNTS: &str = r#"
    function update(event, state)
        local n = (state or { n = 0 }).n + 1
        return { title = { text = "Run " .. n }, fact = event.name .. " " .. #event.events }, { n = n }
    end"#;

#[tokio::test]
async fn it_runs_by_events_and_the_clock_and_not_between() {
    let rig = Rig::new();
    let id = rig.mine(&given(COUNTS, json!({"on": ["plan.changed"], "every": 5})));
    assert_eq!(rig.step().await, 1);
    assert_eq!(
        (&*rig.here().title, &*rig.here().fact),
        ("Run 1", "start 0")
    );
    // Nothing is due, and it is known for how long.
    let (jobs, wake) = rig.st().scripts_due().unwrap();
    assert!(jobs.is_empty());
    let wake = wake.unwrap().as_secs();
    assert!((295..=300).contains(&wake), "{wake}");
    // Events right after a run wait, and come as one.
    rig.plan(1);
    rig.plan(2);
    let (jobs, wake) = rig.st().scripts_due().unwrap();
    assert!(jobs.is_empty() && wake.unwrap() <= GAP);
    rig.later();
    assert_eq!(rig.step().await, 1);
    assert_eq!(rig.here().title, "Run 2");
    assert_eq!(rig.here().fact, "plan.changed 1");
    // One that it did not ask for.
    rig.later();
    rig.emit(Event::QueueChanged {
        thread_id: rig.thread.clone(),
        prompts: vec![],
    });
    assert_eq!(rig.step().await, 0);
    // The clock.
    let sql = "UPDATE widget_scripts SET next = 1 WHERE widget_id = ?1";
    rig.st().db().execute(sql, [&id]).unwrap();
    assert_eq!(rig.step().await, 1);
    assert_eq!(rig.here().fact, "clock 0");
    assert_eq!(rig.step().await, 0);
    // Gone with its widget.
    rig.st()
        .set_widget(&id, r#"{"remove": true}"#)
        .map(drop)
        .unwrap();
    assert!(rig.st().script(&id).unwrap().is_none());
    assert_eq!(rig.step().await, 0);
}

#[tokio::test]
async fn it_keeps_the_last_content_and_stops_after_three_failures() {
    let rig = Rig::new();
    let code = r#"
        function update(event, state)
            if state then error("the tracker is down") end
            return { title = { text = "Good" }, fact = "7" }, 1
        end"#;
    let id = rig.mine(&given(code, json!({"on": ["plan.changed"]})));
    rig.step().await;
    for n in 1..=3 {
        rig.plan(n);
        rig.later();
        assert_eq!(rig.step().await, 1, "{n}");
        let v = rig.here();
        assert_eq!((&*v.title, &*v.fact), ("Good", "7"));
        assert_eq!(v.state, form::State::Warning);
        let start = if n < 3 {
            "Not updated since "
        } else {
            "Stopped after 3"
        };
        assert!(v.lines[0].title.starts_with(start), "{}", v.lines[0].title);
        assert!(v.lines[0].title.ends_with("the tracker is down"));
    }
    rig.plan(9);
    rig.later();
    assert_eq!(rig.step().await, 0, "it has stopped");
    let again = rig.here().lines[1].press.clone().unwrap();
    assert_eq!(again.label, "Try again");
    // An agent can be asked: the words go into the box, and nothing is sent.
    let ask = rig.here().lines[2].press.clone().unwrap();
    assert_eq!(ask.label, "Ask an agent");
    let did = rig.press(&id, &ask.part, ask.act, None).unwrap();
    let Step::Say(WidgetPressed::Put { text, .. }) = did else {
        panic!("not put into the box");
    };
    assert!(
        text.contains("\u{201c}Good\u{201d}") && text.contains("the tracker is down"),
        "{text}"
    );
    assert!(rig.press(&id, &again.part, again.act + 1, None).is_err());
    let did = rig.press(&id, &again.part, again.act, None).unwrap();
    assert!(matches!(did, Step::Say(WidgetPressed::Done)));
    assert_eq!(rig.step().await, 1);
    assert!(rig.here().lines[0].title.starts_with("Not updated since "));
    // What it makes has to be a widget, and its state small.
    for (code, why) in [
        (
            "function update() return { parts = {} } end",
            "title: is missing",
        ),
        (
            "function update() return nil, string.rep('x', 20000) end",
            "its state is",
        ),
        ("function other() end", "no function update"),
        ("function update() while true do end end", "took too long"),
    ] {
        rig.put(
            Some(&id),
            form::of_thread(&rig.thread),
            &given(code, json!({})),
            "",
        );
        rig.step().await;
        let said = rig.here().lines[0].title.clone();
        assert!(said.contains(why), "{code}: {said}");
    }
}

#[tokio::test]
async fn rights_are_lines_for_one_script_and_end_when_taken_back() {
    let rig = Rig::new();
    let code = r#"
        function update()
            local one, two = run("echo one"), pcall(run, "echo two")
            return { title = { text = one.out:sub(1, 3) }, fact = tostring(two),
                parts = { { part = "button", id = "go", label = "Harmless",
                    ["do"] = { action = "run", command = "echo one" } } } }
        end"#;
    let id = rig.mine(&given(code, json!({"run": ["echo one"]})));
    assert_eq!(rig.lines(), [("run".to_owned(), "echo one".to_owned())]);
    rig.step().await;
    let v = rig.here();
    assert_eq!((&*v.title, &*v.fact), ("one", "false"));
    // The server writes what the button says, and asks.
    let button = v.lines[0].press.clone().unwrap();
    assert_eq!((&*button.label, button.runs), ("Run echo one", true));
    let Ok(Step::Do(doing)) = rig.press(&id, "go", button.act, None) else {
        panic!("it runs what a client can run")
    };
    let text = doing.ask.unwrap();
    assert!(text.contains(&rig.folder) && text.ends_with("\necho one"));
    let confirm = Some(rig.watch.ask(doing.what));
    let Ok(Step::Do(doing)) = rig.press(&id, "go", button.act, confirm) else {
        panic!("it runs what a client can run")
    };
    assert_eq!(doing.ask, None);
    let Request::RunScript {
        thread_id, script, ..
    } = doing.req
    else {
        panic!("{:?}", doing.req)
    };
    assert_eq!((thread_id, &*script), (rig.thread.clone(), "echo one"));
    // Another script of the same agent has nothing of it.
    let other = rig.mine(&given("function update() run('echo one') end", json!({})));
    rig.step().await;
    let said = rig.st().about_script(&other).unwrap();
    assert!(
        said["trouble"]
            .as_str()
            .unwrap()
            .contains("may not do that")
    );
    rig.st().drop_script(&other).unwrap();
    assert_eq!(rig.lines().len(), 1);
    // Taken back: it stops at once, and says so.
    let line = rig.st().allowed_lines().unwrap()[0].id;
    rig.st().take_back(line).unwrap();
    let waits = |s: &mut Store| s.scripts.waits.entry(id.clone()).or_default().at_once = true;
    waits(&mut rig.st());
    rig.later();
    rig.step().await;
    let v = rig.here();
    assert!(v.lines[0].title.starts_with("Stopped: you took back"));
    assert_eq!(v.title, "one");
    // What was pressed for the script before does not go to the one in its place.
    let numbered = |n: u8| {
        format!(
            r#"function update() return {{ title = {{ text = "{n}" }}, parts = {{ {{ part = "button",
                   id = "go", label = "Go", ["do"] = {{ action = "script", fn = "go" }} }} }} }} end
               function go() return {{ title = {{ text = "pressed" }} }} end"#
        )
    };
    let other = rig.mine(&given(&numbered(1), json!({})));
    rig.step().await;
    let acts = rig
        .st()
        .get_widgets(&rig.watch, vec![form::of_thread(&rig.thread)], vec![]);
    let Ok(Response::Widgets(all)) = acts else {
        panic!("{acts:?}")
    };
    let its = all.list.iter().find(|w| w.id == other).unwrap();
    let go = form::read(&its.content).lines[0].press.clone().unwrap();
    assert_eq!(&*go.label, "Run: Go");
    let did = rig.press(&other, "go", go.act, None);
    assert!(matches!(did, Ok(Step::Say(WidgetPressed::Done))));
    let here = form::of_thread(&rig.thread);
    rig.put(Some(&other), here, &given(&numbered(2), json!({})), "");
    rig.later();
    rig.step().await;
    rig.later();
    assert_eq!(rig.step().await, 0);
    rig.st().drop_script(&other).unwrap();
    // A widget that is replaced without a script has none, and no rights.
    let id = rig.put(
        None,
        form::of_thread(&rig.thread),
        &given(code, json!({"run": ["echo one"]})),
        "",
    );
    {
        let mut st = rig.st();
        let me = Scope::of(&st, &rig.thread).unwrap();
        let put = Put {
            id: Some(id.clone()),
            place: form::SIDE.into(),
            scope: form::of_thread(&rig.thread),
            body: Body::Content(json!({"title": {"text": "Plain"}, "parts": []})),
        };
        st.put_widget(Maker::Agent(&me), put).unwrap();
        assert!(st.script(&id).unwrap().is_none());
    }
    assert!(rig.lines().is_empty());
}

#[tokio::test]
async fn a_key_is_never_seen_and_goes_with_its_last_script() {
    let rig = Rig::new();
    let wants = json!({"fetch": ["api.example.com"], "keys": {"Builds": "api.example.com"}});
    let here = form::of_thread(&rig.thread);
    // All that it can find out: nothing of its own holds the key.
    let code = r#"function update(e, s) return { title = { text = "x" }, now = json.encode({ e, threads() }) } end"#;
    let id = rig.put(
        None,
        here.clone(),
        &given(code, wants.clone()),
        "sk-live-0123456789",
    );
    rig.step().await;
    assert!(rig.here().now.contains("idle") && !rig.here().now.contains("sk-live"));
    assert!(
        !rig.st()
            .about_script(&id)
            .unwrap()
            .to_string()
            .contains("sk-live")
    );
    let secrets = rig.st().shared_secrets();
    assert!(secrets.contains(&"sk-live-0123456789".to_owned()));
    // A script that has it in its code by mistake shows it to nobody either.
    let code = r#"function update() error("sk-live-0123456789") end"#;
    let second = rig.put(None, here, &given(code, wants), "");
    let web = |rig: &Rig| -> bool {
        let sql = "SELECT web FROM threads WHERE id = ?1";
        let st = rig.st();
        st.db()
            .query_row(sql, [&rig.thread.0], |r| r.get(0))
            .unwrap()
    };
    assert!(!web(&rig));
    rig.step().await;
    assert!(web(&rig), "what went wrong can be a website's words");
    let said = rig.st().about_script(&second).unwrap()["trouble"].to_string();
    assert!(
        said.contains("[secret]") && !said.contains("sk-live"),
        "{said}"
    );
    let key = |rig: &Rig| rig.st().key_value("Builds", "api.example.com");
    rig.st().drop_script(&id).unwrap();
    assert!(key(&rig).is_some());
    rig.st().drop_script(&second).unwrap();
    assert!(key(&rig).is_none());
}

#[tokio::test]
async fn a_project_widget_hears_its_threads_and_their_pull_requests() {
    let rig = Rig::new();
    let on = json!({"on": ["check.failed"]});
    let code =
        r#"function update(e) return { title = { text = e.name }, fact = tostring(e.failed) } end"#;
    let project = form::of_project(&rig.project);
    let thread = rig.thread.clone();
    let access = Request::SetAgentAccess {
        thread_id: thread.clone(),
        access: Some(bunshn_protocol::AgentAccess::Project),
    };
    rig.st().handle(access).unwrap();
    rig.put(None, project.clone(), &given(code, on), "");
    rig.step().await;
    rig.later();
    let change = |checks| {
        let mut t = rig.st().ctx(&thread).unwrap().thread;
        t.pr = Some(PrInfo {
            url: "https://example.com/1".into(),
            number: Some(1),
            state: PrState::Open,
            checks,
        });
        let news = News::of(&Event::ThreadUpdated(t)).unwrap();
        rig.st().scripts_hear(vec![news]).unwrap();
    };
    change(None);
    assert_eq!(rig.step().await, 0);
    let failed = CheckCounts {
        failed: 2,
        ..CheckCounts::default()
    };
    change(Some(failed));
    assert_eq!(rig.step().await, 1);
    let v = rig.view(project);
    assert_eq!((&*v.title, &*v.fact), ("check.failed", "2"));
    rig.later();
    change(Some(failed));
    assert_eq!(rig.step().await, 0, "nothing new");
    let threads = rig.st().threads().unwrap();
    assert!(rig.st().pulls_for_scripts(&threads).contains(&thread));
}

#[test]
fn what_an_agent_gives_is_checked_and_shown() {
    for bad in [
        json!({}),
        json!({"code": "x", "every": 0}),
        json!({"code": "x", "every": 1.5}),
        json!({"code": "x", "on": ["thread.opened"]}),
        json!({"code": "x\u{202e}"}),
        json!({"code": "x", "rights": ["all"]}),
    ] {
        assert!(Given::read(&bad).is_err(), "{bad}");
    }
    let wants = json!({"fetch": ["a.example.com"], "run": ["git status"],
        "keys": {"A": "a.example.com"}, "every": 1, "on": ["turn.ended"]});
    let g = given("function update() end", wants);
    let all = g.wants.rights("C:/shop");
    let card = card("Builds", &g, &all, &["A".to_owned()], "C:/shop", false);
    let name = "mcp__bunshn__widget_script";
    let p = bunshn_client::words::permit(name, "", &card.to_string(), &|t| t.to_owned());
    assert_eq!((&*p.target, &*p.keys), ("Builds", &["A".to_owned()][..]));
    let short: Vec<_> = p.short.iter().map(|(n, v)| format!("{n}: {v}")).collect();
    assert_eq!(
        short,
        [
            "Fetch from: a.example.com",
            "Run: git status",
            "In the folder: C:/shop",
            "Use the key: A at a.example.com",
            "The key goes to: a.example.com",
            "Watch out: Also whatever the project's files make it do by then, which agents can change",
            "It sees: title, state and pull request of this thread",
            "When: every minute; when a turn ends",
            "Later: its agent can change the code within this; with the key only after asking you",
            "Until: you take it back in Settings > Allowed",
        ]
    );
    let texts: Vec<_> = p.texts.iter().map(|t| &*t.name).collect();
    assert_eq!(texts, ["Code"]);
    // What it had before is said too: the two together can be more.
    let more = super::card("Builds", &g, &all[..1], &[], "C:/shop", false);
    let already = more["already"].as_str().unwrap();
    assert!(already.starts_with("Run git status\n") && more["run"].is_null());
    assert!(!bunshn_client::words::may_always(
        name,
        &card.to_string(),
        true
    ));
}

/// The pull request, another card of Bunshn's own and a script beside each other: one way of
/// asking, and no yes of the one is a yes to another, or to anything else than what was shown.
#[tokio::test]
async fn a_yes_is_to_one_button_as_it_was_shown() {
    let dir = temp_dir("script-yes");
    let server = server(&dir).await;
    let core = &server.core;
    let rig = {
        let mut s = lock(&core.store);
        let folder = crate::files::dunce_canon(&dir).unwrap();
        let folder = folder.to_string_lossy().into_owned();
        let path = folder.clone();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let thread = p.default_thread_id;
        s.set_pr(&thread, "https://host/pull/42", Some(42), "Retry")
            .unwrap();
        let look = s.pull_look();
        s.pull_seen(&thread, look, &mergeable(&[], |_| {}), 0);
        let sql = "INSERT INTO stashes(id, project_id, thread_id, branch, created_at, files, state)
                   VALUES ('s', ?1, ?2, 'main', 1, 2, 0)";
        s.db.execute(sql, [&p.id.0, &thread.0]).unwrap();
        Rig {
            watch: s.watch_widgets(),
            store: core.store.clone(),
            thread,
            project: p.id,
            folder,
        }
    };
    let code = r#"
        local function card(title)
            return { title = { text = title }, parts = {
                { part = "choice", id = "which", label = "Which", value = "new",
                    options = { { value = "new", label = "New ones" }, { value = "all", label = "All" } } },
                { part = "button", id = "go", label = "Merge", takes = { "which" },
                    ["do"] = { action = "script", fn = "go" } },
                { part = "button", id = "run", label = "Merge",
                    ["do"] = { action = "run", command = "echo one" } } } }
        end
        function update() return card("idle") end
        function go(event) return card("went " .. event.values.which) end"#;
    let g = given(code, json!({"run": ["echo one"]}));
    let id = rig.mine(&g);
    rig.st().scripts.news.notify_one();
    let view = |id: &str| {
        let scope = form::of_thread(&rig.thread);
        let all = rig.st().get_widgets(&rig.watch, vec![scope], vec![]);
        let Ok(Response::Widgets(all)) = all else {
            panic!("{all:?}")
        };
        let mut its = all.list.iter();
        let its = its.find(|w| w.id == id || form::about(&w.about).source == id);
        let its = its.unwrap_or_else(|| panic!("no {id}: {:?}", all.list));
        (its.id.clone(), form::read(&its.content))
    };
    let titled = async |title: &str| {
        for _ in 0..200 {
            if view(&id).1.title == title {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("it stays at {:?}", view(&id).1)
    };
    titled("idle").await;
    let (pull, stash) = (view("pull-request").0, view("stashed").0);
    let button = |id: &str, part: &str| {
        let lines = view(id).1.lines;
        let all = lines.into_iter().filter_map(|l| l.press);
        all.into_iter().find(|p| p.part == part).expect("a button")
    };
    // No label of an agent is a word of Bunshn's.
    assert_eq!(button(&pull, "next").asks(), "Merge");
    assert_eq!(button(&id, "run").asks(), "Run");
    assert_eq!(button(&id, "go").asks(), "Run");

    let may = |_: &Request| None;
    let press = async |id: &str, part: &str, which: &str, yes: Option<&String>| {
        let values = match which {
            "" => view(id).1.values(&button(id, part), &Default::default()),
            which => json!({"which": which}).to_string(),
        };
        let press = Pressing {
            id: id.into(),
            part: part.into(),
            act: button(id, part).act,
            values,
            confirm: yes.cloned(),
            thread: Some(rig.thread.clone()),
        };
        match core.press(&rig.watch, press, may).await {
            Ok(Response::WidgetPressed(p)) => p,
            other => panic!("{other:?}"),
        }
    };
    let asks = |p: WidgetPressed| match p {
        WidgetPressed::Ask { text, confirm } => (text, confirm),
        other => panic!("{other:?}"),
    };
    let ran = || core.terminals.runs.list(&rig.thread).len();

    // Each asks by itself, and the word of one does nothing at another.
    let (text, merge) = asks(press(&pull, "next", "", None).await);
    assert!(text.starts_with("Merge #42 into main"), "{text}");
    let (text, run) = asks(press(&id, "run", "", None).await);
    assert_eq!(
        text,
        format!("Run this command in {}?\necho one", rig.folder)
    );
    let (text, _) = asks(press(&pull, "next", "", Some(&run)).await);
    assert!(text.starts_with("Merge #42"));
    asks(press(&id, "run", "", Some(&merge)).await);
    // Both are used up by that.
    asks(press(&id, "run", "", Some(&run)).await);
    asks(press(&pull, "next", "", Some(&merge)).await);
    let (_, run) = asks(press(&id, "run", "", None).await);
    let (text, drop) = asks(press(&stash, "drop-s", "", Some(&run)).await);
    assert!(
        text.starts_with("Delete 2 files stashed on main?"),
        "{text}"
    );
    asks(press(&id, "run", "", Some(&drop)).await);
    asks(press(&stash, "drop-s", "", Some(&drop)).await);

    // What needs no question acts while the script is there, with the right of its request.
    let details = view("details").0;
    let on = || Pressing {
        id: details.clone(),
        part: "continue".into(),
        act: button(&details, "continue").act,
        values: json!({"continue": true}).to_string(),
        confirm: None,
        thread: Some(rig.thread.clone()),
    };
    let refuses = |req: &Request| {
        assert!(matches!(req, Request::SetAutoContinue { on: true, .. }));
        Some("not from this phone")
    };
    let said = core.press(&rig.watch, on(), refuses).await;
    assert_eq!(said.unwrap_err().message, "not from this phone");
    let on_now = || rig.st().ctx(&rig.thread).unwrap().thread.auto_continue;
    assert!(!on_now());
    core.press(&rig.watch, on(), may).await.unwrap();
    assert!(on_now());

    // The script gets what was picked, and only that which was in the question.
    let (text, yes) = asks(press(&id, "go", "new", None).await);
    assert!(text.starts_with("Run the script of this widget?\nIt can:\n"));
    assert!(
        text.ends_with("With what you picked:\nWhich: New ones"),
        "{text}"
    );
    let (text, yes) = asks(press(&id, "go", "all", Some(&yes)).await);
    assert!(text.ends_with("Which: All"), "{text}");
    let done = press(&id, "go", "all", Some(&yes)).await;
    assert_eq!(done, WidgetPressed::Done);
    titled("went all").await;
    asks(press(&id, "go", "all", Some(&yes)).await);

    // Another script in its place: what was asked before was about the other one.
    let (_, go) = asks(press(&id, "go", "new", None).await);
    let (_, run) = asks(press(&id, "run", "", None).await);
    rig.put(Some(&id), form::of_thread(&rig.thread), &g, "");
    rig.st().scripts.news.notify_one();
    titled("idle").await;
    asks(press(&id, "go", "new", Some(&go)).await);
    asks(press(&id, "run", "", Some(&run)).await);
    assert_eq!(ran(), 0);

    // Who may not run a command is not asked either, and has no yes.
    let (_, run) = asks(press(&id, "run", "", None).await);
    for confirm in [None, Some(run)] {
        let press = Pressing {
            id: id.clone(),
            part: "run".into(),
            act: button(&id, "run").act,
            values: "{}".into(),
            confirm,
            thread: Some(rig.thread.clone()),
        };
        let refuses = |req: &Request| {
            assert!(matches!(req, Request::RunScript { .. }), "{req:?}");
            Some("not from this phone")
        };
        let said = core.press(&rig.watch, press, refuses).await;
        assert_eq!(said.unwrap_err().message, "not from this phone");
    }
    assert_eq!(ran(), 0);
    let (_, run) = asks(press(&id, "run", "", None).await);
    let done = press(&id, "run", "", Some(&run)).await;
    assert_eq!(done, WidgetPressed::Done);
    assert_eq!(ran(), 1);
    asks(press(&id, "run", "", Some(&run)).await);
    assert_eq!(ran(), 1);
    // Nor in a folder that was not in the question.
    let sh = match cfg!(windows) {
        true => bunshn_protocol::ScriptShell::PowerShell,
        false => bunshn_protocol::ScriptShell::Sh,
    };
    let runs = core.terminals.runs.clone();
    let moved = runs.begin_script(&rig.thread, sh, "echo two", Some("elsewhere"));
    assert!(moved.unwrap_err().message.contains("has moved"));
    server.shutdown().await;
}

fn access(rig: &Rig, access: bunshn_protocol::AgentAccess) {
    let thread_id = rig.thread.clone();
    let access = Some(access);
    let set = Request::SetAgentAccess { thread_id, access };
    rig.st().handle(set).unwrap();
}

/// What a website wrote can be in what goes wrong, and "Ask an agent" takes it to any chat.
#[tokio::test]
async fn the_words_of_a_failing_script_keep_the_mark_of_the_web() {
    for code in [
        r#"function update() error("a website's words") end"#,
        // Content that is refused names what is in it.
        r#"function update() return { title = { text = "x" }, ["a website's words"] = 1 } end"#,
    ] {
        let rig = Rig::new();
        access(&rig, bunshn_protocol::AgentAccess::Project);
        let other = {
            let mut st = rig.st();
            let made = st.new_top_thread(&rig.project, "Other".into());
            made.unwrap().id
        };
        let wants = json!({"fetch": ["a.example.com"]});
        let project = form::of_project(&rig.project);
        let id = rig.put(None, project.clone(), &given(code, wants), "");
        rig.step().await;
        let used_web = || {
            let st = rig.st();
            let threads = st.threads().unwrap();
            let t = threads.iter().find(|t| t.id == other).unwrap();
            crate::lookup::used_web(&st, &threads, t)
        };
        assert!(!used_web());
        let view = rig.view(project);
        let mut all = view.lines.into_iter().filter_map(|l| l.press);
        let ask = all.find(|p| p.label == "Ask an agent").unwrap();
        let press = Pressing {
            id,
            part: ask.part,
            act: ask.act,
            values: String::new(),
            confirm: None,
            thread: Some(other.clone()),
        };
        let did = rig.st().press_widget(&rig.watch, press).unwrap();
        let Step::Say(WidgetPressed::Put { text, .. }) = did else {
            panic!("no message")
        };
        assert!(text.contains("a website's words"), "{text}");
        assert!(used_web(), "{code}");
    }
}

#[tokio::test]
async fn a_project_widget_knows_nothing_of_side_chats() {
    let rig = Rig::new();
    access(&rig, bunshn_protocol::AgentAccess::Project);
    let side = {
        let mut st = rig.st();
        let side = st
            .new_top_thread(&rig.project, "Between us".into())
            .unwrap();
        let sql = "UPDATE threads SET parent_id = ?1, origin = ?2 WHERE id = ?3";
        let origin = crate::store::origin_to_i(bunshn_protocol::ThreadOrigin::Side);
        let its = params![rig.thread.0, origin, side.id.0];
        st.db().execute(sql, its).unwrap();
        st.ctx(&side.id).unwrap().thread
    };
    let code = r#"function update(e) return { title = { text = e.name }, fact = tostring(#threads()) } end"#;
    let on = json!({"on": ["turn.ended", "pull.changed"]});
    let project = form::of_project(&rig.project);
    rig.put(None, project.clone(), &given(code, on), "");
    rig.step().await;
    assert_eq!(rig.view(project).fact, "1");
    rig.later();
    let ended = |thread_id: &ThreadId| News {
        thread: thread_id.clone(),
        what: What::Named("turn.ended", json!({})),
    };
    rig.st().scripts_hear(vec![ended(&side.id)]).unwrap();
    assert_eq!(rig.step().await, 0);
    let threads = rig.st().threads().unwrap();
    assert!(!rig.st().pulls_for_scripts(&threads).contains(&side.id));
    rig.st().scripts_hear(vec![ended(&rig.thread)]).unwrap();
    assert_eq!(rig.step().await, 1);
}

/// What the user takes from an agent its scripts do not have any more either.
#[tokio::test]
async fn a_project_widget_stops_when_its_maker_may_not_reach_the_project() {
    use bunshn_protocol::AgentAccess;
    for less in [AgentAccess::Tree, AgentAccess::Off] {
        let rig = Rig::new();
        access(&rig, AgentAccess::Project);
        let project = form::of_project(&rig.project);
        let on = json!({"on": ["plan.changed"]});
        let id = rig.put(None, project.clone(), &given(COUNTS, on.clone()), "");
        let own = rig.mine(&given(COUNTS, on));
        assert_eq!(rig.step().await, 2);
        access(&rig, less);
        rig.later();
        rig.plan(1);
        rig.step().await;
        let now = rig.view(project.clone());
        assert_eq!(now.title, "Run 1", "{less:?}");
        let said: Vec<_> = now.lines.iter().map(|l| &*l.title).collect();
        assert!(
            said[0].starts_with(&format!("Stopped: {NO_ACCESS}")),
            "{said:?}"
        );
        // So it is for a run that had begun before, and for one that had yet to be put in.
        let mine = Mine {
            store: rig.store.clone(),
            widget: id.clone(),
            generation: rig.st().script(&id).unwrap().unwrap().generation,
            maker: rig.thread.clone(),
            folder: rig.folder.clone(),
        };
        assert_eq!(mine.may("run", "echo", None).unwrap_err(), NO_ACCESS);
        assert_eq!(mine.threads().unwrap_err(), NO_ACCESS);
        let late = {
            let mut st = rig.st();
            let me = Scope::of(&st, &rig.thread).unwrap();
            let put = Put {
                id: None,
                place: form::SIDE.into(),
                scope: project.clone(),
                body: Body::Content(json!({"title": {"text": "Late"}, "parts": []})),
            };
            st.put_by(&me, put, None)
        };
        assert!(late.is_err());
        // One of the chat's own goes on.
        assert_eq!(rig.here().title, "Run 2");
        // Nor does the agent itself write there any more.
        let remove = |id: &str| {
            let mut st = rig.st();
            let me = Scope::of(&st, &rig.thread).unwrap();
            widgets::call(&mut st, &me, "widget_remove", &json!({"id": id}))
        };
        assert!(remove(&id).is_err());
        assert!(remove(&own).is_ok());
        // The user gives it back, and starts it again.
        access(&rig, AgentAccess::Project);
        let mut all = now.lines.into_iter().filter_map(|l| l.press);
        let again = all.find(|p| p.label == "Try again").unwrap();
        rig.press(&id, &again.part, again.act, None).unwrap();
        rig.later();
        rig.step().await;
        assert_eq!(rig.view(project).title, "Run 2");
    }
}
