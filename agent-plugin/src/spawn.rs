//! Putting people, cars and objects into the game for the synthetic scenes, as VISE's tracked spawns do it (MIT,
//! (c) 2026 letilav0): the game makes each one in a task of its own, and a strong reference keeps that task alive until
//! its result has been read. Only inside a tick.

use std::sync::Mutex;

use crate::game::{self, guarded, Results};
use crate::host::write_log;
use crate::LOG_ERROR;

const PIN: usize = 0x0381_A110; // void(u32 holder[4], task*)
const UNPIN: usize = 0x0205_D410; // void(u32 holder[4], null)
const SUBMIT_VEHICLE: usize = 0x04AB_E250; // u32(request*, callbacks[12]*, i32 status*)

const CREATE_PED: u64 = 0x84FA_C91E_D5FE_7B56;
const CREATE_VEHICLE: u64 = 0xE964_9529_58DE_F7B3;
const CREATE_OBJECT: u64 = 0xB5D9_3148_0F97_5EE7;

/// What the scene script calls, under VISE's names. The numbers are only ours.
const CALLS: [&str; 6] = [
    "VISE::_CREATE_PED_TRACKED",
    "VISE::_CREATE_VEHICLE_TRACKED",
    "VISE::_CREATE_OBJECT_TRACKED",
    "VISE::_CREATE_RESULT",
    "VISE::_CREATE_RELEASE",
    "VISE::_CREATE_VEHICLE",
];
const OURS: u64 = 0x7669_2D62_656E_6300; // "vi-benc", then the number

pub fn hash_of(name: &str) -> Option<u64> {
    CALLS.iter().position(|n| *n == name).map(|i| OURS + i as u64).or_else(|| game::hash_of(name))
}

/// `game::invoke`, and the calls above.
pub fn invoke(hash: u64, args: &[u64]) -> Result<Results, String> {
    match hash.wrapping_sub(OURS) {
        n @ 0..6 => {
            let mut s = SPAWNS.lock().unwrap_or_else(|e| e.into_inner());
            let mut cells = [0; 4];
            cells[..args.len().min(4)].copy_from_slice(&args[..args.len().min(4)]);
            s.call(n, cells)
        }
        _ => game::invoke(hash, args),
    }
}

/// Reads what the game has finished. At the start of every tick.
pub fn collect() {
    SPAWNS.lock().unwrap_or_else(|e| e.into_inner()).collect();
}

const PENDING: u64 = 1;
const READY: u64 = 2;
const FAILED: u64 = 3;
/// As many at once as VISE: the scenes are made for that.
const MOST: usize = 64;

struct Spawn {
    id: u32,
    state: u64,
    thing: [u64; 2],
    holder: [u32; 4],
    /// The table the reference is in: there is one for each of the game's script threads.
    owner: usize,
    /// Nobody waits for it any more: only the reference has to go.
    forgotten: bool,
}

struct Spawns {
    list: Vec<Spawn>,
    last_id: u32,
    /// Models asked for lately, not to ask at every piece.
    asked: Vec<u64>,
    /// A call crashed: nothing is made any more.
    broken: bool,
}

static SPAWNS: Mutex<Spawns> = Mutex::new(Spawns { list: Vec::new(), last_id: 0, asked: Vec::new(), broken: false });

fn first(value: u64) -> Results {
    let mut r = [0; 16];
    r[0] = value;
    r
}

fn sane(at: [u64; 2], heading: f32) -> bool {
    let (x, y, z) = (f32::from_bits(at[0] as u32), f32::from_bits((at[0] >> 32) as u32), f32::from_bits(at[1] as u32));
    x.abs() < 32768.0 && y.abs() < 32768.0 && z.abs() < 2700.0 && heading.is_finite()
}

/// What a finished task says: none while it still runs, else the thing it made, or nothing.
fn outcome(task: &[u64; 8]) -> Option<Option<[u64; 2]>> {
    let status = (task[2] >> 16) as u8;
    let thing = [task[5], task[6]];
    (status >= 5).then(|| (status == 5 && task[4] == 0 && thing != [0, 0]).then_some(thing))
}

