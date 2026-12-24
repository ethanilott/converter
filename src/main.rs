#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod avif;
mod convert;
mod exif;
mod jpeg;
mod menu;
mod pdf;
mod picture;
#[cfg(test)]
mod tests;
mod ui;

use std::path::PathBuf;

use eframe::egui;

use convert::{Failure, Format, Quality};

pub const APP_NAME: &str = "Converter";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1).peekable();
    // Passed by the uninstaller.
    if args.next_if(|arg| arg == "--remove-menu").is_some() {
        if menu::is_installed() {
            menu::remove()?;
        }
        return Ok(());
    }
    let target = args.next_if(|arg| arg == "--to").map(|_| {
        let name = args.next().expect("--to needs a format");
        Format::ALL
            .into_iter()
            .find(|format| name == format.extension())
            .unwrap_or_else(|| panic!("unknown format {}", name.display()))
    });
    let paths: Vec<PathBuf> = args.map(PathBuf::from).collect();

    // Explorer starts one process per selected file, so a single file only opens a window if it
    // fails.
    let mut failure = None;
    if let (Some(format), [path]) = (target, paths.as_slice())
        && path.is_file()
    {
        match convert::convert(path, format, Quality::Best) {
            Ok(_) => return Ok(()),
            Err(error) => failure = Some(Failure::new(path, error)),
        }
    }

    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../build/icon.png"))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("converter")
            .with_icon(icon)
            .with_inner_size([460.0, 440.0])
            .with_min_inner_size([460.0, 380.0]),
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| {
            let mut app = ui::App::new(&cc.egui_ctx);
            match failure {
                Some(failure) => app.show_failure(failure),
                None if !paths.is_empty() => app.open(&cc.egui_ctx, paths, target),
                None => {}
            }
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}
