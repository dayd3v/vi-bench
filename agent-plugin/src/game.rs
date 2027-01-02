//! The game's side of vi-bench's own script host: finds the game's program in memory, steps in where it runs its
//! scripts, and calls its functions by their hash. What is known about the game here (where things are, which script
//! thread has everything) comes from VISE (MIT, (c) 2026 letilav0). It fits one version of the game, checked byte by
//! byte before anything is changed; with any other the game is left alone.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const TIMESTAMP: u32 = 0x6AF7_83D4;
const IMAGE_SIZE: usize = 184_995_840;
/// Where the game runs one script for a while: `void(scrThread*)`.
const INTERPRETER: usize = 0x03DE_2550;
const INTERPRETER_CODE: [u8; 19] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x81, 0xEC, 0xD8, 0x04, 0, 0];
/// The resource container of the script that runs now, or null: the game's functions need one.
const SCRIPT_CONTEXT: usize = 0x00A5_4D90;
const FRAME_COUNT: u64 = 0x030E_FF3E_8820_56A7;
/// Scripts that can make people, objects and cars hold these three types. Such a script is there all the time.
const TASKS: [u64; 3] = [0x50C4_00F3_3D4A_0D55, 0x5A67_CA80_1EB4_3EC7, 0xB160_382E_3F59_FF92];
const ALL_TASKS: u8 = 7;
/// The collectors' states, one for each script thread of the game.
const COLLECTOR_STATES: usize = 0x0ABC_3B80 + 0xB8;

type Guarded = unsafe extern "C-unwind" fn(*mut c_void);

