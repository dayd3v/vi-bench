//! Runs the scene script (`scripts\vibench_m0.luau`): Luau, and the part of VISE's script interface it uses, under
//! the same names and with the same meaning, so that one script serves both hosts.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use mlua::{Error, Function, Lua, MultiValue, Result, Table, Value};
use serde_json::Value as Json;

use crate::game::Results;
use crate::host::write_log as log;
use crate::panel::{self, Draw};
use crate::{in_front, qpc, write_atomic, LOG_ERROR, LOG_INFO, LOG_WARN};

/// What the script asks of the game. The tests put a pretended one in its place.
#[derive(Clone, Copy)]
pub struct Game {
    pub hash_of: fn(&str) -> Option<u64>,
    pub invoke: fn(u64, &[u64]) -> std::result::Result<Results, String>,
    pub read: fn(usize, &mut [u8]) -> bool,
}

// ---------------------------------------------------------------------------------------------
// Storage: what the script keeps, and what the engine reads to follow it

#[derive(Default)]
pub struct Storage {
    file: PathBuf,
    kept: Mutex<BTreeMap<String, Json>>,
    changed: AtomicBool,
    /// The file was there but not readable: leave it alone.
    frozen: bool,
}

impl Storage {
    fn open(file: PathBuf) -> Storage {
        let mut s = Storage { file, ..Default::default() };
        match std::fs::read(&s.file) {
            Ok(text) => match serde_json::from_slice(&text) {
                Ok(kept) => s.kept = Mutex::new(kept),
                Err(e) => {
                    log(LOG_WARN, &format!("{} is not readable ({e}): nothing is kept this time", s.file.display()));
                    s.frozen = true;
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => s.frozen = true,
        }
        s
    }

    fn put(&self, key: String, value: Option<Json>) -> bool {
        if self.frozen {
            return false;
        }
        let mut kept = self.kept.lock().unwrap();
        match value {
            Some(v) => kept.insert(key, v),
            None => kept.remove(&key),
        };
        self.changed.store(true, SeqCst);
        true
    }

    /// Writes what changed. Not on the game's thread: a slow disk would show as a long frame.
    pub fn save(&self) {
        if self.changed.swap(false, SeqCst) {
            let text = serde_json::to_string(&*self.kept.lock().unwrap()).unwrap_or_default();
            let _ = self.file.parent().map(std::fs::create_dir_all);
            if write_atomic(&self.file, &text).is_err() {
                self.changed.store(true, SeqCst); // again next time
            }
        }
    }
}

fn to_json(v: &Value, depth: u32) -> Result<Json> {
    Ok(match v {
        Value::Nil => Json::Null,
        Value::Boolean(b) => (*b).into(),
        Value::Integer(n) => (*n).into(),
        Value::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => (*n as i64).into(),
        Value::Number(n) => Json::from(*n), // null when not finite
        Value::String(s) => s.to_string_lossy().into(),
        Value::Table(t) if depth < 32 => {
            let n = t.raw_len();
            let pairs = t.pairs::<Value, Value>().collect::<Result<Vec<_>>>()?;
            if n > 0 && pairs.len() == n {
                t.sequence_values::<Value>().map(|v| to_json(&v?, depth + 1)).collect::<Result<Vec<_>>>()?.into()
            } else {
                let mut map = serde_json::Map::new();
                for (k, v) in pairs {
                    let Json::String(k) = to_json(&k, 32).map(|k| if k.is_number() { k.to_string().into() } else { k })? else {
                        return Err(Error::runtime("a table to keep has a key that is no text"));
                    };
                    map.insert(k, to_json(&v, depth + 1)?);
                }
                map.into()
            }
        }
        _ => return Err(Error::runtime(format!("a {} can't be kept", v.type_name()))),
    })
}

fn from_json(lua: &Lua, v: &Json) -> Result<Value> {
    Ok(match v {
        Json::Null => Value::Nil,
        Json::Bool(b) => Value::Boolean(*b),
        Json::Number(n) => Value::Number(n.as_f64().unwrap_or(0.0)),
        Json::String(s) => Value::String(lua.create_string(s)?),
        Json::Array(a) => {
            let t = lua.create_table_with_capacity(a.len(), 0)?;
            for (i, v) in a.iter().enumerate() {
                t.raw_set(i + 1, from_json(lua, v)?)?;
            }
            Value::Table(t)
        }
        Json::Object(o) => {
            let t = lua.create_table_with_capacity(0, o.len())?;
            for (k, v) in o {
                t.raw_set(k.as_str(), from_json(lua, v)?)?;
            }
            Value::Table(t)
        }
    })
}

// ---------------------------------------------------------------------------------------------
// Calling the game: "h,b->v3" and the like

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    I32,
    U32,
    Bool,
    F32,
    I64,
    U64,
    /// Something in the game's world: 16 bytes, two cells.
    Handle,
    /// Three numbers in two cells.
    Vec3,
    Buffer,
    Text,
}

#[derive(Debug, PartialEq)]
struct Signature {
    args: Vec<Kind>,
    gives: Vec<Kind>,
}

fn signature(text: &str) -> Result<Signature> {
    let kinds = |list: &str| -> Result<Vec<Kind>> {
        list.split(',').map(str::trim).filter(|_| !list.trim().is_empty()).map(|k| {
            Ok(match k {
                "i32" => Kind::I32,
                "u32" => Kind::U32,
                "b" => Kind::Bool,
                "f32" => Kind::F32,
                "i64" => Kind::I64,
                "u64" => Kind::U64,
                "h" => Kind::Handle,
                "v3" => Kind::Vec3,
                "buf" => Kind::Buffer,
                "str" => Kind::Text,
                _ => return Err(Error::runtime(format!("unknown type {k:?} in the signature {text:?}"))),
            })
        }).collect()
    };
    let (args, gives) = text.split_once("->").ok_or_else(|| Error::runtime(format!("no -> in the signature {text:?}")))?;
    Ok(Signature { args: kinds(args)?, gives: kinds(gives)? })
}

fn hex(v: u64) -> String {
    format!("0x{v:016X}")
}

fn number(v: &Value, nth: usize) -> Result<f64> {
    v.as_number().or(v.as_integer().map(|n| n as f64)).filter(|n| n.is_finite())
        .ok_or_else(|| Error::runtime(format!("argument {nth}: a number, not {}", v.type_name())))
}

/// A whole number of 64 bits: Luau's own only go to 2^53, so bigger ones come as text.
fn whole(v: &Value, nth: usize) -> Result<u64> {
    if let Value::String(s) = v {
        let s = s.to_string_lossy();
        let n = match s.strip_prefix("0x").or(s.strip_prefix("0X")) {
            Some(h) => u64::from_str_radix(h, 16).ok(),
            None => s.parse().ok().or(s.parse::<i64>().ok().map(|n| n as u64)),
        };
        return n.ok_or_else(|| Error::runtime(format!("argument {nth}: {s:?} is no whole number")));
    }
    let n = number(v, nth)?;
    Ok(if n < 0.0 { n as i64 as u64 } else { n as u64 })
}

fn call(game: &Game, sig: &Signature, lua: &Lua, hash: u64, given: &[Value]) -> Result<MultiValue> {
    let wanted: usize = sig.args.iter().map(|k| if *k == Kind::Vec3 { 3 } else { 1 }).sum();
    if given.len() != wanted {
        return Err(Error::runtime(format!("{wanted} arguments wanted, {} given", given.len())));
    }
    let mut cells = Vec::with_capacity(32);
    // the game wants some of these on 16 bytes; u128s are
    let mut lent: Vec<(Vec<u128>, usize, Option<&mlua::Buffer>)> = Vec::new();
    let mut lend = |bytes: &[u8], back| {
        let mut own = vec![0u128; bytes.len() / 16 + 1];
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), own.as_mut_ptr().cast(), bytes.len()) };
        let at = own.as_ptr() as u64;
        lent.push((own, bytes.len(), back));
        at
    };
    let mut i = 0;
    for kind in &sig.args {
        let (v, nth) = (&given[i], i + 1);
        i += 1;
        match kind {
            Kind::I32 | Kind::U32 => cells.push(whole(v, nth)? & 0xFFFF_FFFF),
            Kind::I64 | Kind::U64 => cells.push(whole(v, nth)?),
            Kind::Bool => cells.push(v.as_boolean().ok_or_else(|| Error::runtime(format!("argument {nth}: true or false, not {}", v.type_name())))? as u64),
            Kind::F32 => cells.push((number(v, nth)? as f32).to_bits() as u64),
            Kind::Vec3 => {
                let part = |k: usize| Ok::<_, Error>((number(&given[nth - 1 + k], nth + k)? as f32).to_bits() as u64);
                cells.extend([part(0)? | part(1)? << 32, part(2)?]);
                i += 2;
            }
            Kind::Handle => {
                let h = handle(v).ok_or_else(|| Error::runtime(format!("argument {nth}: a handle of 16 bytes, not {}", v.type_name())))?;
                cells.extend([h as u64, (h >> 64) as u64]);
            }
            Kind::Buffer => {
                let b = v.as_buffer().ok_or_else(|| Error::runtime(format!("argument {nth}: a buffer, not {}", v.type_name())))?;
                cells.push(lend(&b.to_vec(), Some(b)));
            }
            Kind::Text => {
                let s = v.as_string().ok_or_else(|| Error::runtime(format!("argument {nth}: a text, not {}", v.type_name())))?;
                cells.push(lend(&s.as_bytes_with_nul(), None));
            }
        }
    }
    let results = (game.invoke)(hash, &cells);
    for (own, len, back) in &lent {
        if let Some(b) = back {
            b.write_bytes(0, unsafe { std::slice::from_raw_parts(own.as_ptr().cast(), *len) });
        }
    }
    let results = results.map_err(Error::runtime)?;
    let mut cell = results.into_iter();
    let mut next = || cell.next().unwrap_or(0);
    let float = |bits: u64| Value::Number(f32::from_bits(bits as u32) as f64);
    let mut out = Vec::with_capacity(4);
    for kind in &sig.gives {
        let c = next();
        let v = match kind {
            Kind::I32 => Value::Number(c as i32 as f64),
            Kind::U32 => Value::Number(c as u32 as f64),
            Kind::Bool => Value::Boolean(c & 0xFF != 0),
            Kind::F32 => float(c),
            Kind::I64 | Kind::U64 | Kind::Buffer | Kind::Text => Value::String(lua.create_string(hex(c))?),
            Kind::Handle => Value::String(lua.create_string([c.to_le_bytes(), next().to_le_bytes()].concat())?),
            Kind::Vec3 => {
                out.extend([float(c), float(c >> 32), float(next())]);
                continue;
            }
        };
        out.push(v);
    }
    Ok(MultiValue::from_vec(out))
}