impl Spawns {
    fn call(&mut self, n: u64, a: [u64; 4]) -> Result<Results, String> {
        let id = a[0] as u32;
        let of_id = |s: &&mut Spawn| s.id == id && !s.forgotten;
        match n {
            3 => {
                let mut r = first(0);
                if let Some(s) = self.list.iter_mut().find(of_id) {
                    r[0] = s.state;
                    r[1..3].copy_from_slice(&s.thing);
                }
                Ok(r)
            }
            4 => {
                let found = self.list.iter_mut().find(of_id).map(|s| s.forgotten = true).is_some();
                self.list.retain(|s| !s.forgotten || s.state == PENDING);
                Ok(first(found as u64))
            }
            _ if self.broken => Err("switched off after a crash".into()),
            _ if a[0] == 0 || !sane([a[1], a[2]], if n == 2 { 0.0 } else { f32::from_bits(a[3] as u32) }) => Err("no model, or no place in the world".into()),
            5 => self.submit_vehicle(a),
            _ => self.create(n as usize, a).map(|id| first(id as u64)),
        }
    }

    fn crashed(&mut self, what: &str, code: u32) -> String {
        self.broken = true;
        let text = format!("{what} crashed ({code:08X}): nothing more is put into the game");
        write_log(LOG_ERROR, &text);
        text
    }

    /// Starts making one and returns its number, 0 when there is no room for now.
    fn create(&mut self, kind: usize, a: [u64; 4]) -> Result<u32, String> {
        if self.list.len() >= MOST {
            return Ok(0);
        }
        let Some(owner) = game::collector() else { return Ok(0) };
        // the script must know the type of the task, else its result can't be kept
        let Some(token) = game::task_token([0, 2, 1][kind]) else { return Ok(0) };
        self.request_model(a[0])?;
        let [model, xy, z, last] = a;
        let token = token as u64;
        let task = match kind {
            0 => game::invoke(CREATE_PED, &[model, xy, z, last, 1, 0, 1, 0, 0, -15_793_149i32 as u32 as u64, 1, 0, 0, token]),
            1 => game::invoke(CREATE_VEHICLE, &[model, 0, 0, 0xFFFF_FFFF_0000_0000, xy, z, last, 0x10100, 0, 0, 0xBF80_0000_0000_0000, 0, 0, token]),
            _ => game::invoke(CREATE_OBJECT, &[model, xy, z, 0, 1, 0, (last != 0) as u64, 0, 0, 0, token]),
        };
        let task = match task {
            Ok(r) => r[0] as usize,
            Err(e) => {
                write_log(LOG_ERROR, &format!("making one: {e}"));
                return Ok(0);
            }
        };
        if task < 0x10000 {
            return Ok(0);
        }
        let mut holder = [0u32; 4];
        let pin: unsafe extern "C-unwind" fn(*mut u32, usize) = unsafe { std::mem::transmute(game::address(PIN)) };
        let at = holder.as_mut_ptr();
        if let Err(code) = guarded(|| unsafe { pin(at, task) }) {
            return Err(self.crashed("keeping a task", code));
        }
        if holder[0] == 0 {
            return Ok(0);
        }
        self.last_id = self.last_id.wrapping_add(1).max(1);
        self.list.push(Spawn { id: self.last_id, state: PENDING, thing: [0; 2], holder, owner, forgotten: false });
        Ok(self.last_id)
    }

    fn request_model(&mut self, model: u64) -> Result<(), String> {
        let named = |n: &str| game::hash_of(n).ok_or("unknown");
        if game::invoke(named("STREAMING::HAS_MODEL_LOADED")?, &[model])?[0] & 0xFF != 0 {
            self.asked.retain(|m| *m != model);
        } else if !self.asked.contains(&model) {
            game::invoke(named("STREAMING::REQUEST_MODEL")?, &[model])?;
            if self.asked.len() >= 16 {
                self.asked.remove(0);
            }
            self.asked.push(model);
        }
        Ok(())
    }

    fn collect(&mut self) {
        if !self.list.iter().any(|s| s.state == PENDING) {
            return;
        }
        let Some(owner) = game::collector() else { return };
        let mut crash = None;
        for s in self.list.iter_mut().filter(|s| s.state == PENDING && s.owner == owner) {
            let Some(done) = game::kept_object(owner, s.holder[0]).as_ref().and_then(outcome) else { continue };
            let unpin: unsafe extern "C-unwind" fn(*mut u32, usize) = unsafe { std::mem::transmute(game::address(UNPIN)) };
            let at = s.holder.as_mut_ptr();
            crash = guarded(|| unsafe { unpin(at, 0) }).err();
            s.state = if done.is_some() { READY } else { FAILED };
            s.thing = done.unwrap_or_default();
            if crash.is_some() {
                break;
            }
        }
        if let Some(code) = crash {
            self.crashed("letting a task go", code);
        }
        self.list.retain(|s| !s.forgotten || s.state == PENDING);
    }

