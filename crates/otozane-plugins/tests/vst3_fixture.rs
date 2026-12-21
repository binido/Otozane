use otozane_core::config::PluginRef;
use otozane_plugins::{instantiate, scan_bundle};
use std::path::{Path, PathBuf};

fn fixture_path(bundle: &str) -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../third_party/dpf-test/bin")
        .join(bundle);
    if !path.is_dir() {
        assert!(
            std::env::var_os("OTOZANE_REQUIRE_TEST_FIXTURES").is_none(),
            "VST3 fixture {} is missing; run scripts/build-test-vst3.sh",
            path.display()
        );
        eprintln!("skipped: {} is missing", path.display());
        return None;
    }

    Some(path)
}

fn fixture(bundle: &str, name: &str) -> Option<PluginRef> {
    let path = fixture_path(bundle)?;
    let plugins = scan_bundle(&path).unwrap();
    let plugin = plugins
        .into_iter()
        .find(|info| info.plugin.name == name)
        .unwrap_or_else(|| panic!("{name} missing from {}", path.display()))
        .plugin;
    Some(plugin)
}

#[test]
fn midi_only_vst3_is_excluded_from_discovery() {
    let Some(path) = fixture_path("d_midiThrough.vst3") else {
        return;
    };
    assert!(scan_bundle(&path).unwrap().is_empty());
}

#[test]
fn dpf_vst3_preserves_stereo_and_restores_parameter_state() {
    let Some(plugin) = fixture("d_parameters.vst3", "Parameters") else {
        return;
    };
    let mut instance = instantiate(&plugin, None, 48_000.0, 2, 1024).unwrap();
    let switch = instance
        .params
        .iter()
        .position(|param| param.name == "top-left")
        .unwrap();
    assert_eq!(instance.values[switch], 0.0);
    assert_eq!(instance.processor.latency(), 0);

    let mut values = instance.values.clone();
    values[switch] = 1.0;
    instance.control.set_value(switch, values[switch]);
    for frames in [1, 64, 480, 1024] {
        let mut left = vec![0.125; frames];
        let mut right = vec![-0.25; frames];
        instance
            .processor
            .process(&mut [&mut left, &mut right], &values);
        assert!(left.iter().all(|&sample| sample == 0.125));
        assert!(right.iter().all(|&sample| sample == -0.25));
    }

    let state = instance.control.save_state().unwrap().unwrap();
    drop(instance);
    let restored = instantiate(&plugin, Some(&state), 48_000.0, 2, 1024).unwrap();
    assert_eq!(restored.values[switch], 1.0);
}

#[test]
fn dpf_vst3_reports_its_measured_impulse_delay() {
    let Some(plugin) = fixture("d_latency.vst3", "Latency") else {
        return;
    };
    let mut instance = instantiate(&plugin, None, 48_000.0, 1, 1024).unwrap();
    let delay = instance.processor.latency();
    assert_eq!(delay, 48_000);

    let mut audio = vec![0.0; delay + 480];
    audio[0] = 0.5;
    for block in audio.chunks_mut(480) {
        instance.processor.process(&mut [block], &instance.values);
    }
    let impulses: Vec<_> = audio
        .into_iter()
        .enumerate()
        .filter(|&(_, sample)| sample != 0.0)
        .collect();
    assert_eq!(impulses, [(delay, 0.5)]);
}
