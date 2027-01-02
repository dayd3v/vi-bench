//! The Results page: the sessions on the left, the open one on the right. Its overview comes first; comparing it
//! with another result and sending it to PortWatch are parts of their own.

use std::path::Path;

use eframe::egui::{self, Align, Layout, Margin, RichText, vec2};
use serde_json::Value;

use crate::look::{self, Cell, Col, Tone, choices, click_row, figure, muted, note, primary, rest, rule, section, status, strong, wrapped};
use crate::names::{count, long_date, real_gameplay, scene_title, sentence, set_title, verdict, words};
use crate::{App, BUSY_TIP, Joined, Line, ResTab};

/// What the table of scenes shows when there is more than one build.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Metric {
    #[default]
    Fps,
    Low,
    Gpu,
    Stutters,
}

impl Metric {
    fn key(self) -> &'static str {
        match self {
            Metric::Fps => "fps_avg",
            Metric::Low => "fps_low1",
            Metric::Gpu => "gpu_mean",
            Metric::Stutters => "stutters",
        }
    }
    fn more_is_better(self) -> bool {
        matches!(self, Metric::Fps | Metric::Low)
    }
}

const STUTTER_TIP: &str = "A stutter is a frame that took over 1.5 times as long as the scene's typical frame. The number varies a lot between runs: small differences mean nothing.";

