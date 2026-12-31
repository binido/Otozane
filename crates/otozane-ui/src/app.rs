use crate::client::{self, Connection, ServiceClient};
use crate::theme::{self, ThemeChoice};
use crate::update;
use crate::widgets::{self, card, icon, icon_text, row, section};
use crate::{about, chrome, effects, icons};
use egui::{AtomExt as _, Frame, Margin, RichText, Ui};
use otozane_core::config::EffectConfig;
use otozane_core::protocol::{CaptureState, Request, Status};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Overview,
    Effects,
    Profiles,
    Settings,
}

impl Page {
    const ALL: [Page; 4] = [
        Page::Overview,
        Page::Effects,
        Page::Profiles,
        Page::Settings,
    ];
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Page::Overview => (icons::ACTIVITY, "Overview"),
            Page::Effects => (icons::AUDIO_WAVEFORM, "Effects"),
            Page::Profiles => (icons::BOOKMARK, "Profiles"),
            Page::Settings => (icons::SETTINGS, "Settings"),
        }
    }
}

/// UI-only preferences (`ui.toml`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub theme: ThemeChoice,
    pub updates: update::Prefs,
}

fn ui_settings_path() -> std::path::PathBuf {
    otozane_core::config::config_dir().join("ui.toml")
}

impl UiSettings {
    pub fn load() -> Self {
        std::fs::read_to_string(ui_settings_path())
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }
    fn modify(edit: impl FnOnce(&mut Self)) {
        use std::io::Write;

        let path = ui_settings_path();
        let result = (|| -> std::io::Result<()> {
            let dir = otozane_core::config::config_dir();
            std::fs::create_dir_all(&dir)?;
            let lock = std::fs::File::create(dir.join("ui.lock"))?;
            lock.lock()?;
            let mut settings = Self::load();
            edit(&mut settings);
            let text = toml::to_string(&settings).map_err(std::io::Error::other)?;
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            temp.write_all(text.as_bytes())?;
            temp.persist(&path)?;
            Ok(())
        })();
        if let Err(e) = result {
            eprintln!("failed to save {}: {e}", path.display());
        }
    }

    pub fn record_check(time: i64) {
        Self::modify(|settings| {
            settings.updates.last_check = settings.updates.last_check.max(Some(time));
        });
    }
}

/// Pending active-profile name change that keeps the existing chain, so `sync`
/// preserves the 500 ms `last_edit` debounce when that name arrives in `Status`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingProfileName {
    /// Active profile renamed in place (exact target name).
    Rename(String),
    /// Current chain saved under a new name (service may add a ` 2`, ` 3`... suffix).
    SaveAs(String),
}

impl PendingProfileName {
    fn matches(&self, name: &str) -> bool {
        match self {
            Self::Rename(expected) => name == expected,
            Self::SaveAs(base) => {
                name == base
                    || name
                        .strip_prefix(base)
                        .and_then(|rest| rest.strip_prefix(' '))
                        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            }
        }
    }
}

