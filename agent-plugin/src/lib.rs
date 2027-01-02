//! vi-bench's in-game agent: a VISE plugin (`plugins\vibench.asi`), or its own host (host.rs) in builds without VISE.
//!
//! Two jobs, both measurement plumbing; it changes nothing in the game's rendering.
//!
//! 1. **Launch record** (when the game was started normally, without `VIBENCH_SESSION`): writes
//!    `<runner exe folder>\vi-bench\launch-<exe stem>.json` with the exe, its command line, its working
//!    folder and its environment. vi-bench replays that record to start the same runner the same way,
//!    so it needs no knowledge of the runner's own launcher.
//! 2. **Start-up driver** (when `VIBENCH_SESSION=<folder>` is set, i.e. vi-bench started the game):
//!    presses A on a virtual gamepad every `VIBENCH_PRESS_INTERVAL_MS` (1500) until the player has been
//!    in the world, with the screen faded in, for `VIBENCH_WORLD_STABLE_S` (3) seconds; then stops,
//!    removes the virtual pad and reports `world_ready`. The pad is an SDL3 virtual joystick when the
//!    runner reads pads through SDL3 (VODKA, LarpCity), else VISE's XInput proxy pad (the two routes
//!    `vise-mnk` uses). `VIBENCH_PAD=xinput` goes straight to the proxy pad, for runners that load SDL3 but
//!    read Xbox pads only through XInput. A build that offers neither (or `VIBENCH_PAD=keyboard`) gets the space
//!    bar, and only while its window is in front. Progress goes to `<session>\agent.json`, rewritten atomically on each change.
//!    `<session>\frames.txt` gets the clock at every frame shown, for when PresentMon can't record.
//!
//! Every entry point catches panics: a fault here is logged and ends the agent, never the game.

#![allow(clippy::missing_safety_doc)]

use std::ffi::{c_char, c_void};
use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod game;
mod host;
mod panel;
mod script;
mod spawn;

// ---------------------------------------------------------------------------------------------
// VISE C ABI (sdk/include/vise.h), only the prefix of the host table this plugin uses (ABI 1.1).

#[repr(C)]
#[derive(Clone, Copy)]
struct StrView {
    data: *const u8,
    len: usize,
}

impl StrView {
    fn of(s: &'static str) -> Self {
        StrView { data: s.as_ptr(), len: s.len() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Handle {
    id: u32,
    generation: u32,
}

type TickFn = extern "C" fn(user: *mut c_void, dt_seconds: f64);

#[repr(C)]
struct NativeCtx {
    size: u32,
    arg_count: u32,
    return_count: u32,
    flags: u32,
    args: [u64; 32],
    returns: [u64; 4],
}

#[repr(C)]
pub struct HostApi {
    size: u32,
    abi_major: u16,
    abi_minor: u16,
    ctx: *mut c_void,
    log: extern "C" fn(*mut c_void, i32, StrView),
    register_tick: extern "C" fn(*mut c_void, TickFn, *mut c_void, *mut Handle) -> i32,
    unregister_tick: extern "C" fn(*mut c_void, Handle) -> i32,
    query_capability: *const c_void,
    register_ui: *const c_void,
    unregister_ui: *const c_void,
    invoke_native: extern "C" fn(*mut c_void, u64, *mut NativeCtx) -> i32,
    invoke_interface: *const c_void,
    resolve_native_name: *const c_void,
    // ABI 1.2
    is_menu_open: *const c_void,
    target_image: *const c_void,
    // ABI 1.3
    subscribe_event: extern "C" fn(*mut c_void, StrView, EventFn, *mut c_void, *mut Handle) -> i32,
    unsubscribe_event: Option<extern "C" fn(*mut c_void, Handle) -> i32>,
    emit_event: extern "C" fn(*mut c_void, StrView, StrView, u32) -> i32,
    // ABI 1.4
    register_script: *const c_void,
    unregister_script: *const c_void,
    script_wait: *const c_void,
    register_hud: extern "C" fn(*mut c_void, HudFn, *mut c_void, *mut Handle) -> i32,
    unregister_hud: extern "C" fn(*mut c_void, Handle) -> i32,
}

/// The host table is read only up to `invoke_native` unless the host is ABI 1.4 or newer.
const HOST_MIN_SIZE: usize = std::mem::offset_of!(HostApi, invoke_interface);

/// `vise_draw_api_v1`, passed to HUD callbacks (ABI 1.4).
#[repr(C)]
struct DrawApi {
    size: u32,
    ctx: *mut c_void,
    viewport_width: f32,
    viewport_height: f32,
    draw_rect: extern "C" fn(*mut c_void, f32, f32, f32, f32, f32, f32, f32, f32, f32),
    draw_rect_outline: *const c_void,
    draw_line: *const c_void,
    draw_text: extern "C" fn(*mut c_void, f32, f32, StrView, f32, f32, f32, f32, f32, i32),
    measure_text: extern "C" fn(*mut c_void, StrView, f32, *mut f32, *mut f32),
}

type EventFn = extern "C" fn(user: *mut c_void, name: StrView, payload: StrView);

type HudFn = extern "C" fn(user: *mut c_void, draw: *const DrawApi);

#[repr(C)]
pub struct PluginInfo {
    size: u32,
    abi_major: u16,
    abi_minor: u16,
    name: StrView,
    version: StrView,
    author: StrView,
}

const LOG_INFO: i32 = 2;
const LOG_WARN: i32 = 3;
const LOG_ERROR: i32 = 4;

// Verified natives (VISE's docs, natives-verified).
const PLAYER_PED_ID: u64 = 0x6471F11FF69D8A77; // ->h
const GET_ENTITY_COORDS: u64 = 0x6C660BB25792A0F9; // h,b->v3
const IS_SCREEN_FADED_IN: u64 = 0x0430B50DC8065BD9; // ->b

// ---------------------------------------------------------------------------------------------
// Win32

type HModule = *mut c_void;

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleFileNameW(module: HModule, buf: *mut u16, len: u32) -> u32;
    fn GetCommandLineW() -> *const u16;
    fn GetEnvironmentStringsW() -> *mut u16;
    fn FreeEnvironmentStringsW(block: *mut u16) -> i32;
    fn GetCurrentDirectoryW(len: u32, buf: *mut u16) -> u32;
    fn GetModuleHandleW(name: *const u16) -> HModule;
    fn GetProcAddress(module: HModule, name: *const c_char) -> *mut c_void;
    fn QueryPerformanceCounter(out: *mut i64) -> i32;
    fn QueryPerformanceFrequency(out: *mut i64) -> i32;
    fn GetCurrentProcessId() -> u32;
}

#[repr(C)]
#[derive(Default)]
struct KeyInput {
    kind: u32, // 1: keyboard
    align: u32,
    vk: u16,
    scan: u16,
    flags: u32,
    time: u32,
    align2: u32,
    extra: usize,
    rest: [u32; 2], // the union is as large as its mouse part
}

#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
    fn SendInput(count: u32, inputs: *const KeyInput, size: i32) -> u32;
}

/// The key that stands for A at the nth press, virtual key << 16 | scan code: Space in most builds. If ten don't get
/// past the menus, Shift and Enter take turns with it (Tequila has A on Shift).
fn menu_key(nth: usize) -> u32 {
    const KEYS: [u32; 3] = [0x20_0039, 0xA0_002A, 0x0D_001C];
    if nth < 10 { KEYS[0] } else { KEYS[nth % 3] }
}

/// Whether this process has the window in front: a key goes there, whoever it was meant for.
fn in_front() -> bool {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        pid == GetCurrentProcessId()
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn from_wide_z(mut p: *const u16) -> String {
    let start = p;
    let mut n = 0usize;
    while *p != 0 {
        p = p.add(1);
        n += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(start, n))
}

fn qpc() -> i64 {
    let mut v = 0i64;
    unsafe { QueryPerformanceCounter(&mut v) };
    v
}

/// What `qpc` counts in a second.
fn qpc_frequency() -> i64 {
    let mut v = 1i64;
    unsafe { QueryPerformanceFrequency(&mut v) };
    v
}

fn exe_path() -> PathBuf {
    let mut buf = vec![0u16; 32768];
    let n = unsafe { GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
    PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]))
}

