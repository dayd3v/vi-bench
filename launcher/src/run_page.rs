//! The Run page: the builds as a list to tick, how to test them, and the running benchmark.

use std::time::Instant;

use eframe::egui::{self, Align, Layout, Margin, RichText, vec2};

use crate::look::{self, Cell, Col, Tone, cell, choices, click_row, colors, link, muted, note, primary, rule, section, status, strong, wrapped};
use crate::names::{count, duration, nice_date, parse_env, result_text, scene_title, sentence, set_title};
use crate::{App, FinishedRun, KINDS, Kind, ResTab, Rt, RunView, Tab, session_name};

const STAGES: [(&str, &str); 6] = [("starting", "Start"), ("menus", "Menus"), ("world", "World"), ("compiling", "Shaders"), ("measuring", "Measuring"), ("closing", "Closing")];

/// What a click in the list asks for; done after the list is drawn.
enum Ask {
    Toggle(usize),
    Check(usize),
    Prepare(usize),
    Unprepare(usize),
    Remove(usize),
    Show(usize, std::path::PathBuf),
    Result(String),
}

impl App {
    pub fn run_tab(&mut self, ctx: &egui::Context) {
        let p = look::page_colors(ctx);
        let page = egui::Frame::new().fill(p.page).inner_margin(Margin::symmetric(24, 18));
        if self.run.is_some() {
            egui::CentralPanel::default().frame(page).show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.set_max_width((ui.available_width() - 14.0).min(980.0));
                    self.progress(ui);
                });
            });
            return;
        }
        egui::SidePanel::right("settings").resizable(false).exact_width(348.0).frame(egui::Frame::new().fill(p.side)).show(ctx, |ui| {
            egui::TopBottomPanel::bottom("start").frame(egui::Frame::new().fill(p.side).inner_margin(Margin::symmetric(22, 16))).show_inside(ui, |ui| self.start_box(ui));
            egui::CentralPanel::default().frame(egui::Frame::new().fill(p.side).inner_margin(Margin::symmetric(22, 18))).show_inside(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| self.settings(ui));
            });
        });
        egui::CentralPanel::default().frame(page).show(ctx, |ui| self.build_list(ui));
    }

    // ---- the builds

    fn build_list(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Builds");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let scanning = self.scanning.is_some();
                if ui
                    .add_enabled(!scanning, egui::Button::new(if scanning { "Looking for builds…" } else { "Add builds…" }))
                    .on_hover_text("Pick the folder a build's program is in, or a folder that holds several builds")
                    .clicked()
                    && let Some(d) = rfd::FileDialog::new().set_title("Pick a build's folder, or a folder with several").pick_folder()
                {
                    self.scan(d, true);
                }
                if !self.builds.is_empty() && ui.button("Check all again").clicked() {
                    for i in 0..self.builds.len() {
                        self.detect(i);
                    }
                }
            });
        });
        if self.builds.is_empty() {
            ui.add_space(12.0);
            wrapped(ui, RichText::new("Add the builds you want to test. Pick a build's folder, or a folder that holds several, and vi-bench finds the ones it can start."));
            return;
        }
        ui.label(muted("Tick the builds to test. With more than one, they take turns, so that all of them run under the same conditions."));
        ui.add_space(10.0);
        let wide = ui.available_width();
        let (state_w, last_w, menu_w) = (130.0, 150.0, 34.0);
        let name_w = (wide - 18.0 - state_w - last_w - menu_w - 4.0 * 12.0 - 20.0).max(180.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.add_space(10.0 + 18.0 + 12.0);
            for (w, t) in [(name_w, "Build"), (state_w, "State"), (last_w, "Last result")] {
                cell(ui, w, |ui| ui.label(muted(t).size(12.5)));
            }
        });
        rule(ui);
        let mut ask = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for i in 0..self.builds.len() {
                let (name, on) = (self.display(i), self.is_chosen(i));
                let b = &self.builds[i];
                let r = click_row(ui, ("build", i), false, Margin::symmetric(10, 9), |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing = vec2(12.0, 2.0);
                        cell(ui, 18.0, |ui| look::tick(ui, on));
                        cell(ui, name_w, |ui| {
                            let mut tip = vec![b.folder.clone(), b.id_tip()];
                            if let Some(lab) = b.info.as_ref().and_then(|i| i["lab"]["name"].as_str()) {
                                tip.push(format!("On PortWatch: {lab}"));
                            }
                            ui.add(egui::Label::new(strong(&name, 14.5)).truncate()).on_hover_text(tip.join("\n"));
                            let exact = b.exact();
                            let exact = if exact.is_empty() && b.info.is_some() { "Version not known".into() } else { exact };
                            ui.add(egui::Label::new(muted(exact)).truncate());
                            if on || b.error.is_some() {
                                ask = ask.take().or(self.build_needs(ui, i));
                            }
                        });
                        cell(ui, state_w, |ui| {
                            let (t, tone) = b.status();
                            let r = status(ui, tone, t);
                            let why: Vec<String> = b.error.iter().cloned().chain(["problems", "fixable"].iter().flat_map(|k| b.list(k))).map(|t| sentence(&t)).collect();
                            if !why.is_empty() {
                                r.on_hover_text(why.join("\n"));
                            }
                        });
                        cell(ui, last_w, |ui| match self.last.get(&b.folder.to_lowercase()) {
                            Some(l) => {
                                ui.label(look::number(format!("{:.1} fps", l.fps), 15.0));
                                let day = nice_date(&l.session);
                                if link(ui, &format!("{}, {}", set_title(&l.set), day.rsplit_once(' ').map_or(day.as_str(), |(d, _)| d))).on_hover_text("Open this result").clicked() {
                                    ask = Some(Ask::Result(l.session.clone()));
                                }
                            }
                            None => {
                                ui.label(muted("Not tested yet"));
                            }
                        });
                        ui.menu_button("…", |ui| {
                            if ui.button("Open its folder").clicked() {
                                let _ = open::that(&b.folder);
                                ui.close();
                            }
                            if ui.button("Check again").clicked() {
                                ask = Some(Ask::Check(i));
                                ui.close();
                            }
                            let installed = b.info.as_ref().is_some_and(|v| v["agent"]["installed"].as_bool() == Some(true));
                            if installed && ui.add_enabled(b.busy.is_none(), egui::Button::new("Remove vi-bench's files…")).on_hover_text("Undoes Prepare").clicked() {
                                ask = Some(Ask::Unprepare(i));
                                ui.close();
                            }
                            if ui.button("Remove from the list").on_hover_text("The folder stays as it is").clicked() {
                                ask = Some(Ask::Remove(i));
                                ui.close();
                            }
                        });
                    });
                });
                if r.clicked() && ask.is_none() {
                    ask = Some(Ask::Toggle(i));
                }
                rule(ui);
            }
        });
        match ask {
            Some(Ask::Toggle(i)) => self.toggle(i),
            Some(Ask::Check(i)) => self.detect(i),
            Some(Ask::Prepare(i)) => self.confirm_prepare = Some((vec![i], false)),
            Some(Ask::Unprepare(i)) => self.confirm_unprepare = Some(i),
            Some(Ask::Remove(i)) => self.remove(i),
            Some(Ask::Show(i, dir)) => self.show_folder(i, dir),
            Some(Ask::Result(s)) => {
                self.pick(s);
                self.tab = Tab::Results;
            }
            None => {}
        }
    }

    /// What stands between a build and its first run, with the button that does it.
    fn build_needs(&self, ui: &mut egui::Ui, i: usize) -> Option<Ask> {
        let b = &self.builds[i];
        let mut ask = None;
        ui.spacing_mut().item_spacing.y = 5.0;
        if let Some(e) = &b.error {
            note(ui, Tone::Bad, e);
        }
        for t in b.list("problems") {
            note(ui, Tone::Bad, sentence(&t));
        }
        if !b.list("needs").is_empty()
            && ui.add_enabled(b.busy.is_none(), egui::Button::new("Choose the game folder…")).clicked()
            && let Some(d) = rfd::FileDialog::new().set_title("Pick the folder the game is in").pick_folder()
        {
            ask = Some(Ask::Show(i, d));
        }
        let fix = b.list("fixable");
        if !fix.is_empty() && b.busy.is_none() {
            for t in &fix {
                note(ui, Tone::Warn, sentence(t));
            }
            if ui.button("Prepare…").on_hover_text("Puts the vi-bench agent and the scene script into this folder").clicked() {
                ask = Some(Ask::Prepare(i));
            }
        }
        for t in b.list("notes") {
            wrapped(ui, muted(sentence(&t)));
        }
        ask
    }

    // ---- how to test them

    fn settings(&mut self, ui: &mut egui::Ui) {
        let before = serde_json::to_string(&self.saved).ok();
        ui.label(strong("Test", 16.0));
        ui.add_space(4.0);
        for k in KINDS {
            let on = self.saved.kind == k;
            let r = click_row(ui, ("kind", k as u8), false, Margin::symmetric(8, 6), |ui| {
                ui.horizontal(|ui| {
                    look::dot(ui, on);
                    ui.label(if on { strong(k.title(), 14.0) } else { RichText::new(k.title()) });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(muted(format!("{} min", k.facts().1))));
                });
            });
            if r.clicked() {
                self.saved.kind = k;
            }
        }
        wrapped(ui, muted(self.saved.kind.facts().2));

        ui.add_space(14.0);
        line(ui, "Repeats", |ui| {
            choices(ui, &mut self.saved.repeats, &[(1, "1".into()), (2, "2".into()), (3, "3".into()), (5, "5".into())]);
        });
        let who: Vec<String> = if self.with_setting() { vec!["as it is".into(), "with the setting".into()] } else { self.chosen().into_iter().map(|i| self.display(i)).collect() };
        if let Some((order, key)) = turns(&who, self.saved.repeats as usize) {
            line(ui, "Order", |ui| {
                ui.label(strong(order, 13.5)).on_hover_text("They take turns, so that a warmer card or a busy PC meets all of them alike.");
            });
            wrapped(ui, muted(key));
        }
        wrapped(
            ui,
            muted(match self.saved.repeats {
                1 => "One run can't tell a small change from chance.",
                2 => "Enough to see differences of about 4 %.",
                3 => "Enough to see differences of about 2 %.",
                _ => "Enough to see differences of about 1 %.",
            }),
        );

        ui.add_space(14.0);
        line(ui, "Ray tracing", |ui| {
            choices(ui, &mut self.saved.rt, &[(Rt::On, "On".into()), (Rt::Off, "Off".into())]);
        });
        ui.add_space(4.0);
        let mut lab = !self.saved.own_settings;
        line(ui, "Settings", |ui| {
            choices(ui, &mut lab, &[(true, "PortWatch".into()), (false, "My own".into())]);
        });
        self.saved.own_settings = !lab;
        wrapped(
            ui,
            muted(if lab {
                "What PortWatch's Lab asks for: 4K upscaled from 1440p, no frame generation. Every build also gets the same DLSS preset, without sharpening, depth of field or vignette. Your own settings stay as they are."
            } else {
                "Every build as it is set up. PortWatch doesn't take these results."
            }),
        );

        ui.add_space(14.0);
        look::check(ui, &mut self.saved.mute, "Mute the game")
            .on_hover_text("Mutes only the game, in the Windows volume mixer, until it closes. The game does the same work as with sound.");
        let alone = self.chosen().len() == 1;
        ui.add_enabled_ui(alone, |ui| look::check(ui, &mut self.saved.use_setting, "Test a setting on this build"))
            .response
            .on_hover_text("The build takes turns with itself: once as it is, once with the setting.")
            .on_disabled_hover_text("Only with a single build ticked");
        if self.with_setting() {
            ui.add(egui::TextEdit::singleline(&mut self.saved.compare_setting).hint_text("NAME=VALUE").desired_width(f32::INFINITY).margin(Margin::symmetric(8, 6)));
            wrapped(ui, muted("A setting the build reads from its environment. Several: separate them with commas."));
        }
        if before != serde_json::to_string(&self.saved).ok() {
            self.save();
        }
    }

    /// Why the run can't start now.
    pub fn blocked(&self) -> Option<(Tone, String)> {
        let chosen = self.chosen();
        let named = |f: &dyn Fn(usize) -> bool| chosen.iter().copied().find(|&i| f(i)).map(|i| self.display(i));
        if self.engine.is_none() {
            return Some((Tone::Bad, "vi-bench's engine is missing: reinstall vi-bench.".into()));
        }
        if chosen.is_empty() {
            return Some((Tone::Quiet, "Tick a build first.".into()));
        }
        if named(&|i| self.builds[i].busy.is_some()).is_some() {
            return Some((Tone::Quiet, "One moment: the build is being checked.".into()));
        }
        if let Some(n) = named(&|i| !self.builds[i].ready() && !self.builds[i].list("problems").is_empty() || self.builds[i].error.is_some()) {
            return Some((Tone::Bad, format!("{n} can't run yet. The list says why.")));
        }
        if let Some(n) = named(&|i| !self.builds[i].ready() && self.builds[i].list("fixable").is_empty()) {
            return Some((Tone::Warn, format!("{n} isn't checked yet: click Check all again.")));
        }
        if self.with_setting()
            && let Err(why) = parse_env(&self.saved.compare_setting)
        {
            return Some((Tone::Warn, why));
        }
        if self.scanning.is_some() || self.sessions_rx.is_some() || self.compare_rx.is_some() || self.builds.iter().any(|b| b.busy.is_some()) {
            return Some((Tone::Quiet, "One moment: vi-bench is still reading.".into()));
        }
        None
    }

    fn start_box(&mut self, ui: &mut egui::Ui) {
        let builds = if self.with_setting() { 2 } else { self.chosen().len() };
        let runs = builds * self.saved.repeats as usize;
        let blocked = self.blocked();
        if runs > 0 {
            ui.horizontal(|ui| {
                ui.label(strong(format!("About {}", duration(self.saved.kind.facts().1 * runs as f32)), 15.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(muted(count(runs, "run"))));
            });
        }
        if primary(ui, blocked.is_none(), "Start", vec2(ui.available_width(), 40.0)).clicked() {
            match self.unprepared() {
                new if new.is_empty() => self.start(),
                new => self.confirm_prepare = Some((new, true)),
            }
        }
        match blocked {
            Some((tone, why)) => note(ui, tone, why),
            None => wrapped(ui, muted("The game opens and closes by itself. Keep your hands off the PC until it is done.")),
        };
    }

    // ---- the running benchmark

    fn progress(&mut self, ui: &mut egui::Ui) {
        let Some(run) = &mut self.run else { return };
        let live = run.proc.is_some();
        ui.horizontal(|ui| {
            ui.heading(match (live, run.stopped) {
                (true, true) => "Stopping".to_string(),
                (true, false) => format!("{} is running", run.kind.title()),
                (false, true) => "Stopped".into(),
                (false, false) => format!("{} finished", run.kind.title()),
            });
            if live {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (text, hint) = if run.stopped {
                        ("End it now", "Ends vi-bench's engine and the game at once. Finished runs stay in the results.")
                    } else {
                        ("Stop", "Closes the game. Finished runs are kept.")
                    };
                    if ui.add(egui::Button::new(text).min_size(vec2(100.0, 32.0))).on_hover_text(hint).clicked() {
                        let asked = !run.stopped && run.proc.as_mut().is_some_and(|p| p.ask_stop());
                        if !asked && let Some(mut p) = run.proc.take() {
                            p.stop();
                        }
                        run.stopped = true;
                    }
                });
            }
        });
        let mut show = false;
        let mut back = false;
        if live {
            live_part(ui, run);
        } else {
            ui.add_space(4.0);
            if let Some(r) = &run.result {
                let (t, tone) = result_text(r, run.stopped);
                note(ui, tone, t);
            } else if !run.stopped {
                note(ui, Tone::Bad, "The engine ended without a result. Its log below says more.");
            }
            ui.add_space(8.0);
            let has_result = run.session.is_some() && run.result.as_ref().is_some_and(|r| r["summary"].is_string());
            ui.horizontal(|ui| {
                show = has_result && primary(ui, true, "Show the result", vec2(150.0, 36.0)).clicked();
                back = ui.add(egui::Button::new("New run").min_size(vec2(100.0, 36.0))).clicked();
            });
        }
        ui.add_space(18.0);
        run_table(ui, run);
        for f in run.finished_runs.iter().filter(|f| f.status != "done") {
            let name = run.builds.iter().find(|b| b.variant == f.variant).map_or(f.variant.as_str(), |b| b.name.as_str());
            let why = f.reason.clone().unwrap_or_else(|| sentence(&f.status.replace('_', " ")));
            note(ui, if f.status == "saves_touched" { Tone::Bad } else { Tone::Warn }, format!("A run of {name} failed: {why}"));
        }
        ui.add_space(14.0);
        egui::CollapsingHeader::new(muted("Engine log")).default_open(false).show(ui, |ui| {
            egui::Frame::new().fill(colors(ui).side).corner_radius(5).inner_margin(Margin::same(10)).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(260.0).stick_to_bottom(true).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.style_mut().interaction.selectable_labels = true; // nothing to click here, and worth copying
                    for l in &run.log {
                        ui.label(RichText::new(l).monospace().size(12.0).weak());
                    }
                });
            });
        });
        if show && let Some(s) = run.session.as_deref().and_then(session_name) {
            self.pick(s);
            self.tab = Tab::Results;
            self.res_tab = ResTab::Overview;
        }
        if show || back {
            self.run = None;
        }
    }
}

