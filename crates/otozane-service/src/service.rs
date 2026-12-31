//! Request handling and persistence for the running service.

use crate::backend::{Backend, CaptureState};
use crate::store::{Store, validate_name};
use otozane_core::config::{EffectConfig, Profile, Settings};
use otozane_core::effects::EffectKind;
use otozane_core::engine::{ControlError, Controller, External};
use otozane_core::protocol::{self, Diagnostics, EffectInfo, PluginList, Request, Response};
use otozane_plugins::PluginControl;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Time to let the audio thread run a removed effect's 10 ms fade-out before
/// swapping the chain. A capture callback may carry a full 1024-frame block
/// (21.3 ms at 48 kHz), so the previous 15 ms could swap before the fade ran.
const FADE_OUT_WAIT: Duration = Duration::from_millis(25);
pub(crate) const PLUGIN_CACHE_FILE: &str = "plugins-v5.json";

enum ServiceBackend {
    Live(Backend),
    #[cfg(test)]
    Stub {
        status: Arc<Mutex<otozane_core::backend::Status>>,
        counters: Arc<otozane_core::backend::Counters>,
    },
}

impl ServiceBackend {
    fn status(&self) -> otozane_core::backend::Status {
        match self {
            Self::Live(b) => b.status.lock().unwrap().clone(),
            #[cfg(test)]
            Self::Stub { status, .. } => status.lock().unwrap().clone(),
        }
    }

    fn counters(&self) -> &otozane_core::backend::Counters {
        match self {
            Self::Live(b) => &b.counters,
            #[cfg(test)]
            Self::Stub { counters, .. } => counters,
        }
    }

    fn set_input(&self, input: Option<String>) {
        match self {
            Self::Live(b) => b.set_input(input),
            #[cfg(test)]
            Self::Stub { .. } => {}
        }
    }

    #[cfg(target_os = "macos")]
    fn set_input_sample_rate(&self, sample_rate: Option<u32>) {
        match self {
            Self::Live(b) => b.set_input_sample_rate(sample_rate),
            #[cfg(test)]
            Self::Stub { .. } => {
                let _ = sample_rate;
            }
        }
    }

    fn set_muted(&self, muted: bool) {
        match self {
            Self::Live(b) => b.set_muted(muted),
            #[cfg(test)]
            Self::Stub { .. } => {
                let _ = muted;
            }
        }
    }

    fn set_monitor(&self, on: bool) {
        match self {
            Self::Live(b) => b.set_monitor(on),
            #[cfg(test)]
            Self::Stub { .. } => {
                let _ = on;
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn set_channels(&self, channels: usize) {
        match self {
            Self::Live(b) => b.set_channels(channels),
            #[cfg(test)]
            Self::Stub { .. } => {
                let _ = channels;
            }
        }
    }
}

pub struct Service {
    pub ctl: Controller,
    backend: ServiceBackend,
    pub store: Store,
    pub settings: Settings,
    pub chain: Vec<EffectConfig>,
    /// Control halves of loaded plugins, by effect id.
    plugins: HashMap<u64, Box<dyn PluginControl>>,
    scan: Arc<Mutex<PluginList>>,
    scan_thread: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
    dirty_settings: bool,
    /// Capture stopped on request. Not saved: a restart always unmutes.
    muted: bool,
    /// Monitor playback on. Not saved, so speakers never start feeding back.
    monitoring: bool,
    dirty_profile: bool,
}

fn err(e: impl std::fmt::Display) -> Response {
    Response::Error {
        message: e.to_string(),
    }
}

/// A free profile name: the base name, else ` 2`, ` 3`... Checks both the
/// listing (ASCII case) and the filesystem (macOS folds case and Unicode).
fn free_profile_name(store: &Store, base: &str) -> String {
    let taken = store.list_profiles();
    (1..)
        .map(|i| {
            if i == 1 {
                base.to_string()
            } else {
                format!("{base} {i}")
            }
        })
        .find(|n| !taken.iter().any(|t| t.eq_ignore_ascii_case(n)) && !store.profile_exists(n))
        .unwrap()
}

impl Service {
    pub fn new(ctl: Controller, backend: Backend, store: Store, settings: Settings) -> Self {
        let cache = store.dir().join(PLUGIN_CACHE_FILE);
        let scan = match std::fs::read_to_string(&cache) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                // A truncated or old-schema cache must not suppress a rescan.
                eprintln!("{}: {e}; rescanning", cache.display());
                let _ = std::fs::remove_file(&cache);
                PluginList::default()
            }),
            Err(_) => PluginList::default(),
        };
        Self {
            ctl,
            backend: ServiceBackend::Live(backend),
            store,
            settings,
            chain: Vec::new(),
            plugins: HashMap::new(),
            scan: Arc::new(Mutex::new(scan)),
            scan_thread: None,
            dirty_settings: false,
            muted: false,
            monitoring: false,
            dirty_profile: false,
        }
    }

    #[cfg(test)]
    fn new_headless(ctl: Controller, store: Store, settings: Settings) -> Self {
        Self {
            ctl,
            backend: ServiceBackend::Stub {
                status: Arc::new(Mutex::new(otozane_core::backend::Status::default())),
                counters: Arc::new(otozane_core::backend::Counters::default()),
            },
            store,
            settings,
            chain: Vec::new(),
            plugins: HashMap::new(),
            scan: Arc::new(Mutex::new(PluginList::default())),
            scan_thread: None,
            dirty_settings: false,
            muted: false,
            monitoring: false,
            dirty_profile: false,
        }
    }

    /// Periodic housekeeping: frees retired chains and writes pending changes.
    pub fn tick(&mut self) {
        self.ctl.collect_garbage();
        otozane_plugins::clap::collect_retired();
        for plugin in self.plugins.values() {
            plugin.poll();
        }
        let _ = self.flush();
    }

    /// Writes pending changes. Returns the first failure; pending flags stay
    /// set so the tick retries. A plugin-state capture failure is reported even
    /// though the chain itself may be saved.
    pub fn flush(&mut self) -> Result<(), String> {
        let mut result = Ok(());
        if self.dirty_profile {
            let captured = self.capture_plugin_states();
            let p = Profile {
                chain: self.chain.clone(),
            };
            let saved = self
                .store
                .save_profile(&self.settings.active_profile, &p)
                .map_err(|e| format!("failed to save profile: {e}"));
            // Keep the profile dirty until capture and save both succeed, so a
            // later tick retries a plugin whose state could not be read.
            if captured.is_ok() && saved.is_ok() {
                self.dirty_profile = false;
            }
            for msg in [captured.err(), saved.err()].into_iter().flatten() {
                eprintln!("{msg}");
                result = Err(msg);
            }
        }
        if self.dirty_settings {
            match self.store.save_settings(&self.settings) {
                Ok(()) => self.dirty_settings = false,
                Err(e) => {
                    let msg = format!("failed to save settings: {e}");
                    eprintln!("{msg}");
                    result = Err(msg);
                }
            }
        }
        result
    }

