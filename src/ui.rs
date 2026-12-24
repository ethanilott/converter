use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::{io, thread};

use eframe::egui::{
    self, Align, Align2, Button, Color32, CornerRadius, FontId, Frame, Layout, Rect, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, Visuals, vec2,
};

use crate::convert::{self, Failure, Format, OUTPUT_DIR, Output, Quality, Scan};
use crate::menu;

const DIM: Color32 = Color32::from_gray(150);
const LINE: Color32 = Color32::from_gray(80);
const GAP: f32 = 12.0;
const STATUS_HEIGHT: f32 = 20.0;
const BUTTON_HEIGHT: f32 = 32.0;
const CONVERT_HEIGHT: f32 = 40.0;
const STOP_WIDTH: f32 = 72.0;
const DROP_ZONE_HEIGHT_WITH_FAILURES: f32 = 110.0;

enum Event {
    Picked(Option<Vec<PathBuf>>),
    Scanned(Scan),
    Processed(Result<(), Failure>),
    Finished(Result<Option<PathBuf>, Failure>),
    Opened(io::Result<()>),
    MenuChecked(bool),
    MenuChanged(io::Result<()>),
}

#[derive(Clone, Copy, PartialEq)]
enum Batch {
    Waiting,
    Running,
    Finished,
}

pub struct App {
    events: Receiver<Event>,
    sender: Sender<Event>,
    files: BTreeSet<PathBuf>,
    output: Output,
    quality: Quality,
    batch: Batch,
    stop: Arc<AtomicBool>,
    converted: usize,
    saved: Option<PathBuf>,
    failures: Vec<Failure>,
    notice: Option<String>,
    scans: usize,
    start_after_scan: bool,
    picker_open: bool,
    in_menu: bool,
}

impl App {
    pub fn new(ctx: &egui::Context) -> Self {
        apply_theme(ctx);
        let (sender, events) = mpsc::channel();
        let app = Self {
            events,
            sender,
            files: BTreeSet::new(),
            output: Output::Image(Format::Jpg),
            quality: Quality::Best,
            batch: Batch::Waiting,
            stop: Arc::default(),
            converted: 0,
            saved: None,
            failures: Vec::new(),
            notice: None,
            scans: 0,
            start_after_scan: false,
            picker_open: false,
            in_menu: false,
        };
        app.spawn(ctx, |send| send(Event::MenuChecked(menu::is_installed())));
        app
    }

    /// Loads files given at startup, and converts them right away if there is a target.
    pub fn open(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>, target: Option<Format>) {
        if let Some(format) = target {
            self.output = Output::Image(format);
            self.start_after_scan = true;
        }
        self.add(ctx, paths);
    }

    pub fn show_failure(&mut self, failure: Failure) {
        self.files.insert(failure.path.clone());
        self.failures.push(failure);
        self.batch = Batch::Finished;
    }

    fn handle(&mut self, ctx: &egui::Context, event: Event) {
        match event {
            Event::Picked(paths) => {
                self.picker_open = false;
                if let Some(paths) = paths {
                    self.add(ctx, paths);
                }
            }
            Event::Scanned(scan) => {
                self.scans -= 1;
                self.files.extend(scan.images);
                self.failures.extend(scan.failures);
                if self.start_after_scan && self.scans == 0 && !self.files.is_empty() {
                    self.start_after_scan = false;
                    self.start(ctx);
                }
            }
            Event::Processed(Ok(())) => self.converted += 1,
            Event::Processed(Err(failure)) => self.failures.push(failure),
            Event::Finished(result) => {
                self.batch = Batch::Finished;
                match result {
                    Ok(saved) => self.saved = saved,
                    Err(failure) => self.failures.push(failure),
                }
            }
            Event::Opened(result) => self.notice = result.err().map(|error| error.to_string()),
            Event::MenuChecked(installed) => self.in_menu = installed,
            Event::MenuChanged(Ok(())) => {
                self.in_menu = !self.in_menu;
                self.notice = None;
            }
            Event::MenuChanged(Err(error)) => self.notice = Some(error.to_string()),
        }
    }