pub struct App {
    client: ServiceClient,
    updates: update::Updater,
    update_state: update::State,
    #[cfg(target_os = "macos")]
    last_update_failure: Option<String>,
    /// Last release version announced with a toast.
    seen_release: Option<String>,
    /// The installed virtual microphone driver came from another build.
    #[cfg(target_os = "macos")]
    driver_needs_reinstall: bool,
    /// Last failed virtual microphone driver install, reinstall, or removal.
    #[cfg(target_os = "macos")]
    last_driver_failure: Option<String>,
    page: Page,
    settings: UiSettings,
    status: Option<Status>,
    connection: Connection,
    profiles: Vec<String>,
    /// Local working copy of the chain; edits apply here immediately and are
    /// sent to the service, so sliders never wait for a round trip.
    pub chain: Vec<EffectConfig>,
    last_edit: Instant,
    levels: (f32, f32),
    /// Peak hold per meter: highest recent level and when it was reached.
    holds: [(f32, Instant); 2],
    last_frame: Instant,
    toasts: Vec<(String, Instant, bool)>,
    /// Effect cards the user collapsed; all others show their parameters.
    pub collapsed: std::collections::HashSet<u64>,
    pub plugins: otozane_core::protocol::PluginList,
    pub browser: Option<String>,
    new_profile: String,
    renaming: Option<(String, String)>,
    pending_profile_name: Option<(PendingProfileName, Instant)>,
    autostart: bool,
    stop_on_close: bool,
    setting_stop_on_close: Option<bool>,
    stop_on_close_unconfirmed: bool,
    has_tray: bool,
    login_window: bool,
    logo: Option<(bool, egui::TextureHandle)>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, has_tray: bool, updates: update::Updater) -> Self {
        let mut settings = UiSettings::load();
        match std::env::var("OTOZANE_THEME").as_deref() {
            Ok("dark") => settings.theme = ThemeChoice::Dark,
            Ok("light") => settings.theme = ThemeChoice::Light,
            _ => {}
        }
        theme::install(&cc.egui_ctx, settings.theme);
        let stop_on_close = client::stop_on_close_enabled();
        let page = match std::env::var("OTOZANE_PAGE").as_deref() {
            Ok("effects" | "plugins") => Page::Effects,
            Ok("profiles") => Page::Profiles,
            Ok("settings") => Page::Settings,
            _ => Page::Overview,
        };
        #[cfg(target_os = "macos")]
        let last_update_failure = crate::update_macos::take_failure();
        #[cfg(target_os = "macos")]
        let page = if last_update_failure.is_some() {
            Page::Settings
        } else {
            page
        };
        Self {
            client: ServiceClient::spawn(cc.egui_ctx.clone(), stop_on_close),
            update_state: updates.snapshot(),
            updates,
            seen_release: None,
            #[cfg(target_os = "macos")]
            driver_needs_reinstall: crate::update_macos::driver_state().needs_reinstall,
            #[cfg(target_os = "macos")]
            last_driver_failure: None,
            page,
            #[cfg(target_os = "macos")]
            last_update_failure,
            settings,
            status: None,
            connection: Connection::Connecting,
            profiles: Vec::new(),
            chain: Vec::new(),
            last_edit: Instant::now() - Duration::from_secs(10),
            levels: (0.0, 0.0),
            holds: [(0.0, Instant::now()); 2],
            last_frame: Instant::now(),
            toasts: Vec::new(),
            collapsed: Default::default(),
            plugins: Default::default(),
            // Dev: OTOZANE_PAGE=plugins opens the plugin browser on the effects page.
            browser: (std::env::var("OTOZANE_PAGE").as_deref() == Ok("plugins")).then(String::new),
            new_profile: String::new(),
            renaming: None,
            pending_profile_name: None,
            autostart: client::autostart_enabled(),
            stop_on_close,
            setting_stop_on_close: None,
            stop_on_close_unconfirmed: false,
            has_tray,
            login_window: client::login_window_enabled(),
            logo: None,
        }
    }

    pub(crate) fn spectrum(&self, id: u64) -> Vec<[f32; 2]> {
        let mut state = self.client.state.lock().unwrap();
        state.spectrum_requests.insert(id);
        state.spectra.get(&id).cloned().unwrap_or_default()
    }

    pub fn send(&mut self, req: Request) {
        match &req {
            Request::RenameProfile { from, to } => {
                if self
                    .status
                    .as_ref()
                    .is_some_and(|st| st.active_profile.eq_ignore_ascii_case(from))
                {
                    self.pending_profile_name =
                        Some((PendingProfileName::Rename(to.clone()), Instant::now()));
                }
            }
            Request::SaveProfileAs { name } => {
                self.pending_profile_name =
                    Some((PendingProfileName::SaveAs(name.clone()), Instant::now()));
            }
            Request::LoadProfile { .. }
            | Request::DeleteProfile { .. }
            | Request::ImportProfile { .. } => {
                self.pending_profile_name = None;
            }
            _ => {}
        }
        self.client.send(req);
    }

    /// Marks a local edit so incoming status does not overwrite it mid-drag.
    pub fn edited(&mut self) {
        self.last_edit = Instant::now();
    }

    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn for_test(status: Status) -> (Self, std::sync::mpsc::Receiver<Request>) {
        struct NoopBackend;
        impl update::Backend for NoopBackend {
            fn check(&mut self) -> Result<Option<update::Release>, String> {
                Ok(None)
            }
            fn stage(&mut self, _: &update::Release) -> Result<(), String> {
                Ok(())
            }
            fn apply(&mut self) -> Result<(), String> {
                Ok(())
            }
            fn discard(&mut self) {}
            fn restart(&mut self) -> Result<(), String> {
                Ok(())
            }
        }
        let (client, requests) = ServiceClient::disconnected_with_requests();
        let chain = status.chain.clone();
        client.state.lock().unwrap().status = Some(status.clone());
        let updater =
            update::Updater::spawn(Box::new(NoopBackend), update::Prefs::default(), |_| {});
        let app = App {
            client,
            update_state: updater.snapshot(),
            updates: updater,
            seen_release: None,
            #[cfg(target_os = "macos")]
            driver_needs_reinstall: false,
            #[cfg(target_os = "macos")]
            last_driver_failure: None,
            page: Page::Effects,
            #[cfg(target_os = "macos")]
            last_update_failure: None,
            settings: UiSettings::default(),
            status: Some(status),
            connection: Connection::Connected,
            profiles: vec!["Default".into()],
            chain,
            last_edit: Instant::now() - Duration::from_secs(10),
            levels: (0.0, 0.0),
            holds: [(0.0, Instant::now()), (0.0, Instant::now())],
            last_frame: Instant::now(),
            toasts: Vec::new(),
            collapsed: std::collections::HashSet::new(),
            plugins: otozane_core::protocol::PluginList::default(),
            browser: None,
            new_profile: String::new(),
            renaming: None,
            pending_profile_name: None,
            autostart: false,
            stop_on_close: false,
            setting_stop_on_close: None,
            stop_on_close_unconfirmed: false,
            has_tray: false,
            login_window: false,
            logo: None,
        };
        (app, requests)
    }

    fn sync(&mut self) {
        let (status, errors) = {
            let mut s = self.client.state.lock().unwrap();
            self.connection = s.connection.clone();
            self.profiles = s.profiles.clone();
            self.plugins = s.plugins.clone();
            self.stop_on_close = s.stop_on_close;
            self.setting_stop_on_close = s.setting_stop_on_close;
            self.stop_on_close_unconfirmed = s.stop_on_close_unconfirmed;
            if let Some((autostart, login_window)) = s.login_start.take() {
                self.autostart = autostart;
                self.login_window = login_window;
            }
            (s.status.clone(), std::mem::take(&mut s.messages))
        };
        let now = Instant::now();
        let had_error = errors.iter().any(|(_, is_error)| *is_error);
        for (msg, is_error) in errors {
            self.toasts.push((msg, now, is_error));
        }
        if had_error
            || self
                .pending_profile_name
                .as_ref()
                .is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(5))
        {
            self.pending_profile_name = None;
        }
        self.toasts
            .retain(|(_, t, _)| t.elapsed() < Duration::from_secs(5));
        let dt = (now - self.last_frame).as_secs_f32().min(0.2);
        self.last_frame = now;
        // Peak meters with a 20 dB/s style decay.
        let decay = 10f32.powf(-dt);
        if let Some(st) = &status {
            self.levels.0 = st.input_peak.max(self.levels.0 * decay);
            self.levels.1 = st.output_peak.max(self.levels.1 * decay);
            for (hold, level) in self.holds.iter_mut().zip([self.levels.0, self.levels.1]) {
                *hold = peak_hold(*hold, level, now, decay);
            }
            let prev_profile = self
                .status
                .as_ref()
                .map(|prev| prev.active_profile.as_str());
            let profile_changed = prev_profile != Some(st.active_profile.as_str());
            let name_only_change = profile_changed
                && prev_profile.is_some()
                && self
                    .pending_profile_name
                    .as_ref()
                    .is_some_and(|(pending, _)| pending.matches(&st.active_profile));
            if profile_changed {
                self.pending_profile_name = None;
            }
            let chain_loaded = profile_changed && !name_only_change;
            if chain_loaded || self.last_edit.elapsed() > Duration::from_millis(500) {
                self.chain = st.chain.clone();
            }
        } else {
            self.levels = (0.0, 0.0);
            self.holds = [(0.0, now); 2];
        }
        self.status = status;
    }

    fn start_service(&self) -> std::io::Result<()> {
        if self.stop_on_close {
            client::start_window_service()
        } else {
            client::start_service()
        }
    }

    /// Announces a new release and opens Settings when requested.
    fn poll_updates(&mut self, ctx: &egui::Context) {
        let state = self.updates.snapshot();
        if state.phase == update::Phase::Available
            && let Some(release) = &state.release
            && self.seen_release.as_deref() != Some(release.version.as_str())
        {
            self.seen_release = Some(release.version.clone());
            self.toasts.push((
                format!("Otozane {} is available", release.version),
                Instant::now(),
                false,
            ));
        }
        if matches!(
            state.phase,
            update::Phase::Checking | update::Phase::Staging | update::Phase::Applying
        ) {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if update::take_open_settings() {
            self.page = Page::Settings;
            ctx.request_repaint();
        }
        self.update_state = state;
    }

    /// Current state as (color, short title, detail line).
    fn state(&self, p: &theme::Palette) -> (egui::Color32, &'static str, String) {
        match (&self.connection, &self.status) {
            (Connection::Connected, Some(st)) => match &st.capture {
                CaptureState::Muted => (p.text_weak, "Muted", "Apps hear silence".to_string()),
                CaptureState::Running(d) if !st.processing_enabled => {
                    (p.text_weak, "Bypassed", device_label(st, Some(d)))
                }
                CaptureState::Running(d) => (p.accent, "Processing", device_label(st, Some(d))),
                CaptureState::Connecting(d) => {
                    (p.text_weak, "Connecting", device_label(st, Some(d)))
                }
                CaptureState::WaitingForDevice(d) => (
                    p.text_weak,
                    "Waiting for microphone",
                    d.as_deref().map_or("No microphone found".to_string(), |d| {
                        format!("{d} is not connected")
                    }),
                ),
                CaptureState::Starting => (p.text_weak, "Starting", String::new()),
                CaptureState::Error(e) => (p.error, "Audio error", e.clone()),
            },
            (Connection::Connecting, _) | (Connection::Connected, None) => {
                (p.text_weak, "Connecting", String::new())
            }
            (Connection::Disconnected(_), _) => (p.error, "Service stopped", String::new()),
        }
    }

    fn logo_texture(&mut self, ctx: &egui::Context) -> egui::TextureId {
        let dark = ctx.global_style().visuals.dark_mode;
        if self.logo.as_ref().is_none_or(|(d, _)| *d != dark) {
            // The icon is a dark tile; on a dark surface show it inverted.
            let icon = crate::icon();
            let mut rgba = icon.rgba;
            if dark {
                for px in rgba.as_chunks_mut::<4>().0 {
                    for c in &mut px[..3] {
                        *c = 255 - *c;
                    }
                }
            }
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &rgba,
            );
            let tex = ctx.load_texture("logo", img, egui::TextureOptions::LINEAR);
            self.logo = Some((dark, tex));
        }
        self.logo.as_ref().unwrap().1.id()
    }

    fn nav(&mut self, ui: &mut Ui) {
        let p = theme::current(ui.ctx());
        // The sidebar's top strip is part of the title bar.
        let top = ui
            .max_rect()
            .with_max_y(ui.max_rect().top() + chrome::HEIGHT);
        crate::chrome::drag_area(ui, top.expand2(egui::vec2(12.0, 0.0)));
        // Centers the 36 px logo row in the title bar strip.
        ui.add_space((chrome::HEIGHT - 36.0) / 2.0);
        if cfg!(target_os = "macos") {
            // Keeps the logo below the traffic lights.
            ui.add_space(chrome::TRAFFIC_LIGHTS);
        }
        let logo = self.logo_texture(ui.ctx());
        ui.horizontal(|ui| {
            ui.add(egui::Image::new((logo, egui::vec2(36.0, 36.0))));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(widgets::medium("Otozane").size(17.0));
                ui.label(RichText::new("Microphone processor").small().weak());
            });
        });
        ui.add_space((chrome::HEIGHT - 36.0) / 2.0 + 4.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        for page in Page::ALL {
            let (glyph, label) = page.label();
            let selected = self.page == page;
            let (text, fill) = if selected {
                (
                    widgets::medium(icon_text(glyph, label)).color(p.text),
                    p.accent_soft,
                )
            } else {
                (
                    RichText::new(icon_text(glyph, label)),
                    egui::Color32::TRANSPARENT,
                )
            };
            let b = egui::Button::new(text)
                .fill(fill)
                .frame_when_inactive(selected)
                .corner_radius(24)
                .min_size(egui::vec2(ui.available_width(), 48.0));
            let response = ui.add(b);
            if page == Page::Settings && self.update_state.has_update() {
                let at = egui::pos2(response.rect.right() - 22.0, response.rect.center().y);
                ui.painter().circle_filled(at, 4.0, p.accent);
            }
            if response.clicked() {
                self.page = page;
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            let (color, title, detail) = self.state(&p);
            Frame::new()
                .fill(p.card)
                .corner_radius(16)
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    // Bottom-up layout: the last item added sits on top.
                    ui.spacing_mut().item_spacing.y = 0.0;
                    if !detail.is_empty() {
                        ui.add(egui::Label::new(RichText::new(detail).small().weak()).truncate());
                    }
                    ui.horizontal(|ui| {
                        widgets::dot(ui, color, 4.0);
                        ui.label(widgets::medium(title).size(13.5));
                    });
                });
        });
    }

    fn disconnected(&mut self, ui: &mut Ui, reason: &str) {
        let p = theme::current(ui.ctx());
        ui.add_space(40.0);
        card(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(16.0);
                ui.label(icon(icons::UNPLUG, 34.0).color(p.text_weak));
                ui.add_space(6.0);
                ui.label(widgets::medium("Service not running").size(20.0));
                ui.label(
                    RichText::new(
                        "The Otozane service processes your microphone in the background.\nStart it to use the virtual microphone.",
                    )
                    .weak(),
                );
                ui.add_space(10.0);
                if ui
                    .add(widgets::primary(ui, icon_text(icons::POWER, "Start service")))
                    .clicked()
                    && let Err(e) = self.start_service()
                {
                    self.toasts.push((
                        format!("Could not start otozaned: {e}"),
                        Instant::now(),
                        true,
                    ));
                }
                ui.add_space(6.0);
                ui.label(RichText::new(reason).small().weak());
                ui.add_space(12.0);
            });
        });
    }

    fn overview(&mut self, ui: &mut Ui) {
        let Some(st) = self.status.clone() else {
            return;
        };
        ui.scope(|ui| {
            let p = theme::current(ui.ctx());
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.heading("Overview");
            ui.add_space(10.0);
            let from = client::Mode::of(&st);
            let mut mode = from;
            let changed = ui
                .horizontal(|ui| widgets::segmented(ui, &mut mode, &client::Mode::ALL))
                .inner;
            if changed {
                for req in mode.requests(from) {
                    self.send(req);
                }
            }

            ui.add_space(12.0);
            self.levels_card(ui, &st);
            if !st.virtual_source_ready {
                let text = if cfg!(target_os = "macos") {
                    "Install Otozane Microphone to use it in other apps."
                } else {
                    "Apps cannot record yet. The virtual microphone is unavailable."
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(icon(icons::CIRCLE_ALERT, 14.0).color(p.text_weak));
                    ui.label(RichText::new(text).weak());
                    #[cfg(target_os = "macos")]
                    if crate::driver::can_install()
                        && ui
                            .add_enabled(!crate::driver::busy(), egui::Button::new("Install"))
                            .clicked()
                    {
                        self.last_driver_failure = None;
                        crate::driver::install();
                    }
                });
            }

            section(ui, "Input");
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                self.device_row(ui, &st);
                widgets::divider(ui);
                let profiles = self.profiles.clone();
                row(ui, "Profile", None, |ui| {
                    egui::ComboBox::from_id_salt("profile")
                        .selected_text(&st.active_profile)
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for name in &profiles {
                                if ui
                                    .selectable_label(*name == st.active_profile, name)
                                    .clicked()
                                    && *name != st.active_profile
                                {
                                    self.send(Request::LoadProfile { name: name.clone() });
                                }
                            }
                        });
                });
                widgets::divider(ui);
                row(ui, "Listen to myself", None, |ui| {
                    let mut on = st.monitoring;
                    if widgets::switch(ui, &mut on).changed() {
                        self.send(Request::SetMonitor { on });
                    }
                });
            });
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.label(widgets::medium("Signal chain").size(17.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::link(ui, "Edit effects").clicked() {
                        self.page = Page::Effects;
                    }
                });
            });
            ui.add_space(2.0);
            ui.scope(|ui| {
                if !st.processing_enabled || st.muted {
                    ui.multiply_opacity(0.45);
                }
                self.chain_strip(ui, &st);
            });
        });
    }

    fn levels_card(&self, ui: &mut Ui, st: &Status) {
        let p = theme::current(ui.ctx());
        let muted = st.muted || matches!(st.capture, CaptureState::Muted);
        let clipping = !muted
            && matches!(st.capture, CaptureState::Running(_))
            && (widgets::is_clipping(self.holds[0].0) || widgets::is_clipping(self.holds[1].0));

        widgets::card_frame(ui)
            .stroke(egui::Stroke::new(1.0, p.border))
            .inner_margin(Margin {
                left: 18,
                right: 18,
                top: 14,
                bottom: 16,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 12.0;
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size.y = 24.0;
                    ui.horizontal(|ui| {
                        ui.label(widgets::medium("Levels").size(16.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (label, dot, fg, bg) = levels_badge(st, clipping, &p);
                            widgets::status_badge(ui, label, dot, fg, bg);
                        });
                    });
                });

                let well_stroke = if clipping {
                    p.meter.clip_border
                } else {
                    p.border
                };
                Frame::new()
                    .fill(p.window)
                    .stroke(egui::Stroke::new(1.0, well_stroke))
                    .corner_radius(egui::CornerRadius::same(12))
                    .inner_margin(Margin {
                        left: 16,
                        right: 16,
                        top: 14,
                        bottom: 12,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.scope(|ui| {
                            if muted {
                                ui.multiply_opacity(0.45);
                            }
                            widgets::meters(
                                ui,
                                &[
                                    widgets::MeterRow {
                                        label: "Input",
                                        level: self.levels.0,
                                        hold: self.holds[0].0,
                                        emphasized: false,
                                    },
                                    widgets::MeterRow {
                                        label: "Output",
                                        level: self.levels.1,
                                        hold: self.holds[1].0,
                                        emphasized: true,
                                    },
                                ],
                            );
                        });
                    });

                if let Some(explanation) = capture_explanation(st, muted) {
                    ui.label(RichText::new(explanation).small().weak());
                }
            });
    }

    /// Renders the horizontal signal chain with click-to-bypass effect chips.
    fn chain_strip(&mut self, ui: &mut Ui, st: &Status) {
        const CHIP_HEIGHT: f32 = 32.0;
        const CHIP_PAD_X: f32 = 12.0;
        const CHIP_PAD_Y: f32 = 6.0;
        const CHIP_ICON_GAP: f32 = 6.0;
        const CHIP_RADIUS: u8 = 8;
        const ARROW_WIDTH: f32 = 16.0;
        const PATH_GAP: f32 = 4.0;
        const ROW_GAP: f32 = 8.0;

        let p = theme::current(ui.ctx());
        let dark = ui.visuals().dark_mode;
        let available_w = ui.available_width().max(1.0);
        let max_chip_w = (available_w - PATH_GAP - ARROW_WIDTH).max(80.0);
        let bypassed_stroke = p.outline.gamma_multiply(if dark { 0.65 } else { 0.80 });
        let state_fill = |base: egui::Color32, alpha: u8| {
            let overlay =
                egui::Color32::from_rgba_unmultiplied(p.text.r(), p.text.g(), p.text.b(), alpha);
            if base == egui::Color32::TRANSPARENT {
                overlay
            } else {
                base.blend(overlay)
            }
        };

        let text_width = |text: &str, style: &egui::TextStyle| -> f32 {
            egui::WidgetText::from(text)
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Extend),
                    f32::INFINITY,
                    style.clone(),
                )
                .size()
                .x
        };
        let pair_width = |glyph: &str, label: &str, style: &egui::TextStyle| -> f32 {
            (text_width(glyph, style) + CHIP_ICON_GAP + text_width(label, style)).ceil()
        };

        // Measure [input, effects..., output] before drawing so arrows stay paired with their node.
        let mut widths = Vec::with_capacity(self.chain.len() + 2);
        let mut chip_truncated = Vec::with_capacity(self.chain.len());
        widths.push(pair_width(icons::MIC, "Microphone", &egui::TextStyle::Body));
        for effect in &self.chain {
            let name = effect.display_name();
            let normal = pair_width(
                effects::kind_icon(effect.kind),
                name,
                &egui::TextStyle::Button,
            );
            let error = pair_width(icons::CIRCLE_ALERT, name, &egui::TextStyle::Button);
            let natural = normal.max(error) + 2.0 * CHIP_PAD_X + 1.0;
            let truncated = natural > max_chip_w;
            chip_truncated.push(truncated);
            widths.push(natural.min(max_chip_w));
        }
        widths.push(pair_width(
            icons::RADIO,
            otozane_core::VIRTUAL_DEVICE,
            &egui::TextStyle::Body,
        ));

        let total = widths.len();
        let rows = pack_chain_rows(&widths, PATH_GAP, ARROW_WIDTH, available_w);

        let endpoint = |ui: &mut Ui, glyph: &str, label: &str| {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = CHIP_ICON_GAP;
                ui.horizontal(|ui| {
                    ui.set_min_height(CHIP_HEIGHT);
                    ui.label(RichText::new(glyph).color(p.text_weak));
                    ui.label(RichText::new(label).color(p.text_weak));
                });
            })
            .response
        };
        let arrow = |ui: &mut Ui| {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(ARROW_WIDTH, CHIP_HEIGHT), egui::Sense::hover());
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                icons::ARROW_RIGHT,
                egui::FontId::proportional(14.0),
                p.outline,
            );
        };
        let chip = |ui: &mut Ui,
                    glyph: &str,
                    label: &str,
                    base_fill: egui::Color32,
                    fg: egui::Color32,
                    on: bool,
                    constrain_w: Option<f32>| {
            // Keep the icon clean and strike only the label on bypassed chips.
            let inactive_stroke = if on {
                egui::Stroke::NONE
            } else {
                egui::Stroke::new(1.0, bypassed_stroke)
            };
            let active_stroke = if on {
                egui::Stroke::NONE
            } else {
                egui::Stroke::new(1.0, p.outline)
            };
            let resp = ui
                .scope(|ui| {
                    let s = ui.style_mut();
                    s.spacing.button_padding = egui::vec2(CHIP_PAD_X, CHIP_PAD_Y);
                    s.spacing.interact_size.y = CHIP_HEIGHT;
                    let radius = egui::CornerRadius::same(CHIP_RADIUS);
                    let apply = |wv: &mut egui::style::WidgetVisuals,
                                 fill: egui::Color32,
                                 stroke: egui::Stroke| {
                        wv.bg_fill = fill;
                        wv.weak_bg_fill = fill;
                        wv.bg_stroke = stroke;
                        wv.corner_radius = radius;
                        wv.fg_stroke = egui::Stroke::new(1.0, fg);
                        wv.expansion = 0.0;
                    };
                    let w = &mut s.visuals.widgets;
                    apply(&mut w.inactive, base_fill, inactive_stroke);
                    apply(&mut w.hovered, state_fill(base_fill, 20), active_stroke);
                    apply(&mut w.active, state_fill(base_fill, 31), active_stroke);

                    let icon_atom = RichText::new(glyph).color(fg);
                    let label_text = if on {
                        RichText::new(label).color(fg)
                    } else {
                        RichText::new(label).color(fg).strikethrough()
                    };
                    let button = egui::Button::new((icon_atom, label_text.atom_shrink(true)))
                        .gap(CHIP_ICON_GAP)
                        .truncate()
                        .min_size(egui::vec2(0.0, CHIP_HEIGHT));
                    if let Some(max_w) = constrain_w {
                        ui.add_sized(egui::vec2(max_w, CHIP_HEIGHT), button)
                    } else {
                        ui.add(button)
                    }
                })
                .inner;
            resp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, label)
            });
            if resp.has_focus() {
                ui.painter().rect_stroke(
                    resp.rect,
                    f32::from(CHIP_RADIUS),
                    egui::Stroke::new(1.5, p.accent),
                    egui::StrokeKind::Inside,
                );
            }
            resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        };

        let mut toggled = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(PATH_GAP, ROW_GAP);
            for row_range in rows {
                ui.horizontal(|ui| {
                    ui.set_min_height(CHIP_HEIGHT);
                    ui.spacing_mut().item_spacing.x = PATH_GAP;
                    for idx in row_range {
                        if idx == 0 {
                            endpoint(ui, icons::MIC, "Microphone");
                        } else if idx == total - 1 {
                            endpoint(ui, icons::RADIO, otozane_core::VIRTUAL_DEVICE).on_hover_text(
                                "Select this microphone in the app you want to record with.",
                            );
                        } else {
                            let i = idx - 1;
                            let e = &self.chain[i];
                            let on = e.enabled;
                            let name = e.display_name();
                            let remote_error = st
                                .chain
                                .iter()
                                .position(|s| s.id == e.id)
                                .and_then(|k| st.effects.get(k))
                                .and_then(|info| info.error.as_deref());
                            let (fill, fg) = if remote_error.is_some() {
                                if on {
                                    (p.raised, p.error)
                                } else {
                                    (egui::Color32::TRANSPARENT, p.text_weak)
                                }
                            } else if on {
                                (p.accent_soft, p.text)
                            } else {
                                (egui::Color32::TRANSPARENT, p.text_weak)
                            };
                            let action_tip = match remote_error {
                                Some(err) if on => {
                                    format!("Unavailable (pass-through): {err}. Click to bypass")
                                }
                                Some(err) => {
                                    format!("Unavailable and bypassed: {err}. Click to enable")
                                }
                                None if on => "Click to bypass".to_string(),
                                None => "Bypassed. Click to enable".to_string(),
                            };
                            let tip = if chip_truncated[i] {
                                format!("{name}\n{action_tip}")
                            } else {
                                action_tip
                            };
                            let glyph = if remote_error.is_some() {
                                icons::CIRCLE_ALERT
                            } else {
                                effects::kind_icon(e.kind)
                            };
                            let constrain_w = chip_truncated[i].then_some(max_chip_w);
                            if chip(ui, glyph, name, fill, fg, on, constrain_w)
                                .on_hover_text(tip)
                                .clicked()
                            {
                                toggled = Some((i, e.id, !on));
                            }
                        }
                        if idx + 1 < total {
                            arrow(ui);
                        }
                    }
                });
            }
        });
        if let Some((i, id, enabled)) = toggled {
            self.chain[i].enabled = enabled;
            self.edited();
            self.send(Request::SetEffectEnabled { id, enabled });
        }
    }

    fn device_row(&mut self, ui: &mut Ui, st: &Status) {
        let settings = self.page == Page::Settings;
        row(ui, "Microphone", None, |ui| {
            let selected = match &st.input_device {
                None => "Automatic".to_string(),
                Some(name) => device_label(st, Some(name)),
            };
            let menu = egui::ComboBox::from_id_salt("device")
                .selected_text(selected.as_str())
                .width(240.0);
            let menu = if settings { menu.truncate() } else { menu };
            let response = menu.show_ui(ui, |ui| {
                if ui
                    .selectable_label(st.input_device.is_none(), "Automatic")
                    .clicked()
                {
                    self.send(Request::SetInput { device: None });
                }
                for d in &st.devices {
                    let current = st.input_device.as_deref() == Some(&d.name);
                    let mut label = d.description.clone();
                    if d.is_virtual {
                        label.push_str("  (virtual)");
                    }
                    if ui
                        .selectable_label(current, label)
                        .on_hover_text(&d.name)
                        .clicked()
                    {
                        self.send(Request::SetInput {
                            device: Some(d.name.clone()),
                        });
                    }
                }
            });
            if settings {
                response
                    .response
                    .on_hover_text(if st.input_device.is_none() {
                        "Follows the default physical microphone".to_owned()
                    } else {
                        selected
                    });
            }
        });
    }

    fn profiles_page(&mut self, ui: &mut Ui) {
        let Some(active) = self.status.as_ref().map(|s| s.active_profile.clone()) else {
            return;
        };
        let p = theme::current(ui.ctx());
        ui.set_width(ui.available_width() - 14.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.heading("Profiles");
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.label(widgets::medium("Saved profiles").size(17.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if widgets::link(ui, icon_text(icons::UPLOAD, "Import"))
                    .on_hover_text("Import a profile from a .toml file")
                    .clicked()
                {
                    self.client.import_profile();
                }
            });
        });
        let names = self.profiles.clone();
        for (i, name) in names.iter().enumerate() {
            if i > 0 {
                widgets::divider(ui);
            }
            let is_active = *name == active;
            if let Some((from, to)) = &mut self.renaming
                && from == name
            {
                let mut commit = None;
                ui.horizontal(|ui| {
                    ui.set_min_height(40.0);
                    let r = ui.add(egui::TextEdit::singleline(to).desired_width(260.0));
                    r.request_focus();
                    if ui.add(widgets::primary(ui, "Rename")).clicked()
                        || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        commit = Some(true);
                    }
                    if ui.button("Cancel").clicked()
                        || ui.input(|i| i.key_pressed(egui::Key::Escape))
                    {
                        commit = Some(false);
                    }
                });
                if let Some(ok) = commit {
                    let (from, to) = self.renaming.take().unwrap();
                    if ok && from != to && !to.trim().is_empty() {
                        self.send(Request::RenameProfile {
                            from,
                            to: to.trim().to_string(),
                        });
                    }
                }
                continue;
            }
            let title = if is_active {
                format!("{name} (active)")
            } else {
                name.clone()
            };
            Frame::new()
                .fill(if is_active {
                    p.accent_soft
                } else {
                    egui::Color32::TRANSPARENT
                })
                .corner_radius(8)
                .inner_margin(Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    row(
                        ui,
                        &title,
                        is_active.then_some("Changes save automatically"),
                        |ui| {
                            // The active profile cannot be deleted. Its button is hidden
                            // but keeps its place, so the icons line up across rows.
                            let delete = ui
                                .scope(|ui| {
                                    if is_active {
                                        ui.set_invisible();
                                    }
                                    widgets::icon_button(ui, icons::TRASH_2, "Delete")
                                })
                                .inner;
                            if !is_active && delete.clicked() {
                                self.send(Request::DeleteProfile { name: name.clone() });
                            }
                            if widgets::icon_button(ui, icons::DOWNLOAD, "Export to a file")
                                .clicked()
                            {
                                self.send(Request::GetProfile { name: name.clone() });
                            }
                            if widgets::icon_button(ui, icons::PENCIL, "Rename").clicked() {
                                self.renaming = Some((name.clone(), name.clone()));
                            }
                            if !is_active && ui.add(widgets::tonal(ui, "Switch to")).clicked() {
                                self.send(Request::LoadProfile { name: name.clone() });
                            }
                        },
                    );
                });
        }

        section(ui, "New profile");
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 40.0),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                let name = self.new_profile.trim().to_owned();
                let save = ui
                    .add_enabled(
                        !name.is_empty(),
                        widgets::primary(ui, icon_text(icons::SAVE, "Save as new profile")),
                    )
                    .clicked();
                let input = ui
                    .with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_profile)
                                .hint_text("Name")
                                .desired_width(ui.available_width()),
                        )
                    })
                    .inner;
                let enter = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (save || enter) && !name.is_empty() {
                    self.send(Request::SaveProfileAs { name });
                    self.new_profile.clear();
                }
            },
        );

        section(ui, "Presets");
        row(
            ui,
            "Voice",
            Some("Gain, noise suppression with voice detection, gate, compressor, limiter"),
            |ui| {
                if ui
                    .add(widgets::tonal(ui, icon_text(icons::PLUS, "Create")))
                    .on_hover_text("Creates a new profile from this preset")
                    .clicked()
                {
                    let name = unique_name(&self.profiles, "Voice");
                    // Preset creation replaces the chain, so do not treat it as name-only.
                    self.pending_profile_name = None;
                    self.client.create_profile_from_preset(
                        name,
                        otozane_core::config::Profile::voice().chain,
                    );
                }
            },
        );
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 12.0;
        ui.heading("Settings");
        let status = self.status.clone();
        ui.add_space(8.0);
        settings_section_heading(ui, "Audio");
        #[cfg(target_os = "macos")]
        self.driver_settings(ui);
        if let Some(st) = &status {
            self.audio_settings(ui, st);
        } else {
            ui.vertical(|ui| {
                ui.set_min_height(93.0);
                if matches!(self.connection, Connection::Disconnected(_)) {
                    row(
                        ui,
                        "Audio service stopped",
                        Some("Start the service to choose a microphone."),
                        |ui| {
                            if ui.add(widgets::primary(ui, "Start service")).clicked()
                                && let Err(error) = self.start_service()
                            {
                                self.toast_error(format!(
                                    "Could not start the audio service: {error}"
                                ));
                            }
                        },
                    );
                } else {
                    ui.label("Connecting to the audio service…");
                }
            });
        }
        self.startup_settings(ui);
        settings_section(ui, "Application");
        row(ui, "Theme", None, |ui| {
            let mut choice = self.settings.theme;
            if widgets::segmented(
                ui,
                &mut choice,
                &[
                    (ThemeChoice::System, "System"),
                    (ThemeChoice::Light, "Light"),
                    (ThemeChoice::Dark, "Dark"),
                ],
            ) {
                self.settings.theme = choice;
                theme::apply(ui.ctx(), choice);
                UiSettings::modify(|settings| settings.theme = choice);
            }
        });
        self.updates_section(ui);
        if let Some(st) = &status {
            self.diagnostics_section(ui, st);
        }
        ui.add_space(22.0);
        let logo = self.logo_texture(ui.ctx());
        if about::section(ui, logo) {
            let state = self.client.state.clone();
            let report_error = move |error| {
                state.lock().unwrap().messages.push((
                    format!("Could not open the Otozane repository: {error}"),
                    true,
                ));
            };
            if let Err(error) = about::open_repository(ui.ctx().clone(), report_error.clone()) {
                report_error(error);
                ui.ctx().request_repaint();
            }
        }
        ui.add_space(8.0);
    }

    #[cfg(target_os = "macos")]
    fn driver_settings(&mut self, ui: &mut Ui) {
        let p = theme::current(ui.ctx());
        let installed = crate::driver::installed();
        let busy = crate::driver::busy();
        let needs_attention =
            !installed || busy || self.driver_needs_reinstall || self.last_driver_failure.is_some();
        let mut controls = |ui: &mut Ui| {
            let sub = if busy {
                "Updating Otozane Microphone..."
            } else if installed && self.driver_needs_reinstall {
                "Installed from another release. Reinstall it to match Otozane"
            } else if installed {
                "Installed. Apps record from \u{201c}Otozane Microphone\u{201d}"
            } else {
                "Otozane Microphone is not installed."
            };
            let warning = "Changes require administrator access and restart system audio.";
            row(ui, sub, Some(warning), |ui| {
                if installed
                    && ui
                        .add_enabled(!busy, widgets::danger(ui, "Remove"))
                        .clicked()
                {
                    self.last_driver_failure = None;
                    crate::driver::remove();
                }
                let label = if installed { "Reinstall" } else { "Install" };
                if crate::driver::can_install()
                    && ui.add_enabled(!busy, widgets::tonal(ui, label)).clicked()
                {
                    self.last_driver_failure = None;
                    crate::driver::install();
                }
            });
            if let Some(message) = &self.last_driver_failure {
                widgets::divider(ui);
                self.error_row(ui, &p, message);
            }
        };
        if needs_attention {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(widgets::medium("Virtual microphone"));
                controls(ui);
            });
        } else {
            ui.collapsing("Virtual microphone", |ui| {
                ui.add_space(6.0);
                controls(ui);
                ui.add_space(4.0);
            });
        }
        widgets::divider(ui);
    }

    fn audio_settings(&mut self, ui: &mut Ui, st: &Status) {
        self.device_row(ui, st);
        widgets::divider(ui);
        let rate = format_rate_khz(st.diagnostics.sample_rate);
        row(ui, "Channels", Some(&rate), |ui| {
            let mut channels = st.diagnostics.channels;
            if widgets::segmented(ui, &mut channels, &[(1, "Mono"), (2, "Stereo")]) {
                self.send(Request::SetChannels { channels });
            }
        });
        #[cfg(target_os = "macos")]
        {
            widgets::divider(ui);
            let active_rate = st.diagnostics.capture_sample_rate;
            let sub = if active_rate == 0 {
                None
            } else if active_rate == st.diagnostics.sample_rate {
                Some(format!("Active: {}", format_rate_khz(active_rate)))
            } else {
                Some(format!(
                    "{} resampled to {}",
                    format_rate_khz(active_rate),
                    format_rate_khz(st.diagnostics.sample_rate)
                ))
            };
            let mut controls = |ui: &mut Ui| {
                let mut selected = st.input_sample_rate;
                if widgets::segmented(
                    ui,
                    &mut selected,
                    &[
                        (None, "Auto"),
                        (Some(44_100), "44.1 kHz"),
                        (Some(48_000), "48 kHz"),
                    ],
                ) {
                    self.send(Request::SetInputSampleRate {
                        sample_rate: selected,
                    });
                }
            };
            if ui.available_width() < 520.0 {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.label("Input sample rate");
                    if let Some(hint) = sub {
                        ui.label(RichText::new(hint).small().weak());
                    }
                    ui.add_space(7.0);
                    controls(ui);
                });
            } else {
                row(ui, "Input sample rate", sub.as_deref(), controls);
            }
        }
    }

    fn startup_settings(&mut self, ui: &mut Ui) {
        settings_section(ui, "Startup and closing");
        let pending = self.setting_stop_on_close.is_some();
        let mut stop = self.setting_stop_on_close.unwrap_or(self.stop_on_close);
        let hint = if pending {
            "Saving…"
        } else if self.stop_on_close_unconfirmed {
            "Could not confirm the change. Try again before setting login options."
        } else if stop {
            "Otozane Microphone sends silence on close. Login options are disabled."
        } else if self.status.is_none() {
            "Closing the window won’t stop the audio service."
        } else {
            "Processing continues when you close the window."
        };
        if ui
            .add_enabled_ui(!pending, |ui| {
                widgets::switch_row(ui, "Stop processing on close", Some(hint), &mut stop)
            })
            .inner
            .changed()
        {
            self.setting_stop_on_close = Some(stop);
            self.client.set_stop_on_close(stop);
        }
        let can_start = !self.stop_on_close
            && !self.stop_on_close_unconfirmed
            && self.setting_stop_on_close.is_none();
        widgets::divider(ui);
        let mut on = self.autostart && !self.stop_on_close;
        if ui
            .add_enabled_ui(can_start, |ui| {
                widgets::switch_row(ui, "Start processing at login", None, &mut on)
            })
            .inner
            .changed()
        {
            let running = self.connection == Connection::Connected;
            match client::set_autostart(on, !running) {
                Ok(()) => self.autostart = on,
                Err(e) => self.toast_error(format!("Could not change autostart: {e}")),
            }
        }
        if !cfg!(target_os = "macos") && (self.has_tray || self.login_window) {
            widgets::divider(ui);
            let mut on = self.login_window && !self.stop_on_close;
            let hint = (!self.has_tray).then_some("No system tray is running.");
            if ui
                .add_enabled_ui(can_start && (self.has_tray || on), |ui| {
                    widgets::switch_row(ui, "Open in tray at login", hint, &mut on)
                })
                .inner
                .changed()
            {
                match client::set_login_window(on) {
                    Ok(()) => self.login_window = on,
                    Err(e) => self.toast_error(format!("Could not change login autostart: {e}")),
                }
            }
        }
    }

    fn diagnostics_section(&mut self, ui: &mut Ui, st: &Status) {
        settings_section(ui, "Diagnostics");
        let running = matches!(st.capture, CaptureState::Running(_));
        let summary = if running {
            format!(
                "Estimated latency: {:.1} ms",
                st.diagnostics.estimated_latency_ms()
            )
        } else {
            self.state(&theme::current(ui.ctx())).1.to_owned()
        };
        row(ui, "Audio service", Some(&summary), |ui| {
            if ui.add(widgets::danger(ui, "Stop service")).clicked() {
                self.send(Request::Shutdown);
            }
        });
        widgets::divider(ui);
        ui.collapsing("Audio details", |ui| {
            ui.add_space(6.0);
            let d = &st.diagnostics;
            let ms = |f: u32| f as f32 * 1000.0 / d.sample_rate.max(1) as f32;
            let capture_rate = if d.capture_sample_rate > 0 {
                format_rate_khz(d.capture_sample_rate)
            } else {
                "\u{2014}".into()
            };
            let items = [
                (
                    "Estimated latency",
                    format!("{:.1} ms", d.estimated_latency_ms()),
                ),
                (
                    "Effect latency",
                    format!(
                        "{:.1} ms ({} frames)",
                        ms(d.chain_latency_frames),
                        d.chain_latency_frames
                    ),
                ),
                (
                    "Capture quantum",
                    format!(
                        "{:.1} ms ({} frames)",
                        ms(d.capture_quantum),
                        d.capture_quantum
                    ),
                ),
                ("Capture rate", capture_rate),
                ("Output quantum", format!("{} frames", d.playback_quantum)),
                ("Queued output", format!("{} frames", d.ring_fill_frames)),
                ("Underruns", format!("{} frames", d.underrun_frames)),
                ("Overruns", format!("{} frames", d.overrun_frames)),
                (
                    "Latency corrections",
                    format!("{} frames skipped", d.skipped_frames),
                ),
                ("Processed blocks", d.processed_blocks.to_string()),
                ("Service version", st.version.clone()),
            ];
            // The running service already shows estimated latency above.
            let items = &items[usize::from(running)..];
            let col = (ui.available_width() - 24.0) / 2.0;
            egui::Grid::new("diag")
                .num_columns(2)
                .spacing([24.0, 14.0])
                .min_col_width(col)
                .show(ui, |ui| {
                    for pair in items.chunks(2) {
                        for (k, v) in pair {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 3.0;
                                ui.label(RichText::new(*k).small().weak());
                                ui.label(widgets::medium(v.as_str()));
                            });
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(4.0);
        });
    }

    fn updates_section(&mut self, ui: &mut Ui) {
        let p = theme::current(ui.ctx());
        let st = self.update_state.clone();
        let phase = st.phase.clone();
        let busy = phase.blocks_check();
        widgets::divider(ui);
        ui.scope(|ui| {
            let status = if phase == update::Phase::Checking {
                "Checking for updates...".to_string()
            } else {
                last_checked(st.last_check)
            };
            row(
                ui,
                &format!("Otozane {}", st.current_version),
                Some(&status),
                |ui| {
                    if ui
                        .add_enabled(
                            !busy,
                            widgets::tonal(ui, icon_text(icons::REFRESH_CW, "Check for updates")),
                        )
                        .clicked()
                    {
                        self.updates.check();
                    }
                },
            );
            #[cfg(target_os = "macos")]
            if let Some(message) = &self.last_update_failure {
                widgets::divider(ui);
                self.error_row(ui, &p, message);
            }
            match &st.release {
                Some(release) => self.release_section(ui, &p, release),
                None => match &phase {
                    update::Phase::UpToDate => {
                        ui.horizontal(|ui| {
                            ui.label(icon(icons::CIRCLE_CHECK, 15.0).color(p.accent));
                            ui.label(RichText::new("You have the latest version.").small());
                        });
                    }
                    update::Phase::Failed(message) => {
                        widgets::divider(ui);
                        self.error_row(ui, &p, message);
                        if ui.add(widgets::tonal(ui, "Try again")).clicked() {
                            self.updates.check();
                        }
                    }
                    _ => {}
                },
            }
            self.automatic_updates(ui);
        });
    }

    fn release_section(&mut self, ui: &mut Ui, p: &theme::Palette, release: &update::Release) {
        widgets::divider(ui);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.horizontal(|ui| {
                ui.label(widgets::medium(format!(
                    "Version {} is available",
                    release.version
                )));
                widgets::badge(ui, "New", p.accent, p.accent_soft);
            });
            if !release.notes.trim().is_empty() {
                egui::ScrollArea::vertical()
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .id_salt("release_notes")
                    .max_height(160.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(release.notes.trim()).small().weak())
                                .wrap(),
                        );
                    });
            }
            let hint = match &release.action {
                update::Action::ReleasePage { hint } => hint.as_str(),
                update::Action::Update => {
                    "In-app updates are disabled in Otozane 1.0. Download the latest release from GitHub:"
                }
            };
            ui.label(RichText::new(hint).small().weak());
            if ui
                .add(widgets::primary(
                    ui,
                    icon_text(icons::ARROW_UP, "Open release page"),
                ))
                .clicked()
                && let Err(e) = update::open_page(&release.page_url)
            {
                self.toast_error(format!("Could not open the release page: {e}"));
            }
        });
    }

    fn automatic_updates(&mut self, ui: &mut Ui) {
        widgets::divider(ui);
        let mut on = self.settings.updates.check_automatically;
        if widgets::switch_row(ui, "Check for updates automatically", None, &mut on).changed() {
            self.settings.updates.check_automatically = on;
            self.save_update_prefs();
        }
        if self.settings.updates.check_automatically {
            widgets::divider(ui);
            let mut interval = self.settings.updates.interval;
            row(ui, "Check interval", None, |ui| {
                egui::ComboBox::from_id_salt("update_interval")
                    .selected_text(interval.label())
                    .width(140.0)
                    .show_ui(ui, |ui| {
                        for choice in update::Interval::ALL {
                            if ui
                                .selectable_label(choice == interval, choice.label())
                                .clicked()
                            {
                                interval = choice;
                            }
                        }
                    });
                if interval != self.settings.updates.interval {
                    self.settings.updates.interval = interval;
                    self.save_update_prefs();
                }
            });
        }
    }

    fn save_update_prefs(&mut self) {
        let prefs = &self.settings.updates;
        UiSettings::modify(|settings| {
            settings.updates.check_automatically = prefs.check_automatically;
            settings.updates.interval = prefs.interval;
        });
        self.updates
            .set_schedule(prefs.check_automatically, prefs.interval);
    }

    fn error_row(&self, ui: &mut Ui, p: &theme::Palette, message: &str) {
        ui.horizontal_wrapped(|ui| {
            ui.label(icon(icons::CIRCLE_ALERT, 15.0).color(p.error));
            ui.add(egui::Label::new(RichText::new(message).small().color(p.error)).wrap());
        });
    }

    fn toast_error(&mut self, message: String) {
        self.toasts.push((message, Instant::now(), true));
    }
}

