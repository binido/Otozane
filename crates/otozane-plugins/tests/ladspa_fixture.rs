//! Integration tests for native LADSPA hosting using both a self-contained C
//! fixture and pinned DISTRHO DPF LADSPA fixtures (`d_parameters-ladspa`,
//! `d_latency-ladspa`).

use otozane_core::config::{EffectConfig, PluginFormat, PluginRef, Profile};
use otozane_core::effects::EffectKind;
use otozane_core::engine::{self, External};
use otozane_plugins::{instantiate, instantiate_with_params, ladspa};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

const TEST_LADSPA_C: &str = r#"
#include <math.h>
#include <stdlib.h>
#include <string.h>

typedef float LADSPA_Data;
typedef int LADSPA_Properties;
typedef int LADSPA_PortDescriptor;
typedef int LADSPA_PortRangeHintDescriptor;
typedef void* LADSPA_Handle;

#define LADSPA_PORT_INPUT   0x1
#define LADSPA_PORT_OUTPUT  0x2
#define LADSPA_PORT_CONTROL 0x4
#define LADSPA_PORT_AUDIO   0x8

#define LADSPA_HINT_BOUNDED_BELOW   0x1
#define LADSPA_HINT_BOUNDED_ABOVE   0x2
#define LADSPA_HINT_TOGGLED         0x4
#define LADSPA_HINT_SAMPLE_RATE     0x8
#define LADSPA_HINT_LOGARITHMIC     0x10
#define LADSPA_HINT_INTEGER         0x20
#define LADSPA_HINT_DEFAULT_MINIMUM 0x40
#define LADSPA_HINT_DEFAULT_MIDDLE  0xC0
#define LADSPA_HINT_DEFAULT_0       0x200
#define LADSPA_HINT_DEFAULT_1       0x240

typedef struct {
    LADSPA_PortRangeHintDescriptor HintDescriptor;
    LADSPA_Data LowerBound;
    LADSPA_Data UpperBound;
} LADSPA_PortRangeHint;

typedef struct _LADSPA_Descriptor {
    unsigned long UniqueID;
    const char* Label;
    LADSPA_Properties Properties;
    const char* Name;
    const char* Maker;
    const char* Copyright;
    unsigned long PortCount;
    const LADSPA_PortDescriptor* PortDescriptors;
    const char* const* PortNames;
    const LADSPA_PortRangeHint* PortRangeHints;
    void* ImplementationData;
    LADSPA_Handle (*instantiate)(const struct _LADSPA_Descriptor*, unsigned long);
    void (*connect_port)(LADSPA_Handle, unsigned long, LADSPA_Data*);
    void (*activate)(LADSPA_Handle);
    void (*run)(LADSPA_Handle, unsigned long);
    void (*run_adding)(LADSPA_Handle, unsigned long);
    void (*set_run_adding_gain)(LADSPA_Handle, LADSPA_Data);
    void (*deactivate)(LADSPA_Handle);
    void (*cleanup)(LADSPA_Handle);
} LADSPA_Descriptor;

/* ---- Descriptor 0: Mono Delay + Gain + Toggle + Int + Log/SR + Latency + Peak ---- */
#define DELAY_FRAMES 64

typedef struct {
    const float* in;
    float* out;
    const float* gain;
    const float* invert;
    const float* mode;
    const float* cutoff;
    float* latency;
    float* peak;
    float ring[DELAY_FRAMES];
    unsigned long pos;
} MonoDelayGain;

static LADSPA_Handle mono_inst(const LADSPA_Descriptor* d, unsigned long sr) {
    (void)d; (void)sr;
    return calloc(1, sizeof(MonoDelayGain));
}

static void mono_connect(LADSPA_Handle h, unsigned long port, LADSPA_Data* data) {
    MonoDelayGain* s = (MonoDelayGain*)h;
    switch (port) {
        case 0: s->in = data; break;
        case 1: s->out = data; break;
        case 2: s->gain = data; break;
        case 3: s->invert = data; break;
        case 4: s->mode = data; break;
        case 5: s->cutoff = data; break;
        case 6: s->latency = data; break;
        case 7: s->peak = data; break;
        default: break;
    }
}

static void mono_activate(LADSPA_Handle h) {
    MonoDelayGain* s = (MonoDelayGain*)h;
    memset(s->ring, 0, sizeof(s->ring));
    s->pos = 0;
}

static void mono_run(LADSPA_Handle h, unsigned long n) {
    MonoDelayGain* s = (MonoDelayGain*)h;
    if (s->latency) *s->latency = (float)DELAY_FRAMES;
    float gain = s->gain ? *s->gain : 1.0f;
    float sign = (s->invert && *s->invert > 0.0f) ? -1.0f : 1.0f;
    float max_abs = 0.0f;
    for (unsigned long i = 0; i < n; ++i) {
        float delayed = s->ring[s->pos];
        s->ring[s->pos] = s->in[i];
        s->pos = (s->pos + 1) % DELAY_FRAMES;
        float y = delayed * gain * sign;
        s->out[i] = y;
        float a = fabsf(y);
        if (a > max_abs) max_abs = a;
    }
    if (s->peak) *s->peak = max_abs;
}

static void mono_deactivate(LADSPA_Handle h) { (void)h; }
static void mono_cleanup(LADSPA_Handle h) { free(h); }