    fn clear(&mut self) {
        self.files.clear();
        self.failures.clear();
        self.saved = None;
        self.notice = None;
        self.batch = Batch::Waiting;
    }

    fn add(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        if self.batch == Batch::Finished {
            self.clear();
        }
        self.scans += 1;
        self.spawn(ctx, move |send| send(Event::Scanned(Scan::new(&paths))));
    }

    fn pick(&mut self, ctx: &egui::Context, open: fn(rfd::FileDialog) -> Option<Vec<PathBuf>>) {
        self.picker_open = true;
        self.spawn(ctx, move |send| {
            send(Event::Picked(open(rfd::FileDialog::new())));
        });
    }

    fn start(&mut self, ctx: &egui::Context) {
        self.batch = Batch::Running;
        self.stop = Arc::default();
        self.converted = 0;
        self.saved = None;
        self.notice = None;
        self.failures.clear();
        let files: Vec<PathBuf> = self.files.iter().cloned().collect();
        let (output, quality, stop) = (self.output, self.quality, self.stop.clone());
        self.spawn(ctx, move |send| {
            let report = |result| send(Event::Processed(result));
            let result = convert::convert_all(&files, output, quality, &stop, &report);
            send(Event::Finished(result));
        });
    }

    fn spawn(
        &self,
        ctx: &egui::Context,
        work: impl FnOnce(&(dyn Fn(Event) + Sync)) + Send + 'static,
    ) {
        let sender = self.sender.clone();
        let ctx = ctx.clone();
        thread::spawn(move || {
            work(&|event| {
                // Sending only fails once the window has closed.
                sender.send(event).ok();
                ctx.request_repaint();
            });
        });
    }

    fn drop_zone(&mut self, ui: &mut Ui, height: f32) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        let hovering = ui.input(|input| !input.raw.hovered_files.is_empty());
        let border = if hovering { Color32::WHITE } else { LINE };
        ui.painter().rect_stroke(
            rect,
            CornerRadius::ZERO,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center() - vec2(0.0, 18.0),
            Align2::CENTER_CENTER,
            "Drop files or folders",
            FontId::proportional(16.0),
            Color32::WHITE,
        );

