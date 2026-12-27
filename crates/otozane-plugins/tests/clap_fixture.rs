use otozane_core::config::PluginRef;
use otozane_plugins::{clap, instantiate, instantiate_with_params};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn fixture(name: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("OTOZANE_TEST_CLAP_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../third_party/dpf-test/bin")
        });
    let path = dir.join(name);
    if !path.exists() {
        assert!(
            std::env::var_os("OTOZANE_REQUIRE_TEST_FIXTURES").is_none(),
            "missing CLAP fixture {}; see docs/development.md",
            path.display()
        );
        eprintln!("skipped: {}", path.display());
        return None;
    }
    Some(path)
}

fn plugin(name: &str) -> Option<PluginRef> {
    let path = fixture(name)?;
    let mut list = clap::scan(&path).unwrap();
    assert_eq!(list.len(), 1);
    Some(list.remove(0).plugin)
}

#[test]
fn rejects_a_non_utf8_plugin_path() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    let path = Path::new(OsStr::from_bytes(b"/tmp/invalid-\xff.clap"));
    assert_eq!(
        clap::scan(path).unwrap_err(),
        "plugin path is not valid UTF-8"
    );
}

#[test]
fn midi_only_is_not_an_audio_effect() {
    let Some(path) = fixture("d_midiThrough.clap") else {
        return;
    };
    assert!(clap::scan(&path).unwrap().is_empty());
}

#[test]
fn parameters_keep_stereo_channels_and_restore_state() {
    let Some(plugin) = plugin("d_parameters.clap") else {
        return;
    };
    assert_eq!(plugin.uid, "studio.kx.distrho.examples.parameters");
    let mut instance = instantiate(&plugin, None, 48_000.0, 2, 1024).unwrap();
    let switch = instance
        .params
        .iter()
        .position(|param| param.name == "top-left")
        .unwrap();
    let key = instance.params[switch].key.clone();
    assert_eq!(instance.values[switch], 0.0);
    instance.values[switch] = 1.0;
    for frames in [1, 64, 480, 1024, 17] {
        let mut left = vec![0.125; frames];
        let mut right = vec![-0.25; frames];
        instance
            .processor
            .process(&mut [&mut left, &mut right], &instance.values);
        assert!(left.iter().all(|&sample| sample == 0.125));
        assert!(right.iter().all(|&sample| sample == -0.25));
    }
    let state = instance.control.save_state().unwrap().unwrap();
    assert!(!state.is_empty());
    drop(instance);
    let restored = instantiate(&plugin, Some(&state), 48_000.0, 2, 1024).unwrap();
    assert_eq!(restored.values[switch], 1.0);
    drop(restored);

    let restored = instantiate_with_params(
        &plugin,
        Some(&state),
        &BTreeMap::from([(key, 0.0)]),
        48_000.0,
        1,
        1024,
    )
    .unwrap();
    assert_eq!(restored.values[switch], 0.0);

    // The control can be retired while the callback still has the old processor.
    let mut processor = restored.processor;
    drop(restored.control);
    clap::collect_retired();
    std::thread::spawn(move || {
        let mut mono = [0.125; 64];
        processor.process(&mut [&mut mono], &restored.values);
        assert_eq!(mono, [0.125; 64]);
    })
    .join()
    .unwrap();
    clap::collect_retired();
}

#[test]
fn mono_plugin_reports_and_applies_fixed_delay() {
    let Some(plugin) = plugin("d_latency.clap") else {
        return;
    };
    let mut instance = instantiate(&plugin, None, 48_000.0, 2, 1024).unwrap();
    let delay = instance.processor.latency();
    assert_eq!(delay, 48_000);
    let mut left = vec![0.0; delay + 480];
    let mut right = left.clone();
    left[0] = 0.5;
    right[0] = -0.25;
    for (left, right) in left.chunks_mut(480).zip(right.chunks_mut(480)) {
        instance
            .processor
            .process(&mut [left, right], &instance.values);
    }
    assert_eq!(left, right);
    let impulses: Vec<_> = left
        .into_iter()
        .enumerate()
        .filter(|&(_, sample)| sample != 0.0)
        .collect();
    assert_eq!(impulses, [(delay, 0.125)]);
}