extern "C-unwind" {
    fn vibench_guard(f: Guarded, user: *mut c_void) -> u32;
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Region {
    base: usize,
    allocation: usize,
    allocation_protect: u32,
    partition: u32,
    size: usize,
    state: u32,
    protect: u32,
    kind: u32,
    pad: u32,
}

const COMMITTED: u32 = 0x1000;
const FREE: u32 = 0x10000;
const EXECUTABLE: u32 = 0xF0;
const READABLE: u32 = 0xEE;
const GUARD: u32 = 0x100;
const READ_WRITE_RUN: u32 = 0x40;

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn ReadProcessMemory(process: *mut c_void, at: usize, into: *mut c_void, len: usize, read: *mut usize) -> i32;
    fn VirtualQuery(at: usize, out: *mut Region, len: usize) -> usize;
    fn VirtualAlloc(at: usize, len: usize, kind: u32, protect: u32) -> usize;
    fn VirtualProtect(at: usize, len: usize, protect: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(process: *mut c_void, at: usize, len: usize) -> i32;
}

// ---------------------------------------------------------------------------------------------
// Memory

/// Copies memory that may not be there: no exception, which the runners would take for the game's own.
pub fn read_into(at: usize, into: &mut [u8]) -> bool {
    let mut n = 0;
    at >= 0x10000 && unsafe { ReadProcessMemory(GetCurrentProcess(), at, into.as_mut_ptr().cast(), into.len(), &mut n) != 0 && n == into.len() }
}

fn bytes<const N: usize>(at: usize) -> Option<[u8; N]> {
    let mut b = [0; N];
    read_into(at, &mut b).then_some(b)
}

fn u32_at(at: usize) -> Option<u32> {
    bytes(at).map(u32::from_le_bytes)
}

fn ptr_at(at: usize) -> Option<usize> {
    bytes(at).map(usize::from_le_bytes).filter(|&p| p >= 0x10000)
}

fn region(at: usize) -> Option<Region> {
    let mut r = unsafe { std::mem::zeroed::<Region>() };
    (unsafe { VirtualQuery(at, &mut r, std::mem::size_of::<Region>()) } != 0).then_some(r)
}

/// Runs `f` and survives a crash in it. `f` must own nothing that needs dropping: a crash skips that.
pub fn guarded<F: FnMut()>(mut f: F) -> Result<(), u32> {
    unsafe extern "C-unwind" fn run<F: FnMut()>(user: *mut c_void) {
        (*user.cast::<F>())();
    }
    match unsafe { vibench_guard(run::<F>, (&raw mut f).cast()) } {
        0 => Ok(()),
        code => Err(code),
    }
}

// ---------------------------------------------------------------------------------------------
// The game's program

static IMAGE: AtomicUsize = AtomicUsize::new(0);
static IMAGE_LEN: AtomicUsize = AtomicUsize::new(0);

pub enum Found {
    Game { base: usize, size: usize },
    /// The game's program, but the place to step in looks different: another build tool was there first.
    Changed(usize),
}

/// The size of the program at `base` if it is the game's, in the version we know.
fn game_at(base: usize) -> Option<usize> {
    if bytes::<2>(base)? != *b"MZ" {
        return None;
    }
    let pe = base + u32_at(base + 0x3C).filter(|&o| o < 0x1000)? as usize;
    let size = u32_at(pe + 24 + 56)? as usize;
    (bytes::<4>(pe)? == *b"PE\0\0" && u32_at(pe + 8)? == TIMESTAMP && size >= IMAGE_SIZE).then_some(size)
}

fn look_at(base: usize) -> Option<Found> {
    let size = game_at(base)?;
    Some(match bytes::<19>(base + INTERPRETER)? {
        INTERPRETER_CODE => Found::Game { base, size },
        _ => Found::Changed(base),
    })
}

/// The game's program: this process's own, or wherever a runner has put it.
pub fn find() -> Option<Found> {
    if let Some(f) = look_at(unsafe { crate::GetModuleHandleW(std::ptr::null()) } as usize) {
        return Some(f);
    }
    let (mut at, mut changed) = (0x10000, None);
    while let Some(r) = region(at) {
        if r.state == COMMITTED && r.protect & READABLE != 0 && r.protect & GUARD == 0 {
            // a runner may put something of its own before the program, in the same region
            let last = if r.protect & EXECUTABLE != 0 { r.size.min(0x10001) } else { 1 };
            let mut head = vec![0u8; r.size.min(last + 1)];
            if read_into(r.base, &mut head) {
                for o in (0..last).step_by(16).filter(|&o| head.get(o..o + 2) == Some(b"MZ")) {
                    match look_at(r.base + o) {
                        Some(Found::Changed(b)) => changed = Some(Found::Changed(b)),
                        None => {}
                        game => return game,
                    }
                }
            }
        }
        at = r.base.checked_add(r.size)?;
        if at >= 0x7FFF_FFFF_0000 {
            break;
        }
    }
    changed
}

// ---------------------------------------------------------------------------------------------
// Stepping in

/// What runs once in every frame of the game, on its script thread.
static TICK: OnceLock<fn(f64)> = OnceLock::new();
/// The interpreter as it was: the code we replaced, then on into the rest of it.
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

/// A free page a near jump from `target` can reach.
fn near_page(target: usize) -> Option<usize> {
    const STEP: usize = 0x10000;
    const REACH: usize = 0x7000_0000;
    let start = target & !(STEP - 1);
    for down in [true, false] {
        let mut at = start;
        loop {
            at = if down { at.checked_sub(STEP)? } else { at + STEP };
            if at.abs_diff(target) > REACH || at < STEP {
                break;
            }
            let Some(r) = region(at) else { break };
            if r.state != FREE {
                at = if down { r.allocation.max(STEP) & !(STEP - 1) } else { (r.base + r.size - 1) & !(STEP - 1) };
                continue;
            }
            let got = unsafe { VirtualAlloc(at, 0x1000, 0x3000, READ_WRITE_RUN) };
            if got != 0 {
                return Some(got);
            }
        }
    }
    None
}

fn jump_to(at: usize) -> [u8; 14] {
    let mut code = [0xFF, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]; // jmp [the next 8 bytes]
    code[6..].copy_from_slice(&at.to_le_bytes());
    code
}

/// Makes the function at `target` go to `ours` first and returns where its old self can be called. Its first three
/// instructions must be the six bytes of `INTERPRETER_CODE`: whole ones, and none of them cares where it stands.
unsafe fn step_in(target: usize, ours: usize) -> Result<usize, String> {
    const MOVED: usize = 6;
    if !target.is_multiple_of(8) || bytes::<MOVED>(target) != INTERPRETER_CODE.first_chunk().copied() {
        return Err("the code there is not what it should be".into());
    }
    let page = near_page(target).ok_or("no free memory near the game's program")?;
    let original = page + 64;
    std::ptr::copy_nonoverlapping(jump_to(ours).as_ptr(), page as *mut u8, 14);
    std::ptr::copy_nonoverlapping(target as *const u8, original as *mut u8, MOVED);
    std::ptr::copy_nonoverlapping(jump_to(target + MOVED).as_ptr(), (original + MOVED) as *mut u8, 14);
    FlushInstructionCache(GetCurrentProcess(), page, 0x1000);
    ORIGINAL.store(original, SeqCst); // before the first call can come
    jump_in(target, page)?;
    Ok(original)
}

/// Makes the function at `target` begin with a jump to `page`.
unsafe fn jump_in(target: usize, page: usize) -> Result<(), String> {
    let mut code = bytes::<8>(target).ok_or("the game's program can't be read")?;
    code[0] = 0xE9;
    code[1..5].copy_from_slice(&((page as i64 - (target as i64 + 5)) as i32).to_le_bytes());
    let mut old = 0;
    if VirtualProtect(target, 8, READ_WRITE_RUN, &mut old) == 0 {
        return Err("Windows lets nobody write to the game's program".into());
    }
    (*(target as *const AtomicU64)).store(u64::from_le_bytes(code), SeqCst); // at once: the game may be running it
    VirtualProtect(target, 8, old, &mut old);
    FlushInstructionCache(GetCurrentProcess(), target, 8);
    Ok(())
}

/// Steps in again if the game's own code is back: a runner that prepares the program in pieces may write it once more
/// after we came. Whether it was.
pub fn stay_in() -> bool {
    let (base, original) = (IMAGE.load(SeqCst), ORIGINAL.load(SeqCst));
    base != 0 && original != 0 && bytes::<6>(base + INTERPRETER) == INTERPRETER_CODE.first_chunk().copied()
        && unsafe { jump_in(base + INTERPRETER, original - 64) }.is_ok()
}

/// Starts calling `tick` in every frame of the game whose program is at `base`.
pub fn start(base: usize, size: usize, tick: fn(f64)) -> Result<(), String> {
    IMAGE.store(base, SeqCst);
    IMAGE_LEN.store(size, SeqCst);
    let _ = TICK.set(tick);
    unsafe { step_in(base + INTERPRETER, run_script as *const () as usize) }.map(|_| ())
}

// ---------------------------------------------------------------------------------------------
// Which script thread, and when

pub static VISITS: AtomicU64 = AtomicU64::new(0);
pub static TICKS: AtomicU64 = AtomicU64::new(0);
/// Visits that were more than a glance, and the clock's counts spent on all of them, and inside the ticks.
pub static LOOKS: AtomicU64 = AtomicU64::new(0);
pub static LOOK_TIME: AtomicU64 = AtomicU64::new(0);
pub static TICK_TIME: AtomicU64 = AtomicU64::new(0);

/// Three ticks at 60 a second, but never under 50 ms: for that long a thread stays the one.
const HOLD: Duration = Duration::from_millis(50);

/// The one script thread that gets the ticks, and how it is found.
#[derive(Default)]
struct Chooser {
    /// The thread, and when it last had all three types.
    chosen: Option<(usize, Instant)>,
    /// Threads that had everything once, and in which frame: the second time, in another frame, one is chosen.
    seen: HashMap<usize, u32>,
    last_frame: Option<u32>,
    last_tick: Option<Instant>,
    /// When a tick was first due with no thread that had everything, and how many threads were passed over since.
    waiting: Option<(Instant, u32)>,
    programs: Programs,
}

impl Chooser {
    /// Whether another thread has the ticks at the moment.
    fn elsewhere(&self, thread: usize, now: Instant) -> bool {
        self.chosen.is_some_and(|(t, seen)| t != thread && now.saturating_duration_since(seen) < HOLD)
    }

    /// Whether this visit of `thread`, in this frame, gets the tick.
    fn takes(&mut self, thread: usize, tasks: u8, frame: u32, now: Instant) -> bool {
        if self.chosen.is_some_and(|(t, seen)| now.saturating_duration_since(seen) >= HOLD || (t == thread && tasks != ALL_TASKS)) {
            self.chosen = None;
        }
        if tasks == ALL_TASKS {
            self.waiting = None;
            if self.chosen.is_some() || self.seen.get(&thread).is_some_and(|&f| f != frame) {
                self.chosen = Some((thread, now));
                self.seen.clear();
            } else {
                if self.seen.len() >= 8 {
                    self.seen.clear();
                }
                self.seen.entry(thread).or_insert(frame);
            }
            return true;
        }
        self.seen.remove(&thread);
        // No thread with everything: after a while one with less will do, later any (the start of the game, its menus).
        if self.last_tick.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(12)) {
            return false;
        }
        let (since, passed) = self.waiting.get_or_insert((now, 0));
        *passed += 1;
        let waited = now.saturating_duration_since(*since);
        let some = tasks & 0b101 != 0 && waited >= Duration::from_millis(15);
        if some || waited >= Duration::from_millis(80) || *passed >= 256 {
            self.waiting = None;
            return true;
        }
        false
    }

    fn ticked(&mut self, frame: u32, now: Instant) -> f64 {
        self.last_frame = Some(frame);
        let dt = self.last_tick.map_or(1.0 / 60.0, |t| now.saturating_duration_since(t).as_secs_f64());
        self.last_tick = Some(now);
        dt
    }
}

