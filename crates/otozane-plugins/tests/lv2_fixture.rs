//! Integration tests for native LV2 hosting using a self-contained C fixture.

use otozane_core::config::{EffectConfig, PluginFormat};
use otozane_core::engine::{self, External};
use otozane_plugins::{instantiate_with_params, lv2};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const TEST_LV2_C: &str = r#"
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef void* LV2_Handle;
typedef uint32_t LV2_URID;

typedef struct {
    const char* URI;
    void* data;
} LV2_Feature;

typedef struct {
    void* handle;
    LV2_URID (*map)(void* handle, const char* uri);
} LV2_URID_Map;

typedef int32_t (*LV2_State_Store_Function)(
    void* handle, uint32_t key, const void* value, size_t size, uint32_t type, uint32_t flags);
typedef const void* (*LV2_State_Retrieve_Function)(
    void* handle, uint32_t key, size_t* size, uint32_t* type, uint32_t* flags);

typedef struct {
    int32_t (*save)(void* instance, LV2_State_Store_Function store, void* handle, uint32_t flags, const LV2_Feature* const* features);
    int32_t (*restore)(void* instance, LV2_State_Retrieve_Function retrieve, void* handle, uint32_t flags, const LV2_Feature* const* features);
} LV2_State_Interface;

typedef struct _LV2_Descriptor {
    const char* URI;
    LV2_Handle (*instantiate)(const struct _LV2_Descriptor* descriptor, double sample_rate, const char* bundle_path, const LV2_Feature* const* features);
    void (*connect_port)(LV2_Handle instance, uint32_t port, void* data_location);
    void (*activate)(LV2_Handle instance);
    void (*run)(LV2_Handle instance, uint32_t sample_count);
    void (*deactivate)(LV2_Handle instance);
    void (*cleanup)(LV2_Handle instance);
    const void* (*extension_data)(const char* uri);
} LV2_Descriptor;

#define DELAY_FRAMES 64

typedef struct {
    const float* in;
    float* out;
    const float* gain;
    const float* latch;
    float* latency;
    float ring[DELAY_FRAMES];
    uint32_t pos;
    float trim;
    LV2_URID_Map* map;
    LV2_URID trim_key;
    LV2_URID float_type;
} TestGain;

static LV2_Handle instantiate(
    const LV2_Descriptor* descriptor,
    double sample_rate,
    const char* bundle_path,
    const LV2_Feature* const* features)
{
    (void)descriptor;
    (void)sample_rate;
    (void)bundle_path;
    LV2_URID_Map* map = NULL;
    if (features) {
        for (int i = 0; features[i]; ++i) {
            if (strcmp(features[i]->URI, "http://lv2plug.in/ns/ext/urid#map") == 0) {
                map = (LV2_URID_Map*)features[i]->data;
            }
        }
    }
    if (!map) return NULL;
    TestGain* self = (TestGain*)calloc(1, sizeof(TestGain));
    if (!self) return NULL;
    self->trim = 1.0f;
    self->map = map;
    self->trim_key = map->map(map->handle, "http://example.org/otozane-test-gain#trim");
    self->float_type = map->map(map->handle, "http://lv2plug.in/ns/ext/atom#Float");
    return self;
}

static void connect_port(LV2_Handle instance, uint32_t port, void* data) {
    TestGain* self = (TestGain*)instance;
    switch (port) {
        case 0: self->in = (const float*)data; break;
        case 1: self->out = (float*)data; break;
        case 2: self->gain = (const float*)data; break;
        case 3: self->latch = (const float*)data; break;
        case 4: self->latency = (float*)data; break;
        default: break;
    }
}

static void activate(LV2_Handle instance) {
    TestGain* self = (TestGain*)instance;
    memset(self->ring, 0, sizeof(self->ring));
    self->pos = 0;
}

static void run(LV2_Handle instance, uint32_t sample_count) {
    TestGain* self = (TestGain*)instance;
    if (self->latency) {
        *self->latency = (float)DELAY_FRAMES;
    }
    float gain = self->gain ? *self->gain : 1.0f;
    if (self->latch && *self->latch >= 0.5f) {
        self->trim = gain;
    }
    float total = gain * self->trim;
    for (uint32_t i = 0; i < sample_count; ++i) {
        float delayed = self->ring[self->pos];
        self->ring[self->pos] = self->in[i];
        self->pos = (self->pos + 1) % DELAY_FRAMES;
        self->out[i] = delayed * total;
    }
}

static void deactivate(LV2_Handle instance) {
    (void)instance;
}

static void cleanup(LV2_Handle instance) {
    free(instance);
}

