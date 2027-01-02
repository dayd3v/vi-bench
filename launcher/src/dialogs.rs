//! The windows in front of the pages: preparing a build, closing during a benchmark, and About.

use eframe::egui::{self, vec2};

use crate::look::{self, muted, primary, strong, wrapped};
use crate::{App, beside_exe};

const CREDITS: &[(&str, &str, &str)] = &[
    ("VISE", "letilav0 · MIT · github.com/letilav0/VISE", "What vi-bench knows about the game's scripts and functions comes from this script extender. In builds that have it, vi-bench runs as its plugin."),
    ("Luau", "Roblox · MIT", "Runs the scene script."),
    ("PresentMon", "Intel · MIT · github.com/GameTechDev/PresentMon", "Frame times and GPU busy time."),
    ("Python", "Python Software Foundation · PSF licence", "Runs the engine."),
    ("egui", "Emil Ernerfeldt and contributors · MIT/Apache-2.0", "This window."),
];

/// A window in the middle; false when its close button was pressed.
fn dialog(ctx: &egui::Context, title: &str, width: f32, add: impl FnOnce(&mut egui::Ui)) -> bool {
    let mut open = true;
    egui::Window::new(strong(title, 17.0))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .frame(egui::Frame::window(&ctx.style()).inner_margin(egui::Margin::same(20)))
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_width(width);
            add(ui);
        });
    open
}

impl App {
    pub fn prepare_dialog(&mut self, ctx: &egui::Context) {
        let Some((builds, start)) = self.confirm_prepare.clone() else { return };
        if builds.iter().any(|&i| i >= self.builds.len()) {
            self.confirm_prepare = None;
            return;
        }
        let what = if let [i] = builds[..] { self.display(i) } else { format!("{} builds", builds.len()) };
        let folders: Vec<String> = builds.iter().map(|&i| self.builds[i].folder.clone()).collect();
        let (mut go, mut cancel) = (false, false);
        let open = dialog(ctx, &format!("Prepare {what}?"), 460.0, |ui| {
            wrapped(ui, egui::RichText::new("vi-bench puts these files into the build's folder, once:"));
            wrapped(ui, egui::RichText::new("•  the vi-bench agent, a DLL that the build loads at its start"));
            wrapped(ui, egui::RichText::new("•  the scene script, in the folder scripts"));
            wrapped(ui, muted(folders.join("\n")));
            wrapped(ui, muted("Your saves stay as they are: vi-bench plays on its own."));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                go = primary(ui, true, if start { "Prepare and start" } else { "Prepare" }, vec2(if start { 170.0 } else { 120.0 }, 34.0)).clicked();
                cancel = ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 34.0))).clicked();
            });
        });
        if go && start {
            self.start_after = Some(folders);
        } else if go {
            self.prepare(builds[0]);
        }
        if go || cancel || !open {
            self.confirm_prepare = None;
        }
    }

    pub fn unprepare_dialog(&mut self, ctx: &egui::Context) {
        let Some(i) = self.confirm_unprepare else { return };
        if i >= self.builds.len() {
            self.confirm_unprepare = None;
            return;
        }
        let folder = self.builds[i].folder.clone();
        let (mut go, mut cancel) = (false, false);
        let open = dialog(ctx, &format!("Remove vi-bench from {}?", self.display(i)), 460.0, |ui| {
            wrapped(ui, egui::RichText::new("This deletes from the build's folder:"));
            for t in [
                "the vi-bench agent, the scene script and the folder vi-bench, with the shaders compiled for benchmarks in it",
                "VISE, if an earlier vi-bench installed it and no other mod uses it. If vi-bench can't tell, VISE stays",
            ] {
                wrapped(ui, egui::RichText::new(format!("•  {t}")));
            }
            wrapped(ui, muted(&folder));
            wrapped(ui, muted("Your saves and results stay. To test this build again, prepare it again. It may have to compile its shaders again too."));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                go = primary(ui, true, "Remove", vec2(120.0, 34.0)).clicked();
                cancel = ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 34.0))).clicked();
            });
        });
        if go {
            self.unprepare(i);
        }
        if go || cancel || !open {
            self.confirm_unprepare = None;
        }
    }

    /// The engine notices when the window is gone: it closes the game and keeps the finished runs.
    pub fn close_dialog(&mut self, ctx: &egui::Context, running: bool) {
        if !self.confirm_close {
            return;
        }
        if !running {
            self.confirm_close = false;
            return;
        }
        let (mut keep, mut stop) = (false, false);
        let open = dialog(ctx, "A benchmark is running", 420.0, |ui| {
            wrapped(ui, egui::RichText::new("Closing vi-bench stops it and closes the game. Finished runs are kept."));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                keep = primary(ui, true, "Keep running", vec2(130.0, 34.0)).clicked();
                stop = ui.add(egui::Button::new("Stop and close").min_size(vec2(0.0, 34.0))).clicked();
            });
        });
        if stop {
            self.close_anyway = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if keep || !open {
            self.confirm_close = false;
        }
    }

    pub fn about_window(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        let open = dialog(ctx, "About vi-bench", 540.0, |ui| {
            wrapped(ui, egui::RichText::new("vi-bench tests Xbox Series X/S translation layers on PC. It starts the game, plays fixed scenes, measures them and closes the game, with nobody at the keyboard."));
            ui.label(muted(concat!("Version ", env!("CARGO_PKG_VERSION"))));
            look::section(ui, "Built on the work of");
            for (name, who, what) in CREDITS {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.spacing_mut().interact_size.y = 0.0;
                    ui.horizontal(|ui| {
                        ui.label(strong(*name, 14.0));
                        ui.label(muted(*who));
                    });
                    wrapped(ui, muted(*what));
                });
                ui.add_space(6.0);
            }
            ui.add_space(6.0);
            let credits = beside_exe("data").map(|p| p.join("third_party")).filter(|p| p.is_dir());
            ui.horizontal(|ui| {
                if ui.button("VISE on GitHub").clicked() {
                    let _ = open::that("https://github.com/letilav0/VISE");
                }
                if let Some(c) = credits
                    && ui.button("Licences").clicked()
                {
                    let _ = open::that(c);
                }
            });
        });
        if !open {
            self.show_about = false;
        }
    }
}