/// Where a program has each of the three types: its number for the type, and where that type's hash is.
type Tokens = [Option<(u32, usize)>; 3];

/// By program, table and its length; and when it was read.
type Programs = HashMap<(usize, usize, u32), (Tokens, Instant)>;

/// The script thread that has the tick now, and its types.
static NOW: Mutex<(usize, Tokens)> = Mutex::new((0, [None; 3]));

static CHOOSER: Mutex<Option<Chooser>> = Mutex::new(None);

/// Stands in for the interpreter: our tick first, then the script. After it the script's program may be gone.
unsafe extern "C-unwind" fn run_script(thread: usize) -> usize {
    VISITS.fetch_add(1, Relaxed);
    // try: another thread is at it, or the game ran a script for a function we called
    if let Ok(mut c) = CHOOSER.try_lock() {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| visit(c.get_or_insert_default(), thread)));
    }
    let original: unsafe extern "C-unwind" fn(usize) -> usize = std::mem::transmute(ORIGINAL.load(Acquire));
    original(thread)
}

fn visit(c: &mut Chooser, thread: usize) {
    let now = Instant::now();
    if c.elsewhere(thread, now) {
        return;
    }
    let began = crate::qpc();
    if let Some(dt) = look(c, thread, now) {
        let t = crate::qpc();
        TICKS.fetch_add(1, Relaxed);
        if let Some(tick) = TICK.get() {
            tick(dt);
        }
        NOW.lock().unwrap().0 = 0;
        TICK_TIME.fetch_add((crate::qpc() - t) as u64, Relaxed);
        LOOK_TIME.fetch_add((t - began) as u64, Relaxed);
    } else {
        LOOK_TIME.fetch_add((crate::qpc() - began) as u64, Relaxed);
    }
    LOOKS.fetch_add(1, Relaxed);
}

