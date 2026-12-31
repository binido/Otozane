//! `otozane`: desktop interface for the Otozane audio service.
//!
//! With a system tray, closing the window hides it to the tray. `--hidden`
//! starts in the tray (used by the login autostart entry).

mod about;
mod app;
mod chrome;
mod client;
#[cfg(target_os = "macos")]
mod driver;
mod effects;
mod equalizer;
#[allow(dead_code)] // generated table, not every icon is used yet
mod icons;
#[cfg(target_os = "macos")]
mod launchd;
#[cfg(target_os = "macos")]
mod menubar;
mod theme;
#[cfg(target_os = "linux")]
mod tray;
mod update;
mod update_backend;
#[cfg(target_os = "linux")]
mod update_linux;
#[cfg(target_os = "macos")]
mod update_macos;
mod update_release;
mod widgets;

/// The app icon (`packaging/otozane.svg` rendered at 256 px).
pub fn icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/otozane.png"))
        .expect("bundled icon is a valid PNG")
}

/// A tray icon variant: black on transparent, recoloured by the host.
pub struct TrayIcon {
    /// Symbolic icon name on Linux.
    pub name: &'static str,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub svg: &'static [u8],
    pub png: &'static [u8],
}

// PNGs: `rsvg-convert packaging/<name>.svg -o crates/otozane-ui/assets/<name>.png`
pub const TRAY_ICONS: [TrayIcon; 3] = [
    TrayIcon {
        name: "otozane-symbolic",
        svg: include_bytes!("../../../packaging/tray.svg"),
        png: include_bytes!("../assets/tray.png"),
    },
    TrayIcon {
        name: "otozane-bypass-symbolic",
        svg: include_bytes!("../../../packaging/tray-bypass.svg"),
        png: include_bytes!("../assets/tray-bypass.png"),
    },
    TrayIcon {
        name: "otozane-off-symbolic",
        svg: include_bytes!("../../../packaging/tray-off.svg"),
        png: include_bytes!("../assets/tray-off.png"),
    },
];

/// Tray icon for a state label: crossed out when no processed audio comes
/// out, dimmed while processing is bypassed.
pub fn tray_icon(state: &str) -> &'static TrayIcon {
    match state {
        "Muted" | "Audio error" | "Service stopped" => &TRAY_ICONS[2],
        "Bypassed" => &TRAY_ICONS[1],
        _ => &TRAY_ICONS[0],
    }
}

fn options() -> eframe::NativeOptions {
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Otozane")
            .with_app_id("otozane")
            .with_inner_size([980.0, 680.0])
            .with_min_inner_size([720.0, 480.0]),
        ..Default::default()
    };
    options.viewport = if cfg!(target_os = "macos") {
        // An empty icon makes eframe leave the bundle icon (otozane.icns, drawn on the macOS icon
        // grid) alone. Without one it would set its own egui icon, and with `icon()` a full-bleed
        // image that grows the Dock icon while the app runs.
        // System frame for rounded corners and the traffic lights, content under the hidden title bar.
        options
            .viewport
            .with_icon(egui::IconData::default())
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
    } else {
        // Title bar and window buttons are drawn by the app (see chrome.rs).
        options.viewport.with_icon(icon()).with_decorations(false)
    };
    // Screenshots get a fixed size; tiling compositors (niri) float such windows.
    // OTOZANE_SCREENSHOT_SIZE=WxH overrides it, e.g. to check the minimum width.
    if std::env::var_os("OTOZANE_SCREENSHOT").is_some() {
        let size = std::env::var("OTOZANE_SCREENSHOT_SIZE")
            .ok()
            .and_then(|s| parse_size(&s))
            .unwrap_or([1100.0, 720.0]);
        options.viewport = options
            .viewport
            .with_inner_size(size)
            .with_min_inner_size(size)
            .with_max_inner_size(size)
            .with_resizable(false);
    }
    options
}

