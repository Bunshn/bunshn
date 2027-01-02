//! The engine that runs scripts: Luau, through `mlua`.
//!
//! Agents write them, so a script is taken for hostile. It has the language, and the functions of
//! its [`Host`]: no files, network, programs, `require`, bytecode or debug functions. Each run has
//! an engine of its own, with a limit on memory, on the time it computes and on the time it takes in
//! all. Nothing is left of it afterwards.
//!
//! Luau looks at the time in loops, calls and matches of patterns. What can take long without one of
//! these is held in `PRELUDE`.
//!
//! Who runs a script says what it may do by its `Host`. A call can take as long as it likes, such as
//! for the user's yes: that time does not count as computing, and without [`Limits::whole`] it is
//! not limited. Each call is a future, so several can go on at once when something asks for that.

use std::{
    cell::{Cell, RefCell},
    future::Future,
    pin::{Pin, pin},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use mlua::{
    Function, Lua, LuaOptions, StdLib, Table, Value as Lv, Variadic, VmState,
    chunk::{ChunkMode, Compiler},
};
use serde_json::{Map, Number, Value};

/// The longest script.
pub const CODE_MAX: usize = 32 * 1024;
/// How long a run that does not stop may go past its limit before nobody waits for it any more.
const GRACE: Duration = Duration::from_secs(5);
/// Tables in tables, in what goes in and comes out.
const DEEP: usize = 64;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Bytes of the engine.
    pub memory: usize,
    /// Computing, without what its calls take.
    pub busy: Duration,
    /// From start to end.
    pub whole: Option<Duration>,
    /// Calls of the host's functions.
    pub calls: u32,
    /// Bytes of one value that goes out of the engine, about as JSON.
    pub out: usize,
}

pub type Answer = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;

/// What a script can do beside computing.
pub trait Host: Send + Sync + 'static {
    /// The names of its functions.
    fn names(&self) -> &'static [&'static str];
    /// The script calls one. An error is thrown in the script, which can catch it.
    fn call(&self, name: &'static str, args: Vec<Value>) -> Answer;
}

/// Why a script did not end well.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stopped {
    /// It computed, or took, too long.
    Slow,
    Memory,
    /// It did not stop when it had to: its thread may be lost. Do not run it again.
    Stuck,
    /// What it, or the engine, says is wrong.
    Failed(String),
}

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Slow => f.write_str("the script took too long"),
            Self::Memory => f.write_str("the script needed too much memory"),
            Self::Stuck => f.write_str("the script did not stop"),
            Self::Failed(why) => f.write_str(why),
        }
    }
}

/// All that a script finds of Luau's own; every other global is taken away.
const KEPT: &[&str] = &[
    "assert",
    "bit32",
    "error",
    "getmetatable",
    "ipairs",
    "math",
    "next",
    "os",
    "pairs",
    "pcall",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "select",
    "setmetatable",
    "string",
    "table",
    "tonumber",
    "tostring",
    "type",
    "typeof",
    "unpack",
    "utf8",
    "xpcall",
];

/// Runs before the script, and out of its reach.
///
/// The engine looks at the time where Luau code calls, returns or loops, and nowhere inside a native
/// function. So the script gets none of these, only functions in Luau around them: one that is given
/// to another to call back (to sort, as a metamethod) is looked at each time. What can take long by
/// itself is held or written anew: searching takes up to the product of both lengths.
///
/// An error is a text with its line in the script, never an object of `mlua`'s, which holds memory
/// that the engine does not count.
const PRELUDE: &str = r#"
local calls, KEPT = ...
local type, error, tostring, select, pcall, xpcall = type, error, tostring, select, pcall, xpcall
local own_find, own_sub, gsub, next, setmetatable = string.find, string.sub, string.gsub, next, setmetatable
local globals = getfenv()

local function give(ok, ...)
    if ok then return ... end
    local why = ...
    if type(why) == "string" then why = gsub(why, "^bunshn:%d+: ", "") end
    error(why, 3)
end
local function around(own)
    return function(...) return give(pcall(own, ...)) end
end

local function fits(s, p)
    if type(s) == "number" then s = tostring(s) end
    if type(s) == "string" and type(p) == "string" and #s * #p > 5e7 then
        error("this is too much text to search at once", 3)
    end