/// The seconds since the last tick if this visit gets the next one. What costs little is asked first: the game runs
/// its scripts thousands of times a second.
fn look(c: &mut Chooser, thread: usize, now: Instant) -> Option<f64> {
    if !on_game_thread() {
        return None;
    }
    let frame = invoke(FRAME_COUNT, &[]).ok()?[0] as u32;
    // the game runs some scripts twice in a frame
    if c.last_frame == Some(frame) || !has_context() {
        return None;
    }
    let tokens = tasks_of(&mut c.programs, thread, now)?;
    let tasks = tokens.iter().enumerate().map(|(i, t)| (t.is_some() as u8) << i).sum();
    c.takes(thread, tasks, frame, now).then(|| {
        *NOW.lock().unwrap() = (thread, tokens);
        c.ticked(frame, now)
    })
}

/// Whether this thread is one of the game's that may call its functions.
fn on_game_thread() -> bool {
    thread_local!(static KNOWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if KNOWN.get() {
        return true;
    }
    let slots: usize;
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) slots, options(nostack, preserves_flags, readonly)) };
    let is = ptr_at(slots).and_then(|block| u32_at(block + 0x1454)).is_some_and(|id| id != u32::MAX);
    KNOWN.set(is);
    is
}

fn has_context() -> bool {
    static CRASHED: AtomicU32 = AtomicU32::new(0);
    if CRASHED.load(Relaxed) != 0 {
        return false;
    }
    let f: unsafe extern "C-unwind" fn() -> usize = unsafe { std::mem::transmute(IMAGE.load(Relaxed) + SCRIPT_CONTEXT) };
    let mut container = 0;
    if let Err(code) = guarded(|| container = unsafe { f() }) {
        CRASHED.store(code, Relaxed);
        crate::host::write_log(crate::LOG_ERROR, &format!("the game's script check crashed ({code:08X}): no more ticks"));
    }
    container != 0
}