impl App {
    pub fn results_tab(&mut self, ctx: &egui::Context) {
        let p = look::page_colors(ctx);
        egui::SidePanel::left("sessions").resizable(false).exact_width(320.0).frame(egui::Frame::new().fill(p.side).inner_margin(Margin::symmetric(14, 18))).show(ctx, |ui| self.results_list(ui));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(p.page).inner_margin(Margin::symmetric(28, 18))).show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_max_width((ui.available_width() - 14.0).min(1120.0)); // the scroll bar's place
                self.result(ui);
            });
        });
    }

    fn results_list(&mut self, ui: &mut egui::Ui) {
        let mut groups: Vec<&String> = self.summaries.iter().flat_map(|s| &s.groups).collect();
        groups.sort_by_key(|g| g.to_lowercase());
        groups.dedup();
        const ALL: &str = "All builds";
        let mut only = self.only.clone().filter(|o| groups.contains(&o));
        egui::ComboBox::from_id_salt("only").width(ui.available_width()).selected_text(only.as_deref().unwrap_or(ALL)).show_ui(ui, |ui| {
            ui.selectable_value(&mut only, None, ALL);
            for g in groups {
                ui.selectable_value(&mut only, Some(g.clone()), g);
            }
        });
        self.only = only;
        if let Some(e) = &self.sessions_err {
            note(ui, Tone::Bad, e);
        }
        ui.add_space(6.0);
        let shown: Vec<usize> = (0..self.summaries.len()).filter(|&i| self.only.as_ref().is_none_or(|o| self.summaries[i].groups.contains(o))).collect();
        if shown.is_empty() {
            ui.label(muted(if self.sessions_rx.is_some() { "Reading the results…" } else { "No results yet." }));
            return;
        }
        let mut pick = None;
        ui.spacing_mut().item_spacing.y = 2.0;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, 48.0, shown.len(), |ui, range| {
            for &i in &shown[range] {
                let s = &self.summaries[i];
                let on = self.picked.as_ref() == Some(&s.session);
                let r = click_row(ui, ("result", &s.session), on, Margin::symmetric(10, 6), |ui| {
                    ui.set_height(36.0);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.spacing_mut().interact_size.y = 0.0;
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if let Some(f) = s.fps {
                                ui.label(look::number(format!("{f:.1}"), 15.0)).on_hover_text("Average fps of the gameplay scenes");
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(strong(&s.title, 14.0)).truncate()).on_hover_text(&s.title));
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if let Some((tone, t)) = s.state {
                                ui.label(RichText::new(t).size(12.5));
                                look::symbol(ui, tone);
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(muted(&s.about).size(12.5)).truncate()));
                        });
                    });
                });
                if r.clicked() {
                    pick = Some(s.session.clone());
                }
            }
        });
        if let Some(s) = pick {
            self.pick(s);
        }
    }

    // ---- the open result

    fn result(&mut self, ui: &mut egui::Ui) {
        let Some(j) = self.open_result() else {
            ui.heading("Results");
            ui.label(muted(if self.sessions_rx.is_some() { "Reading the results…" } else { "Start a benchmark on the Run page. Its result shows up here." }));
            return;
        };
        let first = &j.entries[0];
        ui.horizontal(|ui| {
            ui.heading(match j.lines.len() {
                1 | 2 => j.lines.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(" and "),
                n => format!("{n} builds"),
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let open = |e: &Value| drop(open::that(e["path"].as_str().unwrap_or("")));
                if j.entries.len() == 1 {
                    if ui.button("Open folder").on_hover_text("Logs, frame times and pictures").clicked() {
                        open(first);
                    }
                } else {
                    ui.menu_button("Open folder", |ui| {
                        for e in &j.entries {
                            if ui.button(e["group"].as_str().unwrap_or("?")).clicked() {
                                open(e);
                                ui.close();
                            }
                        }
                    });
                }
            });
        });
        let turns = j.lines.iter().flat_map(|l| &l.phases).filter_map(|p| p["runs"].as_u64()).max().unwrap_or(0);
        let mut about = format!("{} · {}", set_title(first["set"].as_str().unwrap_or("")), long_date(&j.session));
        if turns > 0 {
            about += &format!(" · {}{}", count(turns as usize, "run"), if j.lines.len() > 1 { " each" } else { "" });
        }
        if let [l] = j.lines.as_slice() {
            about += &format!(" · {}", l.exact);
        }
        wrapped(ui, muted(about));
        for (tone, t) in warnings(&j) {
            note(ui, tone, t);
        }
        ui.add_space(8.0);

        let measured = j.lines.iter().any(|l| !l.phases.is_empty());
        let mut parts = vec![];
        if measured {
            parts.extend([(ResTab::Overview, "Overview"), (ResTab::Compare, "Compare")]);
        }
        if j.lines.iter().any(|l| l.report.is_some()) {
            parts.push((ResTab::PortWatch, "Send to PortWatch"));
        }
        if parts.is_empty() {
            note(ui, Tone::Bad, "Nothing was measured: the run failed before that. The logs in its folder say more.");
            return;
        }
        if !parts.iter().any(|(t, _)| *t == self.res_tab) {
            self.res_tab = parts[0].0;
        }
        look::tabs(ui, &mut self.res_tab, &parts);
        match self.res_tab {
            ResTab::Overview if j.lines.len() == 1 => self.one_build(ui, &j.lines[0]),
            ResTab::Overview => self.many_builds(ui, &j),
            ResTab::Compare => self.compare_part(ui, &j),
            ResTab::PortWatch => self.portwatch_part(ui, &j),
        }
    }

    fn one_build(&mut self, ui: &mut egui::Ui, l: &Line) {
        let fps = |k: &str| l.report.as_ref().and_then(|r| r[k].as_f64());
        let rep = l.report.as_ref().and_then(|r| r["path"].as_str()).map(String::from).and_then(|p| self.report(&p)).unwrap_or_default();
        let m = &rep["measured"];
        if let Some(avg) = fps("fps_avg") {
            ui.horizontal(|ui| {
                // smaller where the window is small, so that all five fit
                let (gap, size) = if ui.available_width() < 700.0 { (24.0, 34.0) } else { (38.0, 44.0) };
                ui.spacing_mut().item_spacing.x = gap;
                figure(ui, &format!("{avg:.1}"), "fps", "Average", size);
                if let Some(x) = fps("fps_low") {
                    figure(ui, &format!("{x:.1}"), "fps", "1 % low", size);
                }
                if let Some(x) = stutters_a_minute(l) {
                    figure(ui, &format!("{x:.1}"), "a minute", "Stutters", size);
                }
                for (k, t) in [("vram_gb", "Video memory"), ("ram_gb", "Memory")] {
                    if let Some(x) = m[k].as_f64() {
                        figure(ui, &format!("{x:.1}"), "GB", t, size);
                    }
                }
            });
            wrapped(ui, muted("From the gameplay scenes: the game's own crowds and traffic, on foot and driving."));
        }
        let top = highest(std::slice::from_ref(l), "fps_avg");
        for (title, about, real) in SCENES {
            let rows: Vec<Vec<Cell>> = l
                .phases
                .iter()
                .filter(|p| real_gameplay(p["phase"].as_str().unwrap_or("")) == real)
                .map(|p| {
                    let runs = p["runs"].as_u64().unwrap_or(0);
                    vec![
                        Cell::new(scene_title(p["phase"].as_str().unwrap_or(""))),
                        Cell::strong(dec(&p["fps_avg"], 1)).bar(share(&p["fps_avg"], top), look::series(ui, 0)),
                        Cell::new(dec(&p["fps_low1"], 1)),
                        Cell::new(dec(&p["gpu_mean"], 1)),
                        Cell::new(dec(&p["stutters"], 0)).tip(p["longest_ms"].as_f64().map_or(String::new(), |x| format!("Longest frame {x:.0} ms. {STUTTER_TIP}"))),
                        match p["fps_avg_sd_pct"].as_f64() {
                            Some(x) if runs > 1 => Cell::weak(format!("± {x:.1} %")),
                            _ => Cell::weak("–"),
                        },
                    ]
                })
                .collect();
            if rows.is_empty() {
                continue;
            }
            section(ui, title);
            wrapped(ui, muted(about));
            let widths = look::fit(ui, 150.0, [250.0, 72.0, 72.0, 72.0, 92.0]);
            let cols = [
                Col::left("Scene", rest(ui, &widths)),
                Col::left("Average fps", widths[0]),
                Col::right("1 % low", widths[1]),
                Col::right("GPU ms", widths[2]),
                Col::right("Stutters", widths[3]),
                Col::right("Between runs", widths[4]),
            ];
            look::table(ui, title, &cols, &rows);
        }
    }

    fn many_builds(&mut self, ui: &mut egui::Ui, j: &Joined) {
        let fps = |l: &Line, k: &str| l.report.as_ref().and_then(|r| r[k].as_f64());
        let mut order: Vec<usize> = (0..j.lines.len()).filter(|&i| fps(&j.lines[i], "fps_avg").is_some()).collect();
        order.sort_by(|&a, &b| fps(&j.lines[b], "fps_avg").partial_cmp(&fps(&j.lines[a], "fps_avg")).unwrap_or(std::cmp::Ordering::Equal));
        if let Some(best) = order.first().and_then(|&i| fps(&j.lines[i], "fps_avg")).filter(|b| *b > 0.0) {
            ui.label(strong("Gameplay scenes together", 16.0));
            wrapped(ui, muted("The game's own crowds and traffic, on foot and driving."));
            let widths = look::fit(ui, 150.0, [340.0, 72.0, 110.0, 90.0]);
            let cols = [Col::left("Build", rest(ui, &widths)), Col::left("Average fps", widths[0]), Col::right("1 % low", widths[1]), Col::right("Stutters a minute", widths[2]), Col::right("To the fastest", widths[3])];
            let rows: Vec<Vec<Cell>> = order
                .iter()
                .map(|&i| {
                    let l = &j.lines[i];
                    let avg = fps(l, "fps_avg").unwrap_or(0.0);
                    vec![
                        Cell::strong(&l.name).key(look::series(ui, i)).tip(format!("{}\n{}", l.name, l.exact)),
                        Cell::strong(format!("{avg:.1}")).bar((avg / best) as f32, look::series(ui, i)),
                        Cell::new(fps(l, "fps_low").map_or("–".into(), |x| format!("{x:.1}"))),
                        Cell::new(stutters_a_minute(l).map_or("–".into(), |x| format!("{x:.1}"))).tip(STUTTER_TIP),
                        if avg < best { Cell::new(format!("−{:.1} %", 100.0 * (1.0 - avg / best))) } else { Cell::weak("–") },
                    ]
                })
                .collect();
            look::table(ui, "builds", &cols, &rows);
            wrapped(ui, muted("Whether a small difference is real or chance: Compare says so for every scene."));
        }
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            ui.label(strong("Scenes", 16.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                choices(ui, &mut self.metric, &[(Metric::Fps, "Average fps".into()), (Metric::Low, "1 % low".into()), (Metric::Gpu, "GPU ms".into()), (Metric::Stutters, "Stutters".into())]);
            });
        });
        let metric = self.metric;
        let n = j.lines.len() as f32;
        let each = ((ui.available_width() - 270.0) / n - 16.0).clamp(64.0, 150.0);
        let mut cols = vec![Col::left("", rest(ui, &vec![each; j.lines.len()]))];
        cols.extend(j.lines.iter().enumerate().map(|(i, l)| Col { key: Some(look::series(ui, i)), ..Col::left(&l.name, each) }));
        for (title, _, real) in SCENES {
            let mut scenes: Vec<&str> = vec![];
            for p in j.lines.iter().flat_map(|l| &l.phases) {
                let sc = p["phase"].as_str().unwrap_or("");
                if real_gameplay(sc) == real && !scenes.contains(&sc) {
                    scenes.push(sc);
                }
            }
            if scenes.is_empty() {
                continue;
            }
            let rows: Vec<Vec<Cell>> = scenes
                .iter()
                .map(|sc| {
                    let of = |l: &Line| l.phases.iter().find(|p| p["phase"].as_str() == Some(*sc)).cloned().unwrap_or_default();
                    let values: Vec<Option<f64>> = j.lines.iter().map(|l| of(l)[metric.key()].as_f64()).collect();
                    let best = values.iter().flatten().copied().reduce(|a, b| if metric.more_is_better() { a.max(b) } else { a.min(b) });
                    let mut row = vec![Cell::new(scene_title(sc))];
                    row.extend(j.lines.iter().zip(&values).map(|(l, v)| match v {
                        Some(x) => {
                            let t = if metric == Metric::Stutters { format!("{x:>5.0}") } else { format!("{x:>5.1}") }.replace(' ', "\u{2007}");
                            let c = if Some(*x) == best && metric != Metric::Stutters { Cell::strong(t) } else { Cell::new(t) };
                            c.tip(scene_tip(&l.name, &of(l)))
                        }
                        None => Cell::weak("\u{2007}\u{2007}\u{2007}–"),
                    }));
                    row
                })
                .collect();
            cols[0].title = title.into();
            look::table(ui, title, &cols, &rows);
            ui.add_space(14.0);
        }
        wrapped(ui, muted("The best value of each scene is bold. Point at a number for the rest of what was measured."));
    }

    /// Two results against each other: builds of this session, or of any other.
    fn compare_part(&mut self, ui: &mut egui::Ui, j: &Joined) {
        if self.running() {
            note(ui, Tone::Quiet, BUSY_TIP);
            return;
        }
        wrapped(ui, muted("Two results, scene by scene. A difference that is within the scatter between runs is not called one."));
        ui.add_space(4.0);
        let before = self.pair.clone();
        let mut mine = j.lines.iter().filter(|l| !l.phases.is_empty()).map(|l| l.key.clone());
        if self.pair[0].is_none() {
            self.pair[0] = mine.next();
            self.pair[1] = mine.next();
        }
        ui.horizontal(|ui| {
            for (n, id) in [(0, "first"), (1, "second")] {
                let text = self.pair[n].as_ref().and_then(|k| self.comparable.iter().find(|(c, _)| c == k)).map_or("Pick a result", |(_, t)| t.as_str());
                let mut now = self.pair[n].clone();
                egui::ComboBox::from_id_salt(id).width(((ui.available_width() - 40.0) / (2 - n) as f32).min(440.0)).selected_text(text).show_ui(ui, |ui| {
                    // the ones that took turns with each other come first
                    let (same, others): (Vec<_>, Vec<_>) = self.comparable.iter().partition(|(k, _)| k.split(':').next() == Some(&j.session));
                    for (k, t) in same.into_iter().chain(others) {
                        ui.selectable_value(&mut now, Some(k.clone()), t);
                    }
                });
                self.pair[n] = now;
                if n == 0 {
                    ui.label(muted("and"));
                }
            }
        });
        if self.pair != before
            && let [Some(a), Some(b)] = self.pair.clone()
            && a != b
        {
            self.compare(a, b);
        }
        if self.compare_rx.is_some() {
            ui.label(muted("Comparing…"));
            return;
        }
        let Some(c) = &self.compared else { return };
        if c["exit_code"].as_i64() != Some(0) {
            note(ui, Tone::Bad, sentence(c["reason"].as_str().unwrap_or("The comparison failed.")));
            return;
        }
        for w in words(&c["warnings"]) {
            note(ui, Tone::Warn, sentence(w));
        }
        ui.add_space(6.0);
        let side = |k: &str| c[k]["label"].as_str().unwrap_or("").to_string();
        let (a, b) = (side("a"), side("b"));
        // the builds' names say enough, unless it is the same build twice
        let whole = |n: usize| self.pair[n].as_ref().and_then(|k| self.comparable.iter().find(|(c, _)| c == k)).map_or("", |(_, t)| t.as_str());
        let parts: Vec<Vec<&str>> = (0..2).map(|n| whole(n).split(" · ").collect()).collect();
        let name = |n: usize| {
            let p = &parts[n];
            let build = p[..p.len().saturating_sub(2)].join(" · ");
            if parts[0].split_last_chunk::<2>().map(|(b, _)| b) == parts[1].split_last_chunk::<2>().map(|(b, _)| b) { p.iter().rev().nth(1).unwrap_or(&"").to_string() } else { build }
        };
        let table = c["phases"].as_array().cloned().unwrap_or_default();
        let fps = |ph: &Value, who: &str| table.iter().find(|t| &t["phase"] == ph && t["variant"].as_str() == Some(who)).and_then(|t| t["fps_avg"].as_f64());
        let rows: Vec<Vec<Cell>> = c["comparison"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| r["metric"].as_str() == Some("fps_avg"))
            .filter_map(|r| {
                let (x, y) = (fps(&r["phase"], &a)?, fps(&r["phase"], &b)?);
                let clear = matches!(r["verdict"].as_str(), Some("better" | "worse"));
                let t = verdict(r);
                Some(vec![Cell::new(scene_title(r["phase"].as_str().unwrap_or(""))), Cell::new(format!("{x:.1}")), Cell::new(format!("{y:.1}")), if clear { Cell::strong(t) } else { Cell::weak(t) }])
            })
            .collect();
        let side = ((ui.available_width() - 420.0) / 2.0).clamp(90.0, 170.0);
        let widths = [side, side, 210.0];
        let cols = [Col::left("Scene", rest(ui, &widths)), Col::right(name(0), widths[0]), Col::right(name(1), widths[1]), Col::left("The second is", widths[2])];
        look::table(ui, "compare", &cols, &rows);
        ui.label(muted("Average fps."));
    }

    // ---- PortWatch

    /// The numbers, the picture and everything PortWatch's form asks for. Nothing is sent from here.
    fn portwatch_part(&mut self, ui: &mut egui::Ui, j: &Joined) {
        let with: Vec<usize> = (0..j.lines.len()).filter(|&i| j.lines[i].report.is_some()).collect();
        if !with.contains(&self.card_line) {
            self.card_line = with[0];
        }
        if with.len() > 1 {
            let items: Vec<(usize, String)> = with.iter().map(|&i| (i, j.lines[i].name.clone())).collect();
            ui.horizontal_wrapped(|ui| choices(ui, &mut self.card_line, &items));
            ui.add_space(8.0);
        }
        let path = j.lines[self.card_line].report.as_ref().and_then(|r| r["path"].as_str()).unwrap_or("").to_string();
        let Some(rep) = self.report(&path) else {
            note(ui, Tone::Bad, "This report can't be read. The logs in the result's folder say more.");
            return;
        };
        if rep["ok"].as_bool() == Some(false) {
            note(ui, Tone::Bad, format!("There is no report for this build: {}", rep["reason"].as_str().unwrap_or("the run failed")));
            return;
        }
        let wide = ui.available_width();
        if wide >= 820.0 {
            let left = (wide * 0.42).floor();
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 32.0;
                look::cell(ui, left, |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    self.report_picture(ui, &rep, left);
                });
                look::cell(ui, wide - left - 32.0, |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    self.report_form(ui, &rep);
                });
            });
        } else {
            self.report_picture(ui, &rep, wide.min(640.0));
            ui.add_space(12.0);
            self.report_form(ui, &rep);
        }
    }

    fn report_picture(&mut self, ui: &mut egui::Ui, rep: &Value, width: f32) {
        if rep["lab_ready"].as_bool().unwrap_or(true) {
            status(ui, Tone::Good, "Ready for PortWatch");
        } else {
            let why = match rep["not_ready"].as_str() {
                Some("own_settings") => "Not for PortWatch: it ran with your own settings",
                Some("no_screenshot") => "Not for PortWatch: there is no picture",
                Some("screenshot_size") => "Not for PortWatch: the picture isn't 4K",
                Some("settings") => "Not for PortWatch: check the settings",
                _ => "Not ready for PortWatch",
            };
            note(ui, Tone::Warn, why);
        }
        for w in words(&rep["warnings"]) {
            note(ui, Tone::Warn, sentence(w));
        }
        ui.add_space(4.0);
        let Some(shot) = rep["screenshot"].as_str().map(String::from) else {
            ui.label(muted("This run took no picture."));
            return;
        };
        if self.shot.as_ref().map(|(p, _, _)| p != &shot).unwrap_or(true) {
            self.shot = load_thumb(&self.ctx, &shot).map(|(t, sz)| (shot.clone(), t, sz));
        }
        if let Some((_, tex, sz)) = &self.shot {
            let h = width * sz[1] as f32 / sz[0] as f32;
            let img = ui.add(egui::Image::new(egui::load::SizedTexture::new(tex.id(), egui::vec2(width, h))).corner_radius(5).sense(egui::Sense::click()));
            if img.on_hover_text("Open the full picture").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                let _ = open::that(&shot);
            }
        } else {
            ui.label(muted("The picture can't be shown."));
        }
        ui.horizontal(|ui| {
            if ui.button("Copy picture").on_hover_text("Then paste it into #evidence on Discord").clicked() {
                match copy_image(&shot) {
                    Ok(()) => self.toast("Picture copied"),
                    Err(e) => self.toast(format!("Couldn't copy the picture: {e}")),
                }
            }
            if ui.button("Show in folder").clicked() {
                let _ = open::that(Path::new(&shot).parent().unwrap_or(Path::new(".")));
            }
        });
    }

    fn report_form(&mut self, ui: &mut egui::Ui, rep: &Value) {
        const UNKNOWN: &str = "As the build sets it";
        let f = &rep["form"];
        let lab_ready = rep["lab_ready"].as_bool().unwrap_or(true);
        let mut copied = None;
        ui.label(strong("How to send it", 16.0));
        let step = |ui: &mut egui::Ui, n: &str, t: &str| {
            ui.horizontal_top(|ui| {
                ui.label(muted(n));
                wrapped(ui, RichText::new(t).size(13.5));
            });
        };
        step(ui, "1", "Copy the picture and paste it into #evidence on Discord. The bot there checks that it is 4K.");
        step(ui, "2", "Right-click your post and choose Copy Message Link.");
        step(ui, "3", if lab_ready { "Open the report form, tick \"I followed the rule\" and copy these values into it." } else { "Open the report form and copy these values into it." });
        let log = rep["frame_log"]["path"].as_str();
        if log.is_some() {
            step(ui, "4", "For more points, add the frame-time log under \"Frame-time log\". It has the same frames as the numbers here.");
        } else if let Some(why) = rep["frame_log"]["reason"].as_str() {
            wrapped(ui, muted(format!("There is no frame-time log: {why}.")));
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if primary(ui, true, "Open the report form", vec2(170.0, 32.0)).clicked() {
                let _ = open::that(rep["form_url"].as_str().unwrap_or("https://portwatch-vi.xyz/lab/#report"));
            }
            if let Some(log) = log
                && ui.add(egui::Button::new("Copy the log's path").min_size(vec2(0.0, 32.0))).on_hover_text("Paste it as the file name in the form's file window").clicked()
            {
                ui.ctx().copy_text(log.to_string());
                copied = Some("the log's path");
            }
        });
        ui.add_space(10.0);
        let upscaler = match f["upscaler"].as_str().unwrap_or("") {
            "dlss" => "DLSS, Quality",
            "fsr" => "FSR, Quality",
            "xess" => "XeSS, Ultra Quality",
            "" => UNKNOWN,
            other => other,
        }
        .to_string();
        let num = |v: &Value| v.as_f64().map(|x| if x.fract() == 0.0 { format!("{x:.0}") } else { format!("{x}") }).unwrap_or_else(|| "–".into());
        let rows: Vec<(&str, String, &str)> = vec![
            ("Build", rep["lab_build_name"].as_str().unwrap_or("Pick it in the form").to_string(), "The PortWatch Lab build this most likely is"),
            ("PC", f["pc"].as_str().unwrap_or("").to_string(), "Pick your PC in the form (Add or change a PC if it isn't there)."),
            ("Version", f["version"].as_str().unwrap_or("").to_string(), "The build's version, commit and build date"),
            ("Upscaler", upscaler, ""),
            ("Ray tracing", match f["rt"].as_str() { Some("off") => "Off", Some(_) => "On", None => UNKNOWN }.into(), ""),
            ("How far it got", "Playable".into(), "The benchmark proves \"In the world\"; choose Playable if you've played it."),
            ("Time played", format!("{} min", num(&f["minutes"])), "This run only; add your own play time."),
            ("Crashes", num(&f["crashes"]), ""),
            ("Average fps", num(&f["fps_avg"]), "Real gameplay scenes, all their frames"),
            ("Lowest fps", num(&f["fps_low"]), "1% low: the mean of the slowest 1 % of frames"),
            ("Highest fps", num(&f["fps_max"]), "The mean of the fastest 1 % of frames"),
            ("Video memory", format!("{} GB", num(&f["vram_gb"])), "Peak dedicated GPU memory of the game while measuring"),
            ("RAM", format!("{} GB", num(&f["ram_gb"])), "Peak private memory of the game while measuring"),
            ("Screenshot link", "Your #evidence message link".into(), "Post the picture in #evidence, then Copy Message Link."),
            ("Notes", f["note"].as_str().unwrap_or("").to_string(), "Fps and memory go here: the form has no fields for them."),
        ];
        let value_w = (ui.available_width() - 118.0 - 56.0 - 24.0).max(120.0);
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = 20.0;
            ui.spacing_mut().button_padding = vec2(8.0, 1.0);
            ui.spacing_mut().item_spacing.y = 3.0;
            rule(ui);
            for (k, v, hint) in rows {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let name = look::cell(ui, 118.0, |ui| ui.label(muted(k)));
                    if !hint.is_empty() {
                        name.on_hover_text(hint);
                    }
                    look::cell(ui, value_w, |ui| ui.add(egui::Label::new(RichText::new(&v)).truncate()));
                    if ui.add(egui::Button::new(RichText::new("Copy").size(12.5))).on_hover_text(format!("Copy the {}", k.to_lowercase())).clicked() {
                        ui.ctx().copy_text(v.clone());
                        copied = Some(k);
                    }
                });
                rule(ui);
            }
        });
        wrapped(ui, muted("The questions about picture quality and features are yours to answer: the form asks how the game looks next to the Series X."));
        if let Some(k) = copied {
            self.toast(format!("Copied: {k}"));
        }
    }
}