end
local held = {}
for _, name in { "find", "match", "gsub" } do
    local own = string[name]
    held[own] = function(s, p, ...)
        fits(s, p)
        return give(pcall(own, s, p, ...))
    end
end
local gmatch, split, codes, sort, move = string.gmatch, string.split, utf8.codes, table.sort, table.move
held[gmatch] = function(s, p)
    fits(s, p)
    return around(give(pcall(gmatch, s, p)))
end
-- Each piece by itself: many of the same hash would take long to tell apart.
held[split] = function(s, by)
    if by == nil then by = "," end
    fits(s, by)
    if type(s) ~= "string" or type(by) ~= "string" or by == "" then
        return give(pcall(split, s, by))
    end
    local out, n, at = {}, 0, 1
    while true do
        local from, to = own_find(s, by, at, true)
        n += 1
        if not from then
            out[n] = own_sub(s, at)
            return out
        end
        out[n] = own_sub(s, at, from - 1)
        at = to + 1
    end
end
held[codes] = function(s)
    local each, of, from = give(pcall(codes, s))
    return around(each), of, from
end
held[sort] = function(t, by)
    if by == nil then
        return give(pcall(sort, t, function(a, b) return a < b end))
    elseif type(by) ~= "function" then
        error("the second argument of table.sort has to be a function", 2)
    end
    return give(pcall(sort, t, function(a, b) return by(a, b) end))
end
held[move] = function(a, f, e, t, b)
    if type(f) ~= "number" or type(e) ~= "number" or not (e - f < 1e6) then
        error("these are too many to move at once", 2)
    end
    if b == nil then b = a end
    return give(pcall(move, a, f, e, t, b))
end

held[pcall] = function(f, ...) return pcall(f, ...) end
held[xpcall] = function(f, h, ...)
    if type(h) ~= "function" then error("the second argument of xpcall has to be a function", 2) end
    return xpcall(f, function(...) return h(...) end, ...)
end
held[error] = function(why, level)
    if level == nil then level = 1 end
    if type(level) ~= "number" then level = 1 end
    error(why, if level > 0 then level + 1 else 0)
end
held[assert] = function(ok, ...)
    if ok then return ok, ... end
    if select('#', ...) == 0 then error("assertion failed!", 2) end
    error((...), 0)
end
local step = around(next)
held[next] = step
held[pairs] = function(t)
    if type(t) ~= "table" then error("pairs needs a table, not " .. type(t), 2) end
    return step, t, nil
end
local function count(t, i)
    i += 1
    local v = t[i]
    if v ~= nil then return i, v end
    return nil
end
held[ipairs] = function(t)
    if type(t) ~= "table" then error("ipairs needs a table, not " .. type(t), 2) end
    return count, t, 0
end

local function wrap(own)
    return held[own] or around(own)
end
for name, v in globals do
    if not KEPT[name] then
        globals[name] = nil
    elseif type(v) == "function" then
        globals[name] = wrap(v)
    elseif type(v) == "table" then
        for of, own in v do
            if type(own) == "function" then v[of] = wrap(own) end
        end
    end
end
for name, call in calls do
    local function call_it(...)
        local ok, out = call(...)
        if not ok then error(out, 2) end
        return out
    end
    local lib, of = string.match(name, "^(%a+)%.(%a+)$")
    if lib then
        globals[lib] = globals[lib] or {}
        globals[lib][of] = call_it
    else
        globals[name] = call_it
    end
end
"#;

/// Whether `code` can be read, and if not, what is wrong and where.
pub fn check(code: &str) -> Result<(), String> {
    if code.len() > CODE_MAX {
        return Err(format!(
            "the script is {} bytes; at most {CODE_MAX} are allowed",
            code.len()
        ));
    }
    let lua = Lua::new_with(StdLib::NONE, LuaOptions::default()).map_err(said)?;
    load(&lua, code).map(drop).map_err(said)
}

fn load(lua: &Lua, code: &str) -> mlua::Result<Function> {
    // Text only: bytecode is not checked, and could do anything.
    let chunk = lua.load(code).set_name("=script");
    let chunk = chunk.set_compiler(Compiler::new().set_optimization_level(1));
    chunk.set_mode(ChunkMode::Text).into_function()
}

/// Set when nobody waits for a run any more.
struct GivenUp(Arc<AtomicBool>);