static const LADSPA_PortDescriptor mono_ports[8] = {
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_CONTROL,
};
static const char* const mono_names[8] = {
    "Input", "Output", "Gain", "Invert", "Mode", "Cutoff (Hz)", "latency", "Peak"
};
static const LADSPA_PortRangeHint mono_hints[8] = {
    { 0, 0.0f, 1.0f },
    { 0, 0.0f, 1.0f },
    { LADSPA_HINT_BOUNDED_BELOW | LADSPA_HINT_BOUNDED_ABOVE | LADSPA_HINT_DEFAULT_1, 0.0f, 2.0f },
    { LADSPA_HINT_TOGGLED | LADSPA_HINT_DEFAULT_0, 0.0f, 1.0f },
    { LADSPA_HINT_BOUNDED_BELOW | LADSPA_HINT_BOUNDED_ABOVE | LADSPA_HINT_INTEGER | LADSPA_HINT_DEFAULT_MINIMUM, -0.1f, 3.1f },
    { LADSPA_HINT_BOUNDED_BELOW | LADSPA_HINT_BOUNDED_ABOVE | LADSPA_HINT_SAMPLE_RATE | LADSPA_HINT_LOGARITHMIC | LADSPA_HINT_DEFAULT_MIDDLE, 0.001f, 0.5f },
    { LADSPA_HINT_INTEGER, 0.0f, 48000.0f },
    { 0, 0.0f, 1.0f },
};
static const LADSPA_Descriptor mono_desc = {
    44100, "mono_delay_gain", 0x4 | 0x2, "Otozane Test Mono Delay Gain", "Otozane", "MIT",
    8, mono_ports, mono_names, mono_hints, NULL,
    mono_inst, mono_connect, mono_activate, mono_run, NULL, NULL, mono_deactivate, mono_cleanup
};

/* ---- Descriptor 1: Stereo independent gain (2 in, 2 out) ---- */
typedef struct {
    const float* in_l;
    const float* in_r;
    float* out_l;
    float* out_r;
    const float* gain_l;
    const float* gain_r;
} StereoGain;

static LADSPA_Handle stereo_inst(const LADSPA_Descriptor* d, unsigned long sr) {
    (void)d; (void)sr;
    return calloc(1, sizeof(StereoGain));
}
static void stereo_connect(LADSPA_Handle h, unsigned long port, LADSPA_Data* data) {
    StereoGain* s = (StereoGain*)h;
    switch (port) {
        case 0: s->in_l = data; break;
        case 1: s->in_r = data; break;
        case 2: s->out_l = data; break;
        case 3: s->out_r = data; break;
        case 4: s->gain_l = data; break;
        case 5: s->gain_r = data; break;
        default: break;
    }
}
static void stereo_run(LADSPA_Handle h, unsigned long n) {
    StereoGain* s = (StereoGain*)h;
    float gl = s->gain_l ? *s->gain_l : 1.0f;
    float gr = s->gain_r ? *s->gain_r : 1.0f;
    for (unsigned long i = 0; i < n; ++i) {
        s->out_l[i] = s->in_l[i] * gl;
        s->out_r[i] = s->in_r[i] * gr;
    }
}
static void stereo_cleanup(LADSPA_Handle h) { free(h); }

static const LADSPA_PortDescriptor stereo_ports[6] = {
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
    LADSPA_PORT_INPUT | LADSPA_PORT_CONTROL,
};
static const char* const stereo_names[6] = {
    "In L", "In R", "Out L", "Out R", "Gain L", "Gain R"
};
static const LADSPA_PortRangeHint stereo_hints[6] = {
    { 0, 0.0f, 1.0f },
    { 0, 0.0f, 1.0f },
    { 0, 0.0f, 1.0f },
    { 0, 0.0f, 1.0f },
    { LADSPA_HINT_BOUNDED_BELOW | LADSPA_HINT_BOUNDED_ABOVE | LADSPA_HINT_DEFAULT_1, 0.0f, 2.0f },
    { LADSPA_HINT_BOUNDED_BELOW | LADSPA_HINT_BOUNDED_ABOVE | LADSPA_HINT_DEFAULT_1, 0.0f, 2.0f },
};
static const LADSPA_Descriptor stereo_desc = {
    44101, "stereo_gain", 0x4, "Otozane Test Stereo Gain", "Otozane", "MIT",
    6, stereo_ports, stereo_names, stereo_hints, NULL,
    stereo_inst, stereo_connect, NULL, stereo_run, NULL, NULL, NULL, stereo_cleanup
};

/* ---- Descriptor 2: Generator (0 audio in, 1 audio out) -> must be excluded ---- */
static const LADSPA_PortDescriptor gen_ports[1] = { LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO };
static const char* const gen_names[1] = { "Output" };
static const LADSPA_PortRangeHint gen_hints[1] = { { 0, 0.0f, 1.0f } };
static const LADSPA_Descriptor gen_desc = {
    44102, "generator", 0x4, "Otozane Test Generator", "Otozane", "MIT",
    1, gen_ports, gen_names, gen_hints, NULL,
    stereo_inst, stereo_connect, NULL, stereo_run, NULL, NULL, NULL, stereo_cleanup
};

/* ---- Descriptor 3: Excess latency (> 48,000 frames) -> rejected on instantiate ---- */
typedef struct {
    const float* in;
    float* out;
    float* latency;
} ExcessLatency;

static LADSPA_Handle excess_inst(const LADSPA_Descriptor* d, unsigned long sr) {
    (void)d; (void)sr;
    return calloc(1, sizeof(ExcessLatency));
}
static void excess_connect(LADSPA_Handle h, unsigned long port, LADSPA_Data* data) {
    ExcessLatency* s = (ExcessLatency*)h;
    if (port == 0) s->in = data;
    else if (port == 1) s->out = data;
    else if (port == 2) s->latency = data;
}
static void excess_run(LADSPA_Handle h, unsigned long n) {
    ExcessLatency* s = (ExcessLatency*)h;
    if (s->latency) *s->latency = 60000.0f;
    for (unsigned long i = 0; i < n; ++i) s->out[i] = s->in[i];
}
static void excess_cleanup(LADSPA_Handle h) { free(h); }