static int32_t state_save(
    LV2_Handle instance,
    LV2_State_Store_Function store,
    void* handle,
    uint32_t flags,
    const LV2_Feature* const* features)
{
    (void)flags;
    (void)features;
    TestGain* self = (TestGain*)instance;
    // Exercise stored LV2_URID_Map* after instantiate() has returned (verifies heap-pinned URID struct).
    (void)self->map->map(self->map->handle, "http://example.org/otozane-test-gain#saved");
    return store(handle, self->trim_key, &self->trim, sizeof(float), self->float_type, 1 | 2);
}

static int32_t state_restore(
    LV2_Handle instance,
    LV2_State_Retrieve_Function retrieve,
    void* handle,
    uint32_t flags,
    const LV2_Feature* const* features)
{
    (void)flags;
    (void)features;
    TestGain* self = (TestGain*)instance;
    size_t size = 0;
    uint32_t type = 0;
    uint32_t val_flags = 0;
    const void* data = retrieve(handle, self->trim_key, &size, &type, &val_flags);
    if (data && size == sizeof(float) && type == self->float_type) {
        memcpy(&self->trim, data, sizeof(float));
    }
    return 0;
}

static const LV2_State_Interface state_interface = {
    state_save,
    state_restore
};

static const void* extension_data(const char* uri) {
    if (strcmp(uri, "http://lv2plug.in/ns/ext/state#interface") == 0) {
        return &state_interface;
    }
    return NULL;
}

static const LV2_Descriptor descriptor = {
    "http://example.org/otozane-test-gain",
    instantiate,
    connect_port,
    activate,
    run,
    deactivate,
    cleanup,
    extension_data
};

__attribute__((visibility("default")))
const LV2_Descriptor* lv2_descriptor(uint32_t index) {
    return index == 0 ? &descriptor : NULL;
}
"#;

fn compile_test_bundle(root: &Path) -> PathBuf {
    let bundle = root.join("test_gain.lv2");
    std::fs::create_dir_all(&bundle).unwrap();
    let src = root.join("test_gain.c");
    std::fs::write(&src, TEST_LV2_C).unwrap();

    let lib_name = if cfg!(target_os = "macos") {
        "test_gain.dylib"
    } else {
        "test_gain.so"
    };
    let lib_path = bundle.join(lib_name);

    let compiler = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let mut cmd = Command::new(&compiler);
    if cfg!(target_os = "macos") {
        cmd.arg("-dynamiclib");
    } else {
        cmd.args(["-shared", "-fPIC"]);
    }
    let status = cmd
        .arg(&src)
        .arg("-o")
        .arg(&lib_path)
        .status()
        .expect("C compiler must be available to compile LV2 fixture");
    assert!(status.success(), "C compiler failed with {status}");

    let manifest = format!(
        r#"
@prefix lv2:  <http://lv2plug.in/ns/lv2core#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .

<http://example.org/otozane-test-gain>
    a lv2:Plugin , lv2:AmplifierPlugin ;
    lv2:binary <{lib_name}> ;
    rdfs:seeAlso <test_gain.ttl> .
"#
    );
    let plugin_ttl = r#"
@prefix lv2:   <http://lv2plug.in/ns/lv2core#> .
@prefix doap:  <http://usefulinc.com/ns/doap#> .
@prefix foaf:  <http://xmlns.com/foaf/0.1/> .
@prefix urid:  <http://lv2plug.in/ns/ext/urid#> .
@prefix state: <http://lv2plug.in/ns/ext/state#> .

<http://example.org/otozane-test-gain>
    doap:name "Otozane Test LV2 Gain" ;
    doap:maintainer [ foaf:name "Otozane" ] ;
    lv2:requiredFeature urid:map , lv2:hardRTCapable ;
    lv2:extensionData state:interface ;
    lv2:port [
        a lv2:AudioPort , lv2:InputPort ;
        lv2:index 0 ;
        lv2:symbol "in" ;
        lv2:name "Input" ;
    ] , [
        a lv2:AudioPort , lv2:OutputPort ;
        lv2:index 1 ;
        lv2:symbol "out" ;
        lv2:name "Output" ;
    ] , [
        a lv2:ControlPort , lv2:InputPort ;
        lv2:index 2 ;
        lv2:symbol "gain" ;
        lv2:name "Gain" ;
        lv2:default 1.0 ;
        lv2:minimum 0.0 ;
        lv2:maximum 2.0 ;
    ] , [
        a lv2:ControlPort , lv2:InputPort ;
        lv2:index 3 ;
        lv2:symbol "latch" ;
        lv2:name "Latch Trim" ;
        lv2:default 0.0 ;
        lv2:minimum 0.0 ;
        lv2:maximum 1.0 ;
        lv2:portProperty lv2:toggled ;
    ] , [
        a lv2:ControlPort , lv2:OutputPort ;
        lv2:index 4 ;
        lv2:symbol "latency" ;
        lv2:name "Latency" ;
        lv2:portProperty lv2:reportsLatency ;
    ] .
"#;
    std::fs::write(bundle.join("manifest.ttl"), manifest).unwrap();
    std::fs::write(bundle.join("test_gain.ttl"), plugin_ttl).unwrap();
    bundle
}