impl Drop for GivenUp {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Run `code`, then its function `function` with `args`: what that returns. Without a function, what
/// `code` itself returns. `place` is dropped when its thread has really ended, also if nobody waited
/// for that. Given up, it ends at its next look at the time.
pub async fn run(
    code: String,
    function: Option<String>,
    args: Vec<Value>,
    host: Arc<dyn Host>,
    limits: Limits,
    place: impl Send + 'static,
) -> Result<Vec<Value>, Stopped> {
    let runtime = tokio::runtime::Handle::current();
    // Dropped with this future.
    let (_alive, gone) = tokio::sync::oneshot::channel::<()>();
    let given_up = GivenUp(Arc::default());
    let stop = given_up.0.clone();
    let ran = tokio::task::spawn_blocking(move || {
        let _place = place;
        let all = async {
            let script = in_engine(&code, function.as_deref(), args, host, limits, stop);
            match limits.whole {
                Some(whole) => {
                    (tokio::time::timeout(whole, script).await).unwrap_or(Err(Stopped::Slow))
                }
                None => script.await,
            }
        };
        runtime.block_on(async {
            tokio::select! {
                biased;
                _ = gone => Err(Stopped::Slow),
                done = all => done,
            }
        })
    });
    let ended = |r: Result<_, tokio::task::JoinError>| {
        r.unwrap_or_else(|_| Err(Stopped::Failed("the engine failed".into())))
    };
    match limits.whole {
        Some(whole) => match tokio::time::timeout(whole + limits.busy + GRACE, ran).await {
            Ok(done) => ended(done),
            Err(_) => Err(Stopped::Stuck),
        },
        None => ended(ran.await),
    }
}

/// The time a run has computed for.
struct Clock {
    limit: Duration,
    used: Cell<Duration>,
    since: Cell<Instant>,
    /// It is over, whatever the script makes of that.
    over: Cell<bool>,
    stop: Arc<AtomicBool>,
}

impl Clock {
    fn look(&self) -> mlua::Result<VmState> {
        if !self.over.get() {
            self.over.set(
                self.stop.load(Ordering::Relaxed)
                    || self.used.get() + self.since.get().elapsed() > self.limit,
            );
        }
        match self.over.get() {
            // Can be caught, and is thrown again at the next look.
            true => Err(mlua::Error::runtime("too long")),
            false => Ok(VmState::Continue),
        }
    }

