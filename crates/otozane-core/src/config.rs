//! Serializable chain, profile, and service settings.

use crate::effects::EffectKind;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectConfig {
    /// Stable identifier, unique within a chain. Used to keep effect state
    /// across chain edits.
    pub id: u64,
    pub kind: EffectKind,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Parameter values by key. Missing keys use the default; unknown keys are ignored.
    /// For plugins, keys are parameter ids and values are normalized (0..1).
    #[serde(default)]
    pub params: BTreeMap<String, f32>,
    /// The hosted plugin, when `kind` is `plugin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<PluginRef>,
    /// Opaque plugin state (lowercase hex), restored before `params` are applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginFormat {
    Vst3,
    Jsfx,
    Clap,
    Au,
    Lv2,
    Ladspa,
}

impl PluginFormat {
    pub fn name(self) -> &'static str {
        match self {
            PluginFormat::Vst3 => "VST3",
            PluginFormat::Jsfx => "JSFX",
            PluginFormat::Clap => "CLAP",
            PluginFormat::Au => "AU",
            PluginFormat::Lv2 => "LV2",
            PluginFormat::Ladspa => "LADSPA",
        }
    }
}

/// Identifies a plugin class: the file it lives in and its id within it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PluginRef {
    pub format: PluginFormat,
    /// Bundle or script path.
    #[serde(default)]
    pub path: String,
    /// Class or descriptor ID inside the file (JSFX uses an empty ID).
    #[serde(default)]
    pub uid: String,
    pub name: String,
    #[serde(default)]
    pub vendor: String,
}

fn yes() -> bool {
    true
}

impl EffectConfig {
    pub fn new(id: u64, kind: EffectKind) -> Self {
        let params = kind
            .params()
            .iter()
            .map(|p| (p.key.to_string(), p.default))
            .collect();
        Self {
            id,
            kind,
            enabled: true,
            params,
            plugin: None,
            state: None,
        }
    }

    pub fn new_plugin(id: u64, plugin: PluginRef) -> Self {
        Self {
            id,
            kind: EffectKind::Plugin,
            enabled: true,
            params: BTreeMap::new(),
            plugin: Some(plugin),
            state: None,
        }
    }

    /// Display name: the plugin name for plugins, the effect name otherwise.
    pub fn display_name(&self) -> &str {
        match &self.plugin {
            Some(p) => &p.name,
            None => self.kind.name(),
        }
    }

    /// Drops values that cannot be represented in JSON. Hand-edited TOML can
    /// contain `nan`/`inf`; echoing one in `Status` makes serde_json write
    /// `null`, which the UI cannot parse back into `f32`.
    pub fn sanitize(&mut self) {
        self.params.retain(|_, v| v.is_finite());
    }

    /// Parameter values in declaration order, clamped to their ranges.
    pub fn values(&self) -> Vec<f32> {
        self.kind
            .params()
            .iter()
            .map(|p| p.clamp(self.params.get(p.key).copied().unwrap_or(p.default)))
            .collect()
    }
}

/// Returns `$XDG_CONFIG_HOME/otozane`, falling back to `~/.config/otozane`,
/// or to `~/Library/Application Support/Otozane` on macOS.
pub fn config_dir() -> std::path::PathBuf {
    use std::path::PathBuf;
    if let Some(p) = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return p.join("otozane");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home {
        Some(h) if cfg!(target_os = "macos") => h.join("Library/Application Support/Otozane"),
        Some(h) => h.join(".config/otozane"),
        None => PathBuf::from("otozane"),
    }
}

/// Returns an id not used by any effect in `chain`.
pub fn next_id(chain: &[EffectConfig]) -> u64 {
    // A hand-edited or imported profile may contain u64::MAX.
    let mut id = chain
        .iter()
        .map(|e| e.id)
        .max()
        .and_then(|m| m.checked_add(1))
        .unwrap_or(1);
    while chain.iter().any(|e| e.id == id) {
        id = id.checked_add(1).unwrap_or(1);
    }
    id
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub chain: Vec<EffectConfig>,
}

impl Default for Profile {
    fn default() -> Self {
        Self::voice()
    }
}