static const LADSPA_PortDescriptor excess_ports[3] = {
    LADSPA_PORT_INPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_AUDIO,
    LADSPA_PORT_OUTPUT | LADSPA_PORT_CONTROL,
};
static const char* const excess_names[3] = { "In", "Out", "_latency" };
static const LADSPA_PortRangeHint excess_hints[3] = {
    { 0, 0.0f, 1.0f }, { 0, 0.0f, 1.0f }, { 0, 0.0f, 1.0f }
};
static const LADSPA_Descriptor excess_desc = {
    44103, "excess_latency", 0x4, "Otozane Test Excess Latency", "Otozane", "MIT",
    3, excess_ports, excess_names, excess_hints, NULL,
    excess_inst, excess_connect, NULL, excess_run, NULL, NULL, NULL, excess_cleanup
};

__attribute__((visibility("default")))
const LADSPA_Descriptor* ladspa_descriptor(unsigned long index) {
    switch (index) {
        case 0: return &mono_desc;
        case 1: return &stereo_desc;
        case 2: return &gen_desc;
        case 3: return &excess_desc;
        default: return NULL;
    }
}
"#;

const SURROUND_LADSPA_C: &str = r#"
#include <stdlib.h>

typedef float LADSPA_Data;
typedef int LADSPA_Properties;
typedef int LADSPA_PortDescriptor;
typedef int LADSPA_PortRangeHintDescriptor;
typedef void* LADSPA_Handle;

typedef struct {
    LADSPA_PortRangeHintDescriptor HintDescriptor;
    LADSPA_Data LowerBound;
    LADSPA_Data UpperBound;
} LADSPA_PortRangeHint;

typedef struct _LADSPA_Descriptor {
    unsigned long UniqueID;
    const char* Label;
    LADSPA_Properties Properties;
    const char* Name;
    const char* Maker;
    const char* Copyright;
    unsigned long PortCount;
    const LADSPA_PortDescriptor* PortDescriptors;
    const char* const* PortNames;
    const LADSPA_PortRangeHint* PortRangeHints;
    void* ImplementationData;
    LADSPA_Handle (*instantiate)(const struct _LADSPA_Descriptor*, unsigned long);
    void (*connect_port)(LADSPA_Handle, unsigned long, LADSPA_Data*);
    void (*activate)(LADSPA_Handle);
    void (*run)(LADSPA_Handle, unsigned long);
    void (*run_adding)(LADSPA_Handle, unsigned long);
    void (*set_run_adding_gain)(LADSPA_Handle, LADSPA_Data);
    void (*deactivate)(LADSPA_Handle);
    void (*cleanup)(LADSPA_Handle);
} LADSPA_Descriptor;

static LADSPA_Handle inst(const LADSPA_Descriptor* d, unsigned long r) { (void)d; (void)r; return calloc(1, 8); }
static void cp(LADSPA_Handle h, unsigned long p, LADSPA_Data* d) { (void)h; (void)p; (void)d; }
static void rn(LADSPA_Handle h, unsigned long n) { (void)h; (void)n; }
static void cl(LADSPA_Handle h) { free(h); }

static const LADSPA_PortDescriptor ports[8] = {
    0x1|0x8, 0x1|0x8, 0x1|0x8, 0x1|0x8,
    0x2|0x8, 0x2|0x8, 0x2|0x8, 0x2|0x8
};
static const char* const names[8] = { "I0", "I1", "I2", "I3", "O0", "O1", "O2", "O3" };
static const LADSPA_PortRangeHint hints[8] = {
    {0,0,1},{0,0,1},{0,0,1},{0,0,1},{0,0,1},{0,0,1},{0,0,1},{0,0,1}
};
static const LADSPA_Descriptor desc = {
    44199, "surround", 0x4, "Quad Surround", "Otozane", "MIT",
    8, ports, names, hints, NULL,
    inst, cp, NULL, rn, NULL, NULL, NULL, cl
};

__attribute__((visibility("default")))
const LADSPA_Descriptor* ladspa_descriptor(unsigned long index) {
    return index == 0 ? &desc : NULL;
}
"#;

const NO_SYMBOL_C: &str = "int not_a_ladspa_plugin(void) { return 1; }\n";

fn compile_lib(dir: &Path, name: &str, src: &str, arch: Option<&str>) -> PathBuf {
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let c_path = dir.join(format!("{name}.c"));
    let lib_path = dir.join(format!("{name}.{ext}"));
    std::fs::write(&c_path, src).unwrap();

    let compiler = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let mut cmd = Command::new(&compiler);
    if cfg!(target_os = "macos") {
        cmd.arg("-dynamiclib");
        if let Some(arch) = arch {
            cmd.args(["-arch", arch]);
        }
    } else {
        cmd.args(["-shared", "-fPIC"]);
    }
    let status = cmd
        .arg(&c_path)
        .arg("-o")
        .arg(&lib_path)
        .status()
        .expect("C compiler must be available to compile LADSPA fixture");
    assert!(status.success(), "C compiler failed for {name}: {status}");
    lib_path
}

fn dpf_fixture(stem: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("OTOZANE_TEST_LADSPA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../third_party/dpf-test/bin")
        });
    let ext = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    let path = dir.join(format!("{stem}-ladspa.{ext}"));
    if !path.exists() {
        assert!(
            std::env::var_os("OTOZANE_REQUIRE_TEST_FIXTURES").is_none(),
            "missing LADSPA fixture {}; run scripts/build-test-vst3.sh",
            path.display()
        );
        eprintln!("skipped: {}", path.display());
        return None;
    }
    Some(path)
}