fn handle(v: &Value) -> Option<u128> {
    Some(u128::from_le_bytes(v.as_string()?.as_bytes().as_ref().try_into().ok()?))
}

// ---------------------------------------------------------------------------------------------
// The game's ways to turn a name into a number

fn joaat(text: &[u8]) -> u32 {
    let mut h = 0u32;
    for c in text {
        h = h.wrapping_add(c.to_ascii_lowercase() as u32);
        h = h.wrapping_add(h << 10);
        h ^= h >> 6;
    }
    h = h.wrapping_add(h << 3);
    h ^= h >> 11;
    h.wrapping_add(h << 15)
}

/// The first half of MurmurHash3 x64 128, of the name in lower case with / for \.
fn mm3_64(text: &[u8]) -> u64 {
    const C1: u64 = 0x87C3_7B91_1142_53D5;
    const C2: u64 = 0x4CF5_AD43_2745_937F;
    let text: Vec<u8> = text.iter().map(|c| if *c == b'\\' { b'/' } else { c.to_ascii_lowercase() }).collect();
    let k1 = |k: u64| k.wrapping_mul(C1).rotate_left(31).wrapping_mul(C2);
    let k2 = |k: u64| k.wrapping_mul(C2).rotate_left(33).wrapping_mul(C1);
    let halves = |block: &[u8]| {
        let mut b = [0u8; 16];
        b[..block.len()].copy_from_slice(block);
        let all = u128::from_le_bytes(b);
        (all as u64, (all >> 64) as u64)
    };
    let (mut h1, mut h2) = (0u64, 0u64);
    let (blocks, rest) = text.as_chunks::<16>();
    let (a, b) = halves(rest);
    for block in blocks {
        let (a, b) = halves(block);
        h1 = (h1 ^ k1(a)).rotate_left(27).wrapping_add(h2).wrapping_mul(5).wrapping_add(0x52DC_E729);
        h2 = (h2 ^ k2(b)).rotate_left(31).wrapping_add(h1).wrapping_mul(5).wrapping_add(0x3849_5AB5);
    }
    h1 ^= k1(a) ^ text.len() as u64;
    h2 ^= k2(b) ^ text.len() as u64;
    h1 = h1.wrapping_add(h2);
    h2 = h2.wrapping_add(h1);
    let mix = |mut k: u64| {
        k = (k ^ k >> 33).wrapping_mul(0xFF51_AFD7_ED55_8CCD);
        k = (k ^ k >> 33).wrapping_mul(0xC4CE_B9FE_1A85_EC53);
        k ^ k >> 33
    };
    mix(h1).wrapping_add(mix(h2))
}