    /// Copies each loaded plugin's current state into the chain configuration.
    /// Unavailable slots are not in `self.plugins`, so their saved `state` and
    /// `params` remain untouched. Returns the first failure; a failed save keeps
    /// the slot's previous state.
    fn capture_plugin_states(&mut self) -> Result<(), String> {
        let mut result = Ok(());
        for e in &mut self.chain {
            if e.kind != EffectKind::Plugin {
                continue;
            }
            if let Some(c) = self.plugins.get(&e.id) {
                match c.save_state() {
                    Ok(bytes) => {
                        e.state = bytes.map(|b| otozane_plugins::encode_state(&b));
                    }
                    Err(err) => {
                        let msg = format!("{}: {err}", e.display_name());
                        eprintln!("{msg}");
                        result = result.and(Err(msg));
                    }
                }
            }
        }
        result
    }

    pub fn apply_chain(&mut self, chain: Vec<EffectConfig>) -> Result<(), String> {
        self.build_chain(chain, self.settings.channels as usize, false)
    }

    /// Rebuilds the chain for a new channel count.
    fn set_channels(&mut self, channels: u32) -> Result<(), String> {
        if !(1..=2).contains(&channels) {
            return Err("channels must be 1 or 2".into());
        }
        if channels == self.settings.channels {
            return Ok(());
        }
        // Plugins are recreated from the state saved into the chain.
        // A failed save would lose the plugin's recent changes, so nothing is switched.
        self.capture_plugin_states()?;
        self.build_chain(self.chain.clone(), channels as usize, false)?;
        #[cfg(target_os = "linux")]
        self.backend.set_channels(channels as usize);
        self.settings.channels = channels;
        self.dirty_settings = true;
        Ok(())
    }