/// Which of the three types the thread's script has. None: it can't be told.
fn tasks_of(known: &mut Programs, thread: usize, now: Instant) -> Option<Tokens> {
    let image = IMAGE.load(Relaxed)..IMAGE.load(Relaxed) + IMAGE_LEN.load(Relaxed);
    let t: [u8; 0x58] = bytes(thread)?;
    let field = |o: usize| usize::from_le_bytes(*t[o..].first_chunk().unwrap());
    if t[0x10] != 1 {
        return Some([None; 3]); // not running
    }
    // the game walks these frames to answer the next question: they must all be there
    let (bottom, top) = (field(0x40), field(0x48));
    let span = top.checked_sub(bottom).filter(|s| *s <= 0x40000 && s.is_multiple_of(0x38))?;
    bytes::<0x38>(top)?;
    (0..span).step_by(0x1000).all(|o| bytes::<1>(bottom + o).is_some()).then_some(())?;
    let get_program = Some(field(0)).filter(|v| image.contains(v)).and_then(|v| ptr_at(v + 0x20)).filter(|f| image.contains(f))?;
    let get_program: unsafe extern "C-unwind" fn(usize) -> usize = unsafe { std::mem::transmute(get_program) };
    let mut program = 0;
    guarded(|| program = unsafe { get_program(thread) }).ok()?;
    let (count, table) = (u32_at(program.checked_add(0x144)?).filter(|n| (1..=64).contains(n))?, ptr_at(program + 0x148)?);
    if let Some(&(tasks, read)) = known.get(&(program, table, count)) {
        // the types may come in later
        if tasks.iter().all(Option::is_some) || now.saturating_duration_since(read) < Duration::from_secs(5) {
            return Some(tasks);
        }
    }
    let tasks = read_tasks(table, count);
    if known.len() >= 256 {
        known.clear();
    }
    known.insert((program, table, count), (tasks, now));
    Some(tasks)
}

fn read_tasks(table: usize, count: u32) -> Tokens {
    const RECORD: usize = 136;
    let mut tasks = [None; 3];
    for i in 0..count as usize {
        let Some(r) = bytes::<24>(table + i * 24) else { continue };
        let first = u32::from_le_bytes(*r[16..].first_chunk().unwrap());
        let n = u32::from_le_bytes(*r[20..].first_chunk().unwrap()).saturating_sub(first) as usize;
        let module = usize::from_le_bytes(*r.first_chunk().unwrap());
        let Some(records) = module.checked_add(0x30).and_then(ptr_at).filter(|_| n <= 200_000) else { continue };
        let mut block = vec![0u8; 256 * RECORD];
        for from in (0..n).step_by(256) {
            let part = &mut block[..(n - from).min(256) * RECORD];
            if !read_into(records + from * RECORD, part) {
                break;
            }
            for (k, rec) in part.as_chunks::<RECORD>().0.iter().enumerate() {
                let hash = u64::from_le_bytes(*rec[0x10..].first_chunk().unwrap());
                let token = first + (from + k) as u32;
                if let Some(i) = TASKS.iter().position(|&t| t == hash).filter(|&i| token != 0 && tasks[i].is_none()) {
                    tasks[i] = Some((token, records + (from + k) * RECORD + 0x10));
                }
            }
            if tasks.iter().all(Option::is_some) {
                return tasks;
            }
        }
    }
    tasks
}

