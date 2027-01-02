//! The panel on the game's screen where there is no VISE to draw it. The agent and the scene script say what is on it,
//! here it is painted a few times a second, and panel.cpp puts it on every picture the game shows.

use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::host::write_log as log;
use crate::{qpc, DrawApi, HudFn, StrView, FRAMES, LOG_INFO, LOG_WARN};

extern "C" {
    fn vibench_panel_start(frame: extern "C" fn(), why: *mut c_char, room: i32) -> i32;
    fn vibench_panel_ready(width: *mut u32, height: *mut u32, why: *mut c_char, room: i32) -> i32;
    fn vibench_panel_measure(text: *const u8, len: i32, size: i32, bold: i32, width: *mut f32);
    fn vibench_panel_begin() -> i32;
    fn vibench_panel_rect(x0: i32, y0: i32, x1: i32, y1: i32, colour: *const [f32; 4]);
    fn vibench_panel_text(x: i32, y: i32, text: *const u8, len: i32, size: i32, bold: i32, colour: *const [f32; 4]);
    fn vibench_panel_show(x: i32, y: i32, width: i32, height: i32);
}

/// How often the panel is painted.
pub const EVERY: Duration = Duration::from_millis(200);

#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    Rect { at: [f32; 4], colour: [f32; 4] },
    Text { x: f32, y: f32, text: String, size: i32, bold: bool, colour: [f32; 4] },
}

/// Whether the game's pictures can have a panel: the script is asked for one only then.
pub static READY: AtomicBool = AtomicBool::new(false);
/// What the script has drawn, and when.
static SCRIPT: Mutex<Option<(Instant, Vec<Draw>)>> = Mutex::new(None);

pub fn from_script(drawn: Vec<Draw>) {
    *SCRIPT.lock().unwrap() = Some((Instant::now(), drawn));
}

pub fn width(text: &str, size: i32, bold: bool) -> f32 {
    let mut w = 0.0;
    unsafe { vibench_panel_measure(text.as_ptr(), text.len() as i32, size, bold as i32, &mut w) };
    w
}

// The agent draws through VISE's table of functions.

const PLAIN: f32 = 13.0; // the size of VISE's own font

extern "C" fn c_rect(ctx: *mut c_void, x: f32, y: f32, w: f32, h: f32, r: f32, g: f32, b: f32, a: f32, _: f32) {
    unsafe { &mut *(ctx as *mut Vec<Draw>) }.push(Draw::Rect { at: [x, y, w, h], colour: [r, g, b, a] });
}

extern "C" fn c_text(ctx: *mut c_void, x: f32, y: f32, text: StrView, scale: f32, r: f32, g: f32, b: f32, a: f32, _: i32) {
    let text = unsafe { crate::host::text(text) };
    unsafe { &mut *(ctx as *mut Vec<Draw>) }.push(Draw::Text { x, y, text, size: (PLAIN * scale) as i32, bold: false, colour: [r, g, b, a] });
}

extern "C" fn c_measure(_: *mut c_void, text: StrView, scale: f32, w: *mut f32, h: *mut f32) {
    unsafe {
        *w = width(&crate::host::text(text), (PLAIN * scale) as i32, false);
        *h = PLAIN * scale;
    }
}

fn from_agent(hud: HudFn, width: u32, height: u32) -> Vec<Draw> {
    let mut drawn: Vec<Draw> = Vec::new();
    let api = DrawApi {
        size: std::mem::size_of::<DrawApi>() as u32,
        ctx: &mut drawn as *mut Vec<Draw> as *mut c_void,
        viewport_width: width as f32,
        viewport_height: height as f32,
        draw_rect: c_rect,
        draw_rect_outline: std::ptr::null(),
        draw_line: std::ptr::null(),
        draw_text: c_text,
        measure_text: c_measure,
    };
    hud(std::ptr::null_mut(), &api);
    drawn
}

/// Paints what was drawn, as far as its rectangles reach: the first one is the panel's background.
fn paint(drawn: &[Draw]) -> bool {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, 0f32, 0f32);
    for d in drawn {
        if let Draw::Rect { at: [x, y, w, h], .. } = d {
            (x0, y0, x1, y1) = (x0.min(x.floor()), y0.min(y.floor()), x1.max((x + w).ceil()), y1.max((y + h).ceil()));
        }
    }
    if x1 <= x0 || y1 <= y0 {
        unsafe { vibench_panel_show(0, 0, 0, 0) };
        return true;
    }
    if unsafe { vibench_panel_begin() } == 0 {
        return false;
    }
    for d in drawn {
        match d {
            Draw::Rect { at: [x, y, w, h], colour } => {
                let at = [x - x0, y - y0, x - x0 + w, y - y0 + h].map(|v| v.round() as i32);
                unsafe { vibench_panel_rect(at[0], at[1], at[2], at[3], colour) };
            }
            Draw::Text { x, y, text, size, bold, colour } => unsafe {
                vibench_panel_text((x - x0) as i32, (y - y0) as i32, text.as_ptr(), text.len() as i32, *size, *bold as i32, colour);
            },
        }
    }
    unsafe { vibench_panel_show(x0 as i32, y0 as i32, (x1 - x0) as i32, (y1 - y0) as i32) };
    true
}

