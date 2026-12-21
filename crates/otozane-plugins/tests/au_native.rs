#![cfg(target_os = "macos")]

use otozane_core::config::{EffectConfig, PluginFormat, PluginRef};
use otozane_core::effects::EffectKind;
use otozane_core::engine::{self, External};
use otozane_plugins::{au, decode_state, encode_state, instantiate, instantiate_with_params};
use std::collections::BTreeMap;

const AU_DELAY_UID: &str = "61756678:64656c79:6170706c";
const AU_PEAK_LIMITER_UID: &str = "61756678:6c6d7472:6170706c";

fn au_ref(uid: &str, name: &str) -> PluginRef {
    PluginRef {
        format: PluginFormat::Au,
        path: String::new(),
        uid: uid.to_owned(),
        name: name.to_owned(),
        vendor: "Apple".to_owned(),
    }
}

#[test]
fn enumerates_and_scans_builtin_au_effects_and_rejects_non_effects() {
    let components = au::enumerate_components();
    assert!(
        components.iter().any(|uid| uid == AU_DELAY_UID),
        "expected AUDelay in {components:?}"
    );
    assert!(
        components.iter().any(|uid| uid == AU_PEAK_LIMITER_UID),
        "expected AUPeakLimiter in {components:?}"
    );

    let scanned = au::scan(AU_DELAY_UID).unwrap();
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0].plugin.format, PluginFormat::Au);
    assert_eq!(scanned[0].plugin.uid, AU_DELAY_UID);
    assert_eq!(scanned[0].plugin.name, "AUDelay");
    assert_eq!(scanned[0].plugin.vendor, "Apple");
    assert_eq!(scanned[0].category, "Fx");

    // Non-effect (`aumu` instrument) and missing components must be rejected.
    assert!(au::scan("61756d75:646c7320:6170706c").is_err());
    assert!(au::scan("61756678:30303030:30303030").is_err());
}

#[test]
fn processes_mono_and_stereo_across_block_sizes_and_reports_latency() {
    let plugin = au_ref(AU_PEAK_LIMITER_UID, "AUPeakLimiter");
    for channels in [1usize, 2usize] {
        let mut instance = instantiate(&plugin, None, 48_000.0, channels, 1024).unwrap();
        assert!(
            instance.processor.latency() <= 48_000,
            "latency {} exceeded 1s cap",
            instance.processor.latency()
        );
        for block in [1usize, 64, 480, 1024] {
            let mut left = vec![0.25_f32; block];
            let mut right = vec![-0.25_f32; block];
            if channels == 1 {
                let mut slice = [&mut left[..]];
                instance.processor.process(&mut slice, &instance.values);
                assert!(left.iter().all(|s| s.is_finite()));
            } else {
                let mut slice = [&mut left[..], &mut right[..]];
                instance.processor.process(&mut slice, &instance.values);
                assert!(left.iter().all(|s| s.is_finite()));
                assert!(right.iter().all(|s| s.is_finite()));
            }
        }
        assert!(instance.control.runtime_error().is_none());
    }
}

#[test]
fn parameter_edits_and_state_save_restore_roundtrip() {
    let plugin = au_ref(AU_DELAY_UID, "AUDelay");
    let mut instance = instantiate(&plugin, None, 48_000.0, 2, 1024).unwrap();
    assert!(!instance.params.is_empty());
    assert!(instance.params.iter().all(|p| p.key.starts_with("0:0:")));

    // Edit the first parameter (Wet/Dry Mix on AUDelay) and process a block.
    let mut values = instance.values.clone();
    values[0] = 0.75;
    instance.control.set_value(0, 0.75);
    assert!(!instance.control.value_text(0, 0.75).is_empty());

    let mut left = vec![0.5_f32; 480];
    let mut right = vec![0.5_f32; 480];
    {
        let mut slice = [&mut left[..], &mut right[..]];
        instance.processor.process(&mut slice, &values);
    }

    // Save state, hex-roundtrip it, and restore into a fresh instance.
    let raw_state = instance.control.save_state().unwrap().unwrap();
    let encoded = encode_state(&raw_state);
    let decoded = decode_state(&encoded).unwrap();
    let restored = instantiate(&plugin, Some(&decoded), 48_000.0, 2, 1024).unwrap();
    assert!(
        (restored.values[0] - 0.75).abs() < 0.02,
        "expected restored value ~0.75, got {}",
        restored.values[0]
    );

    // Explicit params override saved state.
    let mut overrides = BTreeMap::new();
    overrides.insert(restored.params[0].key.clone(), 0.25);
    let overridden =
        instantiate_with_params(&plugin, Some(&decoded), &overrides, 48_000.0, 2, 1024).unwrap();
    assert!(
        (overridden.values[0] - 0.25).abs() < 0.02,
        "expected overridden value ~0.25, got {}",
        overridden.values[0]
    );

    // Corrupt state must fail cleanly.
    assert!(instantiate(&plugin, Some(b"not-a-plist"), 48_000.0, 2, 1024).is_err());
}

#[test]
fn engine_handles_au_bypass_and_downstream_effect() {
    let limiter = au_ref(AU_PEAK_LIMITER_UID, "AUPeakLimiter");
    let (mut ctl, mut engine) = engine::new(48_000.0, 1);

    let au_cfg = EffectConfig::new_plugin(1, limiter);
    let gain_cfg = EffectConfig::new(2, EffectKind::Gain);

    let mut factory = |cfg: &EffectConfig| {
        let plugin = cfg.plugin.as_ref().ok_or("missing plugin")?;
        let state = cfg
            .state
            .as_deref()
            .map(|s| decode_state(s).ok_or("invalid state"))
            .transpose()?;
        let inst =
            instantiate_with_params(plugin, state.as_deref(), &cfg.params, 48_000.0, 1, 1024)?;
        Ok(External {
            processor: inst.processor,
            params: inst.params,
            values: inst.values,
        })
    };

    ctl.set_chain(&[au_cfg, gain_cfg], &mut factory).unwrap();
    assert!(ctl.effect_error(1).is_none());

    let mut samples = vec![0.4_f32; 480];
    engine.process_interleaved(&mut samples, 1);
    assert!(samples.iter().all(|s| s.is_finite()));

    // Bypass the AU slot and verify the chain keeps processing cleanly.
    ctl.set_enabled(1, false).unwrap();
    let mut bypassed = vec![0.4_f32; 480];
    engine.process_interleaved(&mut bypassed, 1);
    assert!(bypassed.iter().all(|s| s.is_finite()));

    // Re-enable and retire.
    ctl.set_enabled(1, true).unwrap();
    let mut resumed = vec![0.4_f32; 480];
    engine.process_interleaved(&mut resumed, 1);
    assert!(resumed.iter().all(|s| s.is_finite()));

    ctl.set_chain(&[], &mut factory).unwrap();
    let mut empty = vec![0.4_f32; 64];
    engine.process_interleaved(&mut empty, 1);
    ctl.collect_garbage();
}