fn current_dir() -> String {
    let mut buf = vec![0u16; 32768];
    let n = unsafe { GetCurrentDirectoryW(buf.len() as u32, buf.as_mut_ptr()) };
    String::from_utf16_lossy(&buf[..n as usize])
}

/// What a launch record keeps: Windows' own variables, those of graphics and input layers, and the runner's (they
/// share a prefix with `<P>_DATA_DIR` or `<P>_GAME_DIR`). Never anything else, such as tokens or API keys.
/// The engine applies the same rule to older records (m0/builds.py, clean_env).
fn keep_env(vars: Vec<(String, String)>) -> Vec<(String, String)> {
    const SYSTEM: &[&str] = &[
        "ALLUSERSPROFILE", "APPDATA", "COMPUTERNAME", "COMSPEC", "COMMONPROGRAMFILES", "COMMONPROGRAMFILES(X86)",
        "COMMONPROGRAMW6432", "DRIVERDATA", "HOMEDRIVE", "HOMEPATH", "LOCALAPPDATA", "LOGONSERVER",
        "NUMBER_OF_PROCESSORS", "OS", "PATH", "PATHEXT", "PROCESSOR_ARCHITECTURE", "PROCESSOR_ARCHITEW6432",
        "PROCESSOR_IDENTIFIER", "PROCESSOR_LEVEL", "PROCESSOR_REVISION", "PROGRAMDATA", "PROGRAMFILES",
        "PROGRAMFILES(X86)", "PROGRAMW6432", "PSMODULEPATH", "PUBLIC", "SESSIONNAME", "SYSTEMDRIVE", "SYSTEMROOT",
        "TEMP", "TMP", "USERDOMAIN", "USERDOMAIN_ROAMINGPROFILE", "USERNAME", "USERPROFILE", "WINDIR",
    ];
    let mut prefixes: Vec<String> = ["VK_", "VKD3D_", "DXVK_", "SDL_"].map(String::from).to_vec();
    for (k, _) in &vars {
        let k = k.to_uppercase();
        match k.strip_suffix("_DATA_DIR").or_else(|| k.strip_suffix("_GAME_DIR")) {
            Some(p) if !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => prefixes.push(format!("{p}_")),
            _ => {}
        }
    }
    vars.into_iter()
        .filter(|(k, _)| {
            let k = k.to_uppercase();
            SYSTEM.contains(&k.as_str()) || prefixes.iter().any(|p| k.starts_with(p.as_str()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{keep_env, menu_key, script_storage, Frames};
    use std::sync::atomic::{AtomicI64, AtomicU64};

    #[test]
    fn every_frame_is_written_once() {
        let f = Frames { at: [const { AtomicI64::new(0) }; Frames::LEN], shown: AtomicU64::new(0) };
        (1..=3).for_each(|q| f.add(q));
        assert_eq!(f.since(0), ("1\n2\n3\n".into(), 3));
        assert_eq!(f.since(3), (String::new(), 3));
        (4..=Frames::LEN as i64 + 5).for_each(|q| f.add(q)); // more than it holds: the oldest are missing, none is wrong
        let (text, end) = f.since(3);
        assert_eq!((text.lines().next(), text.lines().count(), end), (Some("6"), Frames::LEN, Frames::LEN as u64 + 5));
    }

    #[test]
    fn other_keys_are_tried_only_after_space() {
        assert!((0..10).all(|n| menu_key(n) == menu_key(0)));
        let later: std::collections::HashSet<u32> = (10..13).map(menu_key).collect();
        assert_eq!(later.len(), 3);
    }

    #[test]
    fn the_scripts_are_beside_the_runner_also_for_a_native_build() {
        let runner = std::env::temp_dir().join(format!("vibench-agent-{}", std::process::id()));
        let native = runner.join("native");
        std::fs::create_dir_all(runner.join("scripts")).unwrap();
        std::fs::create_dir_all(&native).unwrap();
        std::fs::write(runner.join("scripts").join("vibench_m0.luau"), "").unwrap();
        let (a, b) = (script_storage(&runner), script_storage(&native));
        std::fs::remove_dir_all(&runner).unwrap();
        assert_eq!(a, runner.join("scripts").join(".data").join("vibench_m0.json"));
        assert_eq!(a, b);
    }

    #[test]
    fn records_keep_the_runner_and_windows_only() {
        let names = [
            "Path", "SystemRoot", "ProgramFiles(x86)", "DARNER_GAME_DIR", "DARNER_HW_RT", "VKD3D_CONFIG", "SOME_ENGINE_DATA_DIR", "SOME_ENGINE_RT",
            "GITHUB_TOKEN", "MY_API_KEY", "CLAUDE_CODE_X", "_DATA_DIR", "SOME_KEY",
        ];
        let kept = keep_env(names.iter().map(|n| (n.to_string(), "x".to_string())).collect());
        let kept: Vec<&str> = kept.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(kept, &names[..8]);
    }
}

fn environment() -> Vec<(String, String)> {
    let mut out = Vec::new();
    unsafe {
        let block = GetEnvironmentStringsW();
        if block.is_null() {
            return out;
        }
        let mut p = block as *const u16;
        loop {
            let entry = from_wide_z(p);
            if entry.is_empty() {
                break;
            }
            p = p.add(entry.encode_utf16().count() + 1);
            // "=C:=C:\..." entries are per-drive working folders, not variables.
            if entry.starts_with('=') {
                continue;
            }
            if let Some((k, v)) = entry.split_once('=') {
                out.push((k.to_owned(), v.to_owned()));
            }
        }
        FreeEnvironmentStringsW(block);
    }
    out
}

unsafe fn proc_addr(module: HModule, name: &[u8]) -> *mut c_void {
    GetProcAddress(module, name.as_ptr() as *const c_char)
}

// ---------------------------------------------------------------------------------------------
// Small JSON writer (no dependencies) and atomic file writes.

fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    // a reader (the engine, a virus scanner) can have the old file open for a moment
    for _ in 0..20 {
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(25));
    }
    fs::rename(&tmp, path)
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------
// Host access

static HOST: AtomicUsize = AtomicUsize::new(0);

fn host() -> Option<&'static HostApi> {
    let p = HOST.load(SeqCst) as *const HostApi;
    unsafe { p.as_ref() }
}

fn log(level: i32, msg: &str) {
    if let Some(h) = host() {
        let msg = format!("vibench: {msg}");
        (h.log)(h.ctx, level, StrView { data: msg.as_ptr(), len: msg.len() });
    }
}

/// Calls a native on the script thread (only from the tick callback).
fn native(hash: u64, args: &[u64]) -> Option<[u64; 4]> {
    let h = host()?;
    let mut c = NativeCtx {
        size: std::mem::size_of::<NativeCtx>() as u32,
        arg_count: args.len() as u32,
        return_count: 0,
        flags: 0,
        args: [0; 32],
        returns: [0; 4],
    };
    c.args[..args.len()].copy_from_slice(args);
    ((h.invoke_native)(h.ctx, hash, &mut c) == 0).then_some(c.returns)
}

// ---------------------------------------------------------------------------------------------
// 1. Launch record

fn record_launch() -> Result<PathBuf, String> {
    let exe = exe_path();
    let dir = exe.parent().ok_or("exe has no folder")?.join("vi-bench");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stem = exe.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "runner".into());
    let path = dir.join(format!("launch-{stem}.json"));

    let mut j = String::from("{\n  \"schema\": \"vi-bench.launch/1\",\n  \"exe\": ");
    json_str(&mut j, &exe.to_string_lossy());
    j.push_str(",\n  \"command_line\": ");
    json_str(&mut j, &unsafe { from_wide_z(GetCommandLineW()) });
    j.push_str(",\n  \"cwd\": ");
    json_str(&mut j, &current_dir());
    let _ = write!(j, ",\n  \"pid\": {},\n  \"recorded_unix\": {},\n  \"env\": {{", unsafe { GetCurrentProcessId() }, unix_now());
    for (i, (k, v)) in keep_env(environment()).iter().enumerate() {
        j.push_str(if i == 0 { "\n    " } else { ",\n    " });
        json_str(&mut j, k);
        j.push_str(": ");
        json_str(&mut j, v);
    }
    j.push_str("\n  }\n}\n");
    write_atomic(&path, &j).map_err(|e| e.to_string())?;
    Ok(path)
}

// ---------------------------------------------------------------------------------------------
// 2. Virtual gamepad

const SDL_INIT_GAMEPAD: u32 = 0x2000;
const SDL_BUTTON_SOUTH: i32 = 0; // Xbox A
const XINPUT_A: u16 = 0x1000;

#[repr(C)]
struct SdlVirtualJoystickDesc {
    version: u32,
    kind: u16,
    padding: u16,
    vendor_id: u16,
    product_id: u16,
    naxes: u16,
    nbuttons: u16,
    nballs: u16,
    nhats: u16,
    ntouchpads: u16,
    nsensors: u16,
    padding2: [u16; 2],
    button_mask: u32,
    axis_mask: u32,
    name: *const c_char,
    touchpads: *const c_void,
    sensors: *const c_void,
    userdata: *mut c_void,
    update: *const c_void,
    set_player_index: *const c_void,
    rumble: Option<extern "C" fn(*mut c_void, u16, u16) -> bool>,
    rumble_triggers: *const c_void,
    set_led: *const c_void,
    send_effect: *const c_void,
    set_sensors_enabled: *const c_void,
    cleanup: *const c_void,
}
const _: () = assert!(std::mem::size_of::<SdlVirtualJoystickDesc>() == 136);

extern "C" fn noop_rumble(_: *mut c_void, _: u16, _: u16) -> bool {
    true
}

#[repr(C)]
#[derive(Default)]
struct XInputGamepad {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
}

enum Pad {
    Sdl {
        id: u32,
        joy: *mut c_void,
        set_button: extern "C" fn(*mut c_void, i32, bool) -> bool,
        set_axis: extern "C" fn(*mut c_void, i32, i16) -> bool,
        detach: extern "C" fn(u32) -> bool,
        close: extern "C" fn(*mut c_void),
    },
    XInput {
        set: extern "C" fn(*const XInputGamepad, i32),
    },
    /// The space bar, for games that give a plugin no gamepad to press on: "accept" in the game's menus.
    Keyboard,
}

unsafe impl Send for Pad {}

impl Pad {
    fn name(&self) -> &'static str {
        match self {
            Pad::Sdl { .. } => "sdl3",
            Pad::XInput { .. } => "xinput",
            Pad::Keyboard => "keyboard",
        }
    }

    /// SDL3 when the runner has it loaded with its gamepad subsystem started.
    fn try_sdl() -> Option<Pad> {
        unsafe {
            let m = GetModuleHandleW(wide("SDL3.dll").as_ptr());
            if m.is_null() {
                return None;
            }
            let was_init = proc_addr(m, b"SDL_WasInit\0");
            let attach = proc_addr(m, b"SDL_AttachVirtualJoystick\0");
            let open = proc_addr(m, b"SDL_OpenJoystick\0");
            let set_button = proc_addr(m, b"SDL_SetJoystickVirtualButton\0");
            let set_axis = proc_addr(m, b"SDL_SetJoystickVirtualAxis\0");
            let detach = proc_addr(m, b"SDL_DetachVirtualJoystick\0");
            let close = proc_addr(m, b"SDL_CloseJoystick\0");
            if [was_init, attach, open, set_button, set_axis, detach, close].iter().any(|p| p.is_null()) {
                return None;
            }
            let was_init: extern "C" fn(u32) -> u32 = std::mem::transmute(was_init);
            if was_init(SDL_INIT_GAMEPAD) & SDL_INIT_GAMEPAD == 0 {
                return None;
            }
            let attach: extern "C" fn(*const SdlVirtualJoystickDesc) -> u32 = std::mem::transmute(attach);
            let open: extern "C" fn(u32) -> *mut c_void = std::mem::transmute(open);
            let desc = SdlVirtualJoystickDesc {
                version: std::mem::size_of::<SdlVirtualJoystickDesc>() as u32,
                kind: 1, // SDL_JOYSTICK_TYPE_GAMEPAD
                padding: 0,
                vendor_id: 0x045E,
                product_id: 0x028E,
                naxes: 6,
                nbuttons: 15,
                nballs: 0,
                nhats: 0,
                ntouchpads: 0,
                nsensors: 0,
                padding2: [0; 2],
                button_mask: 0,
                axis_mask: 0,
                name: c"vi-bench virtual pad".as_ptr(),
                touchpads: std::ptr::null(),
                sensors: std::ptr::null(),
                userdata: std::ptr::null_mut(),
                update: std::ptr::null(),
                set_player_index: std::ptr::null(),
                rumble: Some(noop_rumble),
                rumble_triggers: std::ptr::null(),
                set_led: std::ptr::null(),
                send_effect: std::ptr::null(),
                set_sensors_enabled: std::ptr::null(),
                cleanup: std::ptr::null(),
            };
            let id = attach(&desc);
            if id == 0 {
                return None;
            }
            let detach: extern "C" fn(u32) -> bool = std::mem::transmute(detach);
            let joy = open(id);
            if joy.is_null() {
                detach(id);
                return None;
            }
            Some(Pad::Sdl {
                id,
                joy,
                set_button: std::mem::transmute::<*mut c_void, extern "C" fn(*mut c_void, i32, bool) -> bool>(set_button),
                set_axis: std::mem::transmute::<*mut c_void, extern "C" fn(*mut c_void, i32, i16) -> bool>(set_axis),
                detach,
                close: std::mem::transmute::<*mut c_void, extern "C" fn(*mut c_void)>(close),
            })
        }
    }

    /// VISE's XInput proxy (`xinput1_4.dll` beside the runner) feeds slot 0.
    fn try_xinput() -> Option<Pad> {
        if let Some(set) = host::virtual_pad() {
            return Some(Pad::XInput { set });
        }
        unsafe {
            let m = GetModuleHandleW(wide("xinput1_4.dll").as_ptr());
            if m.is_null() {
                return None;
            }
            let set = proc_addr(m, b"vise_xinput_set_virtual_pad\0");
            (!set.is_null()).then(|| Pad::XInput { set: std::mem::transmute::<*mut c_void, extern "C" fn(*const XInputGamepad, i32)>(set) })
        }
    }

    fn button_a(&self, down: bool) {
        match self {
            Pad::Sdl { joy, set_button, .. } => {
                set_button(*joy, SDL_BUTTON_SOUTH, down);
            }
            Pad::XInput { set } => {
                let pad = XInputGamepad { buttons: if down { XINPUT_A } else { 0 }, ..Default::default() };
                set(&pad, 1);
            }
            Pad::Keyboard => {
                static NTH: AtomicUsize = AtomicUsize::new(0);
                static HELD: AtomicU32 = AtomicU32::new(0); // the key's codes; let go only what was pressed, wherever the window is by then
                let codes = if !down {
                    HELD.swap(0, SeqCst)
                } else if in_front() {
                    menu_key(NTH.fetch_add(1, SeqCst))
                } else {
                    0
                };
                if codes != 0 {
                    if down {
                        HELD.store(codes, SeqCst);
                    }
                    let key = KeyInput { kind: 1, vk: (codes >> 16) as u16, scan: codes as u16, flags: if down { 0 } else { 2 }, ..Default::default() };
                    unsafe { SendInput(1, &key, std::mem::size_of::<KeyInput>() as i32) };
                }
            }
        }
    }

    /// Right stick X, -1..1 (0 hands it back). SDL axis 2; XInput's rx.
    fn right_x(&self, v: f32) {
        let raw = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
        match self {
            Pad::Sdl { joy, set_axis, .. } => {
                set_axis(*joy, 2, raw);
            }
            Pad::XInput { set } => {
                let pad = XInputGamepad { rx: raw, ..Default::default() };
                set(&pad, 1);
            }
            Pad::Keyboard => {}
        }
    }

    fn remove(self) {
        match self {
            Pad::Sdl { id, joy, detach, close, .. } => {
                close(joy);
                detach(id);
            }
            Pad::XInput { set } => set(&XInputGamepad::default(), 0),
            Pad::Keyboard => {}
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Session agent

const STARTING: u32 = 0;
const PRESSING: u32 = 1;
const WORLD_READY: u32 = 2;
const GAVE_UP: u32 = 3;

static STATE: AtomicU32 = AtomicU32::new(STARTING);
static PRESSES: AtomicU64 = AtomicU64::new(0);
static TICKS: AtomicU64 = AtomicU64::new(0);
static STOP: AtomicBool = AtomicBool::new(false);
static THREADS: Mutex<Vec<thread::JoinHandle<()>>> = Mutex::new(Vec::new());
static PAD_NAME: Mutex<&'static str> = Mutex::new("none");
static TICK_HANDLE: Mutex<Option<Handle>> = Mutex::new(None);

struct Session {
    dir: PathBuf,
    started: Instant,
    interval: Duration,
    timeout: Duration,
    stable: Duration,
    /// When the player was first seen in the world in the current unbroken stretch.
    ready_since: Option<Instant>,
    last_check: Option<Instant>,
    world: Option<(f32, f32, f32)>,
    world_ready_qpc: Option<i64>,
    note: String,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn env_num(name: &str, default: f64) -> f64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

fn state_name(s: u32) -> &'static str {
    match s {
        STARTING => "starting",
        PRESSING => "pressing",
        WORLD_READY => "world_ready",
        _ => "gave_up",
    }
}

fn write_status(s: &Session) {
    let st = STATE.load(SeqCst);
    let mut j = String::from("{\"schema\": \"vi-bench.agent/1\", \"state\": ");
    json_str(&mut j, state_name(st));
    let _ = write!(
        j,
        ", \"pid\": {}, \"qpc\": {}, \"elapsed_s\": {:.1}, \"presses\": {}, \"ticks\": {}, \"pad\": ",
        unsafe { GetCurrentProcessId() },
        qpc(),
        s.started.elapsed().as_secs_f64(),
        PRESSES.load(SeqCst),
        TICKS.load(SeqCst)
    );
    json_str(&mut j, PAD_NAME.lock().map(|p| *p).unwrap_or("?"));
    match s.world_ready_qpc {
        Some(q) => {
            let _ = write!(j, ", \"world_ready_qpc\": {q}");
        }
        None => j.push_str(", \"world_ready_qpc\": null"),
    }
    match s.world {
        Some((x, y, z)) => {
            let _ = write!(j, ", \"player\": [{x:.2}, {y:.2}, {z:.2}]");
        }
        None => j.push_str(", \"player\": null"),
    }
    j.push_str(", \"note\": ");
    json_str(&mut j, &s.note);
    j.push_str("}\n");
    let _ = write_atomic(&s.dir.join("agent.json"), &j);
}

fn with_session(f: impl FnOnce(&mut Session)) {
    if let Ok(mut g) = SESSION.lock() {
        if let Some(s) = g.as_mut() {
            f(s);
        }
    }
}

fn set_state(st: u32, note: &str) {
    STATE.store(st, SeqCst);
    with_session(|s| {
        s.note = note.to_owned();
        write_status(s);
    });
    log(LOG_INFO, &format!("{} ({note})", state_name(st)));
}

/// The pressing thread: finds a pad, presses A at the interval until the world is ready or time runs out.
fn press_loop() {
    let (interval, timeout, started) = {
        let g = SESSION.lock().unwrap();
        let s = g.as_ref().unwrap();
        (s.interval, s.timeout, s.started)
    };
    let mut pad: Option<Pad> = None;
    let mut last_try = Instant::now() - Duration::from_secs(10);
    let mut last_press = Instant::now();
    // Prefer SDL3: give the runner up to 30 s to start it before using the XInput proxy.
    let sdl_grace = Duration::from_secs(30);
    let wanted = std::env::var("VIBENCH_PAD").unwrap_or_default().to_ascii_lowercase();
    // No pad to be had by then: a build that takes none, so the keyboard it is.
    let no_pad = Duration::from_secs(45);

    let keep_awake = Duration::from_secs_f64(env_num("VIBENCH_KEEPAWAKE_S", 15.0).max(0.0));
    let mut last_nudge = Instant::now();
    let mut nudge_dir = 1.0f32;
    while !STOP.load(SeqCst) {
        let st = STATE.load(SeqCst);
        if st == GAVE_UP {
            break;
        }
        if st == WORLD_READY {
            // The title's idle camera (black bars, drifting view) starts after some time without
            // input. A short right-stick tap resets that timer; the script camera does not follow
            // the stick, so a measured view is not moved. VIBENCH_KEEPAWAKE_S=0 turns it off.
            if keep_awake.is_zero() {
                break;
            }
            if let Some(p) = &pad {
                if last_nudge.elapsed() >= keep_awake {
                    last_nudge = Instant::now();
                    p.right_x(0.25 * nudge_dir);
                    thread::sleep(Duration::from_millis(120));
                    p.right_x(0.0);
                    nudge_dir = -nudge_dir;
                }
            }
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        if started.elapsed() > timeout {
            set_state(GAVE_UP, "press time-out: the player never reached the world");
            break;
        }
        if pad.is_none() && last_try.elapsed() >= Duration::from_millis(500) {
            last_try = Instant::now();
            pad = match wanted.as_str() {
                "keyboard" => Some(Pad::Keyboard),
                "xinput" => Pad::try_xinput(),
                _ => Pad::try_sdl().or_else(|| if started.elapsed() > sdl_grace { Pad::try_xinput() } else { None }),
            }
            .or_else(|| (started.elapsed() > no_pad).then_some(Pad::Keyboard));
            if let Some(p) = &pad {
                *PAD_NAME.lock().unwrap() = p.name();
                set_state(PRESSING, &format!("virtual pad on {}", p.name()));
                last_press = Instant::now();
            }
        }
        if let Some(p) = &pad {
            if last_press.elapsed() >= interval && (!matches!(p, Pad::Keyboard) || in_front()) {
                last_press = Instant::now();
                p.button_a(true);
                thread::sleep(Duration::from_millis(120));
                p.button_a(false);
                let n = PRESSES.fetch_add(1, SeqCst) + 1;
                if n.is_multiple_of(10) {
                    with_session(|s| write_status(s));
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
    if let Some(p) = pad {
        p.button_a(false);
        p.remove();
    }
    with_session(|s| write_status(s));
}

/// Tells the scene script, about once a second, that vi-bench started this game: without it the script accepts no
/// key and no token, because the game may be the player's own. Only ever called in a session. Needs ABI 1.3.
fn announce_session() {
    static LAST_MS: AtomicU64 = AtomicU64::new(0);
    let now = t0_ms().max(1);
    let last = LAST_MS.load(SeqCst);
    if last != 0 && now.saturating_sub(last) < 1000 {
        return;
    }
    LAST_MS.store(now, SeqCst);
    if let Some(h) = host().filter(|h| h.abi_minor >= 3 && h.size as usize >= std::mem::offset_of!(HostApi, register_script)) {
        (h.emit_event)(h.ctx, StrView::of("vibench.session"), StrView::of("{}"), 1 /* deferred */);
    }
}

/// The script-thread tick: watches for the player in the world.
extern "C" fn on_tick(_user: *mut c_void, _dt: f64) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        TICKS.fetch_add(1, SeqCst);
        announce_session();
        if STATE.load(SeqCst) >= WORLD_READY {
            return;
        }
        let mut became_ready = false;
        with_session(|s| {
            let now = Instant::now();
            if s.last_check.is_some_and(|t| now - t < Duration::from_millis(250)) {
                return;
            }
            s.last_check = Some(now);
            let in_world = (|| {
                let ped = native(PLAYER_PED_ID, &[])?;
                if ped[0] == 0 && ped[1] == 0 {
                    return None;
                }
                let c = native(GET_ENTITY_COORDS, &[ped[0], ped[1], 1])?;
                let (x, y, z) = (
                    f32::from_bits(c[0] as u32),
                    f32::from_bits((c[0] >> 32) as u32),
                    f32::from_bits(c[1] as u32),
                );
                // A placeholder player sits at (0, 0) before the world loads.
                if !(x.is_finite() && y.is_finite()) || (x.abs() < 1.0 && y.abs() < 1.0) {
                    return None;
                }
                let faded_in = native(IS_SCREEN_FADED_IN, &[]).map(|r| r[0] & 0xff != 0).unwrap_or(true);
                faded_in.then_some((x, y, z))
            })();
            match in_world {
                Some(p) => {
                    s.world = Some(p);
                    let since = *s.ready_since.get_or_insert(now);
                    if now - since >= s.stable {
                        s.world_ready_qpc = Some(qpc());
                        became_ready = true;
                    }
                }
                None => s.ready_since = None,
            }
        });
        if became_ready {
            set_state(WORLD_READY, "player in the world with the screen faded in");
        }
    }));
}

fn start_session(dir: PathBuf) {
    let _ = fs::create_dir_all(&dir);
    let s = Session {
        dir,
        started: Instant::now(),
        interval: Duration::from_millis(env_num("VIBENCH_PRESS_INTERVAL_MS", 1500.0).max(300.0) as u64),
        timeout: Duration::from_secs_f64(env_num("VIBENCH_PRESS_TIMEOUT_S", 1800.0).max(30.0)),
        stable: Duration::from_secs_f64(env_num("VIBENCH_WORLD_STABLE_S", 3.0).max(0.5)),
        ready_since: None,
        last_check: None,
        world: None,
        world_ready_qpc: None,
        note: "waiting for a gamepad API".into(),
    };
    write_status(&s);
    *SESSION.lock().unwrap() = Some(s);

    if let Some(h) = host() {
        start_overlay(h);
        let mut handle = Handle::default();
        if (h.register_tick)(h.ctx, on_tick, std::ptr::null_mut(), &mut handle) == 0 {
            *TICK_HANDLE.lock().unwrap() = Some(handle);
        } else {
            log(LOG_WARN, "could not register a tick: world detection unavailable");
        }
    }
    let started = thread::Builder::new().name("vibench-press".into()).spawn(|| {
        if catch_unwind(press_loop).is_err() {
            set_state(GAVE_UP, "internal error in the pressing thread");
        }
    });
    THREADS.lock().unwrap().extend(started);
}

// ---------------------------------------------------------------------------------------------
// Overlay: what the benchmark is doing, for whoever watches the screen (ABI 1.4 HUD callback).
// This panel covers what happens before the scene script runs (start, menus, shader compile, settle)
// and after it (closing). While the scene script draws its own checklist (it sends "vibench.hud"
// about once a second) this panel stays hidden. The plugin sends the scene script the screen size
// ("vibench.viewport"), which Luau cannot read itself. Nothing is drawn with VIBENCH_OVERLAY=off.

struct OverlayText {
    lines: Vec<(String, [f32; 3])>,
}

static OVERLAY: Mutex<Option<OverlayText>> = Mutex::new(None);
static HUD_HANDLE: Mutex<Option<Handle>> = Mutex::new(None);
static EVENT_HANDLE: Mutex<Option<Handle>> = Mutex::new(None);
static VIEW_W: AtomicU32 = AtomicU32::new(0);
static VIEW_H: AtomicU32 = AtomicU32::new(0);
/// Milliseconds since T0 at the scene script's last "vibench.hud"; 0 = never.
static SCRIPT_HUD_MS: AtomicU64 = AtomicU64::new(0);
static T0: Mutex<Option<Instant>> = Mutex::new(None);

fn t0_ms() -> u64 {
    let mut g = T0.lock().unwrap();
    g.get_or_insert_with(Instant::now).elapsed().as_millis() as u64
}

/// A string or number field of the first object in `text` that has `key`.
fn json_field(text: &str, key: &str) -> Option<String> {
    let at = text.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start();
    if let Some(r) = rest.strip_prefix('"') {
        return Some(r[..r.find('"')?].to_owned());
    }
    let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(rest.len());
    (end > 0).then(|| rest[..end].to_owned())
}

/// The body of the storage file's top-level "marker" object (the newest marker; the "markers"
/// list holds older ones, so the key is matched with its closing quote and colon).
fn latest_marker(text: &str) -> Option<&str> {
    let at = text.find("\"marker\":")? + "\"marker\":".len();
    let body = text[at..].trim_start().strip_prefix('{')?;
    Some(&body[..body.find('}')?])
}

fn mmss(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}", s / 60, s % 60)
}

extern "C" fn on_event(_user: *mut c_void, _name: StrView, _payload: StrView) {
    let _ = catch_unwind(|| SCRIPT_HUD_MS.store(t0_ms().max(1), SeqCst));
}

const WHITE: [f32; 3] = [1.0, 1.0, 1.0];
const GOLD: [f32; 3] = [1.0, 0.82, 0.3];
const GREEN: [f32; 3] = [0.55, 0.9, 0.55];
const GREY: [f32; 3] = [0.65, 0.65, 0.65];
const RED: [f32; 3] = [1.0, 0.45, 0.4];

/// The scene script's storage. In a native build the game's program is one folder below the runner, where the scripts are.
fn script_storage(exe_dir: &Path) -> PathBuf {
    let runner = [Some(exe_dir), exe_dir.parent()].into_iter().flatten().find(|d| d.join("scripts").join("vibench_m0.luau").is_file());
    runner.unwrap_or(exe_dir).join("scripts").join(".data").join("vibench_m0.json")
}

/// Rebuilds the overlay text four times a second and sends the screen size to the scene script.
fn overlay_loop(label: String) {
    let storage = exe_path().parent().map(script_storage);
    let settle_s: u64 = std::env::var("VIBENCH_SETTLE_S").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
    let started = Instant::now();
    let mut world_at: Option<Instant> = None;
    let mut base_seq: Option<u64> = None;
    let mut last_emit = Instant::now() - Duration::from_secs(10);
    let spin = ["|", "/", "-", "\\"];
    let mut n = 0usize;
    let mut cached = String::new();
    let mut frames = SESSION.lock().ok().and_then(|g| fs::File::create(g.as_ref()?.dir.join("frames.txt")).ok());
    let mut read = 0;
    while !STOP.load(SeqCst) {
        n += 1;
        if let Some(f) = &mut frames {
            let (new, end) = FRAMES.since(read);
            read = end;
            let _ = f.write_all(new.as_bytes());
        }
        let sp = spin[n % 4];
        if last_emit.elapsed() >= Duration::from_secs(1) {
            let (w, h) = (VIEW_W.load(SeqCst), VIEW_H.load(SeqCst));
            if w > 0 && h > 0 {
                if let Some(hst) = host() {
                    let esc: String = label.chars().filter(|c| !c.is_control()).collect::<String>().replace('\\', "\\\\").replace('"', "\\\"");
                    let payload = format!("{{\"w\":{w},\"h\":{h},\"label\":\"{esc}\"}}");
                    let name = "vibench.viewport";
                    (hst.emit_event)(hst.ctx, StrView { data: name.as_ptr(), len: name.len() },
                        StrView { data: payload.as_ptr(), len: payload.len() }, 1 /* deferred */);
                }
            }
            last_emit = Instant::now();
        }

        let st = STATE.load(SeqCst);
        let mut steps: Vec<(String, [f32; 3])> = Vec::new();
        let mut hide = false;
        let el = mmss(started.elapsed());
        match st {
            STARTING => {
                steps.push((format!("[>] Starting the game {sp}  {el}"), WHITE));
                steps.push(("[ ] Press through the menus (first start compiles shaders: minutes)".into(), GREY));
                steps.push(("[ ] Reach the world".into(), GREY));
                steps.push(("[ ] Scenes (the scene script shows its own checklist)".into(), GREY));
            }
            PRESSING => {
                steps.push(("[x] Game started".into(), GREEN));
                steps.push((format!("[>] Pressing A through the menus {sp}  {} presses, {el}", PRESSES.load(SeqCst)), WHITE));
                steps.push(("    a black or loading screen here is normal: shaders compile".into(), GREY));
                steps.push(("[ ] Reach the world".into(), GREY));
                steps.push(("[ ] Scenes (the scene script shows its own checklist)".into(), GREY));
            }
            GAVE_UP => {
                steps.push(("[!] Gave up: the player never reached the world".into(), RED));
            }
            _ => {
                let wa = *world_at.get_or_insert_with(Instant::now);
                let hud_ms = SCRIPT_HUD_MS.load(SeqCst);
                let script_drawing = hud_ms > 0 && t0_ms().saturating_sub(hud_ms) < 3000;
                // Read at most once a second: each read can make one of VISE's storage writes fail
                // (the scene script retries those, but fewer collisions is better).
                if n % 4 == 1 || cached.is_empty() {
                    cached = storage.as_ref().and_then(|p| fs::read_to_string(p).ok()).unwrap_or_default();
                }
                let m = latest_marker(&cached).unwrap_or("");
                let seq: u64 = json_field(m, "seq").and_then(|v| v.parse().ok()).unwrap_or(0);
                let base = *base_seq.get_or_insert(seq);
                let kind = if seq > base { json_field(m, "kind") } else { None };
                steps.push(("[x] Game started, menus passed".into(), GREEN));
                match kind.as_deref() {
                    None => {
                        let left = settle_s.saturating_sub(wa.elapsed().as_secs());
                        steps.push((format!("[>] In the world: settling {sp}  scenes start in about {left} s"), WHITE));
                        steps.push(("[ ] Scenes (the scene script shows its own checklist)".into(), GREY));
                    }
                    Some("done") => {
                        steps.push(("[x] Scenes measured".into(), GREEN));
                        steps.push((format!("[>] Closing the game {sp}"), WHITE));
                    }
                    Some("abort") => {
                        steps.push(("[!] Scenes stopped (Ctrl+F8)".into(), RED));
                        steps.push((format!("[>] Waiting for the benchmark to close the game {sp}"), WHITE));
                    }
                    Some(k) => {
                        hide = script_drawing;
                        let phase = json_field(m, "phase").unwrap_or_default();
                        let what = if k == "start" { "measuring" } else { "between phases" };
                        steps.push((format!("[>] Scenes running {sp}  {what}: {phase}"), WHITE));
                        steps.push(("    (the scene script's checklist is not showing)".into(), GREY));
                    }
                }
            }
        }
        let mut lines = vec![(label.clone(), GOLD)];
        lines.extend(steps);
        lines.push(("Hands off: don't touch keyboard, mouse or pad".into(), GOLD));
        if let Ok(mut o) = OVERLAY.lock() {
            *o = if hide { None } else { Some(OverlayText { lines }) };
        }
        thread::sleep(Duration::from_millis(250));
    }
}

// Frame times from inside the game: VISE calls the HUD once for every frame it shows. PresentMon's recording stays
// the better one (it has the GPU's times); this one needs no rights and no event trace.

/// The clock at each shown frame. Written by the render thread without ever waiting, emptied four times a second.
struct Frames {
    at: [AtomicI64; Frames::LEN],
    shown: AtomicU64,
}

impl Frames {
    const LEN: usize = 8192; // a minute at 130 fps: no pause of the writing thread loses a frame

    fn add(&self, qpc: i64) {
        let n = self.shown.load(SeqCst); // one thread shows the frames
        self.at[n as usize % Self::LEN].store(qpc, SeqCst);
        self.shown.store(n + 1, SeqCst);
    }

    /// The frames since `read`, a line each, and how far that is. Any that were written over are missing.
    fn since(&self, read: u64) -> (String, u64) {
        let end = self.shown.load(SeqCst);
        let mut out = String::new();
        for n in read.max(end.saturating_sub(Self::LEN as u64))..end {
            let _ = writeln!(out, "{}", self.at[n as usize % Self::LEN].load(SeqCst));
        }
        (out, end)
    }
}

static FRAMES: Frames = Frames { at: [const { AtomicI64::new(0) }; Frames::LEN], shown: AtomicU64::new(0) };

extern "C" fn on_hud(_user: *mut c_void, draw: *const DrawApi) {
    if !host::is_on() {
        FRAMES.add(qpc()); // as the host, each shown picture counts (panel.rs): this is called less often
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some(d) = (unsafe { draw.as_ref() }) else { return };
        if (d.size as usize) < std::mem::size_of::<DrawApi>() {
            return;
        }
        VIEW_W.store(d.viewport_width as u32, SeqCst);
        VIEW_H.store(d.viewport_height as u32, SeqCst);
        // Never block the render thread: skip a frame if the text is being rebuilt.
        let Ok(guard) = OVERLAY.try_lock() else { return };
        let Some(o) = guard.as_ref() else { return };
        // Readable from across the room: about 2.6 % of the screen height per line.
        let scale = (d.viewport_height / 1080.0).max(0.75) * 1.6;
        let (mut w, mut lh) = (0f32, 0f32);
        for (l, _) in &o.lines {
            let (mut tw, mut th) = (0f32, 0f32);
            (d.measure_text)(d.ctx, StrView { data: l.as_ptr(), len: l.len() }, scale, &mut tw, &mut th);
            w = w.max(tw);
            lh = lh.max(th);
        }
        lh *= 1.2;
        // Top right: runners put their own performance overlays top left.
        let pad = 12.0 * scale;
        let margin = d.viewport_height * 0.02;
        let (x, y) = ((d.viewport_width - w - pad * 2.0 - margin).max(0.0), margin);
        let h = lh * o.lines.len() as f32 + pad * 2.0;
        (d.draw_rect)(d.ctx, x, y, w + pad * 2.0, h, 0.0, 0.0, 0.0, 0.72, 8.0);
        for (i, (l, c)) in o.lines.iter().enumerate() {
            (d.draw_text)(d.ctx, x + pad, y + pad + lh * i as f32, StrView { data: l.as_ptr(), len: l.len() }, scale, c[0], c[1], c[2], 1.0, 0);
        }
    }));
}

fn start_overlay(h: &HostApi) {
    if std::env::var("VIBENCH_OVERLAY").map(|v| v.eq_ignore_ascii_case("off")).unwrap_or(false) {
        return;
    }
    if h.abi_minor < 4 || (h.size as usize) < std::mem::size_of::<HostApi>() {
        log(LOG_WARN, "VISE older than ABI 1.4: no overlay");
        return;
    }
    t0_ms();
    let mut handle = Handle::default();
    if (h.register_hud)(h.ctx, on_hud, std::ptr::null_mut(), &mut handle) != 0 {
        log(LOG_WARN, "could not register the overlay (overlay_draw capability missing?)");
        return;
    }
    *HUD_HANDLE.lock().unwrap() = Some(handle);
    let name = "vibench.hud";
    let mut ev = Handle::default();
    if (h.subscribe_event)(h.ctx, StrView { data: name.as_ptr(), len: name.len() }, on_event, std::ptr::null_mut(), &mut ev) != 0 {
        log(LOG_WARN, "could not subscribe to vibench.hud: the panel stays on during scenes");
    } else {
        *EVENT_HANDLE.lock().unwrap() = Some(ev);
    }
    let label = std::env::var("VIBENCH_LABEL").unwrap_or_else(|_| "vi-bench benchmark".into());
    let started = thread::Builder::new().name("vibench-overlay".into()).spawn(move || {
        let _ = catch_unwind(AssertUnwindSafe(|| overlay_loop(label)));
    });
    THREADS.lock().unwrap().extend(started);
}

// ---------------------------------------------------------------------------------------------
// Exports

#[no_mangle]
pub unsafe extern "C" fn vise_plugin_init(host_api: *const HostApi, info: *mut PluginInfo) -> i32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(h) = host_api.as_ref() else { return 1 };
        if h.abi_major != 1 || h.abi_minor < 1 || (h.size as usize) < HOST_MIN_SIZE {
            return 2; // VISE_ERR_ABI_MISMATCH
        }
        if let Some(info) = info.as_mut() {
            info.size = std::mem::size_of::<PluginInfo>() as u32;
            info.abi_major = 1;
            info.abi_minor = 1;
            info.name = StrView::of("vi-bench agent");
            info.version = StrView::of(env!("CARGO_PKG_VERSION"));
            info.author = StrView::of("vi-bench");
        }
        HOST.store(host_api as usize, SeqCst);

        match std::env::var_os("VIBENCH_SESSION") {
            Some(dir) if !dir.is_empty() => {
                log(LOG_INFO, &format!("benchmark session {}", PathBuf::from(&dir).display()));
                start_session(PathBuf::from(dir));
            }
            _ => match record_launch() {
                Ok(p) => log(LOG_INFO, &format!("launch recorded to {}", p.display())),
                Err(e) => log(LOG_WARN, &format!("launch not recorded: {e}")),
            },
        }
        0
    }))
    .unwrap_or(8) // VISE_ERR_INTERNAL
}

