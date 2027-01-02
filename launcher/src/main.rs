//! vi-bench launcher: a small window to benchmark Series X/S translation layers without a terminal.
//!
//! Tick one or more builds, choose how long to test, press Start. Results are listed by session: the builds that
//! took turns in one session are one result, and any two results can be compared.
//! The work itself is done by the engine (m0/bench.py), driven through its JSON-lines events.
//!
//! This file: the settings, the state and everything that happens. What it looks like is in look.rs, the pages
//! in run_page.rs and results_page.rs, the windows in front of them in dialogs.rs.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod dialogs;
mod engine;
mod look;
mod names;
mod results_page;
mod run_page;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use eframe::egui;
use engine::{Engine, Running, background};
use look::Tone;
use names::{nice_date, nice_exact, parse_env, sentence, set_title, variant_name, words};
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn main() -> eframe::Result {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("vi-bench")
            .with_icon(look::icon())
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([1040.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native("vi-bench", opts, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

// ---------------------------------------------------------------------------------------------
// settings kept between starts

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Quick,
    Medium,
    // names of run kinds that are gone: without them the saved settings wouldn't load
    #[serde(alias = "Full", alias = "Report", alias = "Endurance", alias = "Stress")]
    Long,
    Synthetic,
}

const KINDS: [Kind; 4] = [Kind::Quick, Kind::Medium, Kind::Long, Kind::Synthetic];

impl Kind {
    /// The engine's name for it, its minutes, and what it is good for.
    fn facts(self) -> (&'static str, f32, &'static str) {
        match self {
            Kind::Quick => ("quick", 2.0, "One busy street. Shows whether a build works and roughly how fast it is."),
            Kind::Medium => ("medium", 5.5, "The most telling scenes. Enough to judge a single change."),
            Kind::Long => ("long", 7.0, "Every scene. The full picture, and the run PortWatch takes."),
            Kind::Synthetic => ("synthetic", 9.0, "Four scenes built out at sea, the same in every run: loading, a crowd, lights and explosions. Heavier than the game itself, and not for PortWatch."),
        }
    }
    fn set(self) -> &'static str {
        self.facts().0
    }
    fn title(self) -> &'static str {
        set_title(self.set())
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
enum Rt {
    /// "Build" is what older settings files may hold; the engine always turned RT on for it.
    #[serde(alias = "Build")]
    On,
    Off,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
struct Saved {
    builds: Vec<String>,
    /// The ticked builds: they take turns.
    chosen: Vec<String>,
    /// What older settings files call them: read once, never written.
    #[serde(skip_serializing)]
    selected: Option<String>,
    #[serde(skip_serializing)]
    compare_build: Option<String>,
    kind: Kind,
    repeats: u32,
    compare_setting: String,
    use_setting: bool,
    rt: Rt,
    own_settings: bool,
    /// Mute the game during the runs.
    mute: bool,
    /// Builds of other launchers that were put in the list once: one the user removed stays away.
    offered: Vec<String>,
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            builds: vec![],
            chosen: vec![],
            selected: None,
            compare_build: None,
            kind: Kind::Quick,
            repeats: 2,
            compare_setting: String::new(),
            use_setting: false,
            rt: Rt::On,
            own_settings: false,
            mute: false,
            offered: vec![],
        }
    }
}

/// The same folder as the engine's <state> (m0/launch.py, places).
fn state_dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("vi-bench-test-state-{}", std::process::id())); // never the user's own settings
    }
    if let Some(data) = beside_exe("data").filter(|d| d.join("bench.py").is_file()) {
        return data.join("user");
    }
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("vi-bench")
}

fn beside_exe(name: &str) -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join(name))
}

/// The launcher's own settings. A file that can't be understood is kept under another name, not written over.
fn load_saved(path: &Path) -> Saved {
    let Ok(text) = std::fs::read_to_string(path) else { return Saved::default() };
    let mut s: Saved = serde_json::from_str(&text).unwrap_or_else(|_| {
        let _ = std::fs::rename(path, path.with_extension("bad.json"));
        Saved::default()
    });
    let (one, other) = (s.selected.take(), s.compare_build.take().filter(|_| !s.use_setting));
    if s.chosen.is_empty() {
        s.chosen = one.into_iter().chain(other).collect();
        s.chosen.dedup();
    }
    s
}

/// Written beside it and renamed: a crash or a full disk leaves the old file whole.
fn write_saved(path: &Path, saved: &Saved) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_string_pretty(saved)?)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

const BUSY_TIP: &str = "Not while a benchmark runs: it would disturb the measurement.";

// ---------------------------------------------------------------------------------------------
// app state

struct Build {
    folder: String,
    info: Option<Value>,
    error: Option<String>,
    busy: Option<&'static str>,
    rx: Option<Receiver<Result<Value, String>>>,
    /// The check that is running answers a question about the PC: the other builds may need the same answer.
    answers: bool,
}

