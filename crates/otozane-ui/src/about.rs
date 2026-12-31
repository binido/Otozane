//! About Otozane settings card: build metadata and the project repository.

use crate::{theme, widgets};
use egui::{Align, Layout, Margin, RichText, Stroke, TextureId, Ui, Vec2};
use std::io;
use std::process::{Command, Stdio};

const REPOSITORY: &str = "https://github.com/binido/Otozane";
const CREATOR: &str = "Binido";

pub fn section(ui: &mut Ui, logo: TextureId) -> bool {
    let p = theme::current(ui.ctx());
    let row_h = 40.0;
    widgets::card_frame(ui)
        .stroke(Stroke::new(1.0, p.border))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let size = Vec2::new(ui.available_width(), row_h);
            ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                ui.set_min_height(row_h);
                let clicked = ui
                    .add(widgets::tonal(ui, "GitHub"))
                    .on_hover_text("Open GitHub repository")
                    .clicked();
                ui.add_space(12.0);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.add(egui::Image::new((logo, Vec2::splat(36.0))));
                    ui.vertical(|ui| {
                        ui.add_space(2.0);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            widgets::medium(format!("Otozane {}", env!("CARGO_PKG_VERSION")))
                                .size(15.5),
                        );
                        ui.label(
                            RichText::new(format!(
                                "By {CREATOR}, {} license",
                                env!("CARGO_PKG_LICENSE")
                            ))
                            .small()
                            .weak(),
                        );
                    });
                });
                clicked
            })
            .inner
        })
        .inner
}

/// Opens the repository in the default browser on a background thread.
pub fn open_repository(
    ctx: egui::Context,
    report_error: impl FnOnce(io::Error) + Send + 'static,
) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(not(target_os = "macos"))]
    let opener = "xdg-open";

    std::thread::Builder::new().spawn(move || {
        if let Err(error) = run_opener(Command::new(opener).arg(REPOSITORY)) {
            report_error(error);
            ctx.request_repaint();
        }
    })?;
    Ok(())
}

fn run_opener(command: &mut Command) -> io::Result<()> {
    let status = command
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("opener returned {status}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_an_unsuccessful_opener_exit() {
        let error = run_opener(Command::new("/bin/sh").args(["-c", "exit 4"])).unwrap_err();
        assert!(error.to_string().contains("exit status: 4"));
    }

    #[test]
    fn accepts_a_successful_opener_exit() {
        run_opener(Command::new("/bin/sh").args(["-c", "exit 0"])).unwrap();
    }
}
