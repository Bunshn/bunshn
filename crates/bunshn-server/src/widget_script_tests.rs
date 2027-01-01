use bunshn_protocol::{
    CheckCounts, ProjectId, Request, Response, ThreadId, WidgetPressed, WidgetScope,
};
use serde_json::json;

use super::*;
use crate::{
    temp::temp_dir,
    widgets::{After, Maker, Pressing, Put, Watch},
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
            Response::Widgets(w) => form::read(&w.list[0].content),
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
    ) -> Result<(WidgetPressed, Option<After>), String> {
        let press = Pressing {
            id: id.into(),
            part: part.into(),
            act,
            values: String::new(),
            confirm,
            thread: None,
        };
        match self.st().press_widget(&self.watch, press) {
            Ok((Response::WidgetPressed(p), after)) => Ok((p, after)),
            Ok(other) => panic!("{other:?}"),
            Err(e) => Err(e.message),
        }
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
            "Not up to date"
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
    assert!(rig.press(&id, &again.part, again.act + 1, None).is_err());
    let (did, _) = rig.press(&id, &again.part, again.act, None).unwrap();
    assert_eq!(did, WidgetPressed::Done);
    assert_eq!(rig.step().await, 1);
    assert!(rig.here().lines[0].title.starts_with("Not up to date"));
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
    let (did, after) = rig.press(&id, "go", button.act, None).unwrap();
    let WidgetPressed::Ask { text, confirm } = did else {
        panic!("{did:?}")
    };
    assert!(text.contains(&rig.folder) && text.ends_with("\necho one"));
    assert_eq!(after, None);
    let (did, after) = rig.press(&id, "go", button.act, Some(confirm)).unwrap();
    assert_eq!(did, WidgetPressed::Done);
    let want = After::Run {
        thread: rig.thread.clone(),
        command: "echo one".into(),
    };
    assert_eq!(after, Some(want));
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
    assert!(rig.st().pulls_heard(&threads).contains(&thread));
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
