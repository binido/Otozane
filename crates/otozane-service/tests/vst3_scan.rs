#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
//! Subprocess scan isolation checks using the real `otozaned --scan` helper on macOS.

use std::path::{Path, PathBuf};
use std::process::Command;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("otozane-{tag}-{}", std::process::id()));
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

fn write_plist(bundle: &Path, executable: &str) {
    std::fs::write(
        bundle.join("Contents/Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>{executable}</string>
<key>CFBundleIdentifier</key><string>io.github.binido.otozane.scan.{executable}</string>
<key>CFBundlePackageType</key><string>BNDL</string>
<key>CFBundleVersion</key><string>1.0</string>
</dict></plist>"#
        ),
    )
    .unwrap();
}

fn compile_bundle(dir: &Path, name: &str, exe: &str, arch: &str, src: &str) -> PathBuf {
    let bundle = dir.join(format!("{name}.vst3"));
    let macos = bundle.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    write_plist(&bundle, exe);
    let c_path = dir.join(format!("{name}.c"));
    std::fs::write(&c_path, src).unwrap();
    let status = Command::new("clang")
        .args(["-bundle", "-arch", arch, "-o"])
        .arg(macos.join(exe))
        .arg(&c_path)
        .status()
        .expect("clang is required");
    assert!(status.success(), "clang failed for {name}");
    bundle
}

const VALID_PLUGIN_C: &str = r#"
#include <stdbool.h>
#include <stdint.h>
#include <string.h>

typedef struct { char vendor[64]; char url[256]; char email[128]; int32_t flags; } PFactoryInfo;
typedef struct { char cid[16]; int32_t cardinality; char category[32]; char name[64]; } PClassInfo;
typedef struct Factory Factory;
typedef struct {
    int32_t (*queryInterface)(Factory *, const char[16], void **);
    uint32_t (*addRef)(Factory *);
    uint32_t (*release)(Factory *);
    int32_t (*getFactoryInfo)(Factory *, PFactoryInfo *);
    int32_t (*countClasses)(Factory *);
    int32_t (*getClassInfo)(Factory *, int32_t, PClassInfo *);
    int32_t (*createInstance)(Factory *, const char *, const char *, void **);
} Vtbl;
struct Factory { const Vtbl *vtbl; uint32_t refs; };

static int32_t q(Factory *s, const char id[16], void **o) { (void)s; (void)id; if (o) *o = NULL; return -1; }
static uint32_t ar(Factory *s) { return ++s->refs; }
static uint32_t rl(Factory *s) { return s->refs ? --s->refs : 0; }
static int32_t fi(Factory *s, PFactoryInfo *i) { (void)s; memset(i, 0, sizeof(*i)); strcpy(i->vendor, "ScanTest"); return 0; }
static int32_t cc(Factory *s) { (void)s; return 1; }
static int32_t ci(Factory *s, int32_t idx, PClassInfo *i) {
    (void)s; if (idx != 0) return -1;
    memset(i, 0, sizeof(*i));
    for (int k = 0; k < 16; k++) i->cid[k] = (char)(0x10 + k);
    strcpy(i->category, "Audio Module Class");
    strcpy(i->name, "Good Effect");
    return 0;
}
static int32_t cr(Factory *s, const char *a, const char *b, void **o) { (void)s; (void)a; (void)b; if (o) *o = NULL; return -1; }
static const Vtbl g_vtbl = { q, ar, rl, fi, cc, ci, cr };
static Factory g_factory = { &g_vtbl, 0 };

__attribute__((visibility("default"))) bool bundleEntry(void *b) { return b != NULL; }
__attribute__((visibility("default"))) bool bundleExit(void) { return true; }
__attribute__((visibility("default"))) void *GetPluginFactory(void) { g_factory.refs = 1; return &g_factory; }
"#;

const CRASHING_PLUGIN_C: &str = r#"
#include <stdbool.h>
#include <stdlib.h>
__attribute__((visibility("default"))) bool bundleEntry(void *b) { (void)b; abort(); }
"#;

#[test]
fn scan_isolates_crashing_foreign_and_invalid_bundles() {
    let root = TempDir::new("vst3-scan");
    let plugins_dir = root.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).unwrap();

    let good = compile_bundle(&plugins_dir, "Good", "GoodBin", "arm64", VALID_PLUGIN_C);
    // Symlink to the same bundle tests canonical deduplication during scan.
    std::os::unix::fs::symlink(&good, plugins_dir.join("GoodLink.vst3")).unwrap();
    compile_bundle(
        &plugins_dir,
        "Crash",
        "CrashBin",
        "arm64",
        CRASHING_PLUGIN_C,
    );
    compile_bundle(&plugins_dir, "Intel", "IntelBin", "x86_64", VALID_PLUGIN_C);

    let linux = plugins_dir.join("LinuxOnly.vst3");
    std::fs::create_dir_all(linux.join("Contents/x86_64-linux")).unwrap();
    std::fs::write(linux.join("Contents/x86_64-linux/LinuxOnly.so"), b"\x7fELF").unwrap();

    let scanner = Path::new(env!("CARGO_BIN_EXE_otozaned"));
    let list =
        otozane_plugins::scan_dirs(&[plugins_dir], &[], &[], &[], &[], scanner, || false).unwrap();

    assert_eq!(
        list.plugins.len(),
        1,
        "good plugin should appear once: {:?}",
        list.plugins
    );
    assert_eq!(list.plugins[0].plugin.name, "Good Effect");
    assert_eq!(list.plugins[0].plugin.vendor, "ScanTest");

    let error_for = |needle: &str| -> String {
        list.errors
            .iter()
            .find(|(path, _)| path.contains(needle))
            .map(|(_, err)| err.clone())
            .unwrap_or_else(|| panic!("missing error for {needle}: {:?}", list.errors))
    };

    assert!(
        error_for("Crash.vst3").contains("crashed while loading"),
        "{:?}",
        list.errors
    );
    assert!(
        error_for("Intel.vst3").contains("built for x86_64 only"),
        "{:?}",
        list.errors
    );
    assert!(
        error_for("LinuxOnly.vst3").contains("not a macOS VST3 bundle"),
        "{:?}",
        list.errors
    );
    assert_eq!(list.errors.len(), 3, "{:?}", list.errors);
}