fn settings_section(ui: &mut Ui, label: &str) {
    ui.add_space(22.0);
    settings_section_heading(ui, label);
}

fn settings_section_heading(ui: &mut Ui, label: &str) {
    ui.label(widgets::medium(label).size(17.0));
    ui.add_space(2.0);
}

/// "Last checked just now", from Unix seconds.
fn last_checked(last: Option<i64>) -> String {
    let Some(last) = last else {
        return "Never checked".to_string();
    };
    let ago = update::now().saturating_sub(last);
    let text = if ago <= 90 {
        "just now".to_string()
    } else if ago <= 5400 {
        format!("{} min ago", (ago / 60).max(1))
    } else if ago <= 172_800 {
        format!("{} h ago", (ago / 3600).max(1))
    } else {
        format!("{} d ago", (ago / 86_400).max(1))
    };
    format!("Last checked {text}")
}

/// `base`, or `base 2`, `base 3`... if taken.
fn unique_name(taken: &[String], base: &str) -> String {
    (1..)
        .map(|i| {
            if i == 1 {
                base.to_string()
            } else {
                format!("{base} {i}")
            }
        })
        // Profile files collide case-insensitively on macOS.
        .find(|n| !taken.iter().any(|t| t.eq_ignore_ascii_case(n)))
        .unwrap()
}