/// The two kinds of scenes, the ones that count toward the average first.
const SCENES: [(&str, &str, bool); 2] = [
    ("Gameplay scenes", "These count toward the average.", true),
    ("Test scenes", "Empty streets, slow motion and the synthetic scenes. They show one kind of work more exactly, and don't count toward the average.", false),
];

fn dec(v: &Value, places: usize) -> String {
    v.as_f64().map_or("–".into(), |x| format!("{x:.places$}"))
}

fn highest(lines: &[Line], key: &str) -> f64 {
    lines.iter().flat_map(|l| &l.phases).filter_map(|p| p[key].as_f64()).fold(0.0, f64::max)
}

fn share(v: &Value, top: f64) -> f32 {
    (v.as_f64().unwrap_or(0.0) / top.max(0.001)) as f32
}

/// Over the gameplay scenes; None for results without the counts.
fn stutters_a_minute(l: &Line) -> Option<f64> {
    let real: Vec<&Value> = l.phases.iter().filter(|p| p["stutters"].is_number() && real_gameplay(p["phase"].as_str().unwrap_or(""))).collect();
    let sum = |k: &str| real.iter().filter_map(|p| p[k].as_f64()).sum::<f64>();
    (!real.is_empty()).then(|| 60.0 * sum("stutters") / sum("seconds").max(0.001))
}

