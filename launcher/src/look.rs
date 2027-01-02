//! How the window looks: the colours of the light and the dark theme (Windows decides which), the PC's own
//! fonts, and the few controls every page is made of.
//!
//! The window itself is grey. Colour means one of two things: which build a number belongs to, or whether
//! something is fine. A state always has its own symbol too, so it can be read without the colour.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontFamily, FontId, Rect, RichText, Stroke, Vec2, pos2, vec2};

pub struct Palette {
    pub page: Color32,
    pub side: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub picked: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    good: Color32,
    warn: Color32,
    bad: Color32,
    /// One per build, in this order; it stays with the build when the order on the page changes.
    series: [Color32; 8],
}

const fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

const LIGHT: Palette = Palette {
    page: hex(0xfcfcfb),
    side: hex(0xf3f3f1),
    raised: hex(0xffffff),
    hover: hex(0xebebe8),
    picked: hex(0xe1e1dd),
    line: hex(0xdcdcd8),
    text: hex(0x191918),
    muted: hex(0x62625e),
    good: hex(0x0aac23),
    warn: hex(0xfbb315),
    bad: hex(0xdc3c3d),
    series: [hex(0x257de0), hex(0xf47230), hex(0x00b894), hex(0xf2a600), hex(0xee7fac), hex(0x008a17), hex(0x6a4ce2), hex(0xec4647)],
};

const DARK: Palette = Palette {
    page: hex(0x1a1a19),
    side: hex(0x212120),
    raised: hex(0x2b2b2a),
    hover: hex(0x2a2a29),
    picked: hex(0x353533),
    line: hex(0x383836),
    text: hex(0xeeeeeb),
    muted: hex(0xa3a39e),
    good: hex(0x0aac23),
    warn: hex(0xfbb315),
    bad: hex(0xdc3c3d),
    series: [hex(0x338ced), hex(0xe76624), hex(0x00a888), hex(0xd28e05), hex(0xe24d8b), hex(0x0aac23), hex(0x9887ef), hex(0xeb6263)],
};

pub fn colors(ui: &egui::Ui) -> &'static Palette {
    if ui.visuals().dark_mode { &DARK } else { &LIGHT }
}

pub fn page_colors(ctx: &egui::Context) -> &'static Palette {
    if ctx.style().visuals.dark_mode { &DARK } else { &LIGHT }
}

/// The colour of the n-th build of a result. There is no ninth: those share a grey.
pub fn series(ui: &egui::Ui, n: usize) -> Color32 {
    let p = colors(ui);
    p.series.get(n).copied().unwrap_or(p.muted)
}

/// The window's icon: three bars of a result.
pub fn icon() -> egui::IconData {
    const N: usize = 64;
    let mut rgba = vec![0; N * N * 4];
    for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % N, i / N);
        let bar = [(14, 48), (28, 38), (42, 24)].iter().zip(DARK.series).find(|((top, len), _)| (*top..top + 9).contains(&y) && (10..10 + len).contains(&x));
        let c = bar.map_or(DARK.page, |(_, c)| c);
        *px = [c.r(), c.g(), c.b(), 255];
    }
    egui::IconData { rgba, width: N as u32, height: N as u32 }
}

/// How something is: drawn as a symbol in its colour, with the words in the text's colour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Good,
    Warn,
    Bad,
    Quiet,
}

// ---------------------------------------------------------------------------------------------
// fonts and style

const STRONG: &str = "strong";
const NUMBERS: &str = "numbers";

/// Segoe UI for text, Bahnschrift for big numbers and Consolas for the log, from the PC's own Windows fonts (none are
/// shipped); Arial, or any font at all, where they are missing.
fn fonts(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::empty();
    let dir = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("Fonts");
    let mut with = |file: &str, after: &[String]| {
        let mut family = after.to_vec();
        if let Ok(b) = std::fs::read(dir.join(file)) {
            // Bahnschrift stands higher in its line than Segoe UI
            let down = if file.starts_with("bahn") { 0.12 } else { 0.0 };
            f.font_data.insert(file.into(), Arc::new(egui::FontData::from_owned(b).tweak(egui::FontTweak { y_offset_factor: down, ..Default::default() })));
            family.insert(0, file.into());
        }
        family
    };
    let mut base = with("arial.ttf", &[]);
    if base.is_empty() {
        // egui can't draw without a font
        let any = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
        base = any.filter(|n| n.to_lowercase().ends_with(".ttf")).map(|n| with(&n, &[])).find(|x| !x.is_empty()).unwrap_or_default();
    }
    let text = with("segoeui.ttf", &base);
    let strong = with("seguisb.ttf", &text);
    let numbers = with("bahnschrift.ttf", &strong);
    let log = with("consola.ttf", &text);
    f.families.insert(FontFamily::Proportional, text);
    f.families.insert(FontFamily::Monospace, log);
    f.families.insert(FontFamily::Name(STRONG.into()), strong);
    f.families.insert(FontFamily::Name(NUMBERS.into()), numbers);
    ctx.set_fonts(f);
}