fn format_rate_khz(hz: u32) -> String {
    if hz.is_multiple_of(1000) {
        format!("{} kHz", hz / 1000)
    } else if hz.is_multiple_of(100) {
        format!("{:.1} kHz", hz as f32 / 1000.0)
    } else {
        format!("{hz} Hz")
    }
}

/// Packs signal-chain nodes into horizontal rows within `max_width`.
///
/// Non-final nodes keep their trailing connector arrow so arrows never wrap onto
/// a line of their own.
fn pack_chain_rows(
    widths: &[f32],
    gap: f32,
    arrow: f32,
    max_width: f32,
) -> Vec<std::ops::Range<usize>> {
    let n = widths.len();
    if n == 0 {
        return Vec::new();
    }
    let mut rows: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    let mut row_w = 0.0;

    for (i, &w) in widths.iter().enumerate() {
        let trailing = if i + 1 < n { gap + arrow } else { 0.0 };
        let added = if i == start {
            w + trailing
        } else {
            gap + w + trailing
        };
        if i > start && row_w + added > max_width {
            rows.push(start..i);
            start = i;
            row_w = w + trailing;
        } else {
            row_w += added;
        }
    }
    rows.push(start..n);

    // Avoid leaving the output endpoint alone on the final row when pulling
    // the preceding node down keeps that row within `max_width`.
    if rows.len() >= 2 {
        let last_len = rows[rows.len() - 1].len();
        let prev = rows[rows.len() - 2].clone();
        if last_len == 1 && prev.len() >= 2 {
            let pulled = n - 2;
            let combined = widths[pulled] + gap + arrow + gap + widths[n - 1];
            if combined <= max_width {
                let row_count = rows.len();
                rows[row_count - 2] = prev.start..pulled;
                rows[row_count - 1] = pulled..n;
            }
        }
    }

    rows
}