impl Profile {
    /// Speech preset: level, noise suppression that also mutes non-voice
    /// sounds between words (clicks, snaps, keyboard), a gate for what is
    /// left, then gentle compression and a safety limiter.
    pub fn voice() -> Self {
        let with = |id, kind, params: &[(&str, f32)]| {
            let mut e = EffectConfig::new(id, kind);
            for (k, v) in params {
                e.params.insert(k.to_string(), *v);
            }
            e
        };
        Self {
            chain: vec![
                with(1, EffectKind::Gain, &[]),
                with(
                    2,
                    EffectKind::Rnnoise,
                    &[("vad_threshold", 60.0), ("vad_grace", 250.0)],
                ),
                with(
                    3,
                    EffectKind::Gate,
                    &[("threshold", -50.0), ("range", -40.0), ("hold", 100.0)],
                ),
                with(
                    4,
                    EffectKind::Compressor,
                    &[("threshold", -20.0), ("ratio", 3.0), ("makeup", 4.0)],
                ),
                with(5, EffectKind::Limiter, &[("ceiling", -1.0)]),
            ],
        }
    }
}

/// Supported preferred input sample rates in Hz (in addition to `None` = device default).
pub const INPUT_SAMPLE_RATES: &[u32] = &[44_100, 48_000];

