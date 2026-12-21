//! Subprocess scanner tests for LV2 bundles via `otozaned --scan-format lv2`.

use otozane_core::config::PluginFormat;
use std::path::{Path, PathBuf};
use std::process::Command;

fn compile_minimal_lv2(root: &Path, name: &str) -> PathBuf {
    let bundle = root.join(format!("{name}.lv2"));
    std::fs::create_dir_all(&bundle).unwrap();
    let src = root.join(format!("{name}.c"));
    std::fs::write(
        &src,
        r#"
#include <stdint.h>
#include <stdlib.h>

typedef struct _LV2_Descriptor {
    const char* URI;
    void* (*instantiate)(const struct _LV2_Descriptor*, double, const char*, const void* const*);
    void (*connect_port)(void*, uint32_t, void*);
    void (*activate)(void*);
    void (*run)(void*, uint32_t);
    void (*deactivate)(void*);
    void (*cleanup)(void*);
    const void* (*extension_data)(const char*);
} LV2_Descriptor;

static void* inst(const LV2_Descriptor* d, double r, const char* b, const void* const* f) {
    (void)d; (void)r; (void)b; (void)f;
    return calloc(1, sizeof(void*));
}
static void cp(void* i, uint32_t p, void* d) { (void)i; (void)p; (void)d; }
static void rn(void* i, uint32_t n) { (void)i; (void)n; }
static void cl(void* i) { free(i); }

static const LV2_Descriptor desc = {
    "http://example.org/scan-test",
    inst, cp, NULL, rn, NULL, cl, NULL
};

__attribute__((visibility("default")))
const LV2_Descriptor* lv2_descriptor(uint32_t index) {
    return index == 0 ? &desc : NULL;
}
"#,
    )
    .unwrap();

    let lib_name = if cfg!(target_os = "macos") {
        format!("{name}.dylib")
    } else {
        format!("{name}.so")
    };
    let lib_path = bundle.join(&lib_name);
    let compiler = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let mut cmd = Command::new(&compiler);
    if cfg!(target_os = "macos") {
        cmd.arg("-dynamiclib");
    } else {
        cmd.args(["-shared", "-fPIC"]);
    }
    let status = cmd.arg(&src).arg("-o").arg(&lib_path).status().unwrap();
    assert!(status.success(), "compiler failed: {status}");

    std::fs::write(
        bundle.join("manifest.ttl"),
        format!(
            r#"
@prefix lv2:  <http://lv2plug.in/ns/lv2core#> .
@prefix doap: <http://usefulinc.com/ns/doap#> .

<http://example.org/scan-test>
    a lv2:Plugin ;
    lv2:binary <{lib_name}> ;
    doap:name "Scan Test LV2" ;
    lv2:port [
        a lv2:AudioPort , lv2:InputPort ;
        lv2:index 0 ;
        lv2:symbol "in" ;
    ] , [
        a lv2:AudioPort , lv2:OutputPort ;
        lv2:index 1 ;
        lv2:symbol "out" ;
    ] .
"#
        ),
    )
    .unwrap();
    bundle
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
fn scan_dirs_isolates_malformed_lv2_bundles_and_returns_valid_plugins() {
    let dir = TempDir::new("otozane-lv2-scan-test");
    let plugins_dir = dir.path().join("lv2");
    std::fs::create_dir_all(&plugins_dir).unwrap();

    let _valid = compile_minimal_lv2(&plugins_dir, "valid");

    let broken = plugins_dir.join("broken.lv2");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(broken.join("manifest.ttl"), "not valid turtle @@@").unwrap();

    let scanner = Path::new(env!("CARGO_BIN_EXE_otozaned"));
    let list =
        otozane_plugins::scan_dirs(&[], &[], &[plugins_dir], &[], &[], scanner, || false).unwrap();

    assert_eq!(list.plugins.len(), 1, "plugins: {:?}", list.plugins);
    assert_eq!(list.plugins[0].plugin.format, PluginFormat::Lv2);
    assert_eq!(list.plugins[0].plugin.uid, "http://example.org/scan-test");
    assert_eq!(list.errors.len(), 1, "errors: {:?}", list.errors);
    assert!(
        list.errors[0].0.contains("broken.lv2"),
        "unexpected error entry: {:?}",
        list.errors
    );
}