/// A setting's name on the left, its control on the right.
fn line(ui: &mut egui::Ui, name: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.label(name);
        ui.with_layout(Layout::right_to_left(Align::Center), add);
    });
}

fn live_part(ui: &mut egui::Ui, run: &RunView) {
    let p = colors(ui);
    if !run.cpu_busy.is_empty() {
        note(ui, Tone::Warn, format!("Other programs keep the processor busy, which can cause stutters: {}. Best stop, close them and start again.", run.cpu_busy.join(", ")));
    }
    if !run.gpu_busy.is_empty() {
        note(ui, Tone::Warn, format!("Other programs are using the GPU, so the result may be too low: {}. Best stop, close them and start again.", run.gpu_busy.join(", ")));
    }
    let scenes = if run.scenes > 0 { run.scene.saturating_sub(1) as f32 / run.scenes as f32 } else { 0.0 };
    let share = ((run.i.saturating_sub(1) as f32 + scenes) / run.total.max(1) as f32).clamp(0.0, 1.0);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 40.0;
        look::figure(ui, &run.i.max(1).to_string(), &format!("of {}", run.total.max(1)), "Run", 38.0);
        let (t, u) = clock(run.started.elapsed().as_secs());
        look::figure(ui, &t, u, "Since the start", 38.0);
        look::figure(ui, &((run.seconds_left() / 60.0).ceil().max(1.0) as u32).to_string(), "min", "Left, about", 38.0);
    });
    ui.add_space(8.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), egui::Sense::hover());
    ui.painter().rect_filled(r, 2.0, p.picked);
    ui.painter().rect_filled(egui::Rect::from_min_size(r.min, vec2(r.width() * share, 4.0)), 2.0, p.text);
    ui.add_space(10.0);
    let now = STAGES.iter().position(|(k, _)| *k == run.stage).unwrap_or(0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (i, (_, t)) in STAGES.iter().enumerate() {
            ui.label(if i == now { strong(*t, 14.0) } else { muted(*t).size(14.0) });
        }
    });
    let mut what = run.note.clone();
    if run.stopped {
        what = "Closing the game and keeping the finished runs.".into();
    } else if run.scenes > 0 {
        what = format!("Scene {} of {}: {}", run.scene, run.scenes, scene_title(&run.phase));
        if let Some(s) = run.phase_until.map(|t| t.saturating_duration_since(Instant::now()).as_secs()).filter(|s| *s > 0) {
            what += &format!(", {s} s left");
        }
    }
    ui.label(muted(what));
}