// ---------------------------------------------------------------------------------------------
// For spawn.rs, inside a tick

pub fn address(place: usize) -> usize {
    IMAGE.load(Relaxed) + place
}

/// The number the running script has for one of `TASKS`, if it is still true.
pub fn task_token(which: usize) -> Option<u32> {
    let (token, at) = NOW.lock().unwrap().1[which]?;
    (bytes(at).map(u64::from_le_bytes) == Some(TASKS[which])).then_some(token)
}

/// The garbage collector of the running script. It is in the block of this thread's storage that names the script:
/// slot 0 in most builds, another one in builds that moved the game's storage.
pub fn collector() -> Option<usize> {
    static SLOT: AtomicUsize = AtomicUsize::new(0);
    let thread = NOW.lock().unwrap().0;
    let slots: usize;
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) slots, options(nostack, preserves_flags, readonly)) };
    let block_of = |slot: usize| ptr_at(slots + slot * 8).filter(|&b| thread != 0 && ptr_at(b + 0x1478) == Some(thread));
    let known = SLOT.load(Relaxed);
    let block = block_of(known).or_else(|| {
        let slot = (0..128).find(|&s| block_of(s).is_some())?;
        SLOT.store(slot, Relaxed);
        block_of(slot)
    })?;
    let index = u32_at(block + 0x1458).filter(|&i| i < 1024)? as usize;
    ptr_at(address(COLLECTOR_STATES + index * 8))?;
    ptr_at(block + 0x1470)
}

/// The start of what a strong reference of this collector holds.
pub fn kept_object(collector: usize, reference: u32) -> Option<[u64; 8]> {
    let index = (reference >> 4 & 0xFF_FFFF) as usize;
    if reference & 0x8000_000F != 0x8000_0002 {
        return None;
    }
    let records = ptr_at(collector + 0x1610)?;
    let (count, stride) = (u32_at(collector + 0x1618)? as usize, u32_at(collector + 0x161C)? as usize);
    if index >= count || count > 65536 || !(8..=4096).contains(&stride) {
        return None;
    }
    let tagged = u64::from_le_bytes(bytes(records + index * stride)?);
    let object: [u8; 64] = bytes((tagged & 0x00FF_FFFF_FFFF_FFFF) as usize).filter(|_| tagged >> 56 != 0)?;
    Some(std::array::from_fn(|i| u64::from_le_bytes(*object[i * 8..].first_chunk().unwrap())))
}

// ---------------------------------------------------------------------------------------------
// The game's functions

/// Hashes by name, places by hash.
type Places = (HashMap<&'static str, u64>, HashMap<u64, usize>);

/// The functions we use: name, hash, place in the game's program (made by private/tools/vise_table.py).
fn table() -> &'static Places {
    static TABLE: OnceLock<Places> = OnceLock::new();
    TABLE.get_or_init(|| {
        include_str!("natives.txt")
            .lines()
            .filter_map(|l| {
                let mut w = l.split(' ');
                Some((w.next()?, u64::from_str_radix(w.next()?, 16).ok()?, usize::from_str_radix(w.next()?, 16).ok()?))
            })
            .map(|(name, hash, place)| ((name, hash), (hash, place)))
            .unzip()
    })
}

pub fn hash_of(name: &str) -> Option<u64> {
    table().0.get(name).copied()
}

#[cfg(test)]
pub fn knows(hash: u64) -> bool {
    table().1.contains_key(&hash)
}

/// Every function of the game first looks at how many arguments it got.
fn is_handler(at: usize) -> bool {
    bytes::<80>(at).is_some_and(|code| code.windows(4).any(|w| w == [0x83, 0x79, 0x10, 0]))
}

pub type Results = [u64; 16];

#[repr(C, align(32))]
struct Cells([u64; 32]);

#[repr(C)]
struct Context {
    args: *mut u64,
    results: *mut u64,
    count: i32,
    reserved: i32,
}