extern "C" fn shown() {
    FRAMES.add(qpc());
}

/// The panel's side of the host's thread.
#[derive(Default)]
pub struct Panel {
    started: Option<bool>,
    painted: Option<Instant>,
    last: Vec<Draw>,
    said: String,
}

impl Panel {
    /// Every 50 ms from the game's first tick on. `hud` is the agent's.
    pub fn go_on(&mut self, hud: HudFn) {
        let mut why = [0 as c_char; 200];
        if !*self.started.get_or_insert_with(|| {
            let ok = unsafe { vibench_panel_start(shown, why.as_mut_ptr(), why.len() as i32) } != 0;
            match ok {
                true => log(LOG_INFO, "frame times come from inside the game too"),
                false => log(LOG_WARN, &format!("no panel, and no frame times from inside the game: {}", unsafe { CStr::from_ptr(why.as_ptr()) }.to_string_lossy())),
            }
            ok
        }) || self.painted.is_some_and(|t| t.elapsed() < EVERY) {
            return;
        }
        self.painted = Some(Instant::now());
        let (mut w, mut h) = (0, 0);
        let ready = unsafe { vibench_panel_ready(&mut w, &mut h, why.as_mut_ptr(), why.len() as i32) } != 0;
        if READY.swap(ready, SeqCst) != ready && ready {
            log(LOG_INFO, &format!("panel on the game's pictures of {w}x{h}"));
            self.last.clear();
        }
        let why = unsafe { CStr::from_ptr(why.as_ptr()) }.to_string_lossy();
        if !why.is_empty() && self.said != why {
            log(LOG_WARN, &format!("no panel: {why}"));
            self.said = why.into_owned();
        }
        if !ready {
            return;
        }
        let mut drawn = from_agent(hud, w, h);
        if let Some((_, s)) = SCRIPT.lock().unwrap().as_ref().filter(|(at, _)| at.elapsed() < Duration::from_secs(1)) {
            if !s.is_empty() {
                drawn = s.clone(); // one panel at a time: the script's says more
            }
        }
        if drawn != self.last && paint(&drawn) {
            self.last = drawn;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" {
        fn vibench_panel_test(show: i32, pixels: *mut u32, width: u32, height: u32) -> i32;
    }

    /// A swap chain of our own, as a game has one: the panel is on its picture, where it belongs, and only there.
    #[test]
    fn the_panel_is_on_the_picture() {
        extern "C" fn hud(_: *mut c_void, d: *const DrawApi) {
            let d = unsafe { &*d };
            (d.draw_rect)(d.ctx, 170.0, 20.0, 80.0, 40.0, 1.0, 0.0, 0.0, 1.0, 0.0);
            (d.draw_text)(d.ctx, 174.0, 22.0, StrView::of("WWW"), 2.0, 1.0, 1.0, 1.0, 1.0, 0);
        }
        let (w, h) = (256u32, 128u32);
        let mut pixels = vec![0u32; (w * h) as usize];
        assert_eq!(unsafe { vibench_panel_test(0, pixels.as_mut_ptr(), w, h) }, 0, "a swap chain");
        let mut panel = Panel::default();
        let before = FRAMES.shown.load(SeqCst);
        for _ in 0..12 {
            panel.go_on(hud);
            assert_eq!(unsafe { vibench_panel_test(1, pixels.as_mut_ptr(), w, h) }, 0, "a picture");
            std::thread::sleep(Duration::from_millis(60));
        }
        assert_eq!(panel.said, "");
        assert!(FRAMES.shown.load(SeqCst) >= before + 12);
        assert_eq!(unsafe { vibench_panel_test(2, pixels.as_mut_ptr(), w, h) }, 0, "reading it back");
        let at = |x: u32, y: u32| pixels[(y * w + x) as usize] & 0xFF_FFFF;
        assert_eq!((at(169, 30), at(171, 21), at(248, 58), at(250, 30), at(180, 61)), (0x80_0000, 0xFF, 0xFF, 0x80_0000, 0x80_0000));
        assert!((174..240).any(|x| at(x, 35) == 0xFF_FFFF), "the text");
    }
}