    /// For what is done in Rust, where the engine does not look.
    fn goes(&self) -> mlua::Result<()> {
        self.look().map(drop)
    }
}

async fn in_engine(
    code: &str,
    function: Option<&str>,
    args: Vec<Value>,
    host: Arc<dyn Host>,
    limits: Limits,
    stop: Arc<AtomicBool>,
) -> Result<Vec<Value>, Stopped> {
    let clock = Rc::new(Clock {
        limit: limits.busy,
        used: Cell::default(),
        since: Cell::new(Instant::now()),
        over: Cell::default(),
        stop,
    });
    let why = |e: mlua::Error| match &e {
        _ if clock.over.get() => Stopped::Slow,
        mlua::Error::MemoryError(_) => Stopped::Memory,
        _ => match said(e) {
            why if why.contains("not enough memory") => Stopped::Memory,
            why => Stopped::Failed(why),
        },
    };
    let lua = engine(host, limits, &clock).map_err(why)?;
    let main = async {
        let all = load(&lua, code)?;
        let out: Variadic<Lv> = match function {
            None => all.call_async(()).await?,
            Some(function) => {
                all.call_async::<()>(()).await?;
                let f: Lv = lua.globals().get(function)?;
                let Lv::Function(f) = f else {
                    return Err(mlua::Error::runtime(format!(
                        "the script has no function {function}"
                    )));
                };
                let args: Vec<Lv> = (args.iter())
                    .map(|a| to_lua(&lua, a, 0, &clock))
                    .collect::<mlua::Result<_>>()?;
                f.call_async(Variadic::from_iter(args)).await?
            }
        };
        let mut left = limits.out;
        out.iter()
            .map(|v| to_json(v, &mut left, 0, &clock))
            .collect()
    };
    let mut main = pin!(main);
    let done: mlua::Result<Vec<Value>> = std::future::poll_fn(|cx| {
        clock.since.set(Instant::now());
        let now = main.as_mut().poll(cx);
        clock
            .used
            .set(clock.used.get() + clock.since.get().elapsed());
        now
    })
    .await;
    match done {
        // Whatever it made of that, it had its time.
        Ok(_) if clock.over.get() => Err(Stopped::Slow),
        done => done.map_err(why),
    }
}

fn engine(host: Arc<dyn Host>, limits: Limits, clock: &Rc<Clock>) -> mlua::Result<Lua> {
    let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::BIT;
    // Calls that wait need the coroutines; the script does not get them.
    let lua = Lua::new_with(libs | StdLib::OS | StdLib::COROUTINE, LuaOptions::default())?;
    let calls = lua.create_table()?;
    let left = Rc::new(Cell::new(limits.calls));
    for name in host.names() {
        let (host, left, clock) = (host.clone(), left.clone(), clock.clone());
        let call = move |lua: Lua, args: Variadic<Lv>| {
            let (host, left, clock) = (host.clone(), left.clone(), clock.clone());
            async move {
                let mut room = limits.out;
                let args = args
                    .iter()
                    .map(|a| to_json(a, &mut room, 0, &clock))
                    .collect();
                // Thrown by the prelude, as a text with its line in the script.
                let out = match (args, left.get()) {
                    (_, 0) => Err("the script makes too many calls".to_owned()),
                    (Err(e), _) => Err(said(e)),
                    (Ok(args), n) => {
                        left.set(n - 1);
                        host.call(name, args).await
                    }
                };
                Ok(match out {
                    Ok(v) => (true, to_lua(&lua, &v, 0, &clock)?),
                    Err(e) => (false, Lv::String(lua.create_string(e)?)),
                })
            }
        };
        calls.raw_set(*name, lua.create_async_function(call)?)?;
    }
    let room = limits.out;
    // Both give `ok` and a value or a text, as the calls do.
    let text = |lua: &Lua, e: mlua::Error| Ok((false, Lv::String(lua.create_string(said(e))?)));
    let its = clock.clone();
    let encode = move |lua: &Lua, v: Lv| match to_json(&v, &mut room.clone(), 0, &its) {
        Ok(v) => Ok((true, Lv::String(lua.create_string(v.to_string())?))),
        Err(e) => text(lua, e),
    };
    calls.raw_set("json.encode", lua.create_function(encode)?)?;
    let its = clock.clone();
    let decode = move |lua: &Lua, v: Lv| {
        let Lv::String(s) = &v else {
            return text(lua, mlua::Error::runtime("json.decode needs a text"));
        };
        match read_json(lua, &s.as_bytes(), &its) {
            Ok(v) => Ok((true, v)),
            Err(e) => text(lua, e),
        }
    };
    calls.raw_set("json.decode", lua.create_function(decode)?)?;

    let kept = lua.create_table()?;
    for name in KEPT {
        kept.raw_set(*name, true)?;
    }
    lua.load(PRELUDE)
        .set_name("=bunshn")
        .call::<()>((calls, kept))?;
    // Nothing of the above can be changed any more; the script's own globals go beside it.
    lua.sandbox(true)?;
    lua.set_memory_limit(limits.memory)?;
    let clock = clock.clone();
    lua.set_interrupt(move |_| clock.look());
    Ok(lua)
}

/// What went wrong, in one line: "script:3: ...".
fn said(e: mlua::Error) -> String {
    let text = match &e {
        mlua::Error::CallbackError { cause, .. } => cause.to_string(),
        mlua::Error::MemoryError(_) => Stopped::Memory.to_string(),
        e => e.to_string(),
    };
    let text = text.strip_prefix("runtime error: ").unwrap_or(&text);
    let text = text.strip_prefix("syntax error: ").unwrap_or(text);
    bunshn_client::widgets::fit(text.lines().next().unwrap_or_default(), 300)
        .unwrap_or_else(|| "the script failed".into())
}

/// Straight into the engine, so that its limit counts all of it.
fn read_json(lua: &Lua, text: &[u8], clock: &Clock) -> mlua::Result<Lv> {
    use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
    struct Seed<'a>(&'a Lua, &'a Clock, &'a RefCell<Option<mlua::Error>>);
    impl Seed<'_> {
        /// The reader knows errors as texts only: this one is kept aside.
        fn or<T, E: Error>(&self, done: mlua::Result<T>) -> Result<T, E> {
            done.map_err(|e| {
                *self.2.borrow_mut() = Some(e);
                E::custom("")
            })
        }
    }
    impl<'de> DeserializeSeed<'de> for Seed<'_> {
        type Value = Lv;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Lv, D::Error> {
            d.deserialize_any(self)
        }
    }
    impl<'de> Visitor<'de> for Seed<'_> {
        type Value = Lv;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("JSON")
        }
        fn visit_unit<E>(self) -> Result<Lv, E> {
            Ok(Lv::Nil)
        }
        fn visit_bool<E>(self, v: bool) -> Result<Lv, E> {
            Ok(Lv::Boolean(v))
        }
        fn visit_i64<E>(self, v: i64) -> Result<Lv, E> {
            Ok(Lv::Number(v as f64))
        }
        fn visit_u64<E>(self, v: u64) -> Result<Lv, E> {
            Ok(Lv::Number(v as f64))
        }
        fn visit_f64<E>(self, v: f64) -> Result<Lv, E> {
            Ok(Lv::Number(v))
        }
        fn visit_str<E: Error>(self, v: &str) -> Result<Lv, E> {
            self.or(self.1.goes())?;
            self.or(self.0.create_string(v)).map(Lv::String)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Lv, A::Error> {
            self.or(self.1.goes())?;
            let t = self.or(self.0.create_table())?;
            let mut i = 0;
            while let Some(v) = a.next_element_seed(Seed(self.0, self.1, self.2))? {
                i += 1;
                self.or(t.raw_set(i, v))?;
            }
            Ok(Lv::Table(t))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Lv, A::Error> {
            self.or(self.1.goes())?;
            let t = self.or(self.0.create_table())?;
            while let Some(k) = a.next_key::<String>()? {
                self.or(self.1.goes())?;
                let v = a.next_value_seed(Seed(self.0, self.1, self.2))?;
                self.or(t.raw_set(k, v))?;
            }
            Ok(Lv::Table(t))
        }
    }
    let why = RefCell::new(None);
    let mut d = serde_json::Deserializer::from_slice(text);
    let done = Seed(lua, clock, &why).deserialize(&mut d);
    let done = done.and_then(|v| d.end().map(|()| v));
    done.map_err(|e| match why.take() {
        Some(e) => e,
        None => mlua::Error::runtime(format!("this is not JSON: {e}")),
    })
}