// ---------------------------------------------------------------------------------------------
// The script

#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(vk: i32) -> i16;
}

/// The keys the script has asked for: held at the last tick, held now.
type Keys = Arc<Mutex<HashMap<i32, (bool, bool)>>>;

fn held(vk: i32) -> bool {
    in_front() && unsafe { GetAsyncKeyState(vk) } < 0
}

/// What the script sends and the agent hears.
pub type Emit = fn(&str);

struct Running {
    /// Goes last: the functions below live in it.
    on_tick: Vec<Function>,
    on_unload: Vec<Function>,
    on_hud: Vec<Function>,
    heard: HashMap<String, Vec<Function>>,
    drawn: Drawn,
    hud_at: Option<Instant>,
    keys: Keys,
    lua: Lua,
}

/// What a script has registered while it was loading.
#[derive(Default)]
struct Registered {
    on_tick: Vec<Function>,
    on_unload: Vec<Function>,
    on_hud: Vec<Function>,
    heard: HashMap<String, Vec<Function>>,
}

/// What the script draws while its on_hud runs.
type Drawn = Arc<Mutex<Vec<Draw>>>;

pub struct Script {
    name: String,
    file: PathBuf,
    game: Game,
    emit: Emit,
    pub storage: Arc<Storage>,
    running: Option<Running>,
    /// Ticks in a row that ended in an error.
    failures: u32,
    /// When the file was last looked at: each look asks the disk, on the game's time.
    looked: Option<Instant>,
    /// The file as it was last loaded, or tried.
    loaded: Option<(SystemTime, u64)>,
}