#[test]
fn ladspa_discovery_controls_latency_bypass_and_profile_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let lib = compile_lib(dir.path(), "test_suite", TEST_LADSPA_C, None);

    let scanned = ladspa::scan(&lib).unwrap();
    assert_eq!(scanned.len(), 3, "scanned: {scanned:?}");
    let uids: Vec<&str> = scanned.iter().map(|i| i.plugin.uid.as_str()).collect();
    assert_eq!(uids, ["44100", "44101", "44103"]);
    assert!(
        scanned
            .iter()
            .all(|i| i.plugin.format == PluginFormat::Ladspa)
    );

    let mono_plugin = &scanned[0].plugin;
    let stereo_plugin = &scanned[1].plugin;
    let excess_plugin = &scanned[2].plugin;

    // 1. Mono delay+gain plugin on both mono and stereo chains across varied block sizes.
    for channels in [1usize, 2] {
        let mut inst = instantiate_with_params(
            mono_plugin,
            None,
            &BTreeMap::new(),
            48_000.0,
            channels,
            1024,
        )
        .unwrap();
        assert_eq!(inst.processor.latency(), 64);

        // Read-only control outputs (latency, Peak) must be excluded; keys are decimal port indices.
        let keys: Vec<&str> = inst.params.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["2", "3", "4", "5"]);
        assert_eq!(inst.control.value_text(0, 0.5), "1.00");
        assert_eq!(inst.control.value_text(1, 0.0), "Off");
        assert_eq!(inst.control.value_text(1, 1.0), "On");
        assert_eq!(inst.control.value_text(2, 1.0), "3");
        assert!(inst.params[3].log);

        // Feed an impulse at frame 0 across 1, 17, 46, 64, 480, 1024-frame blocks.
        let mut out_l = Vec::new();
        let mut out_r = Vec::new();
        let mut cursor = 0usize;
        for block in [1usize, 17, 46, 64, 480, 1024] {
            let mut ch_bufs = vec![vec![0.0f32; block]; channels];
            if cursor == 0 {
                if channels == 1 {
                    ch_bufs[0][0] = 1.0;
                } else {
                    // Stereo input averages to (0.75 + 0.25) / 2 = 0.5 into the mono plugin.
                    ch_bufs[0][0] = 0.75;
                    ch_bufs[1][0] = 0.25;
                }
            }
            let mut refs: Vec<&mut [f32]> = ch_bufs.iter_mut().map(Vec::as_mut_slice).collect();
            // gain = 0.5 (norm 0.25), invert = On (norm 1.0) -> -0.5 * input
            inst.processor.process(&mut refs, &[0.25, 1.0, 0.0, 0.5]);
            out_l.extend_from_slice(&ch_bufs[0]);
            if channels == 2 {
                out_r.extend_from_slice(&ch_bufs[1]);
            }
            cursor += block;
        }
        let expected_amp = if channels == 1 { -0.5 } else { -0.25 };
        for (idx, &sample) in out_l.iter().enumerate() {
            let expected = if idx == 64 { expected_amp } else { 0.0 };
            assert!(
                (sample - expected).abs() < 1e-5,
                "ch={channels} frame {idx}: got {sample}, expected {expected}"
            );
        }
        if channels == 2 {
            assert_eq!(out_l, out_r, "mono plugin output must duplicate to stereo");
        }
    }

    // 2. Stereo plugin channel mapping: stereo host keeps L/R distinct, mono host duplicates in and averages out.
    let mut stereo_inst = instantiate(stereo_plugin, None, 48_000.0, 2, 1024).unwrap();
    assert_eq!(stereo_inst.processor.latency(), 0);
    let mut left = vec![0.4f32; 64];
    let mut right = vec![-0.2f32; 64];
    // gain_l = 0.5 (norm 0.25), gain_r = 1.5 (norm 0.75)
    stereo_inst
        .processor
        .process(&mut [&mut left, &mut right], &[0.25, 0.75]);
    assert!(left.iter().all(|&s| (s - 0.2).abs() < 1e-5));
    assert!(right.iter().all(|&s| (s - -0.3).abs() < 1e-5));

    let mut mono_host_inst = instantiate(stereo_plugin, None, 48_000.0, 1, 1024).unwrap();
    let mut mono = vec![1.0f32; 64];
    // Mono 1.0 duplicated to L/R -> L=0.5, R=1.5 -> averaged output = 1.0.
    mono_host_inst
        .processor
        .process(&mut [&mut mono], &[0.25, 0.75]);
    assert!(mono.iter().all(|&s| (s - 1.0).abs() < 1e-5));

    // 3. Profile save/restore preserves parameter values and omits state (Ok(None)); non-empty state fails explicitly.
    let mut slot = EffectConfig::new_plugin(1, mono_plugin.clone());
    slot.params.insert("2".into(), 0.25); // gain = 0.5
    slot.params.insert("3".into(), 1.0); // invert = On
    let no_state = stereo_inst.control.save_state().unwrap();
    assert_eq!(no_state, None);
    slot.state = no_state.map(|bytes| otozane_plugins::encode_state(&bytes));
    let serialized = serde_json::to_string(&Profile { chain: vec![slot] }).unwrap();
    let reloaded: Profile = serde_json::from_str(&serialized).unwrap();
    let reloaded_slot = &reloaded.chain[0];
    let decoded_state = reloaded_slot
        .state
        .as_deref()
        .and_then(otozane_plugins::decode_state);
    let mut restored = instantiate_with_params(
        reloaded_slot.plugin.as_ref().unwrap(),
        decoded_state.as_deref(),
        &reloaded_slot.params,
        48_000.0,
        1,
        1024,
    )
    .unwrap();
    let mut impulse = vec![0.0f32; 128];
    impulse[0] = 1.0;
    restored
        .processor
        .process(&mut [&mut impulse], &restored.values);
    assert!((impulse[64] - -0.5).abs() < 1e-5, "got {}", impulse[64]);

    let state_err = instantiate_with_params(
        mono_plugin,
        Some(&[0xde, 0xad]),
        &BTreeMap::new(),
        48_000.0,
        1,
        1024,
    )
    .err()
    .unwrap();
    assert!(state_err.contains("opaque state"), "{state_err}");

    // 4. Latency-aligned dry bypass through Engine.
    let (mut ctl, mut eng) = engine::new(48_000.0, 1);
    let mut bypassed = EffectConfig::new_plugin(1, mono_plugin.clone());
    bypassed.enabled = false;
    let mut factory = |cfg: &EffectConfig| {
        let p = cfg.plugin.as_ref().ok_or("missing plugin")?;
        let inst = instantiate_with_params(p, None, &cfg.params, 48_000.0, 1, 1024)?;
        Ok(External {
            processor: inst.processor,
            params: inst.params,
            values: inst.values,
        })
    };
    ctl.set_chain(&[bypassed], &mut factory).unwrap();
    assert!(ctl.effect_error(1).is_none());
    let mut dry = vec![0.0f32; 256];
    dry[0] = 1.0;
    eng.process_interleaved(&mut dry, 1);
    assert!((dry[64] - 1.0).abs() < 1e-5, "got {}", dry[64]);

    // 5. Excess-latency plugin fails cleanly while a downstream effect keeps processing.
    let err = instantiate(excess_plugin, None, 48_000.0, 1, 1024)
        .err()
        .unwrap();
    assert!(err.contains("exceeding the 48000-frame limit"), "{err}");

    let failed_slot = EffectConfig::new_plugin(10, excess_plugin.clone());
    let mut downstream_gain = EffectConfig::new(11, EffectKind::Gain);
    downstream_gain.params.insert("gain".into(), -6.0);
    ctl.set_chain(&[failed_slot, downstream_gain], &mut factory)
        .unwrap();
    assert!(
        ctl.effect_error(10)
            .unwrap()
            .contains("exceeding the 48000-frame limit")
    );
    let mut block = vec![0.5f32; 512];
    eng.process_interleaved(&mut block, 1);
    // Settled tail should reflect the downstream -6 dB gain (~0.501 * 0.5 = 0.2506).
    let tail = block[511];
    assert!(
        (tail - 0.2506).abs() < 0.01,
        "downstream effect did not process after failed LADSPA slot: {tail}"
    );
}