fn to_lua(lua: &Lua, v: &Value, deep: usize, clock: &Clock) -> mlua::Result<Lv> {
    if deep > DEEP {
        return Err(mlua::Error::runtime("this is too deep"));
    }
    clock.goes()?;
    Ok(match v {
        Value::Null => Lv::Nil,
        Value::Bool(b) => Lv::Boolean(*b),
        Value::Number(n) => Lv::Number(n.as_f64().unwrap_or(f64::NAN)),
        Value::String(s) => Lv::String(lua.create_string(s)?),
        Value::Array(list) => {
            let t = lua.create_table()?;
            for (i, v) in list.iter().enumerate() {
                t.raw_set(i + 1, to_lua(lua, v, deep + 1, clock)?)?;
            }
            Lv::Table(t)
        }
        Value::Object(o) => {
            let t = lua.create_table()?;
            for (k, v) in o {
                t.raw_set(&**k, to_lua(lua, v, deep + 1, clock)?)?;
            }
            Lv::Table(t)
        }
    })
}

/// `left`: how many bytes it may still be. One table can stand in many places, and so become far
/// more than the engine holds. Nothing of the script runs here.
fn to_json(v: &Lv, left: &mut usize, deep: usize, clock: &Clock) -> mlua::Result<Value> {
    let wrong = |what: &str| Err(mlua::Error::runtime(what));
    let mut take = |n: usize| match left.checked_sub(n) {
        Some(rest) => {
            *left = rest;
            Ok(())
        }
        None => Err(mlua::Error::runtime("this is too much to hand over")),
    };
    take(4)?;
    Ok(match v {
        Lv::Nil => Value::Null,
        Lv::Boolean(b) => Value::Bool(*b),
        Lv::Integer(i) => (*i).into(),
        Lv::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => (*n as i64).into(),
        Lv::Number(n) => match Number::from_f64(*n) {
            Some(n) => Value::Number(n),
            None => return wrong("a number here is not finite"),
        },
        Lv::String(s) => {
            let s = s.as_bytes();
            take(s.len())?;
            Value::String(String::from_utf8_lossy(&s).into_owned())
        }
        Lv::Table(_) if deep >= DEEP => return wrong("this table is too deep, or holds itself"),
        Lv::Table(t) => table(t, left, deep, clock)?,
        other => {
            return wrong(&format!("a {} cannot be handed over", other.type_name()));
        }
    })
}