/// Calls one of the game's functions. Only inside a tick.
pub fn invoke(hash: u64, args: &[u64]) -> Result<Results, String> {
    let at = IMAGE.load(Relaxed) + table().1.get(&hash).ok_or("unknown to this vi-bench")?;
    static CHECKED: Mutex<Option<HashMap<u64, bool>>> = Mutex::new(None);
    let fits = *CHECKED.lock().unwrap().get_or_insert_default().entry(hash).or_insert_with(|| is_handler(at));
    if !fits || args.len() > 32 {
        return Err("not what it should be in this game".into());
    }
    let (mut given, mut results) = (Cells([0; 32]), Cells([0; 32]));
    given.0[..args.len()].copy_from_slice(args);
    let mut ctx = Context { args: given.0.as_mut_ptr(), results: results.0.as_mut_ptr(), count: args.len() as i32, reserved: 0 };
    let handler: unsafe extern "C-unwind" fn(*mut Context) = unsafe { std::mem::transmute(at) };
    let ctx = &raw mut ctx;
    guarded(|| unsafe { handler(ctx) }).map_err(|code| format!("crashed ({code:08X})"))?;
    Ok(*results.0.first_chunk().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// For the tests that step in somewhere: there is one way back.
    static ONE: Mutex<()> = Mutex::new(());

    #[test]
    fn the_table_is_whole() {
        let (names, places) = table();
        assert_eq!(names.len(), include_str!("natives.txt").lines().count());
        assert_eq!(names.len(), places.len());
        assert_eq!(hash_of("PLAYER::PLAYER_PED_ID"), Some(crate::PLAYER_PED_ID));
        assert!(places.contains_key(&FRAME_COUNT));
    }

    #[test]
    fn memory_that_is_not_there() {
        assert_eq!(bytes::<8>(0x10), None);
        assert_eq!(bytes::<8>(0x7000_0000_0000), None);
        let x = 0x1122_3344_5566_7788u64;
        assert_eq!(bytes::<8>(&raw const x as usize), Some(x.to_le_bytes()));
    }

    #[test]
    fn what_a_reference_holds() {
        let object: [u64; 8] = std::array::from_fn(|i| i as u64 + 100);
        let mut records = [[0u64; 3]; 4];
        records[2][0] = &raw const object as u64 | 1 << 56;
        let mut collector = vec![0u64; 0x1800 / 8];
        collector[0x1610 / 8] = records.as_ptr() as u64;
        collector[0x1618 / 8] = 24 << 32 | 4;
        let at = collector.as_ptr() as usize;
        assert_eq!(kept_object(at, 0x8000_0022), Some(object));
        assert_eq!(kept_object(at, 0x8000_0012), None, "empty");
        assert_eq!(kept_object(at, 0x8000_0042), None, "past the end");
        assert_eq!(kept_object(at, 0x22), None, "no strong reference");
    }

    #[test]
    fn finds_a_scripts_types() {
        let mut records = vec![[0u8; 136]; 300];
        for (i, k) in [(5, 0), (280, 1), (281, 2)] {
            records[i][0x10..0x18].copy_from_slice(&TASKS[k].to_le_bytes());
        }
        let module = [0usize, 0, 0, 0, 0, 0, records.as_ptr() as usize];
        let table = [module.as_ptr() as u64, 0, 1000 | 1300 << 32];
        let t = read_tasks(table.as_ptr() as usize, 1);
        assert_eq!(t.map(|t| t.unwrap().0), [1005, 1280, 1281]);
        assert_eq!(bytes(t[1].unwrap().1).map(u64::from_le_bytes), Some(TASKS[1]));
    }

    #[test]
    fn survives_a_crash() {
        assert_eq!(guarded(|| unsafe { std::ptr::write_volatile(std::hint::black_box(0x10) as *mut u32, 1) }), Err(0xC000_0005));
        let mut ran = false;
        assert_eq!(guarded(|| ran = true), Ok(()));
        assert!(ran);
    }

    /// A function that starts as the interpreter does, returning its argument plus one.
    fn stand_in() -> usize {
        let page = unsafe { VirtualAlloc(0, 0x1000, 0x3000, READ_WRITE_RUN) };
        #[rustfmt::skip]
        let code = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x48, 0x8D, 0x41, 0x01, // push r15, r14, r13, r12; lea rax, [rcx+1]
                    0x41, 0x5C, 0x41, 0x5D, 0x41, 0x5E, 0x41, 0x5F, 0xC3u8];                // pop r12, r13, r14, r15; ret
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len()) };
        page
    }

    #[test]
    fn steps_in_and_goes_on() {
        unsafe extern "C-unwind" fn ours(x: usize) -> usize {
            let original: unsafe extern "C-unwind" fn(usize) -> usize = std::mem::transmute(ORIGINAL.load(SeqCst));
            original(x) * 10
        }
        let _one = ONE.lock();
        let at = stand_in();
        let f: unsafe extern "C-unwind" fn(usize) -> usize = unsafe { std::mem::transmute(at) };
        assert_eq!(unsafe { f(4) }, 5);
        unsafe { step_in(at, ours as *const () as usize) }.unwrap();
        assert_eq!(unsafe { f(4) }, 50);
        assert!(unsafe { step_in(at, 0) }.is_err(), "a second time is refused");
        IMAGE.store(at - INTERPRETER, SeqCst);
        assert!(!stay_in(), "still there");
        unsafe { std::ptr::copy_nonoverlapping(INTERPRETER_CODE.as_ptr(), at as *mut u8, 6) };
        assert_eq!(unsafe { f(4) }, 5, "the runner wrote the code again");
        assert!(stay_in() && !stay_in());
        assert_eq!(unsafe { f(4) }, 50);
        IMAGE.store(0, SeqCst);
    }

    #[test]
    fn one_thread_gets_the_ticks() {
        let (mut c, t0) = (Chooser::default(), Instant::now());
        let ms = |n| t0 + Duration::from_millis(n);
        assert!(c.takes(1, ALL_TASKS, 10, ms(0)));
        assert!(!c.elsewhere(2, ms(1)), "once is not enough");
        assert!(c.takes(1, ALL_TASKS, 11, ms(16)));
        assert!(c.elsewhere(2, ms(20)));
        assert!(!c.elsewhere(1, ms(32)));
        assert!(!c.elsewhere(2, ms(70)), "gone for too long");
        assert!(c.takes(2, ALL_TASKS, 14, ms(70)));
        assert!(c.takes(2, ALL_TASKS, 15, ms(86)));
        assert!(c.elsewhere(1, ms(90)));
        // it lost what it had: nobody has the ticks, and one with less has to wait
        c.ticked(15, ms(86));
        assert!(!c.takes(2, 0, 16, ms(100)));
        assert!(!c.takes(3, 1, 16, ms(110)));
        assert!(c.takes(3, 1, 17, ms(120)));
        c.ticked(17, ms(120));
        assert!(!c.takes(4, 0, 18, ms(140)));
        assert!(!c.takes(4, 0, 19, ms(200)));
        assert!(c.takes(4, 0, 20, ms(221)));
    }

    /// With the game's own program, mapped but not run: VIBENCH_GAME_EXE=<its exe> cargo test
    #[test]
    fn the_real_program() {
        let Some(exe) = std::env::var_os("VIBENCH_GAME_EXE") else { return };
        #[link(name = "kernel32")]
        extern "system" {
            fn LoadLibraryExW(name: *const u16, file: usize, flags: u32) -> usize;
        }
        let base = unsafe { LoadLibraryExW(crate::wide(&exe.to_string_lossy()).as_ptr(), 0, 1 /* don't resolve */) };
        assert_ne!(base, 0, "{}", std::io::Error::last_os_error());
        let t = Instant::now();
        let Some(Found::Game { base: found, size }) = find() else { panic!("not found") };
        println!("found in {:?}, {size} bytes", t.elapsed());
        assert_eq!(found, base);
        for (name, hash) in &table().0 {
            assert!(is_handler(base + table().1[hash]), "{name}");
        }
        let _one = ONE.lock();
        unsafe { step_in(base + INTERPRETER, run_script as *const () as usize) }.unwrap();
        assert!(matches!(find(), Some(Found::Changed(b)) if b == base));
    }
}