/// Persistent service settings (`config.toml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// PipeWire `node.name` or Core Audio device UID of the selected microphone.
    /// `None` picks the system default source.
    pub input_device: Option<String>,
    /// Preferred physical input sample rate in Hz (`None` uses the device's current rate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_sample_rate: Option<u32>,
    pub processing_enabled: bool,
    pub stop_on_close: bool,
    pub active_profile: String,
    /// Capture channel count: 1 (mono) or 2 (stereo).
    pub channels: u32,
    /// Extra plugin search directories, in addition to the standard ones.
    pub plugin_dirs: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            input_device: None,
            input_sample_rate: None,
            processing_enabled: true,
            stop_on_close: false,
            active_profile: "Default".into(),
            channels: 1,
            plugin_dirs: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_settings_keep_background_processing() {
        let mut settings: Settings = toml::from_str("processing_enabled = false").unwrap();
        assert!(!settings.stop_on_close);
        assert!(!settings.processing_enabled);
        assert_eq!(settings.input_sample_rate, None);
        settings.stop_on_close = true;
        settings.input_sample_rate = Some(48_000);
        let saved = toml::to_string(&settings).unwrap();
        assert!(saved.contains("input_sample_rate = 48000"), "{saved}");
        assert_eq!(toml::from_str::<Settings>(&saved).unwrap(), settings);
    }

    #[test]
    fn profile_roundtrips_and_tolerates_missing_params() {
        let p = Profile::default();
        let s = toml::to_string(&p).unwrap();
        assert_eq!(toml::from_str::<Profile>(&s).unwrap(), p);

        let e: EffectConfig = toml::from_str("id = 3\nkind = \"gain\"\n").unwrap();
        assert!(e.enabled);
        assert_eq!(e.values(), vec![0.0]);
    }

    #[test]
    fn non_finite_params_are_dropped_before_status_serialization() {
        let mut e = EffectConfig::new(1, EffectKind::Gain);
        e.params.insert("gain".into(), f32::NAN);
        e.params.insert("extra".into(), f32::INFINITY);
        e.params.insert("ok".into(), 3.0);
        e.sanitize();
        assert_eq!(e.params.len(), 1);
        assert_eq!(e.params.get("ok"), Some(&3.0));
        let status = crate::protocol::Status {
            version: String::new(),
            capture: crate::protocol::CaptureState::Starting,
            input_device: None,
            input_sample_rate: None,
            devices: Vec::new(),
            virtual_source_ready: false,
            processing_enabled: true,
            stop_on_close: false,
            muted: false,
            monitoring: false,
            input_peak: 0.0,
            output_peak: 0.0,
            chain: vec![e],
            meters: Vec::new(),
            effects: Vec::new(),
            active_profile: String::new(),
            diagnostics: crate::protocol::Diagnostics::default(),
        };
        let json = serde_json::to_string(&status).unwrap();
        let _: crate::protocol::Status = serde_json::from_str(&json).unwrap();
    }

    #[test]
    fn next_id_stays_unique_and_finite_at_the_maximum() {
        let mut chain = vec![EffectConfig::new(u64::MAX, EffectKind::Gain)];
        assert_eq!(next_id(&chain), 1);
        chain.push(EffectConfig::new(1, EffectKind::Gain));
        assert_eq!(next_id(&chain), 2);
    }

    #[test]
    fn hush_profile_entry_roundtrips() {
        let mut e = EffectConfig::new(7, EffectKind::Hush);
        e.enabled = false;
        e.params.insert("mix".into(), 40.0);
        let p = Profile { chain: vec![e] };
        let s = toml::to_string(&p).unwrap();
        assert!(s.contains("kind = \"hush\""), "{s}");
        assert_eq!(toml::from_str::<Profile>(&s).unwrap(), p);
        assert_eq!(p.chain[0].values(), vec![100.0, 40.0]);
    }

    #[test]
    fn au_profile_entry_roundtrips_cross_platform() {
        let toml_entry = r#"
[[chain]]
id = 11
kind = "plugin"
enabled = true
state = "deadbeef"

[chain.plugin]
format = "au"
path = ""
uid = "61756678:64656c79:6170706c"
name = "AUDelay"
vendor = "Apple"

[chain.params]
"0:0:0" = 0.5
"#;
        let profile: Profile = toml::from_str(toml_entry).unwrap();
        assert_eq!(profile.chain.len(), 1);
        let slot = &profile.chain[0];
        assert_eq!(slot.kind, EffectKind::Plugin);
        let plugin = slot.plugin.as_ref().unwrap();
        assert_eq!(plugin.format, PluginFormat::Au);
        assert_eq!(plugin.format.name(), "AU");
        assert_eq!(plugin.path, "");
        assert_eq!(plugin.uid, "61756678:64656c79:6170706c");
        assert_eq!(plugin.name, "AUDelay");
        assert_eq!(plugin.vendor, "Apple");
        assert_eq!(slot.params.get("0:0:0"), Some(&0.5));
        assert_eq!(slot.state.as_deref(), Some("deadbeef"));

        let roundtrip = toml::to_string(&profile).unwrap();
        assert!(roundtrip.contains("format = \"au\""), "{roundtrip}");
        assert_eq!(toml::from_str::<Profile>(&roundtrip).unwrap(), profile);

        let json = serde_json::to_string(&profile).unwrap();
        assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), profile);
    }

    #[test]
    fn lv2_profile_entry_roundtrips_cross_platform() {
        let toml_entry = r#"
[[chain]]
id = 12
kind = "plugin"
enabled = true
state = "cafebabe"

[chain.plugin]
format = "lv2"
path = "/usr/lib/lv2/gain.lv2"
uid = "http://example.org/plugins/gain"
name = "Test Gain"
vendor = "Example"

[chain.params]
"gain" = 0.5
"#;
        let profile: Profile = toml::from_str(toml_entry).unwrap();
        assert_eq!(profile.chain.len(), 1);
        let slot = &profile.chain[0];
        assert_eq!(slot.kind, EffectKind::Plugin);
        let plugin = slot.plugin.as_ref().unwrap();
        assert_eq!(plugin.format, PluginFormat::Lv2);
        assert_eq!(plugin.format.name(), "LV2");
        assert_eq!(plugin.path, "/usr/lib/lv2/gain.lv2");
        assert_eq!(plugin.uid, "http://example.org/plugins/gain");
        assert_eq!(plugin.name, "Test Gain");
        assert_eq!(plugin.vendor, "Example");
        assert_eq!(slot.params.get("gain"), Some(&0.5));
        assert_eq!(slot.state.as_deref(), Some("cafebabe"));

        let roundtrip = toml::to_string(&profile).unwrap();
        assert!(roundtrip.contains("format = \"lv2\""), "{roundtrip}");
        assert_eq!(toml::from_str::<Profile>(&roundtrip).unwrap(), profile);

        let json = serde_json::to_string(&profile).unwrap();
        assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), profile);
    }

    #[test]
    fn ladspa_profile_entry_roundtrips_cross_platform() {
        let toml_entry = r#"
[[chain]]
id = 13
kind = "plugin"
enabled = true

[chain.plugin]
format = "ladspa"
path = "/usr/lib/ladspa/amp.so"
uid = "1048"
name = "Simple Amplifier"
vendor = "Richard Furse"

[chain.params]
"0" = 0.5
"#;
        let profile: Profile = toml::from_str(toml_entry).unwrap();
        assert_eq!(profile.chain.len(), 1);
        let slot = &profile.chain[0];
        assert_eq!(slot.kind, EffectKind::Plugin);
        let plugin = slot.plugin.as_ref().unwrap();
        assert_eq!(plugin.format, PluginFormat::Ladspa);
        assert_eq!(plugin.format.name(), "LADSPA");
        assert_eq!(plugin.path, "/usr/lib/ladspa/amp.so");
        assert_eq!(plugin.uid, "1048");
        assert_eq!(plugin.name, "Simple Amplifier");
        assert_eq!(plugin.vendor, "Richard Furse");
        assert_eq!(slot.params.get("0"), Some(&0.5));
        assert_eq!(slot.state, None);

        let roundtrip = toml::to_string(&profile).unwrap();
        assert!(roundtrip.contains("format = \"ladspa\""), "{roundtrip}");
        assert_eq!(toml::from_str::<Profile>(&roundtrip).unwrap(), profile);

        let json = serde_json::to_string(&profile).unwrap();
        assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), profile);
    }

    #[test]
    fn legacy_061_vst3_and_jsfx_profiles_roundtrip_verbatim() {
        let toml_profile = r#"
[[chain]]
id = 1
kind = "gain"
enabled = true

[chain.params]
gain = 3.5

[[chain]]
id = 2
kind = "plugin"
enabled = false
state = "04000000deadbeefcafebabe"

[chain.plugin]
format = "vst3"
path = "/usr/lib/vst3/LegacyComp.vst3"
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
state = "01000000000000000000000000004ee0"

[chain.plugin]
format = "jsfx"
path = "/home/user/.config/REAPER/Effects/utility/gain.jsfx"
uid = ""
name = "Test Gain"

[chain.params]
slider1 = 0.125
unknown_key = 0.5
"#;
        let profile: Profile = toml::from_str(toml_profile).unwrap();
        assert_eq!(profile.chain.len(), 3);

        let vst3 = &profile.chain[1];
        assert_eq!(vst3.kind, EffectKind::Plugin);
        assert!(!vst3.enabled);
        assert_eq!(vst3.state.as_deref(), Some("04000000deadbeefcafebabe"));
        assert_eq!(vst3.params.get("100"), Some(&0.75));
        assert_eq!(vst3.params.get("999"), Some(&0.25));
        let vst3_ref = vst3.plugin.as_ref().unwrap();
        assert_eq!(vst3_ref.format, PluginFormat::Vst3);
        assert_eq!(vst3_ref.path, "/usr/lib/vst3/LegacyComp.vst3");
        assert_eq!(vst3_ref.uid, "0123456789ABCDEF0123456789ABCDEF");
        assert_eq!(vst3_ref.name, "Legacy Comp");
        assert_eq!(vst3_ref.vendor, "Legacy DSP");

        let jsfx = &profile.chain[2];
        assert_eq!(jsfx.kind, EffectKind::Plugin);
        assert!(jsfx.enabled);
        assert_eq!(
            jsfx.state.as_deref(),
            Some("01000000000000000000000000004ee0")
        );
        assert_eq!(jsfx.params.get("slider1"), Some(&0.125));
        assert_eq!(jsfx.params.get("unknown_key"), Some(&0.5));
        let jsfx_ref = jsfx.plugin.as_ref().unwrap();
        assert_eq!(jsfx_ref.format, PluginFormat::Jsfx);
        assert_eq!(jsfx_ref.uid, "");
        assert_eq!(jsfx_ref.vendor, "");

        let saved_toml = toml::to_string(&profile).unwrap();
        assert_eq!(toml::from_str::<Profile>(&saved_toml).unwrap(), profile);

        let saved_json = serde_json::to_string(&profile).unwrap();
        assert_eq!(
            serde_json::from_str::<Profile>(&saved_json).unwrap(),
            profile
        );
    }
}
