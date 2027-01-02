//! vi-bench's own way into the game, for builds without VISE: this library under the name of a Windows one that the
//! runner loads from its own folder (`xinput1_4.dll`, `winmm.dll`). It passes gamepads on to Windows, waits for the
//! game's program, and then gives the agent (lib.rs) and the scene script (script.rs) their ticks. To the agent it
//! looks like VISE: the same table of functions.

use std::ffi::{c_void, CStr};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::script::{Game, Script};
use crate::*;

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleExW(flags: u32, at: *const c_void, out: *mut HModule) -> i32;
    fn GetSystemDirectoryW(buf: *mut u16, len: u32) -> u32;
    fn LoadLibraryW(path: *const u16) -> HModule;
}

/// Whether this library is the host here, not a plugin of VISE's.
static ON: AtomicBool = AtomicBool::new(false);

pub fn is_on() -> bool {
    ON.load(SeqCst)
}

/// Our own file, and our handle.
fn own_file() -> (PathBuf, HModule) {
    let (mut module, mut buf) = (std::ptr::null_mut(), vec![0u16; 32768]);
    // by address, and for good: game threads run our code from now on
    unsafe { GetModuleHandleExW(4 | 1, own_file as *const c_void, &mut module) };
    let n = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) };
    (PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])), module)
}

#[no_mangle]
unsafe extern "system" fn DllMain(module: HModule, reason: u32, _: *mut c_void) -> i32 {
    if reason == 1 {
        let mut buf = [0u16; 1024];
        let n = GetModuleFileNameW(module, buf.as_mut_ptr(), 1024) as usize;
        let name = String::from_utf16_lossy(&buf[..n]).to_ascii_lowercase();
        if name.ends_with("\\xinput1_4.dll") || name.ends_with("\\winmm.dll") {
            ON.store(true, SeqCst);
            // no more than this while Windows is still loading
            let _ = thread::Builder::new().name("vibench-host".into()).spawn(|| catch_unwind(run));
        }
    }
    1
}

// ---------------------------------------------------------------------------------------------
// The log: vi-bench.log beside the runner, new at every start

static LOG: Mutex<Option<File>> = Mutex::new(None);

pub fn write_log(level: i32, text: &str) {
    if let Some(f) = LOG.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let level = if level >= LOG_ERROR { "ERROR" } else if level == LOG_WARN { "WARN" } else { "INFO" };
        let _ = f.write_all(format!("[{level}] {text}\n").as_bytes());
    }
}

// ---------------------------------------------------------------------------------------------
// Waiting for the game

fn run() {
    let folder = own_file().0.parent().unwrap_or(Path::new(".")).to_path_buf();
    // The runner's own launcher loads us too, and never has the game in it: nothing is written for that one.
    let (started, mut seen) = (Instant::now(), 0);
    let (base, size) = loop {
        thread::sleep(Duration::from_millis(if started.elapsed() < Duration::from_secs(120) { 250 } else { 2000 }));
        match game::find() {
            Some(game::Found::Game { base, size }) if seen == base => break (base, size), // twice: it has settled
            Some(game::Found::Game { base, .. }) => seen = base,
            Some(game::Found::Changed(base)) if seen == base && started.elapsed() > Duration::from_secs(60) => {
                open_log(&folder);
                write_log(LOG_ERROR, "this build has changed the place where vi-bench steps into the game: VISE is needed here");
                return;
            }
            Some(game::Found::Changed(base)) => seen = base,
            None => {}
        }
    };
    open_log(&folder);
    write_log(LOG_INFO, &format!("vi-bench {} with the game at 0x{base:X}, {size} bytes", env!("CARGO_PKG_VERSION")));
    let game = Game { hash_of: spawn::hash_of, invoke: spawn::invoke, read: game::read_into };
    let script = Script::new(&folder.join("scripts"), "vibench_m0.luau", game, heard_from_script);
    let storage = script.storage.clone();
    *SCRIPT.lock().unwrap() = Some(script);
    let mut info = PluginInfo { size: 0, abi_major: 0, abi_minor: 0, name: StrView::of(""), version: StrView::of(""), author: StrView::of("") };
    unsafe { vise_plugin_init(table(), &mut info) };
    if let Err(e) = game::start(base, size, tick) {
        write_log(LOG_ERROR, &format!("could not step into the game: {e}"));
        return;
    }
    write_log(LOG_INFO, "in the game: waiting for its scripts");
    let (mut told, mut ticked, mut again, mut panel) = (Instant::now(), None, 0, panel::Panel::default());
    loop {
        thread::sleep(Duration::from_millis(50));
        storage.save();
        if again < 100 && game::stay_in() {
            again += 1;
            write_log(LOG_INFO, "the runner had put the game's own code back: stepped in again");
        }
        // The panel waits until the game is well under way: another D3D12 device while it prepares its shaders can hang it.
        if TICKED.load(SeqCst) && ticked.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(2) {
            let hud = *HUD.lock().unwrap();
            if let Some(hud) = hud {
                panel.go_on(hud);
            }
        }
        if told.elapsed() > Duration::from_secs(10) {
            told = Instant::now();
            let ms = |t: &AtomicU64| t.swap(0, Relaxed) as f64 * 1000.0 / qpc_frequency() as f64;
            let (visits, ticks, looks) = (game::VISITS.swap(0, Relaxed), game::TICKS.swap(0, Relaxed), game::LOOKS.swap(0, Relaxed));
            let text = format!("10 s: {ticks} ticks, {:.1} ms in them; {visits} scripts run, {looks} looked at, {:.1} ms", ms(&game::TICK_TIME), ms(&game::LOOK_TIME));
            write_log(LOG_INFO, &text);
        }
    }
}