#[test]
fn ladspa_rejects_malformed_wrong_arch_and_unsupported_layouts() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let non_utf8 = Path::new(OsStr::from_bytes(b"/tmp/invalid-\xff.so"));
    assert_eq!(
        ladspa::scan(non_utf8).unwrap_err(),
        "LADSPA plugin path is not valid UTF-8"
    );

    let dir = tempfile::tempdir().unwrap();

    // Missing symbol.
    let no_sym = compile_lib(dir.path(), "no_sym", NO_SYMBOL_C, None);
    assert!(
        ladspa::scan(&no_sym)
            .unwrap_err()
            .contains("missing ladspa_descriptor")
    );

    // Surround 4-in/4-out layout rejected.
    let surround = compile_lib(dir.path(), "surround", SURROUND_LADSPA_C, None);
    let err = ladspa::scan(&surround).unwrap_err();
    assert!(err.contains("unsupported audio layout"), "{err}");

    // Foreign OS binary rejected before dlopen on both scan and direct instantiate.
    let foreign_bytes: &[u8] = if cfg!(target_os = "macos") {
        b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x03\x00\x3e\x00"
    } else {
        b"\xcf\xfa\xed\xfe\x0c\x00\x00\x01\x00\x00\x00\x00\x06\x00\x00\x00\x00\x00\x00\x00"
    };
    let foreign = dir.path().join("foreign.so");
    std::fs::write(&foreign, foreign_bytes).unwrap();
    let scan_err = ladspa::scan(&foreign).unwrap_err();
    assert!(
        scan_err.contains("ELF") || scan_err.contains("Mach-O"),
        "{scan_err}"
    );
    let load_err = instantiate(
        &PluginRef {
            format: PluginFormat::Ladspa,
            path: foreign.to_string_lossy().into_owned(),
            uid: "1".into(),
            name: "Foreign".into(),
            vendor: String::new(),
        },
        None,
        48_000.0,
        1,
        1024,
    )
    .err()
    .unwrap();
    assert!(
        load_err.contains("ELF") || load_err.contains("Mach-O"),
        "{load_err}"
    );

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let intel = compile_lib(dir.path(), "intel", TEST_LADSPA_C, Some("x86_64"));
        let err = ladspa::scan(&intel).unwrap_err();
        assert!(err.contains("built for x86_64 only"), "{err}");
    }
}

#[test]
fn dpf_parameters_keeps_stereo_channels_and_restores_params() {
    let Some(path) = dpf_fixture("d_parameters") else {
        return;
    };
    let mut list = ladspa::scan(&path).unwrap();
    assert_eq!(list.len(), 1);
    let plugin = list.remove(0).plugin;
    assert_eq!(plugin.format, PluginFormat::Ladspa);
    assert!(plugin.uid.parse::<u64>().is_ok(), "uid={}", plugin.uid);

    let mut inst = instantiate(&plugin, None, 48_000.0, 2, 1024).unwrap();
    assert_eq!(inst.processor.latency(), 0);
    assert_eq!(inst.params.len(), 9);
    let switch = inst
        .params
        .iter()
        .position(|p| p.name == "top-left")
        .unwrap();
    let key = inst.params[switch].key.clone();
    assert_eq!(inst.values[switch], 0.0);
    inst.values[switch] = 1.0;

    for frames in [1, 64, 480, 1024, 17] {
        let mut left = vec![0.125f32; frames];
        let mut right = vec![-0.25f32; frames];
        inst.processor
            .process(&mut [&mut left, &mut right], &inst.values);
        assert!(left.iter().all(|&s| s == 0.125));
        assert!(right.iter().all(|&s| s == -0.25));
    }

    let restored = instantiate_with_params(
        &plugin,
        None,
        &BTreeMap::from([(key, 1.0)]),
        48_000.0,
        2,
        1024,
    )
    .unwrap();
    assert_eq!(restored.values[switch], 1.0);
}