fn clock(s: u64) -> (String, &'static str) {
    if s >= 3600 { (format!("{}:{:02}", s / 3600, s / 60 % 60), "h") } else { (format!("{}:{:02}", s / 60, s % 60), "min") }
}

/// The order of the runs in letters, "A B A B", and who is who. Nothing to say about a build on its own.
fn turns(who: &[String], repeats: usize) -> Option<(String, String)> {
    let letter = |i: usize| char::from(b'A' + (i % 26) as u8).to_string();
    if who.len() < 2 {
        return None;
    }
    let round = (0..who.len()).map(letter).collect::<Vec<_>>().join(" ");
    let order = if who.len() * repeats <= 10 { vec![round; repeats].join(" ") } else { format!("{round}, {repeats} times") };
    Some((order, who.iter().enumerate().map(|(i, n)| format!("{} = {n}", letter(i))).collect::<Vec<_>>().join(", ")))
}

/// Every run of the session: a row for each build, a column for each turn.
fn run_table(ui: &mut egui::Ui, run: &RunView) {
    let builds = run.builds.len().max(1);
    let turns = (run.total as usize).div_ceil(builds).max(1);
    section(ui, "Runs");
    let mut cols = vec![Col::left("Build", (ui.available_width() - turns as f32 * 106.0).clamp(160.0, 420.0))];
    cols.extend((1..=turns).map(|n| Col::right(format!("Turn {n}"), 90.0)));
    let rows: Vec<Vec<Cell>> = run
        .builds
        .iter()
        .map(|b| {
            let done: Vec<&FinishedRun> = run.finished_runs.iter().filter(|f| f.variant == b.variant && f.status == "done").collect();
            let mut row = vec![Cell::strong(&b.name).tip(&b.exact)];
            for n in 0..turns {
                row.push(match done.get(n) {
                    Some(f) => f.fps.map_or(Cell::new("Done"), |x| Cell::new(format!("{x:.1} fps"))),
                    None if n == done.len() && run.proc.is_some() && run.variant == b.variant && !run.stopped => {
                        Cell::strong(if run.attempt > 1 { format!("Try {}", run.attempt) } else { "Playing".into() })
                    }
                    None => Cell::weak("–"),
                });
            }
            row
        })
        .collect();
    look::table(ui, "runs", &cols, &rows);
    if run.finished_runs.iter().any(|f| f.fps.is_some()) {
        ui.label(muted(if run.kind == Kind::Synthetic { "Average fps of the four scenes." } else { "Average fps of the gameplay scenes." }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_take_turns() {
        let who = |n: usize| (0..n).map(|i| format!("Build {i}")).collect::<Vec<_>>();
        assert_eq!(turns(&who(2), 2), Some(("A B A B".into(), "A = Build 0, B = Build 1".into())));
        assert_eq!(turns(&who(4), 3).unwrap().0, "A B C D, 3 times");
        assert_eq!(turns(&who(1), 5), None);
    }

    #[test]
    fn every_kind_is_offered_and_has_words() {
        for k in KINDS {
            assert_ne!(k.title(), k.set());
        }
        assert_eq!(clock(3725), ("1:02".into(), "h"));
    }
}