    fn build_chain(
        &mut self,
        mut chain: Vec<EffectConfig>,
        channels: usize,
        fresh_plugins: bool,
    ) -> Result<(), String> {
        // A hand-edited TOML profile can contain nan/inf, which JSON cannot
        // round-trip in Status.
        for e in &mut chain {
            e.sanitize();
        }
        let mut ids = std::collections::HashSet::new();
        if !chain.iter().all(|e| ids.insert(e.id)) {
            return Err("effect ids must be unique".into());
        }
        // When updating the live chain (e.g. reorder or editing another slot),
        // preserve saved opaque state and unavailable plugin parameters if a
        // client omitted them on an unchanged plugin slot.
        if !fresh_plugins {
            for cfg in &mut chain {
                if cfg.kind != EffectKind::Plugin {
                    continue;
                }
                if let Some(old) = self
                    .chain
                    .iter()
                    .find(|o| o.id == cfg.id && o.kind == cfg.kind && o.plugin == cfg.plugin)
                {
                    if cfg.state.is_none() && old.state.is_some() {
                        cfg.state = old.state.clone();
                    }
                    if !self.plugins.contains_key(&cfg.id) {
                        for (k, &v) in &old.params {
                            cfg.params.entry(k.clone()).or_insert(v);
                        }
                    }
                }
            }
        }
        // Fade out effects that are about to be removed so removal does not click.
        let mut faded = false;
        for old in &self.chain {
            let kept = chain
                .iter()
                .any(|e| e.id == old.id && e.kind == old.kind && e.plugin == old.plugin);
            if old.enabled && !kept {
                let _ = self.ctl.set_enabled(old.id, false);
                faded = true;
            }
        }
        if faded {
            std::thread::sleep(FADE_OUT_WAIT);
        }
        // The audio thread takes updates once per cycle (or per 100 ms pump
        // when idle), so a burst of edits may briefly find the queue full.
        let rebuild = channels != self.settings.channels as usize;
        let plugins = &mut self.plugins;
        let mut factory = |cfg: &EffectConfig| -> Result<External, String> {
            // Drop any prior control handle for this id before attempting to
            // load, so a failure (including missing plugin metadata) can never
            // leave a stale control attached to an unavailable slot.
            plugins.remove(&cfg.id);
            let plugin = cfg
                .plugin
                .as_ref()
                .ok_or("plugin entry is missing plugin metadata")?;
            let state = cfg.state.as_deref().and_then(otozane_plugins::decode_state);
            let inst = match otozane_plugins::instantiate_with_params(
                plugin,
                state.as_deref(),
                &cfg.params,
                otozane_core::SAMPLE_RATE as f32,
                channels,
                otozane_core::engine::MAX_BLOCK,
            ) {
                Ok(inst) => inst,
                Err(e) => {
                    return Err(format!("{} ({}): {e}", plugin.name, plugin.format.name()));
                }
            };
            plugins.insert(cfg.id, inst.control);
            Ok(External {
                processor: inst.processor,
                params: inst.params,
                values: inst.values,
            })
        };
        let mut tries = 0;
        loop {
            let r = if rebuild {
                self.ctl.set_channels(channels, &chain, &mut factory)
            } else if fresh_plugins {
                self.ctl.restore_chain(&chain, &mut factory)
            } else {
                self.ctl.set_chain(&chain, &mut factory)
            };
            match r {
                Err(ControlError::Busy) if tries < 60 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_millis(5));
                }
                r => break r.map_err(|e| e.to_string())?,
            }
        }
        self.plugins.retain(|id, _| {
            chain
                .iter()
                .any(|e| e.id == *id && e.kind == EffectKind::Plugin)
        });
        self.chain = chain;
        self.dirty_profile = true;
        Ok(())
    }

    fn switch_profile(&mut self, name: &str) -> Result<(), String> {
        self.flush()?;
        if self.dirty_profile || self.dirty_settings {
            return Err("could not save the current profile".into());
        }
        // Read after the flush so reloading the active profile sees the state
        // that was just saved, not the older file.
        let p = self.store.load_profile(name).map_err(|e| e.to_string())?;
        // The loaded profile's plugin state must win over the live instances.
        self.build_chain(p.chain, self.settings.channels as usize, true)?;
        self.settings.active_profile = name.to_string();
        self.dirty_settings = true;
        // The chain came from the file; no need to write it back.
        self.dirty_profile = false;
        Ok(())
    }

    pub fn handle(&mut self, req: Request) -> Response {
        match req {
            Request::Status => Response::Status(Box::new(self.status())),
            Request::Spectrum { id } => Response::Spectrum {
                id,
                bins: self.ctl.spectrum(id),
            },
            Request::Start => Response::Ok,
            Request::SetStopOnClose { enabled } => {
                let mut settings = self.settings.clone();
                settings.stop_on_close = enabled;
                match self.store.save_settings(&settings) {
                    Ok(()) => {
                        self.settings = settings;
                        self.dirty_settings = false;
                        Response::Ok
                    }
                    Err(e) => err(e),
                }
            }
            Request::SetInput { device } => {
                if device.as_deref() == Some(crate::backend::virtual_node_name()) {
                    return err(format!(
                        "{} cannot be its own input",
                        otozane_core::VIRTUAL_DEVICE
                    ));
                }
                self.backend.set_input(device.clone());
                self.settings.input_device = device;
                self.dirty_settings = true;
                Response::Ok
            }
            Request::SetInputSampleRate { sample_rate } => {
                if let Some(rate) = sample_rate
                    && !otozane_core::config::INPUT_SAMPLE_RATES.contains(&rate)
                {
                    return err("input sample rate must be 44100 or 48000 Hz");
                }
                #[cfg(target_os = "macos")]
                self.backend.set_input_sample_rate(sample_rate);
                self.settings.input_sample_rate = sample_rate;
                self.dirty_settings = true;
                Response::Ok
            }
            Request::SetProcessing { enabled } => {
                self.ctl
                    .shared
                    .processing_enabled
                    .store(enabled, Ordering::Relaxed);
                self.settings.processing_enabled = enabled;
                self.dirty_settings = true;
                Response::Ok
            }
            Request::SetMuted { muted } => {
                self.backend.set_muted(muted);
                self.muted = muted;
                Response::Ok
            }
            Request::SetMonitor { on } => {
                self.backend.set_monitor(on);
                self.monitoring = on;
                Response::Ok
            }
            Request::SetChannels { channels } => match self.set_channels(channels) {
                Ok(()) => Response::Ok,
                Err(e) => err(e),
            },
            Request::SetChain { chain } => match self.apply_chain(chain) {
                Ok(()) => Response::Ok,
                Err(e) => err(e),
            },
            Request::SetParam { id, key, value } => match self.ctl.set_param(id, &key, value) {
                Ok(v) => {
                    if let Some(c) = self.plugins.get(&id)
                        && let Some(i) = self.ctl.params(id).iter().position(|p| p.key == key)
                    {
                        c.set_value(i, v);
                    }
                    if let Some(e) = self.chain.iter_mut().find(|e| e.id == id) {
                        e.params.insert(key, v);
                    }
                    self.dirty_profile = true;
                    Response::Ok
                }
                Err(e) => err(e),
            },
            Request::SetEffectEnabled { id, enabled } => match self.ctl.set_enabled(id, enabled) {
                Ok(()) => {
                    if let Some(e) = self.chain.iter_mut().find(|e| e.id == id) {
                        e.enabled = enabled;
                    }
                    self.dirty_profile = true;
                    Response::Ok
                }
                Err(e) => err(e),
            },
            Request::ListProfiles => Response::Profiles {
                names: self.store.list_profiles(),
            },
            Request::LoadProfile { name } => match self.switch_profile(&name) {
                Ok(()) => Response::Ok,
                Err(e) => err(e),
            },
            Request::SaveProfileAs { name } => {
                if let Err(e) = validate_name(&name) {
                    return err(e);
                }
                // Re-saving the active profile under its exact name is allowed;
                // any other collision gets a suffix instead of replacing a file.
                let name = if name == self.settings.active_profile {
                    name
                } else {
                    free_profile_name(&self.store, &name)
                };
                if let Err(e) = self.flush() {
                    return err(e);
                }
                if self.dirty_profile {
                    return err("could not save the current profile");
                }
                self.settings.active_profile = name;
                self.dirty_settings = true;
                self.dirty_profile = true;
                if let Err(e) = self.flush() {
                    return err(e);
                }
                if self.dirty_profile || self.dirty_settings {
                    return err("could not save the profile");
                }
                Response::Ok
            }
            Request::DeleteProfile { name } => {
                if self
                    .store
                    .same_profile(&name, &self.settings.active_profile)
                {
                    return err("cannot delete the active profile");
                }
                match self.store.delete_profile(&name) {
                    Ok(()) => Response::Ok,
                    Err(e) => err(e),
                }
            }
            Request::RenameProfile { from, to } => {
                if let Err(e) = self.flush() {
                    return err(e);
                }
                // Resolve identity before the rename; afterwards both path
                // spellings may be gone, so same_profile can no longer tell.
                let was_active = self
                    .store
                    .same_profile(&from, &self.settings.active_profile);
                match self.store.rename_profile(&from, &to) {
                    Ok(()) => {
                        if was_active {
                            self.settings.active_profile = to;
                            self.dirty_settings = true;
                        }
                        Response::Ok
                    }
                    Err(e) => err(e),
                }
            }
            Request::GetProfile { name } => {
                let profile = if self
                    .store
                    .same_profile(&name, &self.settings.active_profile)
                {
                    let _ = self.capture_plugin_states();
                    Ok(Profile {
                        chain: self.chain.clone(),
                    })
                } else {
                    self.store.load_profile(&name)
                };
                match profile {
                    Ok(profile) => Response::Profile { name, profile },
                    Err(e) => err(format!("cannot read profile '{name}': {e}")),
                }
            }
            Request::ImportProfile { name, profile } => {
                if let Err(e) = validate_name(&name) {
                    return err(e);
                }
                let mut profile = profile;
                for e in &mut profile.chain {
                    e.sanitize();
                }
                let mut ids = std::collections::HashSet::new();
                if !profile.chain.iter().all(|e| ids.insert(e.id)) {
                    return err("effect ids must be unique");
                }
                let name = free_profile_name(&self.store, &name);
                match self.store.save_profile(&name, &profile) {
                    Ok(()) => Response::Ok,
                    Err(e) => err(e),
                }
            }
            Request::ListPlugins => Response::Plugins(Box::new(self.scan.lock().unwrap().clone())),
            Request::ScanPlugins => {
                self.start_scan();
                Response::Ok
            }
            Request::Shutdown => {
                let _ = self.flush();
                Response::Ok
            }
        }
    }

    /// Rescans plugin directories on a background thread. Each bundle is
    /// loaded by a separate `otozaned --scan` process.
    pub fn start_scan(&mut self) {
        {
            let mut s = self.scan.lock().unwrap();
            if s.scanning {
                return;
            }
            s.scanning = true;
        }
        let scan = self.scan.clone();
        let dirs = otozane_plugins::search_dirs(&self.settings.plugin_dirs);
        let clap_dirs = otozane_plugins::clap::default_dirs();
        let lv2_dirs = otozane_plugins::lv2::default_dirs();
        let ladspa_dirs = otozane_plugins::ladspa::search_dirs(&self.settings.plugin_dirs);
        let au_components = otozane_plugins::au::enumerate_components();
        let cache = self.store.dir().join(PLUGIN_CACHE_FILE);
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let thread = std::thread::spawn(move || {
            let exe = std::env::current_exe().unwrap_or_else(|_| "otozaned".into());
            if let Some(list) = otozane_plugins::scan_dirs(
                &dirs,
                &clap_dirs,
                &lv2_dirs,
                &ladspa_dirs,
                &au_components,
                &exe,
                || cancelled.load(Ordering::Relaxed),
            ) {
                if let Ok(json) = serde_json::to_string_pretty(&list) {
                    let tmp = cache.with_extension("json.tmp");
                    if std::fs::write(&tmp, json).is_ok() {
                        let _ = std::fs::rename(&tmp, &cache);
                    }
                }
                *scan.lock().unwrap() = list;
            }
        });
        self.scan_thread = Some((cancel, thread));
    }

    fn effect_info(&self, e: &EffectConfig) -> EffectInfo {
        let mut info = EffectInfo {
            error: self.ctl.effect_error(e.id),
            ..Default::default()
        };
        if e.kind == EffectKind::Plugin {
            info.params = self.ctl.params(e.id).to_vec();
            info.values = self.ctl.values(e.id);
            if let Some(c) = self.plugins.get(&e.id) {
                if let Some(error) = c.runtime_error() {
                    info.error.get_or_insert_with(|| error.to_owned());
                }
                info.texts = info
                    .values
                    .iter()
                    .enumerate()
                    .map(|(i, &v)| c.value_text(i, v))
                    .collect();
            }
        }
        info
    }

    fn status(&self) -> protocol::Status {
        let st = self.backend.status();
        let c = self.backend.counters();
        let shared = &self.ctl.shared;
        let capture = match st.capture {
            CaptureState::Starting => protocol::CaptureState::Starting,
            CaptureState::WaitingForDevice(d) => protocol::CaptureState::WaitingForDevice(d),
            CaptureState::Connecting(d) => protocol::CaptureState::Connecting(d),
            CaptureState::Running(d) => protocol::CaptureState::Running(d),
            CaptureState::Muted => protocol::CaptureState::Muted,
            CaptureState::Error(e) => protocol::CaptureState::Error(e),
        };
        protocol::Status {
            version: env!("CARGO_PKG_VERSION").into(),
            capture,
            input_device: self.settings.input_device.clone(),
            input_sample_rate: self.settings.input_sample_rate,
            devices: st
                .devices
                .into_iter()
                .map(|d| protocol::DeviceInfo {
                    name: d.name,
                    description: d.description,
                    is_virtual: d.is_virtual,
                })
                .collect(),
            virtual_source_ready: st.virtual_source_ready,
            processing_enabled: shared.processing_enabled.load(Ordering::Relaxed),
            stop_on_close: self.settings.stop_on_close,
            muted: self.muted,
            monitoring: self.monitoring,
            input_peak: shared.input_peak.swap(0.0),
            output_peak: shared.output_peak.swap(0.0),
            meters: self.chain.iter().map(|e| self.ctl.meter(e.id)).collect(),
            effects: self.chain.iter().map(|e| self.effect_info(e)).collect(),
            chain: self.chain.clone(),
            active_profile: self.settings.active_profile.clone(),
            diagnostics: Diagnostics {
                sample_rate: otozane_core::SAMPLE_RATE,
                capture_sample_rate: c.capture_sample_rate.load(Ordering::Relaxed),
                channels: self.settings.channels,
                chain_latency_frames: shared.latency_frames.load(Ordering::Relaxed),
                capture_quantum: c.capture_quantum.load(Ordering::Relaxed),
                playback_quantum: c.playback_quantum.load(Ordering::Relaxed),
                ring_fill_frames: c.ring_fill.load(Ordering::Relaxed),
                underrun_frames: c.underrun_frames.load(Ordering::Relaxed),
                overrun_frames: c.overrun_frames.load(Ordering::Relaxed),
                skipped_frames: c.skipped_frames.load(Ordering::Relaxed),
                processed_blocks: shared.blocks.load(Ordering::Relaxed),
            },
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some((cancel, thread)) = self.scan_thread.take() {
            cancel.store(true, Ordering::Relaxed);
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otozane_core::config::{PluginFormat, PluginRef};
    use otozane_core::engine;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicU64;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir()
                .join(format!("otozane-service-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn headless_service(dir: &Path, channels: u32) -> (Service, engine::Engine) {
        let store = Store::new(dir.to_path_buf());
        let mut settings = store.load_settings();
        settings.channels = channels;
        let (ctl, eng) = engine::new(otozane_core::SAMPLE_RATE as f32, channels as usize);
        ctl.shared
            .processing_enabled
            .store(settings.processing_enabled, Ordering::Relaxed);
        (Service::new_headless(ctl, store, settings), eng)
    }

    #[test]
    fn spectrum_tracks_the_last_eq_band_and_preserves_legacy_profiles() {
        for channels in [1, 2] {
            let dir = TempDir::new("spectrum");
            let (mut svc, mut eng) = headless_service(dir.path(), channels);
            let mut cfg = EffectConfig::new(42, EffectKind::Equalizer);
            cfg.params.clear();
            cfg.params.insert("b3_gain".into(), -2.0);
            let values = cfg.values();
            assert!(values[20..].as_chunks::<4>().0.iter().all(|b| b[0] == 0.0));
            assert_ok(svc.handle(Request::SetChain {
                chain: vec![cfg.clone()],
            }));
            eng.pump();
            eng.pump();
            for (key, value) in [("b16_freq", 1500.0), ("b16_gain", 6.0), ("b16_type", 1.0)] {
                assert_ok(svc.handle(Request::SetParam {
                    id: 42,
                    key: key.into(),
                    value,
                }));
            }
            let request: Request = serde_json::from_str(r#"{"cmd":"spectrum","id":42}"#).unwrap();
            svc.handle(request.clone());
            let mut samples: Vec<_> = (0..2048)
                .flat_map(|i| {
                    let v = 0.25 * (std::f32::consts::TAU * i as f32 / 32.0).sin();
                    [v, -v].into_iter().take(channels as usize)
                })
                .collect();
            for chunk in samples.chunks_mut(127 * channels as usize) {
                eng.process_interleaved(chunk, channels as usize);
            }
            let json = serde_json::to_string(&svc.handle(request)).unwrap();
            let Response::Spectrum { id: 42, bins } = serde_json::from_str(&json).unwrap() else {
                panic!()
            };
            let [dry, wet] = bins[64];
            assert!((dry + 12.04).abs() < 0.1);
            let expected = otozane_core::effects::eq::response_db(&values, 1500.0, 48000.0) + 6.0;
            assert!((wet - dry - expected).abs() < 0.1);
            assert_ok(svc.handle(Request::SaveProfileAs { name: "EQ".into() }));
            let saved = get_profile(&mut svc, "EQ");
            assert_eq!(saved.chain[0].values()[10], -2.0);
            assert_eq!(saved.chain[0].values()[62], 6.0);
            assert_ok(svc.handle(Request::SetChain { chain: vec![cfg] }));
            assert_eq!(svc.ctl.values(42), values);
        }
    }

    fn gain_slot(id: u64, db: f32) -> EffectConfig {
        let mut cfg = EffectConfig::new(id, EffectKind::Gain);
        cfg.params.insert("gain".into(), db);
        cfg
    }

    #[allow(clippy::too_many_arguments)]
    fn plugin_slot(
        id: u64,
        format: PluginFormat,
        path: &str,
        uid: &str,
        name: &str,
        vendor: &str,
        enabled: bool,
        params: &[(&str, f32)],
        state: Option<&str>,
    ) -> EffectConfig {
        let mut cfg = EffectConfig::new_plugin(
            id,
            PluginRef {
                format,
                path: path.into(),
                uid: uid.into(),
                name: name.into(),
                vendor: vendor.into(),
            },
        );
        cfg.enabled = enabled;
        cfg.params = params
            .iter()
            .map(|(k, v)| ((*k).to_string(), *v))
            .collect::<BTreeMap<_, _>>();
        cfg.state = state.map(str::to_string);
        cfg
    }

    fn get_status(svc: &mut Service) -> protocol::Status {
        match svc.handle(Request::Status) {
            Response::Status(st) => *st,
            other => panic!("expected Status response, got {other:?}"),
        }
    }

    fn get_profile(svc: &mut Service, name: &str) -> Profile {
        match svc.handle(Request::GetProfile {
            name: name.to_string(),
        }) {
            Response::Profile { profile, .. } => profile,
            other => panic!("expected Profile response, got {other:?}"),
        }
    }

    fn assert_ok(resp: Response) {
        assert_eq!(resp, Response::Ok);
    }

    fn settle_interleaved(
        eng: &mut engine::Engine,
        channels: usize,
        block: usize,
        input: f32,
    ) -> f32 {
        // Run enough frames (~30 ms) for Gain's smoothing ramp to settle.
        let mut out = 0.0;
        let blocks = (1920 / block).max(3);
        for _ in 0..blocks {
            let mut buf = vec![input; block * channels];
            eng.process_interleaved(&mut buf, channels);
            assert!(buf.iter().all(|s| s.is_finite()));
            out = *buf.last().unwrap();
        }
        out
    }

    #[test]
    fn fade_out_wait_covers_a_full_audio_block() {
        let block_ms = otozane_core::engine::MAX_BLOCK * 1000 / otozane_core::SAMPLE_RATE as usize;
        assert!(FADE_OUT_WAIT.as_millis() >= block_ms as u128);
    }

    #[test]
    fn free_profile_names_avoid_case_and_filesystem_collisions() {
        let dir = TempDir::new("names");
        let store = Store::new(dir.path().to_path_buf());
        store.save_profile("Stream", &Profile::default()).unwrap();
        assert_eq!(free_profile_name(&store, "stream"), "stream 2");
        assert_eq!(free_profile_name(&store, "Other"), "Other");
        #[cfg(target_os = "macos")]
        {
            store.save_profile("Ünicode", &Profile::default()).unwrap();
            assert_eq!(free_profile_name(&store, "ünicode"), "ünicode 2");
        }
    }

    fn round_trip_profile(
        dir: &Path,
        channels: u32,
        chain: &[EffectConfig],
        expected: f32,
    ) -> (Service, engine::Engine) {
        let load = |svc: &mut Service, eng: &mut engine::Engine, name: &str| {
            assert_ok(svc.handle(Request::LoadProfile { name: name.into() }));
            assert_eq!(get_status(svc).chain, chain);
            let sample = settle_interleaved(eng, channels as usize, 480, 0.1);
            assert!(
                (sample - expected).abs() < 1e-4,
                "{name}: got {sample}, expected {expected}"
            );
        };

        let (mut svc, mut eng) = headless_service(dir, channels);
        assert_ok(svc.handle(Request::ImportProfile {
            name: "Input".into(),
            profile: Profile {
                chain: chain.to_vec(),
            },
        }));
        load(&mut svc, &mut eng, "Input");
        assert_ok(svc.handle(Request::SaveProfileAs {
            name: "Saved".into(),
        }));
        drop((svc, eng));

        let (mut svc, mut eng) = headless_service(dir, channels);
        assert_eq!(svc.settings.active_profile, "Saved");
        load(&mut svc, &mut eng, "Saved");
        let exported = get_profile(&mut svc, "Saved");
        assert_eq!(exported.chain, chain);
        let text = toml::to_string_pretty(&exported).unwrap();
        assert_ok(svc.handle(Request::ImportProfile {
            name: "Reimported".into(),
            profile: toml::from_str(&text).unwrap(),
        }));
        load(&mut svc, &mut eng, "Reimported");
        (svc, eng)
    }

    #[test]
    fn unavailable_slots_pass_audio_through_and_report_actionable_errors_across_all_formats() {
        let dir = TempDir::new("all-formats-unavailable");
        // Cross-OS VST3 fixture: a Linux bundle on macOS (or missing bundle on Linux).
        let foreign_vst3 = dir.path().join("Foreign.vst3");
        std::fs::create_dir_all(foreign_vst3.join("Contents/x86_64-linux")).unwrap();
        std::fs::write(
            foreign_vst3.join("Contents/x86_64-linux/Foreign.so"),
            b"\x7fELF",
        )
        .unwrap();

        let chain = vec![
            gain_slot(1, 6.0),
            plugin_slot(
                2,
                PluginFormat::Vst3,
                "/nonexistent/otozane/Missing.vst3",
                "0123456789ABCDEF0123456789ABCDEF",
                "MissingVST3",
                "VendorA",
                true,
                &[("0", 0.5)],
                Some("deadbeef"),
            ),
            plugin_slot(
                3,
                PluginFormat::Vst3,
                foreign_vst3.to_str().unwrap(),
                "0123456789ABCDEF0123456789ABCDEF",
                "ForeignVST3",
                "VendorB",
                true,
                &[("1", 0.25)],
                Some("cafebabe"),
            ),
            plugin_slot(
                4,
                PluginFormat::Clap,
                "/nonexistent/otozane/Missing.clap",
                "org.example.missing",
                "MissingCLAP",
                "VendorC",
                true,
                &[("42", 0.75)],
                Some("01020304"),
            ),
            plugin_slot(
                5,
                PluginFormat::Au,
                "",
                "61756678:30303030:30303030",
                "MissingAU",
                "Apple",
                true,
                &[("0:0:0", 0.5)],
                Some("05060708"),
            ),
            plugin_slot(
                6,
                PluginFormat::Lv2,
                "/nonexistent/otozane/Missing.lv2",
                "http://example.org/plugins/missing",
                "MissingLV2",
                "VendorD",
                true,
                &[("gain", 0.4)],
                Some("090a0b0c"),
            ),
            plugin_slot(
                7,
                PluginFormat::Ladspa,
                "/nonexistent/otozane/missing.so",
                "999999",
                "MissingLADSPA",
                "VendorE",
                true,
                &[("0", 0.8)],
                None,
            ),
            plugin_slot(
                8,
                PluginFormat::Jsfx,
                "/nonexistent/otozane/missing.jsfx",
                "",
                "MissingJSFX",
                "VendorF",
                true,
                &[("slider1", 0.1)],
                Some("0d0e0f10"),
            ),
            gain_slot(9, 6.0),
        ];

        for channels in [1u32, 2u32] {
            let case = dir.path().join(channels.to_string());
            let expected = 0.1 * 10f32.powf(12.0 / 20.0);
            let (mut svc, mut eng) = round_trip_profile(&case, channels, &chain, expected);
            let status = get_status(&mut svc);
            assert_eq!(status.chain, chain);
            assert_eq!(status.effects.len(), chain.len());
            assert!(status.effects[0].error.is_none());
            assert!(status.effects[8].error.is_none());

            // Check actionable error messages for every unavailable slot.
            let err_at = |idx: usize| -> &str {
                status.effects[idx]
                    .error
                    .as_deref()
                    .unwrap_or_else(|| panic!("expected error at slot {idx}"))
            };
            assert!(err_at(1).contains("MissingVST3 (VST3)"));
            assert!(err_at(1).contains("does not exist"));
            assert!(err_at(2).contains("ForeignVST3 (VST3)"));
            assert!(err_at(3).contains("MissingCLAP (CLAP)"));
            assert!(err_at(3).contains("does not exist"));
            assert!(err_at(4).contains("MissingAU (AU)"));
            if cfg!(target_os = "macos") {
                assert!(err_at(4).contains("not found in system registry"));
            } else {
                assert!(err_at(4).contains("only supported on macOS"));
            }
            assert!(err_at(5).contains("MissingLV2 (LV2)"));
            assert!(err_at(5).contains("does not exist"));
            assert!(err_at(6).contains("MissingLADSPA (LADSPA)"));
            assert!(err_at(6).contains("does not exist"));
            assert!(err_at(7).contains("MissingJSFX (JSFX)"));

            // Unavailable slots reject SetParam without mutating saved params.
            let resp = svc.handle(Request::SetParam {
                id: 5,
                key: "0:0:0".into(),
                value: 0.9,
            });
            assert!(matches!(resp, Response::Error { .. }));
            assert_eq!(svc.chain[4].params.get("0:0:0"), Some(&0.5));

            // Upstream (+6 dB) and downstream (+6 dB) Gains still process audio (+12 dB = ~3.981x)
            // while all seven unavailable slots act as transparent pass-throughs.
            for block in [1usize, 64, 480, 1024] {
                let sample = settle_interleaved(&mut eng, channels as usize, block, 0.1);
                assert!(
                    (sample - expected).abs() < 0.01,
                    "channels={channels} block={block}: got {sample}, expected {expected}"
                );
            }
        }
    }

    #[test]
    fn unavailable_slot_survives_save_restart_export_import_edits_and_restores_when_plugin_returns()
    {
        let dir = TempDir::new("full-lifecycle");
        let jsfx_source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../otozane-plugins/tests/gain.jsfx");
        let jsfx_target = dir.path().join("restored_gain.jsfx");
        assert!(!jsfx_target.exists());

        // Hex payload representing a saved JSFX state blob (slider1 = -60 dB).
        let initial_jsfx_state = "01000000000000000000000000004ec0";
        let jsfx_slot = plugin_slot(
            2,
            PluginFormat::Jsfx,
            jsfx_target.to_str().unwrap(),
            "",
            "Restorable Gain",
            "Otozane Test",
            true,
            &[("slider1", 0.0), ("extra_preserved_key", 0.42)],
            Some(initial_jsfx_state),
        );
        let au_slot = plugin_slot(
            3,
            PluginFormat::Au,
            "",
            "61756678:30303030:30303030",
            "CrossPlatformAU",
            "Apple",
            false,
            &[("0:0:0", 0.5), ("0:0:1", 0.25)],
            Some("deadbeefcafebabe"),
        );

        let initial_chain = vec![
            gain_slot(1, 3.0),
            jsfx_slot.clone(),
            au_slot.clone(),
            gain_slot(4, 3.0),
        ];

        // 1. Start service, apply chain with unavailable slots, verify pass-through audio + flush.
        let (mut svc, mut eng) = headless_service(dir.path(), 1);
        svc.apply_chain(initial_chain.clone()).unwrap();
        let before_restore = settle_interleaved(&mut eng, 1, 480, 0.2);
        let expected_6db = 0.2 * 10f32.powf(6.0 / 20.0);
        assert!(
            (before_restore - expected_6db).abs() < 0.01,
            "got {before_restore}, expected {expected_6db}"
        );
        svc.flush().unwrap();

        // 2. Edit another slot, toggle unavailable slots' enabled flags, and reorder them via
        //    SetChain — even simulating a client that strips state/params on unchanged unavailable slots.
        assert_ok(svc.handle(Request::SetParam {
            id: 1,
            key: "gain".into(),
            value: 6.0,
        }));
        assert_ok(svc.handle(Request::SetEffectEnabled {
            id: 2,
            enabled: false,
        }));
        assert_ok(svc.handle(Request::SetEffectEnabled {
            id: 2,
            enabled: true,
        }));
        assert_ok(svc.handle(Request::SetEffectEnabled {
            id: 3,
            enabled: true,
        }));
        assert_ok(svc.handle(Request::SetEffectEnabled {
            id: 3,
            enabled: false,
        }));

        let mut stripped_jsfx = svc.chain[1].clone();
        stripped_jsfx.state = None;
        stripped_jsfx.params.clear();
        let mut stripped_au = svc.chain[2].clone();
        stripped_au.state = None;
        stripped_au.params.clear();
        let reordered_request = vec![
            svc.chain[0].clone(),
            stripped_au,
            stripped_jsfx,
            svc.chain[3].clone(),
        ];
        assert_ok(svc.handle(Request::SetChain {
            chain: reordered_request,
        }));
        eng.pump();
        svc.flush().unwrap();

        // Verify service preserved params, state, plugin ref, position, and enabled flag.
        assert_eq!(svc.chain[1], au_slot);
        assert_eq!(svc.chain[2], jsfx_slot);

        // 3. SaveProfileAs -> GetProfile (export to TOML) -> ImportProfile -> switch away & back.
        assert_ok(svc.handle(Request::SaveProfileAs {
            name: "WorkingCopy".into(),
        }));
        let exported = get_profile(&mut svc, "WorkingCopy");
        let exported_toml = toml::to_string_pretty(&exported).unwrap();
        let imported: Profile = toml::from_str(&exported_toml).unwrap();
        assert_eq!(imported.chain[1], au_slot);
        assert_eq!(imported.chain[2], jsfx_slot);

        assert_ok(svc.handle(Request::ImportProfile {
            name: "Imported".into(),
            profile: imported,
        }));
        // Switch away to Default (a different profile) and back to Imported.
        assert_ok(svc.handle(Request::LoadProfile {
            name: "Default".into(),
        }));
        eng.pump();
        assert_ok(svc.handle(Request::LoadProfile {
            name: "Imported".into(),
        }));
        eng.pump();
        svc.flush().unwrap();
        assert_eq!(svc.chain[1], au_slot);
        assert_eq!(svc.chain[2], jsfx_slot);
        drop(svc);
        drop(eng);

        // 4. Simulate full service restart from the same Store.
        let (mut svc, mut eng) = headless_service(dir.path(), 1);
        assert_eq!(svc.settings.active_profile, "Imported");
        let disk_profile = svc
            .store
            .load_profile(&svc.settings.active_profile)
            .unwrap();
        assert_eq!(disk_profile.chain[1], au_slot);
        assert_eq!(disk_profile.chain[2], jsfx_slot);
        svc.apply_chain(disk_profile.chain).unwrap();
        eng.pump();
        svc.flush().unwrap();
        assert_eq!(svc.chain[1], au_slot);
        assert_eq!(svc.chain[2], jsfx_slot);

        // 5. Restore the JSFX script file on disk and reload the profile.
        std::fs::copy(&jsfx_source, &jsfx_target).unwrap();
        assert_ok(svc.handle(Request::LoadProfile {
            name: "Imported".into(),
        }));
        eng.pump();

        let status = get_status(&mut svc);
        // AU slot stays unavailable and completely preserved.
        assert!(status.effects[1].error.is_some());
        assert_eq!(status.chain[1], au_slot);

        if status.effects[2].error.is_none() {
            // ysfx is compiled in: JSFX slot instantiated cleanly and restored slider1 = 0.0 (-60 dB)!
            assert_eq!(status.chain[2].plugin, jsfx_slot.plugin);
            assert_eq!(status.chain[2].params.get("slider1"), Some(&0.0));
            assert_eq!(
                status.chain[2].params.get("extra_preserved_key"),
                Some(&0.42)
            );
            assert!(
                status.effects[2]
                    .values
                    .first()
                    .copied()
                    .unwrap_or(1.0)
                    .abs()
                    < 1e-5
            );
            // Total gain: +6 dB (slot 1) - 60 dB (restored JSFX) + 3 dB (slot 4) = -51 dB.
            let after_restore = settle_interleaved(&mut eng, 1, 480, 0.5);
            let expected_restored = 0.5 * 10f32.powf(-51.0 / 20.0);
            assert!(
                (after_restore - expected_restored).abs() < 1e-4,
                "restored JSFX did not apply preserved -60 dB: got {after_restore}, expected {expected_restored}"
            );
        } else {
            // Built without ysfx: error is actionable and state/params remain untouched.
            assert!(
                status.effects[2]
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("built without JSFX support")
            );
            assert_eq!(status.chain[2], jsfx_slot);
        }
    }

    #[test]
    fn malformed_plugin_slot_clears_stale_control_handle_and_preserves_state() {
        let dir = TempDir::new("stale-handle");
        let (mut svc, mut eng) = headless_service(dir.path(), 1);

        // Start with a real working plugin on slot id 1 (JSFX when ysfx is available,
        // otherwise built-in macOS AUDelay if on macOS).
        let jsfx_source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../otozane-plugins/tests/gain.jsfx");
        let working_slot = if cfg!(target_os = "macos") {
            plugin_slot(
                1,
                PluginFormat::Au,
                "",
                "61756678:64656c79:6170706c",
                "AUDelay",
                "Apple",
                true,
                &[],
                None,
            )
        } else {
            plugin_slot(
                1,
                PluginFormat::Jsfx,
                jsfx_source.to_str().unwrap(),
                "",
                "Test Gain",
                "",
                true,
                &[],
                None,
            )
        };
        svc.apply_chain(vec![working_slot]).unwrap();
        eng.pump();

        // Replace slot id 1 with a malformed `kind = "plugin"` entry missing `plugin` metadata.
        let malformed = EffectConfig {
            id: 1,
            kind: EffectKind::Plugin,
            enabled: true,
            params: BTreeMap::from([("keep".into(), 0.75)]),
            plugin: None,
            state: Some("feedface".into()),
        };
        assert_ok(svc.handle(Request::SetChain {
            chain: vec![malformed.clone()],
        }));
        eng.pump();
        svc.flush().unwrap();

        let status = get_status(&mut svc);
        assert!(
            status.effects[0]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("missing plugin metadata")),
            "unexpected error: {:?}",
            status.effects[0].error
        );
        assert_eq!(svc.chain[0], malformed);
        let active_name = svc.settings.active_profile.clone();
        let exported = get_profile(&mut svc, &active_name);
        assert_eq!(exported.chain[0], malformed);
    }

    #[test]
    fn packaged_061_profiles_preserve_order_bypass_and_state() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let fixtures = root.join("tests/fixtures/profiles-v0.6.1");
        let require_fixtures = std::env::var_os("OTOZANE_REQUIRE_TEST_FIXTURES").is_some();
        for (name, first_id, keys, values, db) in [
            ("linux-jsfx", 41, ["slider1"; 2], [0.5, 0.75], -24.0),
            ("macos-jsfx", 51, ["slider1"; 2], [0.625, 0.25], -15.0),
            ("linux-vst3", 71, ["1", "4"], [1.0, 1.0], 0.0),
        ] {
            let source = std::fs::read_to_string(fixtures.join(format!("{name}.toml"))).unwrap();
            let mut profile: Profile = toml::from_str(&source).unwrap();
            assert_eq!(toml::to_string_pretty(&profile).unwrap(), source);
            assert_eq!(profile.chain.len(), 2);
            for (i, slot) in profile.chain.iter_mut().enumerate() {
                assert_eq!((slot.id, slot.enabled), (first_id + i as u64, i == 0));
                assert_eq!(slot.params[keys[i]], values[i]);
                let state = otozane_plugins::decode_state(slot.state.as_ref().unwrap()).unwrap();
                let plugin = slot.plugin.as_mut().unwrap();
                let (path, size) = match plugin.format {
                    PluginFormat::Jsfx => ("../otozane-plugins/tests/gain.jsfx", 16),
                    PluginFormat::Vst3 => ("../../third_party/dpf-test/bin/d_parameters.vst3", 198),
                    _ => panic!("unexpected format in {name}"),
                };
                assert_eq!(state.len(), size);
                if require_fixtures {
                    // Restore without parameter overrides so they cannot mask a stale blob.
                    plugin.path = root.join(path).to_string_lossy().into_owned();
                    let instance =
                        otozane_plugins::instantiate(plugin, Some(&state), 48000.0, 1, 1024)
                            .unwrap();
                    let index = instance
                        .params
                        .iter()
                        .position(|p| p.key == keys[i])
                        .unwrap();
                    assert_eq!(instance.values[index], values[i]);
                }
            }
            if require_fixtures {
                let dir = TempDir::new(name);
                let (mut svc, _eng) =
                    round_trip_profile(dir.path(), 1, &profile.chain, 0.1 * 10f32.powf(db / 20.0));
                for effect in get_status(&mut svc).effects {
                    assert_eq!(effect.error, None, "{name}");
                }
            }
        }
    }

    #[test]
    fn legacy_061_vst3_and_jsfx_profile_file_loads_saves_and_exports_losslessly() {
        let dir = TempDir::new("legacy-061");
        let jsfx_source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../otozane-plugins/tests/gain.jsfx");
        let profiles_dir = dir.path().join("profiles");
        std::fs::create_dir_all(&profiles_dir).unwrap();

        let legacy_toml = format!(
            r#"
[[chain]]
id = 1
kind = "gain"
enabled = true

[chain.params]
gain = 2.0

[[chain]]
id = 2
kind = "plugin"
enabled = false
state = "04000000deadbeefcafebabe"

[chain.plugin]
format = "vst3"
path = "/nonexistent/legacy/LegacyComp.vst3"
uid = "0123456789ABCDEF0123456789ABCDEF"
name = "Legacy Comp"
vendor = "Legacy DSP"

[chain.params]
"100" = 0.75
"999" = 0.25

[[chain]]
id = 3
kind = "plugin"
enabled = true
state = "01000000000000000000000000004ec0"

[chain.plugin]
format = "jsfx"
path = "/nonexistent/legacy/missing.jsfx"
uid = ""
name = "Missing Legacy JSFX"

[chain.params]
slider1 = 0.2

[[chain]]
id = 4
kind = "plugin"
enabled = true

[chain.plugin]
format = "jsfx"
path = "{}"
uid = ""
name = "Available Legacy JSFX"

[chain.params]
slider1 = 0.0
"#,
            jsfx_source.display()
        );
        std::fs::write(profiles_dir.join("Legacy061.toml"), &legacy_toml).unwrap();

        let (mut svc, mut eng) = headless_service(dir.path(), 1);
        assert_ok(svc.handle(Request::LoadProfile {
            name: "Legacy061".into(),
        }));
        eng.pump();

        let expected_vst3 = svc.chain[1].clone();
        let expected_missing_jsfx = svc.chain[2].clone();

        // Edit built-in Gain and save + export + reimport + restart.
        assert_ok(svc.handle(Request::SetParam {
            id: 1,
            key: "gain".into(),
            value: 4.0,
        }));
        svc.flush().unwrap();

        let exported = get_profile(&mut svc, "Legacy061");
        assert_eq!(exported.chain[1], expected_vst3);
        assert_eq!(exported.chain[2], expected_missing_jsfx);
        assert_eq!(exported.chain[3].params.get("slider1"), Some(&0.0));

        assert_ok(svc.handle(Request::ImportProfile {
            name: "Legacy061 Copy".into(),
            profile: exported,
        }));
        drop(svc);
        drop(eng);

        // Restart service and verify disk + live state remain intact.
        let (mut svc, mut eng) = headless_service(dir.path(), 1);
        let reloaded = svc.store.load_profile("Legacy061 Copy").unwrap();
        assert_eq!(reloaded.chain[1], expected_vst3);
        assert_eq!(reloaded.chain[2], expected_missing_jsfx);
        svc.apply_chain(reloaded.chain).unwrap();
        eng.pump();
        let status = get_status(&mut svc);
        assert!(status.effects[1].error.is_some());
        assert!(status.effects[2].error.is_some());
        assert_eq!(status.chain[1], expected_vst3);
        assert_eq!(status.chain[2], expected_missing_jsfx);
    }

    #[test]
    fn channel_switch_and_ipc_json_preserve_unavailable_slots() {
        let dir = TempDir::new("channels-ipc");
        let missing_clap = plugin_slot(
            2,
            PluginFormat::Clap,
            "/nonexistent/otozane/Missing.clap",
            "org.example.missing",
            "MissingCLAP",
            "Vendor",
            true,
            &[("10", 0.6), ("99", 0.1)],
            Some("aabbccdd"),
        );
        let chain = vec![gain_slot(1, 6.0), missing_clap.clone(), gain_slot(3, 0.0)];

        let (mut svc, mut eng) = headless_service(dir.path(), 1);
        // Round-trip Request::SetChain through JSON as the Unix socket does.
        let req_json = serde_json::to_string(&Request::SetChain {
            chain: chain.clone(),
        })
        .unwrap();
        let req: Request = serde_json::from_str(&req_json).unwrap();
        assert_ok(svc.handle(req));
        eng.pump();

        // Switch channels 1 -> 2 -> 1 while the unavailable plugin is in the chain.
        assert_ok(svc.handle(Request::SetChannels { channels: 2 }));
        eng.pump();
        let stereo_out = settle_interleaved(&mut eng, 2, 480, 0.25);
        assert!((stereo_out - 0.25 * 10f32.powf(6.0 / 20.0)).abs() < 0.01);
        assert_eq!(svc.chain[1], missing_clap);

        assert_ok(svc.handle(Request::SetChannels { channels: 1 }));
        eng.pump();
        svc.flush().unwrap();
        assert_eq!(svc.chain[1], missing_clap);

        // Round-trip Response::Status and Response::Profile through JSON.
        let status_json = serde_json::to_string(&svc.handle(Request::Status)).unwrap();
        let Response::Status(status) = serde_json::from_str(&status_json).unwrap() else {
            panic!("expected Status");
        };
        assert_eq!(status.chain[1], missing_clap);
        assert!(
            status.effects[1]
                .error
                .as_deref()
                .is_some_and(|e| e.contains("MissingCLAP (CLAP)") && e.contains("does not exist"))
        );

        let profile_json = serde_json::to_string(&svc.handle(Request::GetProfile {
            name: "Default".into(),
        }))
        .unwrap();
        let Response::Profile { profile, .. } = serde_json::from_str(&profile_json).unwrap() else {
            panic!("expected Profile");
        };
        assert_eq!(profile.chain[1], missing_clap);
    }

    #[test]
    fn capture_plugin_states_distinguishes_no_state_support_from_empty_payload() {
        struct MockControl(Result<Option<Vec<u8>>, String>);

        impl PluginControl for MockControl {
            fn value_text(&self, _: usize, _: f32) -> String {
                String::new()
            }
            fn set_value(&self, _: usize, _: f32) {}
            fn save_state(&self) -> Result<Option<Vec<u8>>, String> {
                self.0.clone()
            }
            fn needs_restart(&self) -> bool {
                false
            }
        }

        let dir = TempDir::new("capture-state-option");
        let (mut svc, _eng) = headless_service(dir.path(), 1);
        svc.chain = vec![
            plugin_slot(
                1,
                PluginFormat::Ladspa,
                "/fake/ladspa.so",
                "100",
                "StatelessLADSPA",
                "",
                true,
                &[],
                Some("stale"),
            ),
            plugin_slot(
                2,
                PluginFormat::Clap,
                "/fake/empty.clap",
                "org.example.empty",
                "EmptyStateCLAP",
                "",
                true,
                &[],
                None,
            ),
            plugin_slot(
                3,
                PluginFormat::Clap,
                "/fake/payload.clap",
                "org.example.payload",
                "PayloadCLAP",
                "",
                true,
                &[],
                None,
            ),
            plugin_slot(
                4,
                PluginFormat::Vst3,
                "/fake/error.vst3",
                "0123456789ABCDEF0123456789ABCDEF",
                "FailingSave",
                "",
                true,
                &[],
                Some("cafebabe"),
            ),
            plugin_slot(
                5,
                PluginFormat::Au,
                "",
                "61756678:30303030:30303030",
                "UnavailableAU",
                "Apple",
                true,
                &[],
                Some("deadbeef"),
            ),
        ];

        svc.plugins.insert(1, Box::new(MockControl(Ok(None))));
        svc.plugins
            .insert(2, Box::new(MockControl(Ok(Some(Vec::new())))));
        svc.plugins
            .insert(3, Box::new(MockControl(Ok(Some(vec![0xde, 0xad])))));
        svc.plugins
            .insert(4, Box::new(MockControl(Err("save failed".into()))));
        // Slot 5 is intentionally absent from `svc.plugins` (unavailable).

        let err = svc.capture_plugin_states().unwrap_err();
        assert!(
            err.contains("FailingSave") && err.contains("save failed"),
            "{err}"
        );

        // Ok(None) omits state; Ok(Some([])) preserves Some(""); Ok(Some(bytes)) encodes hex;
        // Err and unavailable slots retain their previous saved state.
        assert_eq!(svc.chain[0].state, None);
        assert_eq!(svc.chain[1].state.as_deref(), Some(""));
        assert_eq!(svc.chain[2].state.as_deref(), Some("dead"));
        assert_eq!(svc.chain[3].state.as_deref(), Some("cafebabe"));
        assert_eq!(svc.chain[4].state.as_deref(), Some("deadbeef"));

        // Verify TOML round-trip preserves the distinction between None and Some("").
        let profile = Profile {
            chain: svc.chain.clone(),
        };
        let toml_text = toml::to_string(&profile).unwrap();
        let reloaded: Profile = toml::from_str(&toml_text).unwrap();
        assert_eq!(reloaded.chain[0].state, None);
        assert_eq!(reloaded.chain[1].state.as_deref(), Some(""));
        assert_eq!(reloaded.chain[2].state.as_deref(), Some("dead"));
    }
}