        let size = vec2(72.0, 26.0);
        let row = Rect::from_center_size(
            rect.center() + vec2(0.0, 18.0),
            vec2(size.x * 2.0 + GAP, size.y),
        );
        let enabled = self.batch != Batch::Running && !self.picker_open;
        // Unlike a scope, a child leaves the parent's cursor below the drop zone.
        let mut row_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(row)
                .layout(Layout::left_to_right(Align::Center)),
        );
        row_ui.spacing_mut().item_spacing.x = GAP;
        row_ui.add_enabled_ui(enabled, |ui| {
            if ui.add_sized(size, Button::new("Files")).clicked() {
                self.pick(ui.ctx(), |dialog| dialog.pick_files());
            }
            if ui.add_sized(size, Button::new("Folder")).clicked() {
                self.pick(ui.ctx(), |dialog| dialog.pick_folders());
            }
        });
    }

    fn failure_list(&self, ui: &mut Ui, height: f32) {
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ScrollArea::vertical()
                .max_height(height)
                .min_scrolled_height(height)
                .auto_shrink(false)
                .show_rows(ui, 18.0, self.failures.len(), |ui, rows| {
                    for failure in &self.failures[rows] {
                        let name = failure.path.file_name().unwrap_or(failure.path.as_os_str());
                        let line = format!("{}: {}", name.display(), failure.reason);
                        ui.add(egui::Label::new(RichText::new(line).color(DIM)).truncate())
                            .on_hover_text(failure.path.display().to_string());
                    }
                });
        });
    }

    fn status_text(&self) -> String {
        if let Some(notice) = &self.notice {
            return notice.clone();
        }
        if self.scans > 0 {
            return "Scanning".to_owned();
        }
        if self.batch != Batch::Finished {
            return match self.files.len() {
                0 => String::new(),
                1 => "1 file".to_owned(),
                count => format!("{count} files"),
            };
        }
        let mut text = match &self.saved {
            None => "Nothing saved".to_owned(),
            Some(path) if path.extension().is_some_and(|extension| extension == "pdf") => {
                let name = path.file_name().unwrap_or_default();
                format!("{} pages saved to \"{}\"", self.converted, name.display())
            }
            Some(_) => format!("{} saved to \"{OUTPUT_DIR}\"", self.converted),
        };
        if !self.failures.is_empty() {
            text += &format!(", {} not converted", self.failures.len());
        }
        if self.stop.load(Ordering::Relaxed) {
            text += ", stopped";
        }
        text
    }

    fn status(&mut self, ui: &mut Ui) {
        row(ui, STATUS_HEIGHT, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let empty =
                    self.files.is_empty() && self.failures.is_empty() && self.notice.is_none();
                let idle = self.batch != Batch::Running && self.scans == 0;
                if idle && !empty && ui.add(text_button("Clear", DIM)).clicked() {
                    self.clear();
                }
                if let Some(saved) = &self.saved
                    && ui.add(text_button("Open folder", Color32::WHITE)).clicked()
                {
                    let dir = saved.parent().expect("saved in a folder").to_owned();
                    self.spawn(ui.ctx(), move |send| send(Event::Opened(open_dir(&dir))));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if idle && empty {
                        self.menu_button(ui);
                    } else {
                        ui.add(egui::Label::new(self.status_text()).truncate());
                    }
                });
            });
        });
    }

    fn menu_button(&self, ui: &mut Ui) {
        let (text, change): (_, fn() -> io::Result<()>) = if self.in_menu {
            ("Remove from right-click menu", menu::remove)
        } else {
            ("Add to right-click menu", menu::install)
        };
        if ui.add(text_button(text, DIM)).clicked() {
            self.spawn(ui.ctx(), move |send| send(Event::MenuChanged(change())));
        }
    }

    fn output_row(&mut self, ui: &mut Ui) {
        let outputs = Format::ALL.map(Output::Image).into_iter();
        let outputs: Vec<_> = outputs.chain([Output::Pdf]).collect();
        let enabled = self.batch != Batch::Running;
        choice_row(ui, enabled, &outputs, Output::label, &mut self.output);
    }

    fn quality_row(&mut self, ui: &mut Ui) {
        let enabled = self.batch != Batch::Running && self.output.has_quality();
        choice_row(
            ui,
            enabled,
            &Quality::ALL,
            Quality::label,
            &mut self.quality,
        );
    }

    fn convert_row(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        if self.batch == Batch::Running {
            row(ui, CONVERT_HEIGHT, |ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                self.progress_bar(ui, vec2(width - STOP_WIDTH - GAP, CONVERT_HEIGHT));
                let stopping = self.stop.load(Ordering::Relaxed);
                ui.add_enabled_ui(!stopping, |ui| {
                    let size = vec2(STOP_WIDTH, CONVERT_HEIGHT);
                    if ui.add_sized(size, Button::new("Stop")).clicked() {
                        self.stop.store(true, Ordering::Relaxed);
                    }
                });
            });
            return;
        }
        let ready = !self.files.is_empty() && self.scans == 0 && !self.picker_open;
        ui.add_enabled_ui(ready, |ui| {
            let button = Button::new(RichText::new("Convert").size(16.0));
            if ui.add_sized(vec2(width, CONVERT_HEIGHT), button).clicked() {
                self.start(ui.ctx());
            }
        });
    }

    fn progress_bar(&self, ui: &mut Ui, size: egui::Vec2) {
        let processed = self.converted + self.failures.len();
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let mut filled = rect;
        filled.set_width(rect.width() * processed as f32 / self.files.len() as f32);
        let painter = ui.painter();
        painter.rect_stroke(
            rect,
            CornerRadius::ZERO,
            Stroke::new(1.0, Color32::WHITE),
            StrokeKind::Inside,
        );
        let text = |painter: &egui::Painter, color| {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                format!("{processed} / {}", self.files.len()),
                FontId::proportional(16.0),
                color,
            );
        };
        text(painter, Color32::WHITE);
        // Black where the bar covers the text.
        let covered = painter.with_clip_rect(filled);
        covered.rect_filled(filled, CornerRadius::ZERO, Color32::WHITE);
        text(&covered, Color32::BLACK);
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        while let Ok(event) = self.events.try_recv() {
            self.handle(ui.ctx(), event);
        }
        let dropped: Vec<PathBuf> = ui.input(|input| {
            let files = input.raw.dropped_files.iter();
            files.map(|file| file.path().to_owned()).collect()
        });
        if !dropped.is_empty() && self.batch != Batch::Running {
            self.add(ui.ctx(), dropped);
        }

        egui::CentralPanel::default()
            .frame(Frame::new().fill(Color32::BLACK).inner_margin(20.0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = GAP;
                let controls = STATUS_HEIGHT + BUTTON_HEIGHT * 2.0 + CONVERT_HEIGHT + GAP * 4.0;
                let space = ui.available_height() - controls;
                if self.failures.is_empty() {
                    self.drop_zone(ui, space);
                } else {
                    self.drop_zone(ui, DROP_ZONE_HEIGHT_WITH_FAILURES);
                    self.failure_list(ui, space - DROP_ZONE_HEIGHT_WITH_FAILURES - GAP);
                }
                self.status(ui);
                self.output_row(ui);
                self.quality_row(ui);
                self.convert_row(ui);
            });
    }
}