fn scene_tip(name: &str, p: &Value) -> String {
    let mut t = format!("{name}\n{} fps on average, {} fps 1 % low\nGPU {} ms a frame", dec(&p["fps_avg"], 1), dec(&p["fps_low1"], 1), dec(&p["gpu_mean"], 1));
    if let Some(x) = p["stutters"].as_f64() {
        t += &format!("\n{x:.1} stutters, longest frame {} ms", dec(&p["longest_ms"], 0));
    }
    if let Some(x) = p["fps_avg_sd_pct"].as_f64().filter(|_| p["runs"].as_u64().unwrap_or(0) > 1) {
        t += &format!("\n± {x:.1} % between runs");
    }
    t
}

/// What to know before trusting the numbers. The same words for several builds are said once.
fn warnings(j: &Joined) -> Vec<(Tone, String)> {
    let mut said: Vec<(Tone, String, Vec<String>)> = vec![];
    for e in &j.entries {
        let who = j.lines.iter().find(|l| e["variants"].as_array().is_some_and(|v| v.iter().any(|v| v["name"].as_str() == l.key.split_once(':').map(|(_, n)| n)))).map_or(String::new(), |l| l.name.clone());
        let mut say = |tone, t: String| match said.iter_mut().find(|(_, x, _)| *x == t) {
            Some((_, _, w)) => w.push(who.clone()),
            None => said.push((tone, t, vec![who.clone()])),
        };
        let scenes = |k: &str| words(&e[k]).into_iter().map(scene_title).collect::<Vec<_>>().join(", ");
        if let Some(why) = e["halted"].as_str() {
            say(Tone::Bad, format!("Ended early: {}.", why.trim_end_matches('.')));
        }
        for (k, t) in [
            ("skipped", "Skipped, because there is no saved place for them"),
            ("invalid", "Left out in at least one run, because a check failed"),
            ("few_frames", "Left out in at least one run, because there were hardly any frames"),
            ("unsteady", "The frame times were not steady yet when measuring began"),
            ("input", "Someone used the keyboard or mouse during these scenes, which can change the result"),
        ] {
            let s = scenes(k);
            if !s.is_empty() {
                say(Tone::Warn, format!("{t}: {s}."));
            }
        }
        if let (Some(n), Some(ms)) = (e["standstills"]["count"].as_u64(), e["standstills"]["longest_ms"].as_f64()) {
            say(Tone::Warn, format!("The game stood still {n} times (up to {:.1} s), most likely to compile shaders. Run it again, and don't use these numbers.", ms / 1000.0));
        }
        for t in ["capped", "shader_waits"].iter().filter_map(|k| e[*k].as_str()) {
            say(Tone::Warn, format!("{}.", sentence(t).trim_end_matches('.')));
        }
        let one_each = j.lines.len() > 1 && j.lines.iter().flat_map(|l| &l.phases).all(|p| p["runs"].as_u64() == Some(1));
        if let Some(x) = e["clock_gap_pct"].as_f64().filter(|x| one_each && *x > 2.0) {
            say(Tone::Warn, format!("The graphics card's clock differed by up to {x:.0} % between the runs, as it does when the first one starts on a cool card. Repeat the runs before you compare."));
        }
        let others = words(&e["other_gpu"]);
        if !others.is_empty() {
            say(Tone::Warn, format!("Other programs used the GPU while measuring, so the fps may be too low: {}.", others.join(", ")));
        }
        let loud = words(&e["other_cpu"]);
        if !loud.is_empty() {
            say(Tone::Warn, format!("Other programs kept the processor busy while measuring, which can lower the 1 % low and cause stutters: {}.", loud.join(", ")));
        }
        for p in words(&e["settings_problems"]) {
            say(Tone::Warn, format!("Check the settings: {}.", p.trim_end_matches('.')));
        }
        if let Some(m) = e["shader_memory_mib"].as_u64().filter(|m| *m < 2048) {
            say(Tone::Warn, format!("Run with {m} MB of shader memory instead of 2 GB: the build may lose the graphics card. vi-bench asks for it at the next start."));
        }
        if e["in_game_frames"].as_bool() == Some(true) {
            say(Tone::Quiet, "The frame times come from inside the game, because Windows or another program blocked PresentMon. There are no GPU times and no frame-time log.".to_owned());
        }
        if let Some(t) = e["hot"]["temp_c"].as_f64() {
            say(Tone::Quiet, format!("The graphics card was at its temperature limit ({t:.0} °C) and ran a little slower for it."));
        }
    }
    let all = j.entries.len();
    said.into_iter().map(|(tone, t, who)| (tone, if all > 1 && who.len() < all { format!("{}: {t}", who.join(", ")) } else { t })).collect()
}