fn visuals(p: &Palette, mut v: egui::Visuals) -> egui::Visuals {
    let round = CornerRadius::same(5);
    v.panel_fill = p.page;
    v.window_fill = p.page;
    v.window_stroke = Stroke::new(1.0_f32, p.line);
    v.window_corner_radius = CornerRadius::same(8);
    v.menu_corner_radius = CornerRadius::same(6);
    v.extreme_bg_color = p.raised;
    v.faint_bg_color = p.side;
    v.hyperlink_color = p.text;
    v.weak_text_color = Some(p.muted);
    v.selection.bg_fill = p.picked;
    v.selection.stroke = Stroke::new(1.0_f32, p.text);
    let w = &mut v.widgets;
    for (s, fill, edge) in [
        (&mut w.noninteractive, p.page, p.line),
        (&mut w.inactive, p.raised, p.line),
        (&mut w.hovered, p.hover, p.muted),
        (&mut w.active, p.picked, p.text),
        (&mut w.open, p.picked, p.muted),
    ] {
        s.bg_fill = fill;
        s.weak_bg_fill = fill;
        s.bg_stroke = Stroke::new(1.0_f32, edge);
        s.fg_stroke = Stroke::new(1.2_f32, p.text);
        s.corner_radius = round;
        s.expansion = 0.0;
    }
    v
}

pub fn style(ctx: &egui::Context) {
    fonts(ctx);
    ctx.set_visuals_of(egui::Theme::Light, visuals(&LIGHT, egui::Visuals::light()));
    ctx.set_visuals_of(egui::Theme::Dark, visuals(&DARK, egui::Visuals::dark()));
    ctx.all_styles_mut(|s| {
        // Selectable text takes the click from the row or link it is written on.
        s.interaction.selectable_labels = false;
        use egui::TextStyle;
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Heading, FontId::new(24.0, FontFamily::Name(STRONG.into())));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.5));
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(12.0, 5.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.scroll.floating = true;
    });
}

// ---------------------------------------------------------------------------------------------
// text

/// Text in the semibold face.
pub fn strong(t: impl Into<String>, size: f32) -> RichText {
    RichText::new(t).family(FontFamily::Name(STRONG.into())).size(size)
}

pub fn muted(t: impl Into<String>) -> RichText {
    RichText::new(t).weak().size(13.0)
}

pub fn number(t: impl Into<String>, size: f32) -> RichText {
    RichText::new(t).family(FontFamily::Name(NUMBERS.into())).size(size)
}

pub fn wrapped(ui: &mut egui::Ui, t: RichText) -> egui::Response {
    ui.add(egui::Label::new(t).wrap())
}

/// A heading inside a page, with room above it.
pub fn section(ui: &mut egui::Ui, t: &str) {
    ui.add_space(20.0);
    ui.label(strong(t, 16.0));
    ui.add_space(2.0);
}

