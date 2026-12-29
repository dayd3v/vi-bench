//! The windows in front of the pages: preparing a build, closing during a benchmark, and About.

use std::path::Path;

use eframe::egui::{self, vec2};

use crate::look::{self, muted, primary, strong, wrapped};
use crate::App;

const CREDITS: &[(&str, &str, &str)] = &[
    ("VISE", "letilav0 · MIT · github.com/letilav0/VISE", "The script extender the benchmark runs on in the game: it loads the scene script and gives it the game's natives. vi-bench downloads it from its official release."),
    ("Luau", "Roblox · MIT", "The scripting language of the scene script, inside VISE."),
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
        let Some(i) = self.confirm_prepare else { return };
        if i >= self.builds.len() {
            self.confirm_prepare = None;
            return;
        }
        let folder = self.builds[i].folder.clone();
        let (mut go, mut cancel) = (false, false);
        let open = dialog(ctx, &format!("Prepare {}?", self.display(i)), 460.0, |ui| {
            wrapped(ui, egui::RichText::new("vi-bench puts these files into the build's folder:"));
            for t in ["VISE, the script extender vi-bench runs on, unless it is there already (downloaded from its official release the first time)", "the vi-bench agent (plugins\\vibench.asi) and the scene script"] {
                wrapped(ui, egui::RichText::new(format!("•  {t}")));
            }
            wrapped(ui, muted(&folder));
            wrapped(ui, muted("Your saves stay as they are: every run plays on a copy."));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                go = primary(ui, true, "Prepare", vec2(120.0, 34.0)).clicked();
                cancel = ui.add(egui::Button::new("Cancel").min_size(vec2(0.0, 34.0))).clicked();
            });
        });
        if go {
            self.prepare(i);
        }
        if go || cancel || !open {
            self.confirm_prepare = None;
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
            let credits = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.join("third_party").join("CREDITS.txt"))).filter(|p| p.is_file());
            ui.horizontal(|ui| {
                if ui.button("VISE on GitHub").clicked() {
                    let _ = open::that("https://github.com/letilav0/VISE");
                }
                if let Some(c) = credits
                    && ui.button("Licences").clicked()
                {
                    let _ = open::that(c.parent().unwrap_or(Path::new(".")));
                }
            });
        });
        if !open {
            self.show_about = false;
        }
    }
}