    /// A car nobody asks about later: 1 the game takes it, 0 it is busy, -1 it won't.
    fn submit_vehicle(&mut self, [model, xy, z, heading]: [u64; 4]) -> Result<Results, String> {
        let mut request = Request { model, ..Default::default() };
        request.region = -1;
        request.position = [xy, z & 0xFFFF_FFFF];
        request.heading = f32::from_bits(heading as u32);
        request.flags[0x3A - 0x38] = 1;
        request.flags[0x45 - 0x38] = 1;
        request.placement_radius = 3.0;
        request.mod_capacity = 9;
        request.mods = request.inline_mods.as_mut_ptr();
        request.source_index = -1;
        let submit: unsafe extern "C-unwind" fn(*mut Request, *const usize, *mut i32) -> u32 = unsafe { std::mem::transmute(game::address(SUBMIT_VEHICLE)) };
        let (callbacks, mut status, mut id) = ([0usize; 12], 0, u32::MAX);
        let (at, calls, told) = (&raw mut request, callbacks.as_ptr(), &raw mut status);
        if let Err(code) = guarded(|| id = unsafe { submit(at, calls, told) }) {
            return Err(self.crashed("asking for a car", code));
        }
        Ok(first(match (status, id) {
            (5, id) if id != u32::MAX => 1,
            (1, u32::MAX) => 0,
            _ => -1i32 as u32 as u64,
        }))
    }
}

/// The game's own request for a car.
#[repr(C, align(16))]
struct Request {
    model: u64,
    random_type: u32,
    reserved0: u32,
    variation: usize,
    variation_hash: u32,
    region: i32,
    position: [u64; 2],
    heading: f32,
    ground_offset: f32,
    flags: [u8; 0x18],
    tuning: f32,
    placement_radius: f32,
    reserved1: u64,
    mod_capacity: u32,
    mod_count: u32,
    mods: *mut u32,
    inline_mods: [u32; 9],
    reserved2: [u32; 3],
    rotation: [u64; 2],
    script_hash: u32,
    source_index: i32,
    extra_tuning: f32,
    reserved3: u32,
}

impl Default for Request {
    fn default() -> Self {
        unsafe { std::mem::zeroed() } // numbers and a null pointer
    }
}

const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<Request>() == 0xC0 && offset_of!(Request, position) == 0x20 && offset_of!(Request, flags) == 0x38);
    assert!(offset_of!(Request, placement_radius) == 0x54 && offset_of!(Request, mods) == 0x68 && offset_of!(Request, rotation) == 0xA0);
    assert!(offset_of!(Request, source_index) == 0xB4);
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_task_says() {
        let task = |status: u64, error, lo, hi| [0, 0, status << 16 | 0xFF00_1234, 0, error, lo, hi, 0];
        assert_eq!(outcome(&task(4, 0, 1, 2)), None);
        assert_eq!(outcome(&task(5, 0, 1, 2)), Some(Some([1, 2])));
        assert_eq!(outcome(&task(5, 7, 1, 2)), Some(None));
        assert_eq!(outcome(&task(6, 0, 1, 2)), Some(None));
        assert_eq!(outcome(&task(5, 0, 0, 0)), Some(None));
    }

    #[test]
    fn results_and_letting_go() {
        let spawn = |id, state| Spawn { id, state, thing: [7, 8], holder: [1; 4], owner: 1, forgotten: false };
        let mut s = Spawns { list: vec![spawn(1, READY), spawn(2, PENDING)], last_id: 2, asked: vec![], broken: false };
        assert_eq!(s.call(3, [1, 0, 0, 0]).unwrap()[..3], [READY, 7, 8]);
        assert_eq!(s.call(3, [9, 0, 0, 0]).unwrap()[0], 0);
        assert_eq!(s.call(4, [1, 0, 0, 0]).unwrap()[0], 1);
        assert_eq!(s.call(4, [2, 0, 0, 0]).unwrap()[0], 1);
        assert_eq!(s.list.len(), 1, "the game still works on this one: its reference has to go later");
        assert_eq!(s.call(3, [2, 0, 0, 0]).unwrap()[0], 0);
        assert!(s.call(0, [1, f32::NAN.to_bits() as u64, 0, 0]).is_err() && s.call(5, [0; 4]).is_err());
    }

    #[test]
    fn names_are_ours_or_the_games() {
        assert_eq!(hash_of("VISE::_CREATE_RESULT"), Some(OURS + 3));
        assert_eq!(hash_of("PLAYER::PLAYER_PED_ID"), Some(crate::PLAYER_PED_ID));
        assert_eq!(hash_of("VISE::_OTHER"), None);
        for h in [CREATE_PED, CREATE_VEHICLE, CREATE_OBJECT, game::hash_of("STREAMING::HAS_MODEL_LOADED").unwrap()] {
            assert!(game::knows(h));
        }
    }
}