fn open_log(folder: &Path) {
    *LOG.lock().unwrap() = File::create(folder.join("vi-bench.log")).ok();
}

// ---------------------------------------------------------------------------------------------
// Ticks and events

static SCRIPT: Mutex<Option<Script>> = Mutex::new(None);
static AGENT: Mutex<Option<TickFn>> = Mutex::new(None);
/// Sent by the agent, for the script at the next tick.
static SENT: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
/// The agent's function for "vibench.hud".
static HEARS: Mutex<Option<EventFn>> = Mutex::new(None);

/// The agent's function for its panel.
static HUD: Mutex<Option<HudFn>> = Mutex::new(None);
static TICKED: AtomicBool = AtomicBool::new(false);

fn tick(dt: f64) {
    if !TICKED.swap(true, SeqCst) {
        write_log(LOG_INFO, "first tick");
    }
    spawn::collect();
    let agent = *AGENT.lock().unwrap();
    if let Some(f) = agent {
        f(std::ptr::null_mut(), dt);
    }
    let sent = std::mem::take(&mut *SENT.lock().unwrap());
    if let Some(s) = SCRIPT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        s.tick(dt, sent);
    }
}

fn heard_from_script(name: &str) {
    let hears = *HEARS.lock().unwrap();
    if let Some(f) = hears.filter(|_| name == "vibench.hud") {
        f(std::ptr::null_mut(), StrView::of("vibench.hud"), StrView::of("{}"));
    }
}

// ---------------------------------------------------------------------------------------------
// VISE's table of functions, for the agent

const OK: i32 = 0;
const UNAVAILABLE: i32 = 1;

pub unsafe fn text(v: StrView) -> String {
    String::from_utf8_lossy(std::slice::from_raw_parts(v.data, v.len)).into_owned()
}

extern "C" fn c_log(_: *mut c_void, level: i32, msg: StrView) {
    write_log(level, &unsafe { text(msg) });
}

extern "C" fn c_register_tick(_: *mut c_void, f: TickFn, _: *mut c_void, _: *mut Handle) -> i32 {
    *AGENT.lock().unwrap() = Some(f);
    OK
}

extern "C" fn c_unregister(_: *mut c_void, _: Handle) -> i32 {
    OK
}

extern "C" fn c_invoke(_: *mut c_void, hash: u64, ctx: *mut NativeCtx) -> i32 {
    let ctx = unsafe { &mut *ctx };
    match game::invoke(hash, &ctx.args[..ctx.arg_count as usize]) {
        Ok(r) => {
            ctx.returns.copy_from_slice(&r[..4]);
            OK
        }
        Err(_) => UNAVAILABLE,
    }
}

extern "C" fn c_subscribe(_: *mut c_void, _: StrView, f: EventFn, _: *mut c_void, _: *mut Handle) -> i32 {
    *HEARS.lock().unwrap() = Some(f);
    OK
}

extern "C" fn c_emit(_: *mut c_void, name: StrView, payload: StrView, _: u32) -> i32 {
    SENT.lock().unwrap().push(unsafe { (text(name), text(payload)) });
    OK
}