// ---------------------------------------------------------------------------------------------
// the picture

/// The screenshot as a texture, scaled down to at most 960 px wide (a 4K PNG is too big to show as is).
fn load_thumb(ctx: &egui::Context, path: &str) -> Option<(egui::TextureHandle, [usize; 2])> {
    let (w, h, rgb) = read_png_rgb(path)?;
    let step = (w / 960).max(1);
    let (tw, th) = (w / step, h / step);
    let mut out = Vec::with_capacity(tw * th * 3);
    for y in 0..th {
        for x in 0..tw {
            let i = ((y * step) * w + x * step) * 3;
            out.extend_from_slice(&rgb[i..i + 3]);
        }
    }
    let img = egui::ColorImage::from_rgb([tw, th], &out);
    Some((ctx.load_texture(path, img, egui::TextureOptions::LINEAR), [tw, th]))
}

fn read_png_rgb(path: &str) -> Option<(usize, usize, Vec<u8>)> {
    let dec = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).ok()?));
    let mut r = dec.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let rgb = match info.color_type {
        png::ColorType::Rgb => buf[..w * h * 3].to_vec(),
        png::ColorType::Rgba => buf[..w * h * 4].as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect(),
        _ => return None,
    };
    Some((w, h, rgb))
}

fn copy_image(path: &str) -> Result<(), String> {
    let (w, h, rgb) = read_png_rgb(path).ok_or("can't read the picture")?;
    let rgba: Vec<u8> = rgb.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    cb.set_image(arboard::ImageData { width: w, height: h, bytes: rgba.into() }).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A warning that fits every build is said once; one that fits a single build names it.
    #[test]
    fn warnings_name_the_builds_they_are_about() {
        let e = |g: &str, invalid: &[&str]| json!({"session": "s", "group": g, "variants": [{"name": g, "build": g}], "phases": [], "reports": [], "invalid": invalid, "other_gpu": ["x"]});
        let w = warnings(&Joined::new("s", vec![e("one", &["water.drive"]), e("two", &[])]));
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].1.starts_with("one: Left out") && w[1].1.starts_with("Other programs"), "{w:?}");
    }

    #[test]
    fn numbers_that_mean_little_are_warned_about() {
        let e = |g: &str, runs: u64| json!({"session": "s", "group": g, "variants": [{"name": g, "build": g}], "reports": [],
            "phases": [{"variant": g, "phase": "water.populated", "runs": runs, "fps_avg": 30.0}], "clock_gap_pct": 5.2,
            "few_frames": if g == "one" { json!(["water"]) } else { json!([]) },
            "other_cpu": if g == "one" { json!(["x.exe (2.0 cores)"]) } else { json!([]) }, "input": ["fast_drive"],
            "capped": if g == "one" { json!("a frame cap or VSync seems to hold the fps") } else { json!(null) },
            "shader_waits": if g == "two" { json!("frames waited for shaders 3 times") } else { json!(null) },
            "standstills": if g == "one" { json!({"count": 38, "longest_ms": 1510}) } else { json!(null) }});
        let text = |runs| warnings(&Joined::new("s", vec![e("one", runs), e("two", runs)])).into_iter().map(|w| w.1).collect::<Vec<_>>().join("\n");
        let once = text(1);
        assert!(once.contains("hardly any frames") && once.contains("one: The game stood still 38 times (up to 1.5 s)"), "{once}");
        assert!(once.contains("one: Other programs kept the processor busy") && once.contains("Someone used the keyboard"), "{once}");
        assert!(once.contains("one: A frame cap or VSync") && once.contains("two: Frames waited for shaders 3 times."), "{once}");
        assert!(once.contains("differed by up to 5 %"), "{once}");
        assert!(!text(2).contains("differed by up to"), "with repeats the runs even it out");
    }
}