/// Parses `WxH` into a window size. Returns None unless both sides are finite and positive.
fn parse_size(s: &str) -> Option<[f32; 2]> {
    let (w, h) = s.split_once('x')?;
    let side = |v: &str| {
        v.trim()
            .parse::<f32>()
            .ok()
            .filter(|v| v.is_finite() && *v > 0.0)
    };
    Some([side(w)?, side(h)?])
}

#[cfg(target_os = "macos")]
fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new("--wait-for-update-service")) {
        let version = args
            .next()
            .ok_or_else(|| std::io::Error::other("No expected service version"));
        if let Err(e) = version.and_then(|version| {
            client::wait_for_updated_service(|_, status| {
                if version == std::ffi::OsStr::new(&status.version) {
                    Ok(())
                } else {
                    Err(std::io::Error::other(format!(
                        "Expected audio service version {}, got {}",
                        version.to_string_lossy(),
                        status.version
                    )))
                }
            })
        }) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let updates = update::Updater::spawn(
        update::platform_backend(),
        app::UiSettings::load().updates,
        app::UiSettings::record_check,
    );
    let window_updates = updates.clone();
    let result = eframe::run_native(
        "Otozane",
        options(),
        Box::new(move |cc| {
            let has_menubar = menubar::spawn(cc.egui_ctx.clone(), window_updates.clone())
                .map_err(|e| eprintln!("no menu bar icon: {e}"))
                .is_ok();
            Ok(Box::new(app::App::new(cc, has_menubar, window_updates)))
        }),
    );
    updates.finish();
    result
}

#[cfg(target_os = "linux")]
fn window(
    tray: Option<&ksni::blocking::Handle<tray::Tray>>,
    updates: &update::Updater,
) -> eframe::Result {
    let has_tray = tray.is_some();
    let tray_cc = tray.cloned();
    let updates = updates.clone();
    let result = eframe::run_native(
        "Otozane",
        options(),
        Box::new(move |cc| {
            if let Some(t) = tray_cc {
                let ctx = cc.egui_ctx.clone();
                t.update(|t| t.window = Some(ctx));
            }
            Ok(Box::new(app::App::new(cc, has_tray, updates)))
        }),
    );
    if let Some(t) = tray {
        t.update(|t| t.window = None);
    }
    result
}

#[cfg(target_os = "linux")]
fn main() -> eframe::Result {
    let hidden = std::env::args().any(|a| a == "--hidden");
    if hidden && client::stop_on_close_enabled() {
        return Ok(());
    }
    let updates = update::Updater::spawn(
        update::platform_backend(),
        app::UiSettings::load().updates,
        app::UiSettings::record_check,
    );
    let result = run_tray(hidden, &updates);
    updates.finish();
    result
}

#[cfg(target_os = "linux")]
fn run_tray(hidden: bool, updates: &update::Updater) -> eframe::Result {
    let (tx, rx) = std::sync::mpsc::channel();
    let tray = tray::spawn(tx, hidden, updates.clone());
    let Some(tray) = tray else {
        return window(None, updates);
    };
    if !hidden {
        window(Some(&tray), updates)?;
        if updates.snapshot().phase == update::Phase::Restarting || client::stop_on_close_enabled()
        {
            return Ok(());
        }
    }
    // The window event loop has ended (or never started): wait in the tray.
    while let Ok(tray::Cmd::Show) = rx.recv() {
        window(Some(&tray), updates)?;
        if updates.snapshot().phase == update::Phase::Restarting || client::stop_on_close_enabled()
        {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_size;

    #[test]
    fn screenshot_size_needs_positive_finite_sides() {
        assert_eq!(parse_size("720x480"), Some([720.0, 480.0]));
        for bad in [
            "0x480", "-5x480", "720x0", "720x-1", "infx480", "NaNx480", "720", "x",
        ] {
            assert_eq!(parse_size(bad), None, "{bad}");
        }
    }
}