fn device_label(st: &Status, name: Option<&str>) -> String {
    let Some(name) = name else {
        return String::new();
    };
    st.devices
        .iter()
        .find(|d| d.name == name)
        .map_or_else(|| name.to_string(), |d| d.description.clone())
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_updates(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.sync();
        if self.update_state.phase.is_handoff() {
            ui.disable();
        }
        #[cfg(target_os = "macos")]
        if let Some(r) = crate::driver::take_result() {
            let (msg, is_error) = match r {
                Ok(m) => {
                    self.last_driver_failure = None;
                    (m, false)
                }
                Err(e) => {
                    self.last_driver_failure = if e == "Cancelled" {
                        None
                    } else {
                        Some(e.clone())
                    };
                    (format!("Virtual microphone: {e}"), true)
                }
            };
            self.toasts.push((msg, Instant::now(), is_error));
            self.driver_needs_reinstall = crate::update_macos::driver_state().needs_reinstall;
        }
        #[cfg(target_os = "macos")]
        if self.has_tray {
            crate::menubar::on_frame(
                ui.ctx(),
                self.status.as_ref(),
                self.setting_stop_on_close.unwrap_or(self.stop_on_close),
                self.update_state.phase.is_handoff(),
            );
        }
        dev_screenshot(ui);
        let p = theme::current(ui.ctx());
        egui::Panel::left("nav")
            .exact_size(216.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().fill(p.sidebar).inner_margin(Margin {
                left: 12,
                right: 12,
                top: 0,
                bottom: 14,
            }))
            .show(ui, |ui| self.nav(ui));
        egui::Panel::top("titlebar")
            .exact_size(chrome::HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(p.window)
                    .inner_margin(Margin::symmetric(14, 0)),
            )
            .show(ui, |ui| {
                chrome::drag_area(ui, ui.max_rect().expand2(egui::vec2(14.0, 0.0)));
                if !cfg!(target_os = "macos") {
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        chrome::buttons,
                    );
                }
            });
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.window).inner_margin(Margin {
                left: 32,
                right: 32,
                top: 0,
                bottom: 24,
            }))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        let width = ui.available_width().min(760.0);
                        ui.horizontal_top(|ui| {
                            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                            ui.vertical(|ui| {
                                ui.set_width(width);
                                match self.connection.clone() {
                                    Connection::Disconnected(reason)
                                        if self.page != Page::Settings =>
                                    {
                                        self.disconnected(ui, &reason)
                                    }
                                    _ => match self.page {
                                        Page::Overview => self.overview(ui),
                                        Page::Effects => effects::page(self, ui),
                                        Page::Profiles => self.profiles_page(ui),
                                        Page::Settings => {
                                            ui.scope(|ui| self.settings_page(ui));
                                        }
                                    },
                                }
                            });
                        });
                    });
            });
        if !cfg!(target_os = "macos") {
            chrome::resize_edges(ui.ctx());
        }
        if !self.toasts.is_empty() {
            egui::Area::new(egui::Id::unique("toasts"))
                .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -16.0))
                .show(ui.ctx(), |ui| {
                    for (msg, _, is_error) in &self.toasts {
                        let glyph = if *is_error {
                            icons::CIRCLE_ALERT
                        } else {
                            icons::CIRCLE_CHECK
                        };
                        // M3 snackbar: inverse surface.
                        Frame::popup(ui.style())
                            .fill(p.inverse)
                            .corner_radius(8)
                            .inner_margin(Margin::symmetric(16, 12))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(icon(glyph, 16.0).color(p.on_inverse));
                                    ui.label(RichText::new(msg).color(p.on_inverse));
                                });
                            });
                    }
                });
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if !self.updates.snapshot().phase.is_handoff() {
            self.client.close();
        }
    }
}