/// Errors in a row after which the script gets no more ticks.
const TOO_MANY: u32 = 10;
const LOOK_EVERY: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 500 });

fn file_state(file: &Path) -> Option<(SystemTime, u64)> {
    let m = file.metadata().ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// The error without the list of callers, as `vibench_m0.luau:12: what happened`.
fn short(e: &Error) -> String {
    let text = match e {
        Error::CallbackError { cause, .. } => return short(cause),
        Error::SyntaxError { message, .. } => message.clone(),
        Error::RuntimeError(m) => m.clone(),
        e => e.to_string(),
    };
    text.lines().next().unwrap_or_default().to_string()
}

impl Script {
    pub fn new(folder: &Path, name: &str, game: Game, emit: Emit) -> Script {
        let storage = Arc::new(Storage::open(folder.join(".data").join(name).with_extension("json")));
        Script { name: name.into(), file: folder.join(name), game, emit, storage, running: None, failures: 0, looked: None, loaded: None }
    }

    /// Whether the file is another than the one that runs, and was left alone for a moment: the engine writes it in place.
    fn is_new(&self) -> bool {
        let now = file_state(&self.file);
        now != self.loaded && now.is_some_and(|(t, _)| t.elapsed().map_or(true, |age| age > Duration::from_millis(100)))
    }

    /// Loads the script again if its file has changed. The old one goes on if the new one has an error.
    pub fn refresh(&mut self) {
        if !self.is_new() {
            return;
        }
        self.loaded = file_state(&self.file);
        match self.load() {
            Ok(new) => {
                if let Some(old) = self.running.replace(new) {
                    for f in &old.on_unload {
                        if let Err(e) = f.call::<()>("reload") {
                            log(LOG_ERROR, &short(&e));
                        }
                    }
                }
                self.failures = 0;
            }
            Err(e) => log(LOG_ERROR, &short(&e)),
        }
    }

    fn load(&self) -> Result<Running> {
        let text = std::fs::read(&self.file).map_err(Error::external)?;
        let lua = Lua::new();
        let keys = Keys::default();
        let (registered, drawn) = (Arc::new(Mutex::new(Registered::default())), Drawn::default());
        lua.globals().set("vise", self.interface(&lua, &keys, &registered, &drawn)?)?;
        lua.load(text).set_name(format!("={}", self.name)).exec()?;
        let r = std::mem::take(&mut *registered.lock().unwrap());
        Ok(Running { on_tick: r.on_tick, on_unload: r.on_unload, on_hud: r.on_hud, heard: r.heard, drawn, hud_at: None, keys, lua })
    }

    /// One tick: first what the agent has sent since the last one, then the script's own.
    pub fn tick(&mut self, dt: f64, sent: Vec<(String, String)>) {
        if self.looked.is_none_or(|t| t.elapsed() > LOOK_EVERY) {
            self.looked = Some(Instant::now());
            self.refresh();
        }
        let Some(r) = self.running.as_mut().filter(|_| self.failures < TOO_MANY) else { return };
        for (vk, (before, now)) in r.keys.lock().unwrap().iter_mut() {
            (*before, *now) = (*now, held(*vk));
        }
        let mut outcome = Ok(());
        for (name, payload) in sent {
            for f in r.heard.get(&name).into_iter().flatten() {
                let payload = serde_json::from_str(&payload).unwrap_or(Json::Null);
                outcome = outcome.and(from_json(&r.lua, &payload).and_then(|p| f.call::<()>(p)));
            }
        }
        for f in &r.on_tick {
            outcome = outcome.and(f.call::<()>(dt));
        }
        if panel::READY.load(SeqCst) && r.hud_at.is_none_or(|t| t.elapsed() > panel::EVERY) {
            r.hud_at = Some(Instant::now());
            for f in &r.on_hud {
                outcome = outcome.and(f.call::<()>(()));
            }
            panel::from_script(std::mem::take(&mut *r.drawn.lock().unwrap()));
        }
        match outcome {
            Ok(()) => self.failures = 0,
            Err(e) => {
                self.failures += 1;
                log(LOG_ERROR, &short(&e));
                if self.failures == TOO_MANY {
                    log(LOG_ERROR, &format!("on_tick handler stopped; {TOO_MANY} errors in a row in {}", self.name));
                }
            }
        }
    }

    /// The table `vise` the script works with.
    fn interface(&self, lua: &Lua, keys: &Keys, registered: &Arc<Mutex<Registered>>, drawn: &Drawn) -> Result<Table> {
        let (game, emit) = (self.game, self.emit);
        let vise = lua.create_table()?;
        let group = |name: &str| -> Result<Table> {
            let t = lua.create_table()?;
            vise.set(name, &t)?;
            Ok(t)
        };

        vise.set("log", lua.create_function(|_, text: mlua::LuaString| {
            log(LOG_INFO, &text.to_string_lossy());
            Ok(())
        })?)?;
        vise.set("joaat", lua.create_function(|_, s: mlua::LuaString| Ok(joaat(&s.as_bytes())))?)?;
        vise.set("mm3_64", lua.create_function(|_, s: mlua::LuaString| Ok(hex(mm3_64(&s.as_bytes()))))?)?;
        let r = registered.clone();
        vise.set("on_tick", lua.create_function(move |_, f: Function| {
            r.lock().unwrap().on_tick.push(f);
            Ok(())
        })?)?;
        let r = registered.clone();
        vise.set("on_unload", lua.create_function(move |_, f: Function| {
            r.lock().unwrap().on_unload.push(f);
            Ok(())
        })?)?;

        let native = group("native")?;
        native.set("available", lua.create_function(|_, ()| Ok(true))?)?;
        native.set("handle_valid", lua.create_function(|_, v: Value| Ok(handle(&v).is_some_and(|h| h != 0)))?)?;
        let signatures = Mutex::new(HashMap::<String, Arc<Signature>>::new());
        native.set("call", lua.create_function(move |lua, all: MultiValue| {
            let text = |i: usize| all.get(i).and_then(|v| v.as_string()).map(|s| s.to_string_lossy()).ok_or_else(|| Error::runtime("vise.native.call wants a name and a signature"));
            let (name, sig) = (text(0)?, text(1)?);
            let hash = match name.strip_prefix("0x") {
                Some(h) => u64::from_str_radix(h, 16).ok(),
                None => (game.hash_of)(&name),
            };
            let hash = hash.ok_or_else(|| Error::runtime(format!("{name} is unknown to this vi-bench")))?;
            let sig = {
                let mut known = signatures.lock().unwrap();
                match known.get(&sig) {
                    Some(s) => s.clone(),
                    None => known.entry(sig.clone()).or_insert(Arc::new(signature(&sig)?)).clone(),
                }
            };
            let given: Vec<Value> = all.into_iter().skip(2).collect();
            call(&game, &sig, lua, hash, &given).map_err(|e| Error::runtime(format!("{name}: {}", short(&e))))
        })?)?;

        let memory = group("memory")?;
        memory.set("read", lua.create_function(move |lua, (at, n): (Value, usize)| {
            let mut bytes = vec![0; n];
            if (1..=4096).contains(&n) && (game.read)(whole(&at, 1)? as usize, &mut bytes) {
                return lua.create_buffer(bytes).map(Some);
            }
            Ok(None)
        })?)?;
        memory.set("read_string", lua.create_function(move |lua, at: Value| {
            let (at, mut text, mut c) = (whole(&at, 1)? as usize, Vec::new(), [0u8]);
            while text.len() < 256 && (game.read)(at.saturating_add(text.len()), &mut c) {
                if c[0] == 0 {
                    return lua.create_string(text).map(Some);
                }
                text.push(c[0]);
            }
            Ok(None)
        })?)?;

        let storage = group("storage")?;
        let s = self.storage.clone();
        storage.set("get", lua.create_function(move |lua, key: String| {
            let kept = s.kept.lock().unwrap();
            kept.get(&key).map_or(Ok(Value::Nil), |v| from_json(lua, v))
        })?)?;
        let s = self.storage.clone();
        storage.set("set", lua.create_function(move |_, (key, v): (String, Value)| {
            let v = to_json(&v, 0)?;
            Ok(s.put(key, (!v.is_null()).then_some(v)))
        })?)?;
        let s = self.storage.clone();
        storage.set("remove", lua.create_function(move |_, key: String| Ok(s.put(key, None)))?)?;

        group("perf")?.set("now_ms", lua.create_function(|_, ()| Ok(qpc() as f64 * 1000.0 / crate::qpc_frequency() as f64))?)?;

        let input = group("input")?;
        let k = keys.clone();
        input.set("is_down", lua.create_function(move |_, vk: i32| Ok(k.lock().unwrap().entry(vk).or_insert_with(|| (true, held(vk))).1))?)?;
        let k = keys.clone();
        input.set("just_pressed", lua.create_function(move |_, vk: i32| {
            // a key asked for the first time counts from the next tick on: it may have been down for long
            let (before, now) = *k.lock().unwrap().entry(vk).or_insert_with(|| (true, held(vk)));
            Ok(now && !before)
        })?)?;

        let events = group("events")?;
        let r = registered.clone();
        events.set("on", lua.create_function(move |_, (name, f): (String, Function)| {
            r.lock().unwrap().heard.entry(name).or_default().push(f);
            Ok(())
        })?)?;
        events.set("emit", lua.create_function(move |_, (name, _): (String, Value)| {
            emit(&name);
            Ok(())
        })?)?;

        let ui = group("ui")?;
        ui.set("available", lua.create_function(|_, ()| Ok(true))?)?;
        ui.set("now_and_then", true)?; // unlike VISE's, on_hud is not called for every picture
        let r = registered.clone();
        ui.set("on_hud", lua.create_function(move |_, f: Function| {
            r.lock().unwrap().on_hud.push(f);
            Ok(())
        })?)?;
        // a font is its size, and below zero when it is bold: both are Windows' own Segoe UI
        ui.set("load_font", lua.create_function(|_, (file, size): (String, i32)| Ok(if file.ends_with("b.ttf") { -size } else { size }))?)?;
        ui.set("measure_text", lua.create_function(|_, (text, font): (String, Option<i32>)| {
            let font = font.unwrap_or(13);
            Ok(panel::width(&text, font.abs(), font < 0))
        })?)?;
        let d = drawn.clone();
        ui.set("draw_rect", lua.create_function(move |_, (x, y, w, h, r, g, b, a): (f32, f32, f32, f32, f32, f32, f32, f32)| {
            d.lock().unwrap().push(Draw::Rect { at: [x, y, w, h], colour: [r, g, b, a] });
            Ok(())
        })?)?;
        let d = drawn.clone();
        ui.set("draw_text", lua.create_function(move |_, (x, y, text, r, g, b, a, font): (f32, f32, String, f32, f32, f32, f32, Option<i32>)| {
            let font = font.unwrap_or(13);
            d.lock().unwrap().push(Draw::Text { x, y, text, size: font.abs(), bold: font < 0, colour: [r, g, b, a] });
            Ok(())
        })?)?;

        // what this host doesn't have: the script does without
        group("spawn")?.set("available", lua.create_function(|_, ()| Ok(false))?)?;
        Ok(vise)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_game() -> Game {
        Game { hash_of: |_| Some(1), invoke: |_, _| Ok([0; 16]), read: |_, _| false }
    }

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vibench-host-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn script(name: &str, text: &str, game: Game) -> Script {
        let d = folder(name);
        std::fs::write(d.join("s.luau"), text).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        Script::new(&d, "s.luau", game, |_| {})
    }

    fn kept(s: &Script, key: &str) -> Json {
        s.storage.kept.lock().unwrap().get(key).cloned().unwrap_or(Json::Null)
    }

    #[test]
    fn names_to_numbers() {
        assert_eq!(joaat(b"adder"), 0xB779_A091);
        assert_eq!(joaat(b"ADDER"), 0xB779_A091);
        assert_eq!(mm3_64(b""), 0);
        assert_eq!(hex(mm3_64(b"ADDER")), "0xB2106F480E0DA5D6");
        assert_eq!(hex(mm3_64(b"Prop_Am_CS_Construction_Lift_01a_Anim")), "0x2C99CD370F6D3C78");
        assert_eq!(mm3_64(b"a\\b"), mm3_64(b"a/b"));
    }

    #[test]
    fn signatures() {
        assert_eq!(signature("h, b->v3").unwrap(), Signature { args: vec![Kind::Handle, Kind::Bool], gives: vec![Kind::Vec3] });
        assert_eq!(signature("->").unwrap(), Signature { args: vec![], gives: vec![] });
        assert!(signature("x->").is_err() && signature("i32").is_err() && signature("i32,,b->").is_err());
    }

    #[test]
    fn calls_the_game() {
        // gives its arguments back, and writes into what the first one points to if that is a buffer
        fn echo(hash: u64, args: &[u64]) -> std::result::Result<Results, String> {
            if hash == 2 {
                assert_eq!(args[0] % 16, 0);
                unsafe { *(args[0] as *mut u32) += 1 };
            }
            if hash == 3 {
                return Err("crashed".into());
            }
            let mut r = [0; 16];
            r[..args.len()].copy_from_slice(args);
            Ok(r)
        }
        let game = Game { hash_of: |n| n.strip_prefix('F').and_then(|n| n.parse().ok()), invoke: echo, read: |_, _| false };
        let mut s = script("calls", r#"
            local c = vise.native.call
            vise.on_tick(function(dt)
                assert(dt == 0.5)
                local x, y, z = c("F1", "v3->v3", 1.5, -2, 3)
                assert(x == 1.5 and y == -2 and z == 3)
                local h = string.pack("<I8I8", 5, 6)
                local h2, b, i, u, f = c("F1", "h,b,i32,u32,f32->h,b,i32,u32,f32", h, true, -7, 4000000000, 0.25)
                assert(h2 == h and b == true and i == -7 and u == 4000000000 and f == 0.25)
                assert(vise.native.handle_valid(h) and not vise.native.handle_valid(string.rep("\0", 16)) and not vise.native.handle_valid(nil))
                assert(c("0x1", "u64->u64", "0xFEDCBA9876543210") == "0xFEDCBA9876543210")
                assert(c("0x1", "u64->u64", 255) == "0x00000000000000FF")
                local buf = buffer.create(20)
                buffer.writeu32(buf, 0, 41); buffer.writeu32(buf, 16, 9)
                c("F2", "buf->", buf)
                assert(buffer.readu32(buf, 0) == 42 and buffer.readu32(buf, 16) == 9)
                local ok, e = pcall(c, "F3", "->")
                assert(not ok and tostring(e):find("F3: crashed"), tostring(e))
                assert(not pcall(c, "nobody", "->") and not pcall(c, "F1", "i32->") and not pcall(c, "F1", "b->", 1))
                assert(vise.memory.read(1234, 8) == nil)
                vise.storage.set("done", true)
            end)
        "#, game);
        s.tick(0.5, vec![]);
        assert_eq!((kept(&s, "done"), s.failures), (true.into(), 0));
    }

    #[test]
    fn keeps_what_the_script_keeps() {
        let text = r#"
            assert(vise.storage.get("nothing") == nil)
            assert(vise.storage.set("list", { 1, 2.5, { a = "ü", b = { } } }))
            assert(vise.storage.set("gone", 1)); vise.storage.remove("gone")
            local l = vise.storage.get("list")
            assert(l[2] == 2.5 and l[3].a == "ü" and #l == 3)
            vise.storage.set("again", (vise.storage.get("again") or 0) + 1)
        "#;
        let mut s = script("storage", text, no_game());
        s.refresh();
        assert_eq!(s.failures, 0);
        s.storage.save();
        let file = s.storage.file.clone();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"again":1,"list":[1,2.5,{"a":"ü","b":{}}]}"#);
        let mut next = Script::new(file.parent().unwrap().parent().unwrap(), "s.luau", no_game(), |_| {});
        next.refresh();
        assert_eq!(kept(&next, "again"), 2);
        std::fs::write(&file, "{").unwrap();
        let broken = Script::new(file.parent().unwrap().parent().unwrap(), "s.luau", no_game(), |_| {});
        assert!(!broken.storage.put("x".into(), None));
    }

    #[test]
    fn a_new_file_a_broken_one_and_too_many_errors() {
        let mut s = script("reload", r#"vise.on_unload(function(why) vise.storage.set("left", why) end)"#, no_game());
        s.tick(0.1, vec![]);
        let write = |s: &Script, text: &str| {
            std::fs::write(&s.file, text).unwrap();
            std::thread::sleep(Duration::from_millis(150));
        };
        write(&s, "this is no script");
        s.tick(0.1, vec![]);
        assert!(s.running.is_some() && kept(&s, "left").is_null());
        write(&s, r#"vise.events.on("hello", function(p) vise.storage.set("heard", p.x) end)
                     vise.on_tick(function() vise.storage.set("n", (vise.storage.get("n") or 0) + 1); error("no") end)"#);
        s.tick(0.1, vec![("hello".into(), r#"{"x":3}"#.into()), ("other".into(), "{}".into())]);
        assert_eq!((kept(&s, "left"), kept(&s, "heard")), ("reload".into(), 3.into()));
        for _ in 0..20 {
            s.tick(0.1, vec![]);
        }
        assert_eq!(kept(&s, "n"), TOO_MANY);
    }

    /// The real scene script, with a game that answers everything with zeros.
    #[test]
    fn the_scene_script_runs() {
        let d = folder("scenes");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../m0/vibench_m0.luau");
        std::fs::copy(source, d.join("vibench_m0.luau")).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        let game = Game { hash_of: crate::spawn::hash_of, ..no_game() };
        let mut s = Script::new(&d, "vibench_m0.luau", game, |_| {});
        for i in 0..200 {
            s.tick(0.016, if i % 50 == 0 { vec![("vibench.session".into(), "{}".into())] } else { vec![] });
        }
        assert!(s.running.as_ref().is_some_and(|r| r.on_tick.len() == 1 && r.heard.contains_key("vibench.session")));
        assert_eq!(s.failures, 0);
    }
}