#[test]
fn lv2_discovery_dsp_latency_bypass_and_state_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let bundle = compile_test_bundle(dir.path());

    let scanned = lv2::scan(&bundle).unwrap();
    assert_eq!(scanned.len(), 1);
    let plugin = &scanned[0].plugin;
    assert_eq!(plugin.format, PluginFormat::Lv2);
    assert_eq!(plugin.uid, "http://example.org/otozane-test-gain");
    assert_eq!(plugin.name, "Otozane Test LV2 Gain");
    assert_eq!(plugin.vendor, "Otozane");

    // Instantiate and verify reported latency (64 frames) + stereo & mono across block sizes.
    for channels in [1usize, 2] {
        let mut inst =
            instantiate_with_params(plugin, None, &BTreeMap::new(), 48_000.0, channels, 1024)
                .unwrap();
        assert_eq!(inst.processor.latency(), 64);
        assert_eq!(inst.params.len(), 2);
        assert_eq!(inst.params[0].key, "gain");
        assert_eq!(inst.params[1].key, "latch");

        // Feed impulse at frame 0 across mixed block sizes (1, 63, 64, 480).
        let mut total_out = Vec::new();
        let mut frame_cursor = 0usize;
        for block in [1usize, 63, 64, 480] {
            let mut ch_bufs = vec![vec![0.0f32; block]; channels];
            if frame_cursor == 0 {
                for ch in &mut ch_bufs {
                    ch[0] = 1.0;
                }
            }
            let mut refs: Vec<&mut [f32]> = ch_bufs.iter_mut().map(Vec::as_mut_slice).collect();
            // gain = 0.5 -> norm 0.25, latch = 0.0
            inst.processor.process(&mut refs, &[0.25, 0.0]);
            total_out.extend_from_slice(&ch_bufs[0]);
            frame_cursor += block;
        }
        // Impulse should appear at frame 64 with amplitude 0.5.
        for (idx, &sample) in total_out.iter().enumerate() {
            let expected = if idx == 64 { 0.5 } else { 0.0 };
            assert!(
                (sample - expected).abs() < 1e-5,
                "ch={channels} frame {idx}: got {sample}, expected {expected}"
            );
        }
    }

    // Verify opaque state save/restore + explicit parameter override.
    let mut inst =
        instantiate_with_params(plugin, None, &BTreeMap::new(), 48_000.0, 1, 1024).unwrap();
    let mut buf = [0.0f32; 64];
    inst.processor.process(&mut [&mut buf], &[0.25, 1.0]); // latch=1 captures trim=0.5
    let saved = inst.control.save_state().unwrap().unwrap();
    assert!(!saved.is_empty());

    let mut overrides = BTreeMap::new();
    overrides.insert("gain".into(), 0.5); // plain gain = 1.0, while restored trim = 0.5
    let mut restored =
        instantiate_with_params(plugin, Some(&saved), &overrides, 48_000.0, 1, 1024).unwrap();
    let mut impulse = vec![0.0f32; 128];
    impulse[0] = 1.0;
    restored
        .processor
        .process(&mut [&mut impulse], &restored.values);
    assert!(
        (impulse[64] - 0.5).abs() < 1e-5,
        "expected restored trim 0.5 * gain 1.0 = 0.5, got {}",
        impulse[64]
    );

    // Verify latency-aligned dry bypass through Engine.
    let (mut ctl, mut engine) = engine::new(48_000.0, 1);
    let mut slot_cfg = EffectConfig::new_plugin(1, plugin.clone());
    slot_cfg.enabled = false;
    let mut factory = |cfg: &EffectConfig| {
        let p = cfg.plugin.as_ref().ok_or("missing plugin")?;
        let inst = instantiate_with_params(p, None, &cfg.params, 48_000.0, 1, 1024)?;
        Ok(External {
            processor: inst.processor,
            params: inst.params,
            values: inst.values,
        })
    };
    ctl.set_chain(&[slot_cfg], &mut factory).unwrap();
    assert!(ctl.effect_error(1).is_none());

    let mut audio = vec![0.0f32; 256];
    audio[0] = 1.0;
    engine.process_interleaved(&mut audio, 1);
    // Bypassed slot with 64-frame latency delays dry impulse to frame 64.
    assert!(
        (audio[64] - 1.0).abs() < 1e-5,
        "expected dry impulse at frame 64, got {}",
        audio[64]
    );
}