fn levels_badge(
    st: &Status,
    clipping: bool,
    p: &theme::Palette,
) -> (
    &'static str,
    Option<egui::Color32>,
    egui::Color32,
    egui::Color32,
) {
    if st.muted || matches!(st.capture, CaptureState::Muted) {
        return ("Muted", None, p.text_weak, p.raised);
    }
    match &st.capture {
        CaptureState::Error(_) => ("Error", None, p.meter.clip_fg, p.meter.clip_bg),
        CaptureState::Starting => ("Starting", None, p.text_weak, p.raised),
        CaptureState::Connecting(_) => ("Connecting", None, p.text_weak, p.raised),
        CaptureState::WaitingForDevice(_) => ("Waiting", None, p.text_weak, p.raised),
        CaptureState::Muted => ("Muted", None, p.text_weak, p.raised),
        CaptureState::Running(_) if clipping => ("Clip", None, p.meter.clip_fg, p.meter.clip_bg),
        CaptureState::Running(_) if !st.processing_enabled => {
            ("No effects", None, p.text_weak, p.raised)
        }
        CaptureState::Running(_) => ("Live", Some(p.meter.ok), p.meter.live_fg, p.meter.live_bg),
    }
}

fn capture_explanation(st: &Status, muted: bool) -> Option<&'static str> {
    if muted {
        return Some("Choose On or No effects to resume microphone audio.");
    }
    match &st.capture {
        CaptureState::Muted => Some("Choose On or No effects to resume microphone audio."),
        CaptureState::Starting => Some("Waiting for the first audio from your microphone."),
        CaptureState::Connecting(_) => Some("Levels will appear when the microphone connects."),
        CaptureState::WaitingForDevice(Some(_)) => {
            Some("Reconnect the microphone or choose another one below.")
        }
        CaptureState::WaitingForDevice(None) => Some("Connect a microphone to see levels."),
        CaptureState::Error(_) => {
            Some("Try reconnecting the microphone or choosing another one below.")
        }
        CaptureState::Running(_) => None,
    }
}

/// Peak hold: jumps to a higher level, stays put for 1.5 s, then falls at
/// the meter's decay rate.
fn peak_hold(hold: (f32, Instant), level: f32, now: Instant, decay: f32) -> (f32, Instant) {
    if level >= hold.0 {
        (level, now)
    } else if now - hold.1 > Duration::from_millis(1500) {
        ((hold.0 * decay).max(level), hold.1)
    } else {
        hold
    }
}