extern "C" fn c_register_hud(_: *mut c_void, f: HudFn, _: *mut c_void, _: *mut Handle) -> i32 {
    *HUD.lock().unwrap() = Some(f);
    OK
}

fn table() -> *const HostApi {
    struct Shared(HostApi);
    unsafe impl Sync for Shared {}
    unsafe impl Send for Shared {}
    static TABLE: OnceLock<Shared> = OnceLock::new();
    let none = std::ptr::null();
    &TABLE.get_or_init(|| Shared(HostApi {
        size: std::mem::size_of::<HostApi>() as u32,
        abi_major: 1,
        abi_minor: 4,
        ctx: std::ptr::null_mut(),
        log: c_log,
        register_tick: c_register_tick,
        unregister_tick: c_unregister,
        query_capability: none,
        register_ui: none,
        unregister_ui: none,
        invoke_native: c_invoke,
        invoke_interface: none,
        resolve_native_name: none,
        is_menu_open: none,
        target_image: none,
        subscribe_event: c_subscribe,
        unsubscribe_event: Some(c_unregister),
        emit_event: c_emit,
        register_script: none,
        unregister_script: none,
        script_wait: none,
        register_hud: c_register_hud,
        unregister_hud: c_unregister,
    })).0
}

// ---------------------------------------------------------------------------------------------
// Gamepads: everything goes on to Windows' own library. While the agent holds its virtual pad, that is the first one.

static PAD_ON: AtomicBool = AtomicBool::new(false);
static PAD_BUTTONS: AtomicU32 = AtomicU32::new(0);
static PAD_RIGHT_X: AtomicI32 = AtomicI32::new(0);
static PAD_CHANGES: AtomicU32 = AtomicU32::new(0);

/// The virtual pad as the agent sets it, when this library is the one the runner gets its gamepads from.
pub(crate) fn virtual_pad() -> Option<extern "C" fn(*const XInputGamepad, i32)> {
    extern "C" fn set(pad: *const XInputGamepad, on: i32) {
        let pad = unsafe { &*pad };
        PAD_BUTTONS.store(pad.buttons as u32, SeqCst);
        PAD_RIGHT_X.store(pad.rx as i32, SeqCst);
        PAD_CHANGES.fetch_add(1, SeqCst);
        PAD_ON.store(on != 0, SeqCst);
    }
    ON.load(SeqCst).then_some(set)
}

const NOT_CONNECTED: u32 = 1167;

/// A function of Windows' own xinput1_4.dll, by name or number; 0 when it has none.
fn windows(at: &AtomicUsize, name: Option<&CStr>, number: usize) -> usize {
    static LIBRARY: OnceLock<usize> = OnceLock::new();
    match at.load(Relaxed) {
        0 => {
            let library = *LIBRARY.get_or_init(|| unsafe {
                let mut dir = [0u16; 512];
                let n = GetSystemDirectoryW(dir.as_mut_ptr(), 512) as usize;
                LoadLibraryW(wide(&format!("{}\\xinput1_4.dll", String::from_utf16_lossy(&dir[..n]))).as_ptr()) as usize
            });
            let f = match library {
                0 => 0,
                l => unsafe { GetProcAddress(l as HModule, name.map_or(number as *const c_char, CStr::as_ptr)) as usize },
            };
            at.store(if f == 0 { 1 } else { f }, Relaxed);
            f
        }
        1 => 0,
        f => f,
    }
}

macro_rules! pass_on {
    ($($name:ident, $text:expr, $number:expr, ($($arg:ident: $type:ty),*);)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $name($($arg: $type),*) -> u32 {
            static AT: AtomicUsize = AtomicUsize::new(0);
            match windows(&AT, $text, $number) {
                0 => NOT_CONNECTED,
                f => std::mem::transmute::<usize, unsafe extern "system" fn($($type),*) -> u32>(f)($($arg),*),
            }
        }
    )*};
}

pass_on! {
    XInputSetState, Some(c"XInputSetState"), 3, (user: u32, vibration: *mut c_void);
    XInputEnable, Some(c"XInputEnable"), 5, (on: i32);
    XInputGetBatteryInformation, Some(c"XInputGetBatteryInformation"), 7, (user: u32, kind: u8, out: *mut c_void);
    XInputGetKeystroke, Some(c"XInputGetKeystroke"), 8, (user: u32, reserved: u32, out: *mut c_void);
    XInputGetAudioDeviceIds, Some(c"XInputGetAudioDeviceIds"), 10, (user: u32, render: *mut u16, n: *mut u32, capture: *mut u16, m: *mut u32);
    XInputWaitForGuideButton, None, 101, (user: u32, flags: u32, out: *mut c_void);
    XInputCancelGuideButtonWait, None, 102, (user: u32);
    XInputPowerOffController, None, 103, (user: u32);
    XInputGetBaseBusInformation, None, 104, (user: u32, out: *mut c_void);
    XInputGetCapabilitiesEx, None, 108, (one: u32, user: u32, flags: u32, out: *mut c_void);
}