#[no_mangle]
pub unsafe extern "C" fn vise_plugin_shutdown(_host: *const HostApi) {
    let _ = catch_unwind(|| {
        STOP.store(true, SeqCst);
        if let (Some(h), Ok(mut t)) = (host(), TICK_HANDLE.lock()) {
            if let Some(handle) = t.take() {
                (h.unregister_tick)(h.ctx, handle);
            }
        }
        if let (Some(h), Ok(mut t)) = (host(), HUD_HANDLE.lock()) {
            if let Some(handle) = t.take() {
                (h.unregister_hud)(h.ctx, handle);
            }
        }
        if let (Some(h), Ok(mut t)) = (host(), EVENT_HANDLE.lock()) {
            if let (Some(handle), Some(unsubscribe)) = (t.take(), h.unsubscribe_event) {
                unsubscribe(h.ctx, handle);
            }
        }
        // The threads run this plugin's code and call the host: both must still be there while they do. They look at
        // STOP several times a second. Not joined: if Windows is unloading us, a thread can't end before we return.
        let threads = THREADS.lock().map(|mut t| std::mem::take(&mut *t)).unwrap_or_default();
        let until = Instant::now() + Duration::from_secs(2);
        while threads.iter().any(|t| !t.is_finished()) && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        HOST.store(0, SeqCst);
    });
}