/// Development aid: with `OTOZANE_SCREENSHOT=<file>`, captures the window as
/// raw RGBA (`<file>`, size printed to stdout) after one second and exits.
fn dev_screenshot(ui: &mut Ui) {
    static REQUESTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let Some(path) = std::env::var_os("OTOZANE_SCREENSHOT") else {
        return;
    };
    let ctx = ui.ctx().clone();
    ctx.request_repaint();
    if ctx.input(|i| i.time) < 1.0 || REQUESTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    ctx.request_screenshot(move |img| {
        let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
        if std::fs::write(&path, bytes).is_ok() {
            println!("{}x{}", img.size[0], img.size[1]);
        }
        // Exits rather than closing, which would only hide to the tray.
        std::process::exit(0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_rate_khz_formats_standard_rates() {
        assert_eq!(format_rate_khz(48_000), "48 kHz");
        assert_eq!(format_rate_khz(44_100), "44.1 kHz");
        assert_eq!(format_rate_khz(16_000), "16 kHz");
        assert_eq!(format_rate_khz(44_056), "44056 Hz");
    }

    #[test]
    fn preset_names_do_not_collide_by_case() {
        let taken = vec!["Voice".to_string(), "Voice 2".to_string()];
        assert_eq!(unique_name(&taken, "voice"), "voice 3");
    }

    #[test]
    fn peak_hold_holds_then_falls() {
        let t0 = Instant::now();
        let h = peak_hold((0.0, t0), 0.5, t0, 0.9);
        assert_eq!(h.0, 0.5);
        let h = peak_hold(h, 0.1, t0 + Duration::from_secs(1), 0.9);
        assert_eq!(h.0, 0.5, "held for 1.5 s");
        let h = peak_hold(h, 0.1, t0 + Duration::from_secs(2), 0.9);
        assert!((h.0 - 0.45).abs() < 1e-6, "falls after the hold");
        assert_eq!(peak_hold(h, 0.8, t0, 0.9).0, 0.8, "jumps to a new peak");
    }

    #[test]
    fn settings_without_updates_keep_the_old_file_working() {
        let old: UiSettings = toml::from_str("theme = \"dark\"").unwrap();
        assert_eq!(old.theme, ThemeChoice::Dark);
        assert!(!old.updates.check_automatically);
        assert_eq!(old.updates.interval, update::Interval::OneDay);
        assert_eq!(old.updates.last_check, None);

        let new: UiSettings = toml::from_str(
            "theme = \"light\"\n\n[updates]\ncheck_automatically = true\ninterval = \"12h\"\nlast_check = 42\n",
        )
        .unwrap();
        assert_eq!(new.theme, ThemeChoice::Light);
        assert!(new.updates.check_automatically);
        assert_eq!(new.updates.interval, update::Interval::TwelveHours);
        assert_eq!(new.updates.last_check, Some(42));
    }

    #[test]
    fn default_update_settings_serialize_with_a_one_day_interval() {
        let text = toml::to_string(&UiSettings::default()).unwrap();
        assert!(text.contains("interval = \"1d\""), "{text}");
        assert!(text.contains("check_automatically = false"), "{text}");
    }

    #[test]
    fn last_checked_text_is_relative() {
        let now = update::now();
        assert_eq!(super::last_checked(None), "Never checked");
        assert_eq!(super::last_checked(Some(now - 5)), "Last checked just now");
        assert_eq!(
            super::last_checked(Some(now - 3 * 3600)),
            "Last checked 3 h ago"
        );
        assert_eq!(
            super::last_checked(Some(now - 3 * 86_400)),
            "Last checked 3 d ago"
        );
    }

    #[test]
    fn updates_ui_renders_release_notes_and_manual_fallback_only() {
        struct NoopBackend;
        impl update::Backend for NoopBackend {
            fn check(&mut self) -> Result<Option<update::Release>, String> {
                Ok(None)
            }
            fn stage(&mut self, _: &update::Release) -> Result<(), String> {
                panic!("UI must never call stage")
            }
            fn apply(&mut self) -> Result<(), String> {
                panic!("UI must never call apply")
            }
            fn discard(&mut self) {}
            fn restart(&mut self) -> Result<(), String> {
                panic!("UI must never call restart")
            }
        }

        let ctx = egui::Context::default();
        let updater =
            update::Updater::spawn(Box::new(NoopBackend), update::Prefs::default(), |_| {});
        let mut app = App {
            client: ServiceClient::disconnected(),
            update_state: update::State {
                current_version: "0.5.0".into(),
                phase: update::Phase::Available,
                release: Some(update::Release {
                    id: 1,
                    version: "0.6.0".into(),
                    notes: "Fixed audio routing.".into(),
                    page_url: "https://github.com/binido/Otozane/releases/tag/v0.6.0".into(),
                    action: update::Action::ReleasePage {
                        hint: "Download the latest DMG from the GitHub release page.".into(),
                    },
                }),
                last_check: None,
            },
            updates: updater,
            seen_release: None,
            #[cfg(target_os = "macos")]
            driver_needs_reinstall: false,
            #[cfg(target_os = "macos")]
            last_driver_failure: None,
            page: Page::Settings,
            #[cfg(target_os = "macos")]
            last_update_failure: None,
            settings: UiSettings::default(),
            status: None,
            connection: Connection::Connecting,
            profiles: Vec::new(),
            chain: Vec::new(),
            last_edit: Instant::now(),
            levels: (0.0, 0.0),
            holds: [(0.0, Instant::now()), (0.0, Instant::now())],
            last_frame: Instant::now(),
            toasts: Vec::new(),
            collapsed: std::collections::HashSet::new(),
            plugins: otozane_core::protocol::PluginList::default(),
            browser: None,
            new_profile: String::new(),
            renaming: None,
            pending_profile_name: None,
            autostart: false,
            stop_on_close: false,
            setting_stop_on_close: None,
            stop_on_close_unconfirmed: false,
            has_tray: false,
            login_window: false,
            logo: None,
        };

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                app.settings_page(ui);
                // Even if Action::Update is ever constructed, UI renders manual fallback only.
                let gated = update::Release {
                    id: 2,
                    version: "0.6.1".into(),
                    notes: "Security fix.".into(),
                    page_url: "https://github.com/binido/Otozane/releases/tag/v0.6.1".into(),
                    action: update::Action::Update,
                };
                app.release_section(ui, &theme::current(ui.ctx()), &gated);
            });
        });
        out.textures_delta.clear();

        let rendered: Vec<String> = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        let joined = rendered.join("\n");
        for expected in [
            "Connecting to the audio service",
            "Start processing at login",
            "Theme",
            "GitHub",
            "Version 0.6.0 is available",
            "Fixed audio routing.",
            "Download the latest DMG from the GitHub release page.",
            "Open release page",
            "Version 0.6.1 is available",
            "Security fix.",
            "In-app updates are disabled in Otozane 1.0. Download the latest release from GitHub:",
        ] {
            assert!(
                joined.contains(expected),
                "missing expected UI text {expected:?} in:\n{joined}"
            );
        }
        for forbidden in [
            "Update to 0.6.0",
            "Update to 0.6.1",
            "Restart and update",
            "Restart now",
        ] {
            assert!(
                !joined.contains(forbidden),
                "unexpected in-app install control {forbidden:?} in:\n{joined}"
            );
        }
    }

    #[test]
    fn sync_updates_chain_immediately_when_active_profile_changes() {
        let initial_chain = vec![EffectConfig::new(
            1,
            otozane_core::effects::EffectKind::Gain,
        )];
        let next_chain = vec![EffectConfig::new(
            2,
            otozane_core::effects::EffectKind::Limiter,
        )];
        let mk_status = |profile: &str, chain: Vec<EffectConfig>| Status {
            version: "0.8.2".into(),
            capture: CaptureState::Running("Mic".into()),
            input_device: None,
            input_sample_rate: None,
            devices: Vec::new(),
            virtual_source_ready: true,
            processing_enabled: true,
            stop_on_close: false,
            muted: false,
            monitoring: false,
            input_peak: 0.0,
            output_peak: 0.0,
            meters: vec![0.0; chain.len()],
            effects: vec![Default::default(); chain.len()],
            chain,
            active_profile: profile.into(),
            diagnostics: Default::default(),
        };

        let (mut app, _rx) = App::for_test(mk_status("ProfileA", initial_chain.clone()));
        // Explicit LoadProfile syncs the new chain immediately within the 500 ms debounce window.
        app.edited();
        app.send(Request::LoadProfile {
            name: "ProfileB".into(),
        });
        app.client.state.lock().unwrap().status = Some(mk_status("ProfileB", next_chain.clone()));
        app.sync();
        assert_eq!(app.chain, next_chain);

        // An unexpected external profile switch also syncs immediately within the 500 ms window.
        app.edited();
        app.client.state.lock().unwrap().status =
            Some(mk_status("ProfileExternal", initial_chain.clone()));
        app.sync();
        assert_eq!(app.chain, initial_chain);
    }

    #[test]
    fn sync_keeps_debounce_after_rename_and_save_profile_as() {
        let mk_gain = |db: f32| {
            let mut gain = EffectConfig::new(1, otozane_core::effects::EffectKind::Gain);
            gain.params.insert("gain".into(), db);
            vec![gain]
        };
        let mk_status = |profile: &str, chain: Vec<EffectConfig>| Status {
            version: "0.8.2".into(),
            capture: CaptureState::Running("Mic".into()),
            input_device: None,
            input_sample_rate: None,
            devices: Vec::new(),
            virtual_source_ready: true,
            processing_enabled: true,
            stop_on_close: false,
            muted: false,
            monitoring: false,
            input_peak: 0.0,
            output_peak: 0.0,
            meters: vec![0.0; chain.len()],
            effects: vec![Default::default(); chain.len()],
            chain,
            active_profile: profile.into(),
            diagnostics: Default::default(),
        };

        let stale_chain = mk_gain(0.0);
        let edited_chain = mk_gain(6.0);
        let (mut app, _rx) = App::for_test(mk_status("ProfileA", stale_chain.clone()));

        // Local parameter edit followed by RenameProfile of the active profile must keep
        // the 500 ms debounce when an older status arrives with the renamed profile name.
        app.chain = edited_chain.clone();
        app.edited();
        app.send(Request::RenameProfile {
            from: "ProfileA".into(),
            to: "ProfileRenamed".into(),
        });
        app.client.state.lock().unwrap().status =
            Some(mk_status("ProfileRenamed", stale_chain.clone()));
        app.sync();
        assert_eq!(app.chain, edited_chain);

        // SaveProfileAs (exact name) also preserves the 500 ms debounce.
        app.edited();
        app.send(Request::SaveProfileAs {
            name: "Streaming".into(),
        });
        app.client.state.lock().unwrap().status = Some(mk_status("Streaming", stale_chain.clone()));
        app.sync();
        assert_eq!(app.chain, edited_chain);

        // SaveProfileAs with collision suffix (` 2`) also preserves the 500 ms debounce.
        app.edited();
        app.send(Request::SaveProfileAs {
            name: "Streaming".into(),
        });
        app.client.state.lock().unwrap().status =
            Some(mk_status("Streaming 2", stale_chain.clone()));
        app.sync();
        assert_eq!(app.chain, edited_chain);

        // Once the debounce expires, incoming status updates the chain normally.
        app.last_edit = Instant::now() - Duration::from_secs(1);
        app.sync();
        assert_eq!(app.chain, stale_chain);
    }

    #[test]
    fn pack_chain_rows_wraps_horizontally_and_avoids_orphan_output() {
        // Single row when all nodes fit.
        assert_eq!(
            pack_chain_rows(&[100.0, 90.0, 160.0], 4.0, 16.0, 500.0),
            vec![0..3]
        );

        // Six effects wrap into compact rows and pull the last effect down with the output.
        let widths = [100.0, 120.0, 175.0, 210.0, 130.0, 115.0, 100.0, 160.0];
        assert_eq!(
            pack_chain_rows(&widths, 4.0, 16.0, 686.0),
            vec![0..3, 3..6, 6..8]
        );
        assert_eq!(pack_chain_rows(&widths, 4.0, 16.0, 746.0), vec![0..4, 4..8]);

        // Widow pull skips when combining the last two nodes would exceed max_width
        // (100 + 20 + 4 + 150 + 20 = 294 <= 300, while 150 + 24 + 160 = 334 > 300).
        assert_eq!(
            pack_chain_rows(&[100.0, 150.0, 160.0], 4.0, 16.0, 300.0),
            vec![0..2, 2..3]
        );

        // An oversized node still makes progress on its own row.
        assert_eq!(
            pack_chain_rows(&[100.0, 500.0, 160.0], 4.0, 16.0, 300.0),
            vec![0..1, 1..2, 2..3]
        );
    }

    #[test]
    fn chain_strip_stays_horizontal_fits_width_and_keeps_layout_stable_on_toggle() {
        use otozane_core::effects::EffectKind;

        let mut eq = EffectConfig::new(5, EffectKind::Equalizer);
        eq.enabled = false;
        let chain = vec![
            EffectConfig::new(1, EffectKind::Gate),
            EffectConfig::new(2, EffectKind::Rnnoise),
            EffectConfig::new(3, EffectKind::Hush),
            EffectConfig::new(4, EffectKind::Compressor),
            eq,
            EffectConfig::new(6, EffectKind::Limiter),
        ];
        let status = Status {
            version: "0.10.0".into(),
            capture: CaptureState::Running("Mic".into()),
            input_device: None,
            input_sample_rate: None,
            devices: Vec::new(),
            virtual_source_ready: true,
            processing_enabled: true,
            stop_on_close: false,
            muted: false,
            monitoring: false,
            input_peak: 0.0,
            output_peak: 0.0,
            meters: vec![0.0; chain.len()],
            effects: vec![Default::default(); chain.len()],
            chain,
            active_profile: "Main".into(),
            diagnostics: Default::default(),
        };

        let ctx = egui::Context::default();
        theme::install(&ctx, ThemeChoice::Dark);
        let (mut app, rx) = App::for_test(status.clone());

        let render = |app: &mut App, width: f32, events: Vec<egui::Event>| {
            let mut strip_rect = egui::Rect::NOTHING;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(width);
                    strip_rect = ui
                        .vertical(|ui| {
                            ui.set_width(width);
                            app.chain_strip(ui, &status);
                        })
                        .response
                        .rect;
                },
            );
            out.textures_delta.clear();
            let texts: Vec<(String, egui::Pos2)> = out
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::epaint::Shape::Text(t) => Some((t.galley.job.text.clone(), t.pos)),
                    _ => None,
                })
                .collect();
            (strip_rect, texts)
        };

        // At 746 px (Overview content width), all six effects wrap into two
        // compact horizontal rows instead of a tall single-column vertical list.
        let (rect_before, texts_before) = render(&mut app, 746.0, vec![]);
        assert!(
            rect_before.height() <= 80.0,
            "expected compact two-row horizontal chain, got height {}",
            rect_before.height()
        );
        assert!(
            rect_before.width() <= 746.5,
            "chain overflowed available width: {}",
            rect_before.width()
        );
        let pos_of = |texts: &[(String, egui::Pos2)], needle: &str| {
            texts
                .iter()
                .find(|(t, _)| t == needle)
                .map(|(_, pos)| *pos)
                .unwrap_or_else(|| panic!("missing rendered text {needle:?}"))
        };
        let gate_pos = pos_of(&texts_before, "Noise Gate");
        let rnnoise_pos = pos_of(&texts_before, "Noise Suppression");
        assert!(
            (gate_pos.y - rnnoise_pos.y).abs() < 2.0 && rnnoise_pos.x > gate_pos.x,
            "expected Noise Gate and Noise Suppression side-by-side: {gate_pos:?} vs {rnnoise_pos:?}"
        );
        assert!(
            texts_before.iter().all(|(t, _)| t != icons::ARROW_DOWN),
            "horizontal signal chain should not render downward arrows"
        );

        // Clicking Equalizer re-enables it without shifting surrounding chips.
        let eq_pos = pos_of(&texts_before, "Equalizer");
        let click_pos = eq_pos + egui::vec2(12.0, 6.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: click_pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        render(
            &mut app,
            746.0,
            vec![egui::Event::PointerMoved(click_pos), button(true)],
        );
        let (rect_after, texts_after) = render(&mut app, 746.0, vec![button(false)]);
        assert!(app.chain[4].enabled, "clicking Equalizer should enable it");
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(1)),
            Ok(Request::SetEffectEnabled {
                id: 5,
                enabled: true
            })
        ));
        assert!(
            (rect_after.height() - rect_before.height()).abs() < 0.5,
            "toggling bypass should not shift chain height"
        );
        assert_eq!(
            pos_of(&texts_after, "Limiter"),
            pos_of(&texts_before, "Limiter"),
            "toggling bypass should not shift sibling chips"
        );

        // Narrow minimum window width (426 px content width) still wraps cleanly
        // without overflowing.
        let (narrow_rect, _) = render(&mut app, 426.0, vec![]);
        assert!(
            narrow_rect.width() <= 426.5,
            "chain overflowed narrow width: {}",
            narrow_rect.width()
        );

        // An unusually long plugin name truncates to stay within available width.
        let mut long_plugin = EffectConfig::new(7, EffectKind::Plugin);
        long_plugin.plugin = Some(otozane_core::config::PluginRef {
            format: otozane_core::config::PluginFormat::Vst3,
            path: "/tmp/Long.vst3".into(),
            uid: "00000000000000000000000000000000".into(),
            name: "Very Long Studio Mastering Parametric Equalizer and Multiband Dynamics Suite"
                .into(),
            vendor: String::new(),
        });
        app.chain.push(long_plugin);
        let (long_rect, _) = render(&mut app, 426.0, vec![]);
        assert!(
            long_rect.width() <= 426.5,
            "long plugin chip overflowed narrow width: {}",
            long_rect.width()
        );
    }

    #[test]
    fn levels_card_states_and_width() {
        let base = Status {
            version: "0.10.0".into(),
            capture: CaptureState::Running("Mic".into()),
            input_device: None,
            input_sample_rate: None,
            devices: Vec::new(),
            virtual_source_ready: true,
            processing_enabled: true,
            stop_on_close: false,
            muted: false,
            monitoring: false,
            input_peak: 0.0,
            output_peak: 0.0,
            meters: Vec::new(),
            effects: Vec::new(),
            chain: Vec::new(),
            active_profile: "Main".into(),
            diagnostics: Default::default(),
        };
        let p = theme::palette(true);
        let cases = [
            ("live", base.clone(), false, "Live", true),
            (
                "bypass",
                Status {
                    processing_enabled: false,
                    ..base.clone()
                },
                false,
                "No effects",
                false,
            ),
            ("clip_live", base.clone(), true, "Clip", false),
            (
                "clip_bypass",
                Status {
                    processing_enabled: false,
                    ..base.clone()
                },
                true,
                "Clip",
                false,
            ),
            (
                "muted_overrides_clip",
                Status {
                    muted: true,
                    capture: CaptureState::Muted,
                    ..base.clone()
                },
                true,
                "Muted",
                false,
            ),
            (
                "waiting",
                Status {
                    capture: CaptureState::WaitingForDevice(None),
                    ..base.clone()
                },
                false,
                "Waiting",
                false,
            ),
            (
                "error",
                Status {
                    capture: CaptureState::Error("failed".into()),
                    ..base.clone()
                },
                false,
                "Error",
                false,
            ),
        ];
        for (name, st, clipping, expected_label, expects_dot) in cases {
            let (label, dot, _, _) = levels_badge(&st, clipping, &p);
            assert_eq!(label, expected_label, "case {name}");
            assert_eq!(dot.is_some(), expects_dot, "case {name}");
        }

        let ctx = egui::Context::default();
        theme::install(&ctx, ThemeChoice::Dark);
        let (mut app, _rx) = App::for_test(base.clone());
        let now = Instant::now();
        app.levels = (0.2, 0.85);
        app.holds = [(0.2, now), (0.85, now)];

        for width in [746.0_f32, 426.0] {
            let mut card_rect = egui::Rect::NOTHING;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(width);
                card_rect = ui
                    .vertical(|ui| {
                        ui.set_width(width);
                        app.levels_card(ui, &base);
                    })
                    .response
                    .rect;
            });
            out.textures_delta.clear();
            let texts: Vec<String> = out
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            assert!(
                card_rect.width() <= width + 0.5,
                "levels card overflowed width {width}: {}",
                card_rect.width()
            );
            assert!(
                card_rect.height() <= 190.0,
                "levels card grew too tall at width {width}: {}",
                card_rect.height()
            );
            assert!(texts.iter().any(|t| t == "Levels"));
            assert!(texts.iter().any(|t| t == "Clip"));
            assert!(texts.iter().any(|t| t == "Input"));
            assert!(texts.iter().any(|t| t == "Output"));
        }
    }
}