impl Build {
    fn new(folder: String) -> Build {
        Build { folder, info: None, error: None, busy: None, rx: None, answers: false }
    }
    fn s(&self, k: &str) -> String {
        self.info.as_ref().and_then(|i| i.get(k)).and_then(|v| v.as_str()).unwrap_or("").to_string()
    }
    /// The folder that names the build: the engine skips generic ones like "bin" and "native".
    fn short_folder(&self) -> String {
        let label = self.s("label");
        if !label.is_empty() {
            return label;
        }
        Path::new(&self.folder).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| self.folder.clone())
    }
    fn name(&self) -> String {
        let n = self.s("name");
        if n.is_empty() { self.short_folder() } else { n }
    }
    /// The exact build: version, commit and when it was built (or the exe's hash and date).
    fn exact(&self) -> String {
        let e = self.s("exact");
        if e.is_empty() { self.s("version") } else { nice_exact(&e) }
    }
    /// Where the exact build comes from, for a tooltip.
    fn id_tip(&self) -> String {
        let (id, exe) = (self.s("build_id"), self.s("exe_id"));
        let mut t = vec![];
        if !id.is_empty() {
            t.push(format!("Build id in the exe: {id}"));
        }
        if !exe.is_empty() {
            t.push(format!("Exe content hash: {exe}, file from {}", self.s("exe_modified")));
        }
        if t.is_empty() { "Version from the build's changelog".into() } else { t.join("\n") }
    }
    fn ready(&self) -> bool {
        self.info.as_ref().and_then(|i| i.get("ready")).and_then(|v| v.as_bool()).unwrap_or(false)
    }
    fn list(&self, k: &str) -> Vec<String> {
        self.info
            .as_ref()
            .and_then(|i| i.get(k))
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default()
    }
    /// The build's state in a word or two.
    fn status(&self) -> (&'static str, Tone) {
        if let Some(b) = self.busy {
            return (if b == "preparing" { "Preparing" } else { "Checking" }, Tone::Quiet);
        }
        if self.error.is_some() {
            return ("Check failed", Tone::Bad);
        }
        if self.info.is_none() {
            return ("Not checked", Tone::Quiet);
        }
        if self.ready() {
            ("Ready", Tone::Good)
        } else if !self.list("needs").is_empty() {
            ("Needs a folder", Tone::Warn)
        } else if self.list("problems").is_empty() {
            ("Not prepared", Tone::Warn)
        } else {
            ("Can't run", Tone::Bad)
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Run,
    Results,
}

/// The parts of one result, one at a time.
#[derive(PartialEq, Clone, Copy)]
enum ResTab {
    Overview,
    Compare,
    PortWatch,
}

/// One run of the session that just ended: how it went, and why when it failed.
struct FinishedRun {
    variant: String,
    status: String,
    fps: Option<f64>,
    reason: Option<String>,
}

/// A build (or a build with a setting) of the running session.
struct Planned {
    variant: String,
    name: String,
    exact: String,
}

struct RunView {
    kind: Kind,
    builds: Vec<Planned>,
    proc: Option<Running>,
    started: Instant,
    /// When the run that is playing now began.
    began: Instant,
    session: Option<String>,
    total: u64,
    i: u64,
    variant: String,
    attempt: u64,
    stage: String,
    note: String,
    scene: u64,
    scenes: u64,
    phase: String,
    phase_until: Option<Instant>,
    finished_runs: Vec<FinishedRun>,
    /// Other programs on the GPU when the benchmark began.
    gpu_busy: Vec<String>,
    cpu_busy: Vec<String>,
    log: Vec<String>,
    result: Option<Value>,
    stopped: bool,
}

impl RunView {
    fn new(kind: Kind, builds: Vec<Planned>, proc: Running) -> RunView {
        RunView {
            kind,
            builds,
            proc: Some(proc),
            started: Instant::now(),
            began: Instant::now(),
            session: None,
            total: 0,
            i: 0,
            variant: String::new(),
            attempt: 1,
            stage: "starting".into(),
            note: "Starting the engine".into(),
            scene: 0,
            scenes: 0,
            phase: String::new(),
            phase_until: None,
            finished_runs: vec![],
            gpu_busy: vec![],
            cpu_busy: vec![],
            log: vec![],
            result: None,
            stopped: false,
        }
    }

    /// A guess at the seconds that are left: from the runs that are done, or from the kind of run before that.
    fn seconds_left(&self) -> f32 {
        let done = self.i.saturating_sub(1) as f32;
        let each = if done > 0.0 { self.began.duration_since(self.started).as_secs_f32() / done } else { self.kind.facts().1 * 60.0 };
        (each * (self.total.max(1) as f32 - done) - self.began.elapsed().as_secs_f32().min(each)).max(0.0)
    }
}

/// One build of a result, or one setting of a build.
struct Line {
    name: String,
    exact: String,
    /// What the engine's compare calls it: session:variant.
    key: String,
    phases: Vec<Value>,
    report: Option<Value>,
}

/// A session's result. The engine keeps one entry per build folder; here the builds that took turns are together.
struct Joined {
    session: String,
    entries: Vec<Value>,
    lines: Vec<Line>,
}

impl Joined {
    fn new(session: &str, entries: Vec<Value>) -> Joined {
        let list = |v: &Value, k: &str| v[k].as_array().cloned().unwrap_or_default();
        let builds: Vec<String> = entries.iter().flat_map(|e| list(e, "variants")).map(|v| build_name(&v)).collect();
        let mut lines = vec![];
        for e in &entries {
            for v in list(e, "variants") {
                let variant = v["name"].as_str().unwrap_or("?").to_string();
                let build = build_name(&v);
                let twice = builds.iter().filter(|b| **b == build).count() > 1;
                let of = |k: &str| list(e, k).into_iter().filter(|p| p["variant"].as_str() == Some(&variant)).collect::<Vec<_>>();
                lines.push(Line {
                    name: if twice { format!("{build} · {variant}") } else { build },
                    exact: v["exact"].as_str().map(nice_exact).unwrap_or_else(|| "exact build not recorded (an older result)".into()),
                    key: format!("{session}:{variant}"),
                    phases: of("phases"),
                    report: of("reports").into_iter().next(),
                });
            }
        }
        Joined { session: session.into(), entries, lines }
    }
}

fn build_name(v: &Value) -> String {
    ["build", "folder", "name"].iter().filter_map(|k| v[*k].as_str()).find(|s| !s.is_empty()).unwrap_or("?").to_string()
}

/// A session in the list on the Results page.
struct Summary {
    session: String,
    title: String,
    about: String,
    fps: Option<f64>,
    state: Option<(Tone, &'static str)>,
    groups: Vec<String>,
}

/// A build's newest result, for the Run page.
struct Last {
    fps: f64,
    session: String,
    set: String,
}

type Answer = Receiver<Result<Value, String>>;

struct App {
    engine: Option<Engine>,
    saved: Saved,
    builds: Vec<Build>,
    tab: Tab,
    run: Option<RunView>,
    sessions: Vec<Value>,
    sessions_rx: Option<Receiver<Result<Value, String>>>,
    sessions_err: Option<String>,
    summaries: Vec<Summary>,
    /// Every build of every result, for the compare lists: what the engine calls it, and in words.
    comparable: Vec<(String, String)>,
    last: HashMap<String, Last>,
    /// Only results of this build folder are listed.
    only: Option<String>,
    /// The open result, by its session's name, and what is known about it.
    picked: Option<String>,
    joined: Option<Rc<Joined>>,
    res_tab: ResTab,
    metric: results_page::Metric,
    card_line: usize,
    card_cache: Option<(String, Option<Value>)>,
    pair: [Option<String>; 2],
    compared: Option<Value>,
    compare_rx: Option<Receiver<Result<Value, String>>>,
    shot: Option<(String, egui::TextureHandle, [usize; 2])>,
    toast: Option<(String, Instant)>,
    /// Builds to prepare once the user agrees, and whether the run starts after that.
    confirm_prepare: Option<(Vec<usize>, bool)>,
    /// The folders still to prepare before the run starts by itself.
    start_after: Option<Vec<String>>,
    confirm_unprepare: Option<usize>,
    /// A folder being searched for builds: the folder, whether the user picked it, the answer.
    scanning: Option<(PathBuf, bool, Answer)>,
    /// The builds other launchers have installed, looked for once at the start.
    launchers_rx: Option<Answer>,
    show_about: bool,
    /// Closing the window during a benchmark asks first.
    confirm_close: bool,
    close_anyway: bool,
    ctx: egui::Context,
}

impl App {
    /// The window's state, with nothing started yet.
    fn idle(ctx: &egui::Context, engine: Option<Engine>, saved: Saved) -> App {
        App {
            builds: saved.builds.iter().cloned().map(Build::new).collect(),
            engine,
            saved,
            tab: Tab::Run,
            run: None,
            sessions: vec![],
            sessions_rx: None,
            sessions_err: None,
            summaries: vec![],
            comparable: vec![],
            last: HashMap::new(),
            only: None,
            picked: None,
            joined: None,
            res_tab: ResTab::Overview,
            metric: Default::default(),
            card_line: 0,
            card_cache: None,
            pair: [None, None],
            compared: None,
            compare_rx: None,
            shot: None,
            toast: None,
            confirm_prepare: None,
            start_after: None,
            confirm_unprepare: None,
            scanning: None,
            launchers_rx: None,
            show_about: false,
            confirm_close: false,
            close_anyway: false,
            ctx: ctx.clone(),
        }
    }

    fn new(cc: &eframe::CreationContext<'_>) -> App {
        look::style(&cc.egui_ctx);
        // --theme light | dark: not the one Windows has
        let args: Vec<String> = std::env::args().collect();
        if let Some(i) = args.iter().position(|a| a == "--theme") {
            cc.egui_ctx.set_theme(if args.get(i + 1).map(|s| s.as_str()) == Some("light") { egui::Theme::Light } else { egui::Theme::Dark });
        }
        let mut app = App::idle(&cc.egui_ctx, Engine::find(), load_saved(&state_dir().join("launcher.json")));
        if app.builds.is_empty() {
            // From the repository: the builds next to it. Packaged: the user adds them.
            if let Some(e) = &app.engine
                && !e.packaged
                && let Some(root) = e.bench.parent().and_then(|p| p.parent()).and_then(|p| p.parent())
            {
                app.scan(root.to_path_buf(), false);
            }
        }
        for i in 0..app.builds.len() {
            app.detect(i);
        }
        if let Some(e) = app.engine.clone() {
            app.launchers_rx = Some(background(move || e.call(&["scan", "--launchers"]), app.wake()));
        }
        app.refresh_sessions();
        // vi-bench.exe --show <result folder name>: opens on that result (after a run from the command line)
        if let Some(i) = args.iter().position(|a| a == "--show")
            && let Some(name) = args.get(i + 1)
        {
            app.picked = Some(name.clone());
            app.tab = Tab::Results;
        }
        // --tab portwatch | benchmark | compare: which part of that result
        if let Some(i) = args.iter().position(|a| a == "--tab") {
            app.res_tab = match args.get(i + 1).map(|s| s.as_str()) {
                Some("portwatch") => ResTab::PortWatch,
                Some("compare") => ResTab::Compare,
                _ => ResTab::Overview,
            };
        }
        app
    }

    fn save(&mut self) {
        self.saved.builds = self.builds.iter().map(|b| b.folder.clone()).collect();
        let _ = write_saved(&state_dir().join("launcher.json"), &self.saved);
    }

    /// Whether a benchmark is running: then the launcher starts no other work and draws as little as it can.
    fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.proc.is_some())
    }

    fn wake(&self) -> impl Fn() + Send + 'static {
        let ctx = self.ctx.clone();
        move || ctx.request_repaint()
    }

    fn toast(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), Instant::now()));
    }

    // ---- builds

    fn add_build(&mut self, folder: String) {
        let key = folder.to_lowercase();
        if let Some(i) = self.builds.iter().position(|b| b.folder.to_lowercase() == key) {
            let known = self.builds[i].folder.clone();
            self.choose(known);
            return;
        }
        self.builds.push(Build::new(folder.clone()));
        let i = self.builds.len() - 1;
        self.detect(i);
        if self.saved.chosen.is_empty() {
            self.saved.chosen = vec![folder];
        }
        self.save();
    }

    /// Ticks a build the user has just added.
    fn choose(&mut self, folder: String) {
        if !self.saved.chosen.iter().any(|c| c.eq_ignore_ascii_case(&folder)) {
            self.saved.chosen.push(folder);
        }
    }

    fn is_chosen(&self, i: usize) -> bool {
        self.saved.chosen.iter().any(|c| c.eq_ignore_ascii_case(&self.builds[i].folder))
    }

    fn toggle(&mut self, i: usize) {
        let folder = self.builds[i].folder.clone();
        if self.is_chosen(i) {
            self.saved.chosen.retain(|c| !c.eq_ignore_ascii_case(&folder));
        } else {
            self.saved.chosen.push(folder);
        }
        self.save();
    }

    /// Only from the list: the folder stays as it is.
    fn remove(&mut self, i: usize) {
        let gone = self.builds.remove(i);
        self.saved.chosen.retain(|c| !c.eq_ignore_ascii_case(&gone.folder));
        self.save();
    }

    /// The ticked builds, in the order of the list.
    fn chosen(&self) -> Vec<usize> {
        (0..self.builds.len()).filter(|&i| self.is_chosen(i)).collect()
    }

    /// Whether the run also plays the build with a setting: only a build that is alone can.
    fn with_setting(&self) -> bool {
        self.saved.use_setting && self.chosen().len() == 1
    }

    /// Looks for builds in a folder (in the background: it reads every exe there).
    fn scan(&mut self, root: PathBuf, picked: bool) {
        let Some(e) = self.engine.clone() else { return };
        let folder = root.to_string_lossy().to_string();
        let rx = background(move || e.call(&["scan", "--folder", &folder]), self.wake());
        self.scanning = Some((root, picked, rx));
    }

    fn scanned(&mut self, root: PathBuf, picked: bool, answer: Result<Value, String>) {
        let found: Vec<String> = match answer {
            Ok(v) => v["folders"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            Err(err) => {
                self.toast(err);
                vec![]
            }
        };
        let n = self.builds.len();
        if found.is_empty() && picked {
            self.add_build(root.to_string_lossy().to_string()); // its card says what is missing
        }
        for f in found {
            self.add_build(f);
        }
        if picked && self.builds.len() == n + 1 {
            self.choose(self.builds[n].folder.clone()); // of a folder with many, the user ticks the ones they want
            self.save();
        }
    }

    /// Puts the builds of other launchers in the list, each once. What is ticked stays.
    fn offer(&mut self, folders: Vec<String>) {
        let before = self.builds.len();
        for f in folders {
            let is_f = |x: &String| x.eq_ignore_ascii_case(&f);
            if self.saved.offered.iter().any(is_f) {
                continue;
            }
            self.saved.offered.push(f.clone());
            if !self.builds.iter().any(|b| is_f(&b.folder)) {
                self.add_build(f);
            }
        }
        match self.builds.len() - before {
            0 => {}
            1 => self.toast("Added a build another launcher has installed."),
            n => self.toast(format!("Added {n} builds another launcher has installed.")),
        }
        self.save();
    }

    fn detect(&mut self, i: usize) {
        let Some(e) = self.engine.clone() else { return };
        let folder = self.builds[i].folder.clone();
        let wake = self.wake();
        self.builds[i].busy = Some("checking");
        self.builds[i].rx = Some(background(move || e.call(&["detect", "--folder", &folder]), wake));
    }

    fn prepare(&mut self, i: usize) {
        let Some(e) = self.engine.clone() else { return };
        let folder = self.builds[i].folder.clone();
        let wake = self.wake();
        self.builds[i].busy = Some("preparing");
        self.builds[i].rx = Some(background(
            move || {
                let r = e.call(&["prepare", "--folder", &folder])?;
                if r["exit_code"].as_i64() != Some(0) {
                    return Err(r["reason"].as_str().unwrap_or("Prepare failed").to_string());
                }
                e.call(&["detect", "--folder", &folder])
            },
            wake,
        ));
    }

    /// Prepares what is left of `start_after`, one build at a time, then starts the run unless something is in its way.
    fn prepare_then_start(&mut self) {
        let Some(left) = &mut self.start_after else { return };
        if self.builds.iter().any(|b| b.busy.is_some()) || self.sessions_rx.is_some() || self.scanning.is_some() {
            return;
        }
        if let Some(folder) = left.pop() {
            if let Some(i) = self.builds.iter().position(|b| b.folder == folder) {
                self.prepare(i);
            }
            return;
        }
        self.start_after = None;
        if self.blocked().is_none() && self.unprepared().is_empty() {
            self.start();
        }
    }

    /// The ticked builds that only need Prepare.
    fn unprepared(&self) -> Vec<usize> {
        self.chosen().into_iter().filter(|&i| !self.builds[i].ready()).collect()
    }

    /// Takes vi-bench's files out of a build's folder again.
    fn unprepare(&mut self, i: usize) {
        let Some(e) = self.engine.clone() else { return };
        let folder = self.builds[i].folder.clone();
        let wake = self.wake();
        self.builds[i].busy = Some("cleaning up");
        self.builds[i].rx = Some(background(
            move || {
                let r = e.call(&["unprepare", "--folder", &folder])?;
                if r["exit_code"].as_i64() != Some(0) {
                    return Err(r["reason"].as_str().unwrap_or("The files couldn't be removed").to_string());
                }
                e.call(&["detect", "--folder", &folder])
            },
            wake,
        ));
    }

    /// The user's answer to what detect couldn't find on this PC: the game's folder (kept for every build).
    fn show_folder(&mut self, i: usize, dir: PathBuf) {
        let Some(e) = self.engine.clone() else { return };
        let (folder, dir) = (self.builds[i].folder.clone(), dir.to_string_lossy().to_string());
        let wake = self.wake();
        self.builds[i].busy = Some("checking");
        self.builds[i].answers = true;
        self.builds[i].rx = Some(background(
            move || {
                let r = e.call(&["game", "--folder", &dir])?;
                if r["exit_code"].as_i64() != Some(0) {
                    return Err(r["reason"].as_str().unwrap_or("That folder doesn't work").to_string());
                }
                e.call(&["detect", "--folder", &folder])
            },
            wake,
        ));
    }

    /// The build's name, with its folder when another build in the list has the same name.
    fn display(&self, i: usize) -> String {
        let t = self.builds[i].name();
        if self.builds.iter().enumerate().any(|(j, b)| j != i && b.name() == t) {
            format!("{t} · {}", self.builds[i].short_folder())
        } else {
            t
        }
    }

    // ---- results

    fn refresh_sessions(&mut self) {
        if self.running() {
            return; // it is done when the run ends
        }
        let Some(e) = self.engine.clone() else { return };
        let wake = self.wake();
        self.sessions_rx = Some(background(move || e.call(&["sessions", "--limit", "500"]), wake));
    }

    fn compare(&mut self, a: String, b: String) {
        if self.running() {
            return;
        }
        let Some(e) = self.engine.clone() else { return };
        let wake = self.wake();
        self.compared = None;
        self.compare_rx = Some(background(move || e.call(&["compare", &a, &b]), wake));
    }

    /// The engine's list is new: everything the pages show from it is worked out once, not for every frame.
    fn sessions_changed(&mut self) {
        self.joined = None;
        self.summaries.clear();
        self.comparable.clear();
        self.last.clear();
        let mut order: Vec<&str> = vec![];
        let mut by: HashMap<&str, Vec<&Value>> = HashMap::new();
        for s in &self.sessions {
            let name = s["session"].as_str().unwrap_or("");
            by.entry(name).or_insert_with(|| {
                order.push(name);
                vec![]
            });
            by.get_mut(name).unwrap().push(s);
        }
        for name in order {
            let entries = &by[name];
            let first = entries[0];
            let j = Joined::new(name, entries.iter().map(|e| (*e).clone()).collect());
            let set = first["set"].as_str().unwrap_or("");
            let runs = entries.iter().filter_map(|e| Some((e["runs_done"].as_u64()? as usize).div_ceil(e["variants"].as_array()?.len().max(1)))).max().unwrap_or(0);
            let has = |st: &str| entries.iter().any(|e| e["status"].as_str() == Some(st));
            let state = if entries.iter().all(|e| e["status"].as_str() == Some("failed")) {
                Some((Tone::Bad, "Failed"))
            } else if has("unfinished") {
                Some((Tone::Warn, "Unfinished"))
            } else if has("partial") || has("failed") {
                Some((Tone::Warn, "Partly failed"))
            } else {
                None
            };
            let names: Vec<&str> = j.lines.iter().map(|l| l.name.as_str()).collect();
            self.summaries.push(Summary {
                session: name.into(),
                title: names.join(", "),
                about: format!("{} · {} · {}", nice_date(name), set_title(set), names::count(runs, "run")),
                fps: if j.lines.len() == 1 { j.lines[0].report.as_ref().and_then(|r| r["fps_avg"].as_f64()) } else { None },
                state,
                groups: entries.iter().filter_map(|e| e["group"].as_str()).map(String::from).collect(),
            });
            for l in j.lines.iter().filter(|l| !l.phases.is_empty()) {
                self.comparable.push((l.key.clone(), format!("{} · {} · {}", l.name, nice_date(name), set_title(set))));
            }
            for e in entries {
                // the build as it is, without a setting that was tried on it; a Benchmark says more than a shorter run
                let Some(v) = e["variants"].as_array().and_then(|v| v.first()) else { continue };
                let report = e["reports"].as_array().and_then(|r| r.iter().find(|r| r["variant"] == v["name"]));
                let (Some(runner), Some(fps)) = (v["runner"].as_str(), report.and_then(|r| r["fps_avg"].as_f64())) else { continue };
                let old = self.last.get(&runner.to_lowercase());
                if old.is_none_or(|o| o.set != "long" && set == "long") {
                    self.last.insert(runner.to_lowercase(), Last { fps, session: name.into(), set: set.into() });
                }
            }
        }
    }

    /// The open result, put together once.
    fn open_result(&mut self) -> Option<Rc<Joined>> {
        let name = self.picked.clone()?;
        if self.joined.as_ref().is_none_or(|j| j.session != name) {
            let entries: Vec<Value> = self.sessions.iter().filter(|s| s["session"].as_str() == Some(&name)).cloned().collect();
            self.joined = (!entries.is_empty()).then(|| Rc::new(Joined::new(&name, entries)));
        }
        self.joined.clone()
    }

    fn pick(&mut self, session: String) {
        if self.picked.as_ref() != Some(&session) {
            self.picked = Some(session);
            self.pair = [None, None];
            self.compared = None;
            self.compare_rx = None; // an answer still on its way is about the result before
            self.card_line = 0;
            self.res_tab = ResTab::Overview;
        }
    }

    /// A report card, read once per file (not every frame).
    fn report(&mut self, path: &str) -> Option<Value> {
        if self.card_cache.as_ref().map(|(p, _)| p != path).unwrap_or(true) {
            self.card_cache = Some((path.to_string(), read_json(path).map(|card| moved(card, path))));
        }
        self.card_cache.as_ref().and_then(|(_, v)| v.clone())
    }

    // ---- running

    fn start(&mut self) {
        let Some(e) = self.engine.clone() else { return };
        let chosen = self.chosen();
        let mut variants = vec![];
        let mut planned: Vec<Planned> = vec![];
        for &i in &chosen {
            let b = &self.builds[i];
            let taken: Vec<String> = planned.iter().map(|p| p.variant.clone()).collect();
            let name = if self.with_setting() { "base".into() } else { variant_name(&b.short_folder(), &taken) };
            variants.push(serde_json::json!({ "name": name, "runner": b.folder, "env": {} }));
            planned.push(Planned { variant: name, name: self.display(i), exact: b.exact() });
        }
        if chosen.is_empty() {
            return;
        }
        if self.with_setting() {
            let env = match parse_env(&self.saved.compare_setting) {
                Ok(env) => env,
                Err(why) => {
                    self.toast(why);
                    return;
                }
            };
            let b = &self.builds[chosen[0]];
            variants.push(serde_json::json!({ "name": "changed", "runner": b.folder, "env": env }));
            planned.push(Planned { variant: "changed".into(), name: format!("{} with {}", self.display(chosen[0]), self.saved.compare_setting.trim()), exact: b.exact() });
        }
        let kind = self.saved.kind;
        let mut plan = serde_json::json!({
            "set": kind.set(), "runs": self.saved.repeats, "variants": variants,
            "own_settings": self.saved.own_settings, "mute": self.saved.mute,
        });
        plan["rt"] = if self.saved.rt == Rt::On { "on" } else { "off" }.into();
        let path = std::env::temp_dir().join(format!("vi-bench-plan-{}.json", std::process::id()));
        if let Err(err) = std::fs::write(&path, plan.to_string()) {
            self.toast(format!("Can't write the run plan: {err}"));
            return;
        }
        let args: Vec<String> = vec!["run".into(), "--plan".into(), path.to_string_lossy().to_string()];
        match e.start(args, self.wake()) {
            Ok(p) => {
                self.run = Some(RunView::new(kind, planned, p));
                self.save();
            }
            Err(err) => self.toast(err),
        }
    }

    fn poll(&mut self) {
        if let Some((_, _, rx)) = &self.scanning
            && let Ok(r) = rx.try_recv()
            && let Some((root, picked, _)) = self.scanning.take()
        {
            self.scanned(root, picked, r);
        }
        if let Some(Ok(answer)) = self.launchers_rx.as_ref().map(|rx| rx.try_recv()) {
            self.launchers_rx = None;
            if let Ok(v) = answer {
                self.offer(v["folders"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default());
            }
        }
        // build checks
        let mut again = false;
        for b in &mut self.builds {
            if let Some(rx) = &b.rx
                && let Ok(r) = rx.try_recv()
            {
                b.rx = None;
                b.busy = None;
                again |= std::mem::take(&mut b.answers) && r.is_ok();
                match r {
                    Ok(v) if v["exit_code"].as_i64() == Some(0) => {
                        b.info = Some(v["build"].clone());
                        b.error = None;
                    }
                    Ok(v) => b.error = Some(v["reason"].as_str().unwrap_or("The check failed.").to_string()),
                    Err(e) => b.error = Some(e),
                }
            }
        }
        for i in 0..if again { self.builds.len() } else { 0 } {
            if self.builds[i].busy.is_none() && !self.builds[i].list("needs").is_empty() {
                self.detect(i);
            }
        }
        self.prepare_then_start();
        if let Some(rx) = &self.sessions_rx
            && let Ok(r) = rx.try_recv()
        {
            self.sessions_rx = None;
            match r {
                Ok(v) => {
                    self.sessions = v["sessions"].as_array().cloned().unwrap_or_default();
                    self.sessions_err = None;
                    self.sessions_changed();
                    if self.picked.is_none() {
                        self.picked = self.summaries.first().map(|s| s.session.clone());
                    }
                }
                Err(e) => self.sessions_err = Some(e),
            }
        }
        if let Some(rx) = &self.compare_rx
            && let Ok(r) = rx.try_recv()
        {
            self.compare_rx = None;
            match r {
                Ok(v) => self.compared = Some(v),
                Err(e) => self.toast(e),
            }
        }
        // run events
        let mut finished = false;
        if let Some(run) = &mut self.run {
            if let Some(p) = &run.proc {
                while let Ok(ev) = p.rx.try_recv() {
                    let kind = ev["ev"].as_str().unwrap_or("");
                    match kind {
                        "log" => {
                            if let Some(m) = ev["msg"].as_str() {
                                run.log.push(m.to_string());
                                if run.log.len() > 400 {
                                    run.log.remove(0);
                                }
                            }
                        }
                        "plan" => {
                            run.total = ev["total"].as_u64().unwrap_or(0);
                            run.session = ev["session"].as_str().map(String::from);
                        }
                        "cpu_busy" => run.cpu_busy = words(&ev["programs"]).iter().map(ToString::to_string).collect(),
                        "gpu_busy" => run.gpu_busy = words(&ev["programs"]).iter().map(ToString::to_string).collect(),
                        "run_start" => {
                            let i = ev["i"].as_u64().unwrap_or(0);
                            if i != run.i {
                                run.began = Instant::now();
                            }
                            run.i = i;
                            run.total = ev["n"].as_u64().unwrap_or(run.total);
                            run.variant = ev["variant"].as_str().unwrap_or("").to_string();
                            run.attempt = ev["attempt"].as_u64().unwrap_or(1);
                            run.scene = 0;
                            run.scenes = 0;
                            run.phase.clear();
                            run.phase_until = None;
                        }
                        "stage" => {
                            run.stage = ev["stage"].as_str().unwrap_or("").to_string();
                            run.note = sentence(ev["note"].as_str().unwrap_or(""));
                        }
                        "marker" => {
                            if let (Some(sc), Some(n)) = (ev["scene"].as_u64(), ev["scenes"].as_u64()) {
                                run.scene = sc;
                                run.scenes = n;
                            }
                            match ev["kind"].as_str() {
                                Some("start") => {
                                    run.phase = ev["phase"].as_str().unwrap_or("").to_string();
                                    run.phase_until = ev["seconds"].as_f64().map(|s| Instant::now() + std::time::Duration::from_secs_f64(s));
                                }
                                Some("end") => run.phase_until = None,
                                Some("shot") => run.note = "Taking the screenshot".into(),
                                _ => {}
                            }
                        }
                        "shot" => {
                            run.note = if ev["ok"].as_bool() == Some(true) {
                                "Screenshot taken".into()
                            } else {
                                format!("The screenshot failed: {}", ev["error"].as_str().unwrap_or("?"))
                            };
                        }
                        "run_end" => {
                            let fps = ev["fps"].as_f64();
                            run.finished_runs.push(FinishedRun {
                                variant: ev["variant"].as_str().unwrap_or("").to_string(),
                                status: ev["status"].as_str().unwrap_or("").to_string(),
                                fps,
                                reason: ev["reason"].as_str().map(sentence),
                            });
                        }
                        "result" => run.result = Some(ev.clone()),
                        "exit" => finished = true,
                        _ => {}
                    }
                }
            }
            if finished && let Some(mut p) = run.proc.take() {
                let _ = p.child.wait();
            }
        }
        if finished {
            self.refresh_sessions();
            if let Some(run) = &self.run
                && let Some(s) = run.session.as_deref().and_then(session_name)
                && run.result.as_ref().and_then(|r| r["exit_code"].as_i64()).is_some_and(|c| c == 0 || c == 3)
            {
                self.pick(s);
            }
        }
    }
}

/// The session's name in a result's folder, <results>\\<build>\\<session>.
fn session_name(folder: &str) -> Option<String> {
    Some(Path::new(folder).file_name()?.to_str()?.to_string())
}

/// A report card names its files with full paths. In a results folder that was moved since, those lead to where it is now.
fn moved(mut card: Value, path: &str) -> Value {
    fn walk(v: &mut Value, old: &str, here: &str) {
        match v {
            Value::String(s) => {
                if let Some(rest) = s.strip_prefix(old).filter(|r| r.is_empty() || r.starts_with('\\')) {
                    *s = format!("{here}{rest}");
                }
            }
            Value::Array(a) => a.iter_mut().for_each(|v| walk(v, old, here)),
            Value::Object(o) => o.values_mut().for_each(|v| walk(v, old, here)),
            _ => {}
        }
    }
    let here = Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(old) = card["session"].as_str().map(String::from).filter(|old| !old.is_empty() && *old != here) {
        walk(&mut card, &old, &here);
    }
    card
}

fn read_json(path: &str) -> Option<Value> {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok())
}