#[test]
fn dpf_latency_reports_48000_frames_and_aligns_bypass() {
    let Some(path) = dpf_fixture("d_latency") else {
        return;
    };
    let mut list = ladspa::scan(&path).unwrap();
    assert_eq!(list.len(), 1);
    let plugin = list.remove(0).plugin;
    assert_eq!(plugin.format, PluginFormat::Ladspa);

    // Default Latency is 1.0 s = 48,000 frames (at the 1 s cap).
    let mut inst = instantiate(&plugin, None, 48_000.0, 2, 1024).unwrap();
    let delay = inst.processor.latency();
    assert_eq!(delay, 48_000);
    assert_eq!(inst.params.len(), 1);
    let latency_key = inst.params[0].key.clone();

    // Test 480-frame blocks (divides 48,000 cleanly) with stereo input averaged into mono DPF Latency.
    let mut left = vec![0.0f32; delay + 480];
    let mut right = left.clone();
    left[0] = 0.5;
    right[0] = -0.25;
    for (l, r) in left.chunks_mut(480).zip(right.chunks_mut(480)) {
        inst.processor.process(&mut [l, r], &inst.values);
    }
    assert_eq!(left, right);
    let impulses: Vec<_> = left
        .into_iter()
        .enumerate()
        .filter(|&(_, s)| s != 0.0)
        .collect();
    assert_eq!(impulses, [(delay, 0.125)]);

    // Test 1024-frame blocks with impulse placed at frame 128 per DPF's startup ring behavior.
    let mut inst_1024 = instantiate(&plugin, None, 48_000.0, 1, 1024).unwrap();
    let mut mono = vec![0.0f32; delay + 1024 * 2];
    mono[128] = 1.0;
    for chunk in mono.chunks_mut(1024) {
        inst_1024.processor.process(&mut [chunk], &inst_1024.values);
    }
    let impulses: Vec<_> = mono
        .into_iter()
        .enumerate()
        .filter(|&(_, s)| s != 0.0)
        .collect();
    assert_eq!(impulses, [(128 + delay, 1.0)]);

    // Verify latency-aligned dry bypass through Engine at 48,000 frames.
    let (mut ctl, mut eng) = engine::new(48_000.0, 1);
    let mut bypassed = EffectConfig::new_plugin(1, plugin.clone());
    bypassed.enabled = false;
    let mut factory = |cfg: &EffectConfig| {
        let p = cfg.plugin.as_ref().ok_or("missing plugin")?;
        let inst = instantiate_with_params(p, None, &cfg.params, 48_000.0, 1, 1024)?;
        Ok(External {
            processor: inst.processor,
            params: inst.params,
            values: inst.values,
        })
    };
    ctl.set_chain(&[bypassed], &mut factory).unwrap();
    assert!(ctl.effect_error(1).is_none());
    let mut dry = vec![0.0f32; delay + 480];
    dry[0] = 1.0;
    for chunk in dry.chunks_mut(480) {
        eng.process_interleaved(chunk, 1);
    }
    let dry_impulses: Vec<_> = dry
        .into_iter()
        .enumerate()
        .filter(|&(_, s)| s != 0.0)
        .collect();
    assert_eq!(dry_impulses, [(delay, 1.0)]);

    // Saved latency > 1.0 s (e.g. norm 0.4 -> 2.0 s = 96,000 frames) must be rejected.
    let err = instantiate_with_params(
        &plugin,
        None,
        &BTreeMap::from([(latency_key, 0.4)]),
        48_000.0,
        1,
        1024,
    )
    .err()
    .unwrap();
    assert!(err.contains("exceeding the 48000-frame limit"), "{err}");
}

const DUPLICATE_UID_MIXED_C: &str = r#"
#include <stdlib.h>

typedef float LADSPA_Data;
typedef int LADSPA_Properties;
typedef int LADSPA_PortDescriptor;
typedef int LADSPA_PortRangeHintDescriptor;
typedef void* LADSPA_Handle;

typedef struct {
    LADSPA_PortRangeHintDescriptor HintDescriptor;
    LADSPA_Data LowerBound;
    LADSPA_Data UpperBound;
} LADSPA_PortRangeHint;

typedef struct _LADSPA_Descriptor {
    unsigned long UniqueID;
    const char* Label;
    LADSPA_Properties Properties;
    const char* Name;
    const char* Maker;
    const char* Copyright;
    unsigned long PortCount;
    const LADSPA_PortDescriptor* PortDescriptors;
    const char* const* PortNames;
    const LADSPA_PortRangeHint* PortRangeHints;
    void* ImplementationData;
    LADSPA_Handle (*instantiate)(const struct _LADSPA_Descriptor*, unsigned long);
    void (*connect_port)(LADSPA_Handle, unsigned long, LADSPA_Data*);
    void (*activate)(LADSPA_Handle);
    void (*run)(LADSPA_Handle, unsigned long);
    void (*run_adding)(LADSPA_Handle, unsigned long);
    void (*set_run_adding_gain)(LADSPA_Handle, LADSPA_Data);
    void (*deactivate)(LADSPA_Handle);
    void (*cleanup)(LADSPA_Handle);
} LADSPA_Descriptor;