#[repr(C)]
pub struct PadState {
    packet: u32,
    pad: XInputGamepad,
}

type GetState = unsafe extern "system" fn(u32, *mut PadState) -> u32;

unsafe fn get_state(f: usize, user: u32, out: *mut PadState) -> u32 {
    let real = if f == 0 { NOT_CONNECTED } else { std::mem::transmute::<usize, GetState>(f)(user, out) };
    if user != 0 || !PAD_ON.load(SeqCst) || out.is_null() {
        return real;
    }
    let out = &mut *out;
    if real != 0 {
        *out = PadState { packet: 0, pad: XInputGamepad::default() };
    }
    out.packet = out.packet.wrapping_add(PAD_CHANGES.load(SeqCst));
    out.pad.buttons |= PAD_BUTTONS.load(SeqCst) as u16;
    match PAD_RIGHT_X.load(SeqCst) {
        0 => {}
        x => out.pad.rx = x as i16,
    }
    0
}

#[no_mangle]
pub unsafe extern "system" fn XInputGetState(user: u32, out: *mut PadState) -> u32 {
    static AT: AtomicUsize = AtomicUsize::new(0);
    get_state(windows(&AT, Some(c"XInputGetState"), 2), user, out)
}

#[no_mangle]
pub unsafe extern "system" fn XInputGetStateEx(user: u32, out: *mut PadState) -> u32 {
    static AT: AtomicUsize = AtomicUsize::new(0);
    get_state(windows(&AT, None, 100), user, out)
}

#[no_mangle]
pub unsafe extern "system" fn XInputGetCapabilities(user: u32, flags: u32, out: *mut [u8; 20]) -> u32 {
    static AT: AtomicUsize = AtomicUsize::new(0);
    let real = match windows(&AT, Some(c"XInputGetCapabilities"), 4) {
        0 => NOT_CONNECTED,
        f => std::mem::transmute::<usize, unsafe extern "system" fn(u32, u32, *mut [u8; 20]) -> u32>(f)(user, flags, out),
    };
    if real != 0 && user == 0 && PAD_ON.load(SeqCst) && !out.is_null() {
        let mut pad = [0xFF; 20]; // has every button and stick
        pad[..4].copy_from_slice(&[1, 1, 0, 0]); // a gamepad
        *out = pad;
        return 0;
    }
    real
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_virtual_pad_is_the_first_one() {
        let mut s = PadState { packet: 9, pad: XInputGamepad::default() };
        assert!(virtual_pad().is_none(), "not the host here");
        ON.store(true, SeqCst);
        let set = virtual_pad().unwrap();
        set(&XInputGamepad { buttons: XINPUT_A, rx: -5, ..Default::default() }, 1);
        unsafe {
            assert_eq!(XInputGetState(0, &mut s), 0);
            assert_eq!((s.pad.buttons & XINPUT_A, s.pad.rx), (XINPUT_A, -5));
            let (mut caps, before) = ([0; 20], s.packet);
            assert_eq!((XInputGetCapabilities(0, 0, &mut caps), caps[1]), (0, 1));
            set(&XInputGamepad::default(), 1);
            XInputGetState(0, &mut s);
            assert_ne!(s.packet, before);
            assert_eq!(s.pad.buttons & XINPUT_A, 0);
            set(&XInputGamepad::default(), 0);
            assert!(matches!(XInputGetState(3, &mut s), 0 | NOT_CONNECTED));
        }
        ON.store(false, SeqCst);
    }

    #[test]
    fn the_agent_finds_all_it_needs() {
        let h = unsafe { &*table() };
        assert!(h.abi_major == 1 && h.size as usize >= HOST_MIN_SIZE);
        (h.emit_event)(h.ctx, StrView::of("a"), StrView::of("{}"), 1);
        assert_eq!(std::mem::take(&mut *SENT.lock().unwrap()), [("a".to_string(), "{}".to_string())]);
    }
}