// ---------------------------------------------------------------------------------------------
// drawing

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.draw(ctx);
    }
}

impl App {
    fn draw(&mut self, ctx: &egui::Context) {
        self.poll();
        let running = self.running();
        if running {
            // clocks in seconds are all that moves. Nothing may ask for more (a spinner asks for every frame):
            // the launcher would draw on the GPU that is being measured
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        if ctx.input(|i| i.viewport().close_requested()) && running && !self.close_anyway {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = true;
        }

        self.top_bar(ctx, running);
        match self.tab {
            Tab::Run => self.run_tab(ctx),
            Tab::Results => self.results_tab(ctx),
        }
        self.toast_line(ctx);
        self.prepare_dialog(ctx);
        self.unprepare_dialog(ctx);
        self.about_window(ctx);
        self.close_dialog(ctx, running);
    }

    /// The name, the pages, and a running benchmark (seen from every page).
    fn top_bar(&mut self, ctx: &egui::Context, running: bool) {
        let p = look::page_colors(ctx);
        egui::TopBottomPanel::top("top").exact_height(48.0).show_separator_line(true).frame(egui::Frame::new().fill(p.page).inner_margin(egui::Margin::symmetric(24, 0))).show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(look::number("vi-bench", 19.0));
                ui.add_space(24.0);
                ui.spacing_mut().item_spacing.x = 22.0;
                for (t, name) in [(Tab::Run, "Run"), (Tab::Results, "Results")] {
                    if look::tab(ui, self.tab == t, name, 15.0).clicked() {
                        self.tab = t;
                        if t == Tab::Results {
                            self.refresh_sessions();
                        }
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if look::link(ui, "About").on_hover_text("What vi-bench is built on").clicked() {
                        self.show_about = true;
                    }
                    if self.engine.is_none() {
                        look::status(ui, Tone::Bad, "Engine not found").on_hover_text("vi-bench's engine (bench.py) isn't next to this program. Reinstall vi-bench.");
                    } else if running && let Some(run) = &self.run {
                        let t = format!("Run {} of {} · about {} left", run.i.max(1), run.total.max(1), names::duration(run.seconds_left() / 60.0));
                        if look::link(ui, &t).on_hover_text("Show the run").clicked() {
                            self.tab = Tab::Run;
                        }
                    }
                });
            });
        });
    }

    /// A short message at the bottom of the window, for five seconds.
    fn toast_line(&mut self, ctx: &egui::Context) {
        let Some((t, at)) = &self.toast else { return };
        if at.elapsed().as_secs() >= 5 {
            self.toast = None;
            return;
        }
        let p = look::page_colors(ctx);
        egui::Area::new("toast".into()).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -24.0]).order(egui::Order::Foreground).show(ctx, |ui| {
            egui::Frame::new().fill(p.text).corner_radius(6).inner_margin(egui::Margin::symmetric(16, 9)).show(ui, |ui| {
                ui.label(egui::RichText::new(t).color(p.page));
            });
        });
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn settings_survive_and_a_broken_file_is_kept() {
        let dir = std::env::temp_dir().join(format!("vi-bench-test-{}", std::process::id()));
        let path = dir.join("launcher.json");
        for n in [1, 2, 3, 5] {
            write_saved(&path, &Saved { repeats: n, ..Default::default() }).unwrap();
            assert_eq!(load_saved(&path).repeats, n);
        }
        std::fs::write(&path, "{ broken").unwrap();
        assert_eq!(load_saved(&path).repeats, Saved::default().repeats);
        assert_eq!(std::fs::read_to_string(dir.join("launcher.bad.json")).unwrap(), "{ broken");
        // the settings of the version before: a build and the one it was compared with
        std::fs::write(&path, r#"{"builds":["a","b"],"selected":"a","compare_build":"b","kind":"Full"}"#).unwrap();
        assert_eq!(load_saved(&path).chosen, ["a", "b"]);
        std::fs::write(&path, r#"{"builds":["a","b"],"selected":"a","compare_build":"b","use_setting":true}"#).unwrap();
        assert_eq!(load_saved(&path).chosen, ["a"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_launchers_build_is_offered_once_and_stays_away_when_removed() {
        let mut app = App::idle(&egui::Context::default(), None, Saved::default());
        app.offer(vec!["C:\\a".into(), "C:\\b".into()]);
        assert_eq!(app.builds.len(), 2);
        assert_eq!(app.chosen(), [0]);
        app.remove(0);
        app.saved.chosen = vec!["C:\\gone".into()];
        app.offer(vec!["c:\\A".into(), "C:\\b".into(), "C:\\c".into()]);
        let left: Vec<_> = app.builds.iter().map(|b| b.folder.as_str()).collect();
        assert_eq!(left, ["C:\\b", "C:\\c"]);
        assert!(app.chosen().is_empty(), "another launcher's build was ticked by itself");
    }

    /// The game is measured on the same GPU. One spinner anywhere would make the launcher draw at the screen's rate.
    #[test]
    fn a_running_benchmark_is_drawn_once_a_second() {
        let ctx = egui::Context::default();
        look::style(&ctx);
        let mut app = App::idle(&ctx, None, Saved { builds: vec!["C:\\b".into()], chosen: vec!["C:\\b".into()], ..Default::default() });
        let (_keep, rx) = std::sync::mpsc::channel();
        let child = std::process::Command::new("cmd").args(["/c", "exit"]).spawn().unwrap();
        app.sessions = vec![json!({"session": "20260101-000000", "group": "b", "set": "quick", "status": "done", "runs_done": 1, "variants": [{"name": "b"}],
                                   "phases": [{"variant": "b", "phase": "street_crowd.populated", "fps_avg": 30.0}]})];
        app.sessions_changed();
        app.run = Some(RunView::new(Kind::Quick, vec![Planned { variant: "b".into(), name: "b".into(), exact: "1.0".into() }], Running { child, rx }));
        // the shortest wait until the next frame that anything on the page asked for, once things have settled
        let wait = |app: &mut App| {
            let mut last = std::time::Duration::MAX;
            for i in 0..30 {
                let input = egui::RawInput { time: Some(i as f64), screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))), ..Default::default() };
                let out = ctx.run(input, |ctx| app.draw(ctx));
                last = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            }
            last
        };
        for stopped in [false, true] {
            app.run.as_mut().unwrap().stopped = stopped;
            for (tab, part) in [(Tab::Run, ResTab::Overview), (Tab::Results, ResTab::Overview), (Tab::Results, ResTab::Compare), (Tab::Results, ResTab::PortWatch)] {
                app.tab = tab;
                app.res_tab = part;
                app.picked = Some("20260101-000000".into());
                assert!(wait(&mut app).as_millis() >= 900, "page {} draws too often (stopped: {stopped})", tab as u8);
            }
        }
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| ui.spinner());
        });
        assert!(out.viewport_output[&egui::ViewportId::ROOT].repaint_delay.as_millis() < 100, "a spinner should show up here: this test proves nothing");
    }

    /// A comparison of two builds is one result, and never shows one build's numbers under the other.
    #[test]
    fn builds_that_took_turns_are_one_result() {
        let entry = |s: &str, g: &str, set: &str, fps: f64| {
            json!({"session": s, "group": g, "set": set, "status": "done", "runs_done": 2,
                   "variants": [{"name": g, "build": g.to_uppercase(), "runner": format!("C:\\\\{g}"), "folder": g}],
                   "phases": [{"variant": g, "phase": "x.drive", "fps_avg": fps}], "reports": [{"variant": g, "fps_avg": fps}]})
        };
        let mut app = App::idle(&egui::Context::default(), None, Saved::default());
        app.sessions = vec![entry("20260103-000000", "a", "quick", 9.0), entry("20260102-000000", "a", "long", 30.0), entry("20260102-000000", "b", "long", 40.0)];
        app.sessions_changed();
        assert_eq!(app.summaries.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["A", "A, B"]);
        app.pick("20260102-000000".into());
        let j = app.open_result().unwrap();
        let shown: Vec<_> = j.lines.iter().map(|l| (l.name.as_str(), l.key.as_str(), l.phases[0]["fps_avg"].as_f64().unwrap())).collect();
        assert_eq!(shown, [("A", "20260102-000000:a", 30.0), ("B", "20260102-000000:b", 40.0)]);
        assert_eq!(app.last["c:\\\\a"].fps, 30.0, "the newest Benchmark counts, not the shorter run after it");
        assert_eq!(session_name("C:\\r\\two\\20260102-000000").as_deref(), Some("20260102-000000"));
        let card = json!({"session": "C:\\r\\s", "screenshot": "C:\\r\\s\\p.png", "frame_log": {"path": "C:\\r\\s2\\l.csv"}});
        assert_eq!(moved(card, "D:\\new\\s\\report.json"), json!({"session": "D:\\new\\s", "screenshot": "D:\\new\\s\\p.png", "frame_log": {"path": "C:\\r\\s2\\l.csv"}}));
    }

    /// A setting on one build gives two lines with two names.
    #[test]
    fn a_setting_is_told_from_its_build() {
        let s = json!({"session": "s", "variants": [{"name": "base", "build": "A"}, {"name": "changed", "build": "A"}]});
        assert_eq!(Joined::new("s", vec![s]).lines.iter().map(|l| l.name.clone()).collect::<Vec<_>>(), ["A · base", "A · changed"]);
    }

    /// A click on a row's text is a click on the row.
    #[test]
    fn text_on_a_row_takes_no_clicks() {
        let click_on_text = |styled: bool| {
            let ctx = egui::Context::default();
            if styled {
                look::style(&ctx);
            }
            let (mut at, mut clicked) = (egui::Pos2::ZERO, false);
            for frame in 0..5 {
                let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
                let events = match frame {
                    2 => vec![egui::Event::PointerMoved(at)],
                    3 => vec![button(true)],
                    4 => vec![button(false)],
                    _ => vec![],
                };
                let input = egui::RawInput { events, time: Some(frame as f64 * 0.05), ..Default::default() };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let r = look::click_row(ui, "t", false, egui::Margin::symmetric(12, 10), |ui| {
                            at = ui.add(egui::Label::new("Benchmark").truncate()).rect.center();
                        });
                        clicked |= r.clicked();
                    });
                });
            }
            clicked
        };
        assert!(click_on_text(true));
        assert!(!click_on_text(false), "egui's own style no longer shows the problem: this test proves nothing");
    }
}