typedef struct { const float* in; float* out; } Pass;
static LADSPA_Handle inst(const LADSPA_Descriptor* d, unsigned long r) {
    (void)d; (void)r;
    return calloc(1, sizeof(Pass));
}
static void cp(LADSPA_Handle h, unsigned long p, LADSPA_Data* d) {
    Pass* s = (Pass*)h;
    if (p == 0) s->in = d;
    else if (p == 1) s->out = d;
}
static void rn(LADSPA_Handle h, unsigned long n) {
    Pass* s = (Pass*)h;
    if (!s->in || !s->out) return;
    for (unsigned long i = 0; i < n; ++i) s->out[i] = s->in[i];
}
static void cl(LADSPA_Handle h) { free(h); }

static const LADSPA_PortDescriptor fx_ports[2] = { 0x1 | 0x8, 0x2 | 0x8 };
static const char* const fx_names[2] = { "In", "Out" };
static const LADSPA_PortRangeHint fx_hints[2] = { {0,0,1}, {0,0,1} };

static const LADSPA_PortDescriptor gen_ports[1] = { 0x2 | 0x8 };
static const char* const gen_names[1] = { "Out" };
static const LADSPA_PortRangeHint gen_hints[1] = { {0,0,1} };

/* 50001: duplicated across two admitted audio effects */
static const LADSPA_Descriptor dup_fx_a = {
    50001, "dup_a", 4, "Dup FX A", "Otozane", "MIT",
    2, fx_ports, fx_names, fx_hints, NULL, inst, cp, NULL, rn, NULL, NULL, NULL, cl
};
static const LADSPA_Descriptor dup_fx_b = {
    50001, "dup_b", 4, "Dup FX B", "Otozane", "MIT",
    2, fx_ports, fx_names, fx_hints, NULL, inst, cp, NULL, rn, NULL, NULL, NULL, cl
};
/* 50002: duplicated across one admitted audio effect and one filtered-out generator */
static const LADSPA_Descriptor dup_mixed_fx = {
    50002, "dup_m_fx", 4, "Dup Mixed FX", "Otozane", "MIT",
    2, fx_ports, fx_names, fx_hints, NULL, inst, cp, NULL, rn, NULL, NULL, NULL, cl
};
static const LADSPA_Descriptor dup_mixed_gen = {
    50002, "dup_m_gen", 4, "Dup Mixed Gen", "Otozane", "MIT",
    1, gen_ports, gen_names, gen_hints, NULL, inst, cp, NULL, rn, NULL, NULL, NULL, cl
};
/* 50003: unique valid audio effect */
static const LADSPA_Descriptor unique_fx = {
    50003, "unique_fx", 4, "Unique FX", "Otozane", "MIT",
    2, fx_ports, fx_names, fx_hints, NULL, inst, cp, NULL, rn, NULL, NULL, NULL, cl
};

__attribute__((visibility("default")))
const LADSPA_Descriptor* ladspa_descriptor(unsigned long index) {
    switch (index) {
        case 0: return &dup_fx_a;
        case 1: return &dup_fx_b;
        case 2: return &dup_mixed_fx;
        case 3: return &dup_mixed_gen;
        case 4: return &unique_fx;
        default: return NULL;
    }
}
"#;

const DUPLICATE_UID_ONLY_C: &str = r#"
#include <stdlib.h>
typedef float LADSPA_Data;
typedef int LADSPA_Properties;
typedef int LADSPA_PortDescriptor;
typedef int LADSPA_PortRangeHintDescriptor;
typedef void* LADSPA_Handle;
typedef struct { LADSPA_PortRangeHintDescriptor h; LADSPA_Data l; LADSPA_Data u; } LADSPA_PortRangeHint;
typedef struct _LADSPA_Descriptor {
    unsigned long UniqueID; const char* Label; LADSPA_Properties Properties;
    const char* Name; const char* Maker; const char* Copyright;
    unsigned long PortCount; const LADSPA_PortDescriptor* PortDescriptors;
    const char* const* PortNames; const LADSPA_PortRangeHint* PortRangeHints;
    void* ImplementationData;
    LADSPA_Handle (*instantiate)(const struct _LADSPA_Descriptor*, unsigned long);
    void (*connect_port)(LADSPA_Handle, unsigned long, LADSPA_Data*);
    void (*activate)(LADSPA_Handle); void (*run)(LADSPA_Handle, unsigned long);
    void (*run_adding)(LADSPA_Handle, unsigned long);
    void (*set_run_adding_gain)(LADSPA_Handle, LADSPA_Data);
    void (*deactivate)(LADSPA_Handle); void (*cleanup)(LADSPA_Handle);
} LADSPA_Descriptor;
static LADSPA_Handle inst(const LADSPA_Descriptor* d, unsigned long r) { (void)d; (void)r; return calloc(1, 8); }
static void cp(LADSPA_Handle h, unsigned long p, LADSPA_Data* d) { (void)h; (void)p; (void)d; }
static void rn(LADSPA_Handle h, unsigned long n) { (void)h; (void)n; }
static void cl(LADSPA_Handle h) { free(h); }
static const LADSPA_PortDescriptor p[2] = { 0x1 | 0x8, 0x2 | 0x8 };
static const char* const n[2] = { "In", "Out" };
static const LADSPA_PortRangeHint h[2] = { {0,0,1}, {0,0,1} };
static const LADSPA_Descriptor d1 = { 50099, "a", 4, "A", "Otozane", "MIT", 2, p, n, h, NULL, inst, cp, NULL, rn, NULL, NULL, NULL, cl };
static const LADSPA_Descriptor d2 = { 50099, "b", 4, "B", "Otozane", "MIT", 2, p, n, h, NULL, inst, cp, NULL, rn, NULL, NULL, NULL, cl };
__attribute__((visibility("default")))
const LADSPA_Descriptor* ladspa_descriptor(unsigned long index) {
    return index == 0 ? &d1 : (index == 1 ? &d2 : NULL);
}
"#;