/// Text that does something when clicked.
pub fn link(ui: &mut egui::Ui, t: &str) -> egui::Response {
    ui.add(egui::Label::new(RichText::new(t).size(13.0).underline()).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn symbol(ui: &mut egui::Ui, tone: Tone) {
    let p = colors(ui);
    let (r, _) = ui.allocate_exact_size(vec2(12.0, 16.0), egui::Sense::hover());
    let (c, d) = (r.center(), ui.painter());
    let mark = Stroke::new(1.5_f32, Color32::WHITE);
    match tone {
        Tone::Good => {
            d.circle_filled(c, 6.0, p.good);
            d.line(vec![c + vec2(-2.8, 0.2), c + vec2(-0.8, 2.2), c + vec2(2.9, -2.0)], mark);
        }
        Tone::Warn => {
            d.add(egui::Shape::convex_polygon(vec![c + vec2(0.0, -6.0), c + vec2(6.5, 5.5), c + vec2(-6.5, 5.5)], p.warn, Stroke::NONE));
            let dark = Stroke::new(1.5_f32, hex(0x191918));
            d.line_segment([c + vec2(0.0, -2.0), c + vec2(0.0, 1.8)], dark);
            d.line_segment([c + vec2(0.0, 3.0), c + vec2(0.0, 4.3)], dark);
        }
        Tone::Bad => {
            d.circle_filled(c, 6.0, p.bad);
            d.line_segment([c + vec2(-2.2, -2.2), c + vec2(2.2, 2.2)], mark);
            d.line_segment([c + vec2(-2.2, 2.2), c + vec2(2.2, -2.2)], mark);
        }
        Tone::Quiet => {
            d.circle_stroke(c, 4.5, Stroke::new(1.5_f32, p.muted));
        }
    }
}

/// A state in a word or two.
pub fn status(ui: &mut egui::Ui, tone: Tone, t: impl Into<String>) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 0.0; // as high as its text, not as a button
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let t = RichText::new(t).size(13.5);
            let t = if tone == Tone::Quiet { t.weak() } else { t };
            // the symbol comes first, also on the right side of a line, where egui places things from the right
            if ui.layout().prefer_right_to_left() {
                ui.label(t);
                symbol(ui, tone);
            } else {
                symbol(ui, tone);
                ui.label(t);
            }
        });
    })
    .response
}

/// Something the user should know, over as many lines as it needs.
pub fn note(ui: &mut egui::Ui, tone: Tone, t: impl Into<String>) -> egui::Response {
    ui.scope(|ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            symbol(ui, tone);
            wrapped(ui, RichText::new(t).size(13.5));
        });
    })
    .response
}

// ---------------------------------------------------------------------------------------------
// controls

/// The one button a page is about: the text's colour as its ground.
pub fn primary(ui: &mut egui::Ui, enabled: bool, t: &str, size: Vec2) -> egui::Response {
    let p = colors(ui);
    let (ground, ink) = if enabled { (p.text, p.page) } else { (p.picked, p.muted) };
    ui.scope(|ui| {
        let w = &mut ui.visuals_mut().widgets;
        w.hovered.bg_stroke = Stroke::new(2.0_f32, p.muted);
        w.active.bg_stroke = w.hovered.bg_stroke;
        let b = egui::Button::new(strong(t, 14.5).color(ink)).fill(ground).corner_radius(5);
        ui.add_enabled_ui(enabled, |ui| ui.add_sized(size, b)).inner
    })
    .inner
}

/// A short row of choices, one of them taken.
pub fn choices<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, items: &[(T, String)]) -> bool {
    let p = colors(ui);
    let mut changed = false;
    ui.scope(|ui| {
        egui::Frame::new().fill(p.hover).corner_radius(6).inner_margin(egui::Margin::same(2)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.spacing_mut().interact_size.y = 24.0;
                ui.spacing_mut().button_padding = vec2(11.0, 2.0);
                // on the right side of a line, egui places things from the right
                let turned = ui.layout().prefer_right_to_left();
                for i in 0..items.len() {
                    let (v, t) = &items[if turned { items.len() - 1 - i } else { i }];
                    let on = *value == *v;
                    let text = if on { strong(t, 13.5) } else { RichText::new(t).size(13.5).weak() };
                    let b = egui::Button::new(text)
                        .fill(if on { p.raised } else { Color32::TRANSPARENT })
                        .stroke(if on { Stroke::new(1.0_f32, p.line) } else { Stroke::NONE })
                        .corner_radius(5);
                    if ui.add(b).clicked() && !on {
                        *value = *v;
                        changed = true;
                    }
                }
            });
        });
    });
    changed
}

/// Pages or parts of a page: words on a line, the open one underlined.
pub fn tab(ui: &mut egui::Ui, on: bool, t: &str, size: f32) -> egui::Response {
    let p = colors(ui);
    let r = ui.add(egui::Label::new(strong(t, size).color(if on { p.text } else { p.muted })).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
    if on || r.has_focus() {
        let y = r.rect.bottom() + 6.0;
        ui.painter().hline(r.rect.x_range(), y, Stroke::new(2.0_f32, if on { p.text } else { p.muted }));
    }
    r
}

pub fn tabs<T: PartialEq + Copy>(ui: &mut egui::Ui, value: &mut T, items: &[(T, &str)]) {
    let r = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 24.0;
            for (v, t) in items {
                if tab(ui, *value == *v, t, 14.5).clicked() {
                    *value = *v;
                }
            }
        })
        .response;
    let y = r.rect.bottom() + 6.5;
    ui.painter().hline(ui.max_rect().x_range(), y, Stroke::new(1.0_f32, colors(ui).line));
    ui.add_space(14.0);
}