/// An empty one is a list.
fn table(t: &Table, left: &mut usize, deep: usize, clock: &Clock) -> mlua::Result<Value> {
    clock.goes()?;
    let n = t.raw_len();
    let (mut list, mut object) = (Vec::new(), Map::new());
    for i in 1..=n {
        list.push(to_json(&t.raw_get(i)?, left, deep + 1, clock)?);
    }
    t.for_each(|k: Lv, v: Lv| {
        let name = match &k {
            Lv::Integer(i) if (1..=n as i64).contains(&{ *i }) => return Ok(()),
            Lv::Number(i) if i.fract() == 0.0 && *i >= 1.0 && *i <= n as f64 => return Ok(()),
            Lv::String(_) if n == 0 => to_json(&k, left, deep + 1, clock)?,
            _ => {
                return Err(mlua::Error::runtime(
                    "a table has to be a list without gaps, or have names only",
                ));
            }
        };
        let name = name.as_str().unwrap_or_default().to_owned();
        object.insert(name, to_json(&v, left, deep + 1, clock)?);
        Ok(())
    })?;
    Ok(match object.is_empty() {
        true => Value::Array(list),
        false => Value::Object(object),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Echo;

    impl Host for Echo {
        fn names(&self) -> &'static [&'static str] {
            &["echo", "wait", "no"]
        }

        fn call(&self, name: &'static str, args: Vec<Value>) -> Answer {
            Box::pin(async move {
                match name {
                    "echo" => Ok(Value::Array(args)),
                    "wait" => {
                        tokio::time::sleep(Duration::from_millis(400)).await;
                        Ok(Value::Null)
                    }
                    _ => Err("not today".into()),
                }
            })
        }
    }

    const SMALL: Limits = Limits {
        memory: 16 << 20,
        busy: Duration::from_millis(250),
        whole: Some(Duration::from_secs(5)),
        calls: 10,
        out: 256 * 1024,
    };

    /// For what is not about time: a slow machine must not end it early.
    const PATIENT: Limits = Limits {
        busy: Duration::from_secs(20),
        whole: Some(Duration::from_secs(60)),
        ..SMALL
    };

    async fn go(code: &str) -> Result<Vec<Value>, Stopped> {
        go_within(PATIENT, code).await
    }

    async fn go_within(limits: Limits, code: &str) -> Result<Vec<Value>, Stopped> {
        let (code, f) = (code.to_owned(), Some("f".to_owned()));
        run(code, f, vec![json!({"n": 2})], Arc::new(Echo), limits, ()).await
    }

    fn failed(r: Result<Vec<Value>, Stopped>) -> String {
        match r {
            Err(Stopped::Failed(why)) => why,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn it_computes_and_calls_its_host() {
        let code = r#"
            function f(e)
                local got = echo(e.n + 1, { a = "ä", list = { 1, 2.5, true } })
                local ok, why = pcall(no)
                return got, { ok = ok, why = why }, json.decode('{"x":[1]}').x, json.encode({ 1 })
            end"#;
        let out = go(code).await.unwrap();
        assert_eq!(out[0], json!([3, {"a": "ä", "list": [1, 2.5, true]}]));
        assert_eq!(out[1]["ok"], false);
        assert!(out[1]["why"].as_str().unwrap().ends_with("not today"));
        assert_eq!((&out[2], &out[3]), (&json!([1]), &json!("[1]")));
        // The time of a call is not its own.
        assert!(go("function f() wait() end").await.is_ok());
    }

    #[tokio::test]
    async fn it_finds_nothing_that_reaches_out() {
        let code = r#"
            function f()
                local seen = {}
                for _, name in { "io", "require", "loadstring", "load", "dofile", "debug", "package",
                    "getfenv", "setfenv", "newproxy", "collectgarbage", "gcinfo", "print",
                    "coroutine", "buffer", "_G", "_VERSION", "vector" } do
                    if getmetatable(f) ~= nil or rawget({}, name) then return "?" end
                    table.insert(seen, name)
                end
                return io == nil and require == nil and loadstring == nil and debug == nil
                    and getfenv == nil and setfenv == nil and newproxy == nil and print == nil
                    and collectgarbage == nil and coroutine == nil and _G == nil
                    and os.execute == nil and os.getenv == nil and os.exit == nil
            end"#;
        assert_eq!(go(code).await.unwrap(), [json!(true)]);
        // What a later call uses cannot be swapped, and bytecode is not taken.
        for code in [
            "function f() string.find = nil end",
            "function f() getmetatable('').__index = {} end",
            "function f() table.sort = nil end",
            "function f() json.encode = nil end",
        ] {
            assert!(failed(go(code).await).contains("readonly"), "{code}");
        }
        assert!(check("\u{6}\u{3}x").is_err());
        assert!(
            check("function f( end")
                .unwrap_err()
                .starts_with("script:1:")
        );
    }

    #[tokio::test]
    async fn too_long_is_stopped_whatever_it_tries() {
        let long = r#"local a = string.rep("a", 4e6)"#;
        for body in [
            "while true do end",
            "while true do pcall(function() while true do end end) end",
            "local function g() pcall(g) while true do end end g()",
            "local function g() xpcall(g, g) end while true do g() end",
            "local t = setmetatable({}, { __index = function(t, k) return t[k + 1] end }) while true do pcall(function() return t[1] end) end",
            r#"string.find(string.rep("a", 1e5), string.rep(".-", 50) .. "b")"#,
            r#"local a = string.rep("a", 2e6) local x, y, t = a .. "b", a .. "c", {} for i = 1, 3e4 do t[i] = i % 2 == 0 and x or y end table.sort(t)"#,
        ] {
            let began = Instant::now();
            let done = go_within(SMALL, &format!("function f() {body} end")).await;
            assert!(matches!(done, Err(Stopped::Slow)), "{body}: {done:?}");
            assert!(began.elapsed() < Duration::from_secs(4), "{body}");
        }
        // Inside one call of Luau's own there is no look at the time.
        for body in [
            r#"a:find(a:sub(1, 2e6) .. "b", 1, true)"#,
            r#"a:find("[" .. string.rep("b", 2e6) .. "a]*b")"#,
            r#"a:split(a:sub(1, 2e6) .. "b")"#,
            r#"a:gsub(a:sub(1, 2e6) .. "b", "")"#,
            "table.move({}, 1, 2e9, 1, {})",
            "table.move({}, -2e9, 0, 1)",
        ] {
            let began = Instant::now();
            let why = failed(go(&format!("function f() {long} {body} end")).await);
            assert!(why.contains("at once"), "{body}: {why}");
            assert!(began.elapsed() < Duration::from_secs(1), "{body}");
        }
    }

    /// Work inside one call of Luau's own, where nothing looks at the time by itself.
    #[tokio::test]
    async fn no_native_call_hides_from_the_clock() {
        for body in [
            "local e = table.create(5e5) local t = table.create(6e4, e) for i = 1, 20 do json.encode(t) end",
            "local e = table.create(5e5) return table.create(6e4, e)",
            "local e = table.create(5e5) echo(table.create(6e4, e))",
            r#"local s = string.rep("0", 1e6) .. "1" table.sort(table.create(2e5, s), utf8.len)"#,
            r#"local o = setmetatable(table.create(4e5, ""), { __tostring = table.concat })
               string.format(string.rep("%*", 5e4), unpack(table.create(5e4, o)))"#,
            r#"local m = {} local a = table.create(3e5, setmetatable({}, m)) m.__eq = table.find
               table.find(a, setmetatable({}, m))"#,
            r#"for i = 1, 1e9 do string.rep("", 2e9) end"#,
            r#"local n = pairs({}) local t = table.create(1e6) while true do pcall(n, t) end"#,
        ] {
            let began = Instant::now();
            let done = go_within(SMALL, &format!("function f() {body} end")).await;
            let took = began.elapsed();
            assert!(took < Duration::from_secs(3), "{took:?} {body}: {done:?}");
        }
    }

    /// The memory of the whole process, as the engine's limit does not see it.
    #[tokio::test]
    async fn nothing_grows_outside_the_engine() {
        let many = r#"function f() json.decode("[" .. string.rep("[0],", 1.9e6) .. "0]") end"#;
        let why = go_within(SMALL, many).await;
        assert!(
            matches!(why, Err(Stopped::Memory | Stopped::Slow)),
            "{why:?}"
        );
        // An error that is caught is a text, which the engine counts.
        let code = r#"function f()
            local _, a = pcall(json.decode, "x") local _, b = pcall(json.encode, f)
            local _, c = pcall(function() string.rep() end) local _, d = pcall(no)
            return type(a), type(b), type(c), type(d), c
        end"#;
        let out = go(code).await.unwrap();
        assert!(out[..4].iter().all(|t| t == "string"), "{out:?}");
        assert!(out[4].as_str().unwrap().starts_with("script:3:"), "{out:?}");
    }

    #[tokio::test]
    async fn deep_source_and_calls_do_not_overflow() {
        for (a, m, z) in [
            ("(", "1", ")"),
            ("{", "", "}"),
            ("f(", "", ")"),
            ("-", "1", ""),
            ("function() return ", "1", " end"),
        ] {
            for n in [150, 240, 490, 990, 5000] {
                let code = format!("local x = {}{m}{}", a.repeat(n), z.repeat(n));
                let _ = tokio::task::spawn_blocking(move || check(&code))
                    .await
                    .unwrap();
            }
        }
        let code = r#"function f() local function g() return (string.gsub("a", "a", g)) end return g() end"#;
        assert!(go(code).await.is_err());
        let deep = r#"function f() json.decode(string.rep("[", 1e6)) end"#;
        assert!(go(deep).await.is_err());
    }

    #[tokio::test]
    async fn too_big_is_stopped() {
        for body in [
            r#"return string.rep("x", 1e9)"#,
            r#"local s = "x" while true do s ..= s end"#,
            "return table.create(1e9, 1)",
            "local t = {} while true do t = { t, {} } end",
        ] {
            let done = go_within(SMALL, &format!("function f() {body} end")).await;
            let big = matches!(done, Err(Stopped::Memory | Stopped::Slow))
                || matches!(&done, Err(Stopped::Failed(why)) if why.contains("large") || why.contains("overflow") || why.contains("memory"));
            assert!(big, "{body}: {done:?}");
        }
        // Small in the engine, endless outside.
        let code = r#"function f() local t = { "xxxxxxxx" } for i = 1, 40 do t = { t, t } end return t end"#;
        assert!(failed(go(code).await).contains("too much"));
        let code = "function f() local t = {} t.t = t return t end";
        assert!(failed(go(code).await).contains("holds itself"));
        assert!(failed(go("function f() return f end").await).contains("function"));
        let code = "function f() for i = 1, 11 do echo() end end";
        assert!(failed(go(code).await).contains("too many calls"));
    }

    #[tokio::test]
    async fn a_run_leaves_nothing_to_the_next() {
        let code = "n = (n or 0) + 1 function f() return n end";
        assert_eq!(go(code).await, go(code).await);
    }

    /// Code mode: no limit for the whole, and a call that waits for the user.
    #[tokio::test]
    async fn without_a_limit_for_the_whole_a_call_can_wait() {
        let limits = Limits {
            whole: None,
            ..PATIENT
        };
        let code = "function f() wait() return 1 end".to_owned();
        let out = run(code, Some("f".into()), vec![], Arc::new(Echo), limits, ()).await;
        assert_eq!(out, Ok(vec![json!(1)]));
        // Its answer is what it returns itself.
        let code = "local a = echo(1) return { a = a[1] }, 2".to_owned();
        let out = run(code, None, vec![], Arc::new(Echo), limits, ()).await;
        assert_eq!(out, Ok(vec![json!({"a": 1}), json!(2)]));
    }

    /// Says when it is dropped.
    struct Place(Option<tokio::sync::oneshot::Sender<()>>);

    impl Drop for Place {
        fn drop(&mut self) {
            let _ = self.0.take().unwrap().send(());
        }
    }

    #[tokio::test]
    async fn given_up_it_stops_computing_at_once() {
        let limits = Limits {
            whole: None,
            busy: Duration::from_secs(60),
            ..SMALL
        };
        let (tx, ended) = tokio::sync::oneshot::channel();
        let code = "while true do pcall(function() while true do end end) end".to_owned();
        let going = tokio::spawn(run(
            code,
            None,
            vec![],
            Arc::new(Echo),
            limits,
            Place(Some(tx)),
        ));
        tokio::time::sleep(Duration::from_millis(200)).await;
        going.abort();
        let ended = tokio::time::timeout(Duration::from_secs(3), ended).await;
        assert!(ended.is_ok());
    }
}