const ABORTING_NON_LADSPA_C: &str = r#"
#include <stdlib.h>

__attribute__((constructor))
static void must_not_run_on_non_ladspa_library(void) {
    abort();
}

__attribute__((visibility("default")))
int unrelated_library_symbol(void) {
    return 7;
}
"#;

#[test]
fn ladspa_duplicate_unique_id_is_rejected_consistently_with_find_descriptor() {
    let dir = tempfile::tempdir().unwrap();
    let mixed = compile_lib(dir.path(), "dup_mixed", DUPLICATE_UID_MIXED_C, None);

    // `scan` must omit both 50001 (admitted+admitted duplicate) and 50002 (admitted+generator duplicate)
    // and publish only the unique valid descriptor 50003.
    let scanned = ladspa::scan(&mixed).unwrap();
    let uids: Vec<&str> = scanned.iter().map(|i| i.plugin.uid.as_str()).collect();
    assert_eq!(uids, ["50003"], "scanned: {scanned:?}");

    // The advertised plugin instantiates cleanly.
    let _inst = instantiate(&scanned[0].plugin, None, 48_000.0, 1, 1024).unwrap();

    // Direct instantiation of either duplicated UID fails consistently.
    for dup_uid in ["50001", "50002"] {
        let err = instantiate(
            &PluginRef {
                format: PluginFormat::Ladspa,
                path: mixed.to_string_lossy().into_owned(),
                uid: dup_uid.into(),
                name: "Dup".into(),
                vendor: String::new(),
            },
            None,
            48_000.0,
            1,
            1024,
        )
        .err()
        .unwrap();
        assert!(err.contains("duplicate UniqueID"), "{dup_uid}: {err}");
    }

    // A library containing only duplicate UIDs surfaces the duplicate error from `scan`.
    let only_dup = compile_lib(dir.path(), "dup_only", DUPLICATE_UID_ONLY_C, None);
    let err = ladspa::scan(&only_dup).unwrap_err();
    assert!(err.contains("repeats descriptor UniqueID '50099'"), "{err}");
}

#[test]
fn ladspa_pre_dlopen_symbol_check_blocks_non_ladspa_constructors_and_accepts_stripped() {
    let dir = tempfile::tempdir().unwrap();

    // Non-LADSPA library with an aborting constructor must be rejected BEFORE dlopen.
    let non_ladspa = compile_lib(dir.path(), "abort_ctor", ABORTING_NON_LADSPA_C, None);
    let scan_err = ladspa::scan(&non_ladspa).unwrap_err();
    assert!(scan_err.contains("missing ladspa_descriptor"), "{scan_err}");
    let load_err = instantiate(
        &PluginRef {
            format: PluginFormat::Ladspa,
            path: non_ladspa.to_string_lossy().into_owned(),
            uid: "1".into(),
            name: "AbortCtor".into(),
            vendor: String::new(),
        },
        None,
        48_000.0,
        1,
        1024,
    )
    .err()
    .unwrap();
    assert!(load_err.contains("missing ladspa_descriptor"), "{load_err}");

    // Stripped valid LADSPA library must still pass pre-dlopen validation and load cleanly.
    let stripped = compile_lib(dir.path(), "stripped_valid", TEST_LADSPA_C, None);
    let mut strip_cmd = Command::new("strip");
    if cfg!(target_os = "macos") {
        strip_cmd.arg("-x");
    } else {
        strip_cmd.arg("--strip-unneeded");
    }
    let status = strip_cmd.arg(&stripped).status().unwrap();
    assert!(status.success(), "strip failed: {status}");
    let scanned = ladspa::scan(&stripped).unwrap();
    assert_eq!(scanned.len(), 3);
    let _inst = instantiate(&scanned[0].plugin, None, 48_000.0, 1, 1024).unwrap();

    // On macOS arm64, also verify universal Mach-O host-slice symbol inspection via `lipo`.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        let arm_good = compile_lib(dir.path(), "uni_arm_good", TEST_LADSPA_C, Some("arm64"));
        let x86_good = compile_lib(dir.path(), "uni_x86_good", TEST_LADSPA_C, Some("x86_64"));
        let uni_good = dir.path().join("uni_good.dylib");
        let status = Command::new("lipo")
            .args(["-create"])
            .arg(&arm_good)
            .arg(&x86_good)
            .args(["-output"])
            .arg(&uni_good)
            .status()
            .unwrap();
        assert!(status.success(), "lipo failed: {status}");
        let scanned = ladspa::scan(&uni_good).unwrap();
        assert_eq!(scanned.len(), 3);

        // Universal library where x86_64 exports ladspa_descriptor, but arm64 slice does NOT
        // (and carries an aborting constructor): host-slice check must reject before dlopen.
        let arm_bad = compile_lib(
            dir.path(),
            "uni_arm_bad",
            ABORTING_NON_LADSPA_C,
            Some("arm64"),
        );
        let uni_bad = dir.path().join("uni_bad.dylib");
        let status = Command::new("lipo")
            .args(["-create"])
            .arg(&arm_bad)
            .arg(&x86_good)
            .args(["-output"])
            .arg(&uni_bad)
            .status()
            .unwrap();
        assert!(status.success(), "lipo failed: {status}");
        let err = ladspa::scan(&uni_bad).unwrap_err();
        assert!(err.contains("missing ladspa_descriptor"), "{err}");
    }
}