fn row(ui: &mut Ui, height: f32, content: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), height);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), content);
}

fn choice_row<T: Copy + PartialEq>(
    ui: &mut Ui,
    enabled: bool,
    choices: &[T],
    label: fn(T) -> &'static str,
    chosen: &mut T,
) {
    ui.add_enabled_ui(enabled, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().button_padding.x = 0.0;
        ui.columns(choices.len(), |columns| {
            for (ui, &choice) in columns.iter_mut().zip(choices) {
                let button = Button::new(label(choice)).selected(*chosen == choice);
                let size = vec2(ui.available_width(), BUTTON_HEIGHT);
                if ui.add_sized(size, button).clicked() {
                    *chosen = choice;
                }
            }
        });
    });
}

fn text_button(text: &str, color: Color32) -> Button<'_> {
    Button::new(RichText::new(text).color(color)).frame(false)
}

#[cfg(windows)]
fn open_dir(dir: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;

    // Explorer splits unquoted paths at commas, and Command only adds quotes for spaces.
    let quoted = format!("\"{}\"", dir.display());
    // Explorer exits with an error code even when it opens the folder.
    Command::new("explorer").raw_arg(quoted).status()?;
    Ok(())
}

#[cfg(not(windows))]
fn open_dir(dir: &Path) -> io::Result<()> {
    let status = Command::new("xdg-open").arg(dir).status()?;
    if !status.success() {
        return Err(io::Error::other("xdg-open could not open the folder"));
    }
    Ok(())
}

fn apply_theme(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        let mut visuals = Visuals::dark();
        visuals.panel_fill = Color32::BLACK;
        visuals.window_fill = Color32::BLACK;
        visuals.window_stroke = Stroke::new(1.0, LINE);
        visuals.selection.bg_fill = Color32::WHITE;
        visuals.selection.stroke = Stroke::new(1.0, Color32::BLACK);

        let widgets = &mut visuals.widgets;
        for widget in [
            &mut widgets.noninteractive,
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            widget.bg_fill = Color32::BLACK;
            widget.weak_bg_fill = Color32::BLACK;
            widget.bg_stroke = Stroke::new(1.0, LINE);
            widget.fg_stroke = Stroke::new(1.0, Color32::WHITE);
            widget.corner_radius = CornerRadius::ZERO;
            widget.expansion = 0.0;
        }
        widgets.hovered.bg_stroke.color = Color32::WHITE;
        widgets.active.bg_stroke.color = Color32::WHITE;
        style.visuals = visuals;
    });
}