pub fn rule(ui: &mut egui::Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0_f32, colors(ui).line));
}

/// A row that is clickable as a whole. Its own click area is registered before its contents, so
/// buttons inside it still get their clicks.
pub fn click_row(ui: &mut egui::Ui, id: impl std::hash::Hash, on: bool, margin: egui::Margin, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let p = colors(ui);
    ui.scope_builder(egui::UiBuilder::new().id_salt(id).sense(egui::Sense::click()), |ui| {
        let r = ui.response();
        let fill = if on { p.picked } else if r.hovered() { p.hover } else { Color32::TRANSPARENT };
        let edge = if r.has_focus() { Stroke::new(1.0_f32, p.muted) } else { Stroke::NONE };
        egui::Frame::new().fill(fill).stroke(edge).corner_radius(5).inner_margin(margin).show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    })
    .response
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The picture of a tick box, for a row that is clickable as a whole.
pub fn tick(ui: &mut egui::Ui, on: bool) {
    let p = colors(ui);
    let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::hover());
    let b = r.shrink(1.0);
    if on {
        ui.painter().rect_filled(b, CornerRadius::same(4), p.text);
        let c = b.center();
        ui.painter().line(vec![c + vec2(-4.0, 0.2), c + vec2(-1.2, 3.0), c + vec2(4.2, -3.0)], Stroke::new(2.0_f32, p.page));
    } else {
        ui.painter().rect(b, CornerRadius::same(4), p.raised, Stroke::new(1.0_f32, p.muted), egui::StrokeKind::Inside);
    }
}

/// A tick box with its text, looking like the ones in the lists.
pub fn check(ui: &mut egui::Ui, on: &mut bool, t: &str) -> egui::Response {
    ui.scope(|ui| {
        let line = colors(ui).muted;
        ui.spacing_mut().icon_width = 17.0;
        ui.spacing_mut().icon_spacing = 9.0;
        let w = &mut ui.visuals_mut().widgets;
        for v in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active] {
            v.bg_stroke = Stroke::new(1.0_f32, line);
            v.fg_stroke.width = 2.0;
        }
        ui.checkbox(on, t)
    })
    .inner
}

/// One of several, for a row that is clickable as a whole.
pub fn dot(ui: &mut egui::Ui, on: bool) {
    let p = colors(ui);
    let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::hover());
    ui.painter().circle(r.center(), 7.5, p.raised, Stroke::new(1.0_f32, if on { p.text } else { p.muted }));
    if on {
        ui.painter().circle_filled(r.center(), 4.0, p.text);
    }
}

/// Part of a row with a width of its own, its contents from the top down.
pub fn cell<R>(ui: &mut egui::Ui, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.allocate_ui_with_layout(vec2(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_width(width);
        add(ui)
    })
    .inner
}

/// A number the page is about, with its unit and what it is.
pub fn figure(ui: &mut egui::Ui, value: &str, unit: &str, what: &str, size: f32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Max), |ui| {
                ui.label(number(value, size));
                if !unit.is_empty() {
                    ui.label(number(unit, 15.0).weak());
                }
            });
        });
        ui.label(muted(what));
    });
}

// ---------------------------------------------------------------------------------------------
// tables and bars

/// One value of a table.
#[derive(Default, Clone)]
pub struct Cell {
    pub text: String,
    pub strong: bool,
    pub weak: bool,
    pub tip: String,
    /// A bar in front of the number: its length from 0 to 1, and its colour.
    pub bar: Option<(f32, Color32)>,
    /// A small square in a build's colour in front of the text.
    pub key: Option<Color32>,
}

impl Cell {
    pub fn new(t: impl Into<String>) -> Cell {
        Cell { text: t.into(), ..Default::default() }
    }
    pub fn strong(t: impl Into<String>) -> Cell {
        Cell { strong: true, ..Cell::new(t) }
    }
    pub fn weak(t: impl Into<String>) -> Cell {
        Cell { weak: true, ..Cell::new(t) }
    }
    pub fn tip(mut self, t: impl Into<String>) -> Cell {
        self.tip = t.into();
        self
    }
    pub fn bar(mut self, share: f32, c: Color32) -> Cell {
        self.bar = Some((share.clamp(0.0, 1.0), c));
        self
    }
    pub fn key(mut self, c: Color32) -> Cell {
        self.key = Some(c);
        self
    }
}

pub struct Col {
    pub title: String,
    pub width: f32,
    pub right: bool,
    pub key: Option<Color32>,
}

