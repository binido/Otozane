//! Subprocess scanner isolation tests for LADSPA via `otozaned --scan-format ladspa`.

use otozane_core::config::PluginFormat;
use std::path::{Path, PathBuf};
use std::process::Command;

const VALID_LADSPA_C: &str = r#"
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

static LADSPA_Handle inst(const LADSPA_Descriptor* d, unsigned long r) {
    (void)d; (void)r;
    return calloc(1, sizeof(void*));
}
static void cp(LADSPA_Handle h, unsigned long p, LADSPA_Data* d) { (void)h; (void)p; (void)d; }
static void rn(LADSPA_Handle h, unsigned long n) { (void)h; (void)n; }
static void cl(LADSPA_Handle h) { free(h); }

static const LADSPA_PortDescriptor fx_ports[2] = { 0x1 | 0x8, 0x2 | 0x8 };
static const char* const fx_names[2] = { "Input", "Output" };
static const LADSPA_PortRangeHint fx_hints[2] = { { 0, 0.0f, 1.0f }, { 0, 0.0f, 1.0f } };

static const LADSPA_Descriptor fx_desc = {
    44001, "scan_fx", 4, "Scan Test LADSPA", "Otozane", "MIT",
    2, fx_ports, fx_names, fx_hints, NULL,
    inst, cp, NULL, rn, NULL, NULL, NULL, cl
};

/* Second descriptor in the same library is a generator (0 audio inputs) and must be excluded. */
static const LADSPA_PortDescriptor gen_ports[1] = { 0x2 | 0x8 };
static const char* const gen_names[1] = { "Output" };
static const LADSPA_PortRangeHint gen_hints[1] = { { 0, 0.0f, 1.0f } };

static const LADSPA_Descriptor gen_desc = {
    44002, "scan_gen", 4, "Scan Test Generator", "Otozane", "MIT",
    1, gen_ports, gen_names, gen_hints, NULL,
    inst, cp, NULL, rn, NULL, NULL, NULL, cl
};

__attribute__((visibility("default")))
const LADSPA_Descriptor* ladspa_descriptor(unsigned long index) {
    if (index == 0) return &fx_desc;
    if (index == 1) return &gen_desc;
    return NULL;
}
"#;

const CRASHING_LADSPA_C: &str = r#"
#include <stdlib.h>
__attribute__((visibility("default")))
const void* ladspa_descriptor(unsigned long index) {
    (void)index;
    abort();
}
"#;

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
    let status = cmd.arg(&c_path).arg("-o").arg(&lib_path).status().unwrap();
    assert!(status.success(), "compiler failed for {name}: {status}");
    lib_path
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(prefix: &str) -> Self {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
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

#[test]
fn scan_dirs_isolates_crashing_and_malformed_ladspa_libraries() {
    let dir = TempDir::new("otozane-ladspa-scan-test");
    let ladspa_dir = dir.path().join("ladspa");
    std::fs::create_dir_all(&ladspa_dir).unwrap();

    let valid = compile_lib(&ladspa_dir, "valid", VALID_LADSPA_C, None);
    let alias_ext = if cfg!(target_os = "macos") {
        "dylib"
    } else {
        "so"
    };
    std::os::unix::fs::symlink(&valid, ladspa_dir.join(format!("valid_alias.{alias_ext}")))
        .unwrap();

    compile_lib(&ladspa_dir, "crash", CRASHING_LADSPA_C, None);

    let broken = ladspa_dir.join(format!("broken.{alias_ext}"));
    std::fs::write(&broken, b"not a native shared library").unwrap();

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    compile_lib(&ladspa_dir, "intel", VALID_LADSPA_C, Some("x86_64"));

    let scanner = Path::new(env!("CARGO_BIN_EXE_otozaned"));
    let list =
        otozane_plugins::scan_dirs(&[], &[], &[], &[ladspa_dir], &[], scanner, || false).unwrap();

    assert_eq!(list.plugins.len(), 1, "plugins: {:?}", list.plugins);
    assert_eq!(list.plugins[0].plugin.format, PluginFormat::Ladspa);
    assert_eq!(list.plugins[0].plugin.uid, "44001");
    assert_eq!(list.plugins[0].plugin.name, "Scan Test LADSPA");
    assert_eq!(list.plugins[0].plugin.vendor, "Otozane");

    let error_for = |needle: &str| -> String {
        list.errors
            .iter()
            .find(|(path, _)| path.contains(needle))
            .map(|(_, err)| err.clone())
            .unwrap_or_else(|| panic!("missing error for {needle}: {:?}", list.errors))
    };

    assert!(
        error_for("crash.").contains("crashed while loading"),
        "{:?}",
        list.errors
    );
    assert!(
        error_for("broken.").contains("not a Mach-O")
            || error_for("broken.").contains("not an ELF"),
        "{:?}",
        list.errors
    );
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        assert!(
            error_for("intel.").contains("built for x86_64 only"),
            "{:?}",
            list.errors
        );
        assert_eq!(list.errors.len(), 3, "{:?}", list.errors);
    }
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    assert_eq!(list.errors.len(), 2, "{:?}", list.errors);
}
