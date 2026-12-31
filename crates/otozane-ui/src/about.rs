//! About Otozane settings section: build metadata and the project repository.

use crate::widgets;
use egui::Ui;
use std::io;
use std::process::{Command, Stdio};

const REPOSITORY: &str = "https://github.com/binido/Otozane";
const CREATOR: &str = "Binido";

pub fn section(ui: &mut Ui) -> bool {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(format!("Otozane by {CREATOR}")).weak());
            ui.label(egui::RichText::new(format!("{} license", env!("CARGO_PKG_LICENSE"))).weak());
            widgets::link(ui, "GitHub repository").clicked()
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