impl Col {
    pub fn left(t: impl Into<String>, width: f32) -> Col {
        Col { title: t.into(), width, right: false, key: None }
    }
    pub fn right(t: impl Into<String>, width: f32) -> Col {
        Col { title: t.into(), width, right: true, key: None }
    }
}

const GAP: f32 = 16.0;
const NUMBER_ROOM: f32 = 48.0;

/// The width a column gets when the others have theirs.
pub fn rest(ui: &egui::Ui, others: &[f32]) -> f32 {
    (ui.available_width() - others.iter().map(|w| w + GAP).sum::<f32>()).max(120.0)
}

/// The columns after the first, which keeps `name`: in a small window the bars (the second column) give way.
pub fn fit<const N: usize>(ui: &egui::Ui, name: f32, mut widths: [f32; N]) -> [f32; N] {
    let over = name + widths.iter().map(|w| w + GAP).sum::<f32>() - ui.available_width();
    widths[0] = (widths[0] - over.max(0.0)).max(90.0);
    widths
}

fn write(ui: &egui::Ui, r: Rect, t: &str, font: FontId, c: Color32, right: bool) {
    let mut job = egui::text::LayoutJob::simple_singleline(t.to_string(), font, c);
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.width().max(1.0));
    let g = ui.painter().layout_job(job);
    let x = if right { r.right() - g.size().x } else { r.left() };
    ui.painter().galley(pos2(x, r.center().y - g.size().y / 2.0), g, c);
}

/// A plain table: a heading, hairlines, numbers on the right. A value that has more to say does so on hover.
pub fn table(ui: &mut egui::Ui, id: &str, cols: &[Col], rows: &[Vec<Cell>]) {
    let p = colors(ui);
    let width = cols.iter().map(|c| c.width).sum::<f32>() + GAP * (cols.len().max(1) - 1) as f32;
    let strong_face = || FontFamily::Name(STRONG.into());
    let square = |ui: &egui::Ui, r: Rect, c: Color32| {
        ui.painter().rect_filled(Rect::from_center_size(pos2(r.left() + 5.0, r.center().y), vec2(10.0, 10.0)), CornerRadius::same(2), c);
        Rect::from_min_max(pos2(r.left() + 17.0, r.top()), r.max)
    };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let (head, _) = ui.allocate_exact_size(vec2(width, 26.0), egui::Sense::hover());
        let mut x = head.left();
        for c in cols {
            let mut r = Rect::from_min_size(pos2(x, head.top()), vec2(c.width, head.height()));
            if let Some(k) = c.key {
                r = square(ui, r, k);
            }
            write(ui, r, &c.title, FontId::proportional(12.5), p.muted, c.right && c.key.is_none());
            x += c.width + GAP;
        }
        ui.painter().hline(head.x_range(), head.bottom(), Stroke::new(1.0_f32, p.line));
        for (i, row) in rows.iter().enumerate() {
            let (line, _) = ui.allocate_exact_size(vec2(width, 29.0), egui::Sense::hover());
            if ui.rect_contains_pointer(line) {
                ui.painter().rect_filled(line, CornerRadius::same(3), p.side);
            }
            let mut x = line.left();
            for (j, (c, v)) in cols.iter().zip(row).enumerate() {
                let whole = Rect::from_min_size(pos2(x, line.top()), vec2(c.width, line.height()));
                x += c.width + GAP;
                let mut r = whole;
                if let Some(k) = v.key {
                    r = square(ui, r, k);
                }
                if let Some((share, k)) = v.bar {
                    let full = (r.width() - NUMBER_ROOM).max(8.0);
                    let b = Rect::from_min_size(pos2(r.left(), r.center().y - 6.0), vec2((full * share).max(2.0), 12.0));
                    ui.painter().rect_filled(b, CornerRadius { nw: 0, sw: 0, ne: 4, se: 4 }, k);
                    r.min.x = b.right() + 8.0;
                }
                let font = if v.strong { FontId::new(14.0, strong_face()) } else { FontId::proportional(14.0) };
                write(ui, r, &v.text, font, if v.weak { p.muted } else { p.text }, c.right && v.bar.is_none());
                if !v.tip.is_empty() {
                    ui.interact(whole, ui.id().with((id, i, j)), egui::Sense::hover()).on_hover_text(&v.tip);
                }
            }
            ui.painter().hline(line.x_range(), line.bottom(), Stroke::new(1.0_f32, p.line.gamma_multiply(0.6)));
        }
    });
}
