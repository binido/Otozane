#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
//! Integration checks for macOS VST3 bundle loading, SDK entry/exit lifecycle,
//! Mach-O slice validation, and class discovery.

use otozane_plugins::vst3::{self, Module};
use std::path::{Path, PathBuf};
use std::process::Command;

fn write_plist(bundle: &Path, executable: &str) {
    std::fs::write(
        bundle.join("Contents/Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>{executable}</string>
<key>CFBundleIdentifier</key><string>io.github.binido.otozane.test.{executable}</string>
<key>CFBundlePackageType</key><string>BNDL</string>
<key>CFBundleVersion</key><string>1.0</string>
</dict></plist>"#
        ),
    )
    .unwrap();
}

fn c_escape(path: &Path) -> String {
    path.to_str()
        .unwrap()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn compile_macho(src: &str, out: &Path, arch: &str, kind: &str, libraries: &[&Path]) {
    let c_path = out.with_extension("c");
    std::fs::write(&c_path, src).unwrap();
    let status = Command::new("clang")
        .args([kind, "-arch", arch, "-framework", "CoreFoundation", "-o"])
        .arg(out)
        .arg(&c_path)
        .args(libraries)
        .status()
        .expect("clang is required to build macOS VST3 test bundles");
    assert!(status.success(), "clang failed for arch {arch}");
}

fn make_bundle(dir: &Path, name: &str, exe_name: &str, arch: &str, src: &str) -> PathBuf {
    let bundle = dir.join(format!("{name}.vst3"));
    let macos = bundle.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    write_plist(&bundle, exe_name);
    compile_macho(src, &macos.join(exe_name), arch, "-bundle", &[]);
    bundle
}

fn mock_plugin_source(trace: &Path, entry_sym: &str, exit_sym: &str, opts: &str) -> String {
    let trace = c_escape(trace);
    format!(
        r#"
#include <CoreFoundation/CoreFoundation.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static void log_event(const char *ev) {{
    FILE *f = fopen("{trace}", "a");
    if (f) {{
        fprintf(f, "%s\n", ev);
        fclose(f);
    }}
}}

typedef struct {{
    char vendor[64];
    char url[256];
    char email[128];
    int32_t flags;
}} PFactoryInfo;

typedef struct {{
    char cid[16];
    int32_t cardinality;
    char category[32];
    char name[64];
}} PClassInfo;

typedef struct Factory Factory;
typedef struct {{
    int32_t (*queryInterface)(Factory *self, const char iid[16], void **obj);
    uint32_t (*addRef)(Factory *self);
    uint32_t (*release)(Factory *self);
    int32_t (*getFactoryInfo)(Factory *self, PFactoryInfo *info);
    int32_t (*countClasses)(Factory *self);
    int32_t (*getClassInfo)(Factory *self, int32_t index, PClassInfo *info);
    int32_t (*createInstance)(Factory *self, const char *cid, const char *iid, void **obj);
}} IPluginFactoryVtbl;

struct Factory {{
    const IPluginFactoryVtbl *vtbl;
    uint32_t refs;
}};

static int32_t f_query(Factory *self, const char iid[16], void **obj) {{
    (void)self;
    (void)iid;
    if (obj) *obj = NULL;
    return -1;
}}

static uint32_t f_add_ref(Factory *self) {{
    return ++self->refs;
}}

static uint32_t f_release(Factory *self) {{
    if (self->refs > 0) self->refs--;
    if (self->refs == 0) log_event("factory_release");
    return self->refs;
}}

static int32_t f_info(Factory *self, PFactoryInfo *info) {{
    (void)self;
    memset(info, 0, sizeof(*info));
    strcpy(info->vendor, "OtozaneTest");
    return 0;
}}

static int32_t f_count(Factory *self) {{
    (void)self;
    return 2;
}}

static int32_t f_class(Factory *self, int32_t index, PClassInfo *info) {{
    (void)self;
    memset(info, 0, sizeof(*info));
    if (index == 0) {{
        for (int i = 0; i < 16; i++) info->cid[i] = (char)(i + 1);
        info->cardinality = 0x7fffffff;
        strcpy(info->category, "Audio Module Class");
        strcpy(info->name, "Mock Effect");
        return 0;
    }}
    if (index == 1) {{
        for (int i = 0; i < 16; i++) info->cid[i] = (char)(0x20 + i);
        info->cardinality = 0x7fffffff;
        strcpy(info->category, "Component Controller Class");
        strcpy(info->name, "Mock Controller");
        return 0;
    }}
    return -1;
}}

static int32_t f_create(Factory *self, const char *cid, const char *iid, void **obj) {{
    (void)self;
    (void)cid;
    (void)iid;
    if (obj) *obj = NULL;
    return -1;
}}

static const IPluginFactoryVtbl g_vtbl = {{
    f_query, f_add_ref, f_release, f_info, f_count, f_class, f_create
}};

static Factory g_factory = {{ &g_vtbl, 0 }};

{opts}

#ifndef NO_ENTRY
__attribute__((visibility("default")))
bool {entry_sym}(CFBundleRef bundle) {{
    if (bundle == NULL) {{
        log_event("entry_null_bundle");
        return false;
    }}
    CFURLRef url = CFBundleCopyExecutableURL(bundle);
    if (url == NULL) {{
        log_event("entry_no_exe_url");
        return false;
    }}
    CFRelease(url);
#ifdef FAIL_ENTRY
    log_event("entry_fail");
    return false;
#else
    log_event("entry");
    return true;
#endif
}}
#endif

__attribute__((visibility("default")))
bool {exit_sym}(void) {{
    log_event("exit");
    return true;
}}

#ifndef NO_FACTORY
__attribute__((visibility("default")))
void *GetPluginFactory(void) {{
#ifdef NULL_FACTORY
    return NULL;
#else
    g_factory.refs = 1;
    return &g_factory;
#endif
}}
#endif
"#
    )
}

fn read_trace(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn bundle_entry_factory_release_and_bundle_exit_run_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let trace = dir.path().join("trace.log");
    let src = mock_plugin_source(&trace, "bundleEntry", "bundleExit", "");
    let bundle = make_bundle(dir.path(), "Lifecycle", "MockBin", "arm64", &src);

    let classes = vst3::scan(&bundle).unwrap();
    assert_eq!(classes.len(), 1);
    let (plugin, _) = &classes[0];
    assert_eq!(plugin.name, "Mock Effect");
    assert_eq!(plugin.vendor, "OtozaneTest");
    assert_eq!(plugin.uid, "0102030405060708090A0B0C0D0E0F10");

    assert_eq!(
        read_trace(&trace),
        vec!["entry", "factory_release", "exit"],
        "IPluginFactory must be released before bundleExit"
    );
}

#[test]
fn capitalized_bundle_entry_and_exit_symbols_are_supported() {
    let dir = tempfile::tempdir().unwrap();
    let trace = dir.path().join("trace.log");
    let src = mock_plugin_source(&trace, "BundleEntry", "BundleExit", "");
    let bundle = make_bundle(dir.path(), "Capitalized", "CapBin", "arm64", &src);

    let classes = vst3::scan(&bundle).unwrap();
    assert_eq!(classes.len(), 1);
    assert_eq!(read_trace(&trace), vec!["entry", "factory_release", "exit"]);
}

#[test]
fn failed_bundle_entry_rejects_load_without_calling_bundle_exit() {
    let dir = tempfile::tempdir().unwrap();
    let trace = dir.path().join("trace.log");
    let src = mock_plugin_source(&trace, "bundleEntry", "bundleExit", "#define FAIL_ENTRY");
    let bundle = make_bundle(dir.path(), "FailEntry", "FailBin", "arm64", &src);

    let err = Module::load(&bundle).err().unwrap();
    assert!(err.contains("bundleEntry failed"), "{err}");
    assert_eq!(read_trace(&trace), vec!["entry_fail"]);
}

#[test]
fn null_factory_still_runs_bundle_exit() {
    let dir = tempfile::tempdir().unwrap();
    let trace = dir.path().join("trace.log");
    let src = mock_plugin_source(&trace, "bundleEntry", "bundleExit", "#define NULL_FACTORY");
    let bundle = make_bundle(dir.path(), "NullFactory", "NullBin", "arm64", &src);

    let err = Module::load(&bundle).err().unwrap();
    assert!(err.contains("GetPluginFactory returned null"), "{err}");
    assert_eq!(read_trace(&trace), vec!["entry", "exit"]);
}

#[test]
fn missing_bundle_factory_still_runs_bundle_exit_even_with_a_dependency_factory() {
    let dir = tempfile::tempdir().unwrap();
    let dependency = dir.path().join("libDependency.dylib");
    let dependency_trace = dir.path().join("dependency.log");
    let dependency_source = mock_plugin_source(&dependency_trace, "bundleEntry", "bundleExit", "");
    compile_macho(&dependency_source, &dependency, "arm64", "-dynamiclib", &[]);

    let trace = dir.path().join("bundle.log");
    let src = mock_plugin_source(&trace, "bundleEntry", "bundleExit", "#define NO_FACTORY");
    let bundle = dir.path().join("MissingFactory.vst3");
    let macos = bundle.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    write_plist(&bundle, "MissingBin");
    compile_macho(
        &src,
        &macos.join("MissingBin"),
        "arm64",
        "-bundle",
        &[&dependency],
    );

    let err = Module::load(&bundle).err().expect("bundle lacks a factory");
    assert!(err.contains("no GetPluginFactory"), "{err}");
    assert_eq!(read_trace(&trace), vec!["entry", "exit"]);
    assert_eq!(read_trace(&dependency_trace), Vec::<String>::new());
}

#[test]
fn missing_bundle_entry_never_calls_bundle_exit() {
    let dir = tempfile::tempdir().unwrap();
    let trace = dir.path().join("trace.log");
    let src = mock_plugin_source(&trace, "bundleEntry", "bundleExit", "#define NO_ENTRY");
    let bundle = make_bundle(dir.path(), "NoEntry", "NoEntryBin", "arm64", &src);

    let classes = vst3::scan(&bundle).unwrap();
    assert_eq!(classes.len(), 1);
    assert_eq!(read_trace(&trace), vec!["factory_release"]);
}

#[test]
fn x86_64_only_bundle_is_rejected_and_universal_bundle_loads() {
    let dir = tempfile::tempdir().unwrap();
    let trace_x86 = dir.path().join("x86.log");
    let src_x86 = mock_plugin_source(&trace_x86, "bundleEntry", "bundleExit", "");
    let x86_bundle = make_bundle(dir.path(), "IntelOnly", "IntelBin", "x86_64", &src_x86);

    let err = Module::load(&x86_bundle).err().unwrap();
    assert!(err.contains("built for x86_64 only"), "{err}");
    assert!(err.contains("install an arm64 or universal build"), "{err}");
    assert!(
        read_trace(&trace_x86).is_empty(),
        "foreign slice must be rejected before dlopen"
    );

    let trace_uni = dir.path().join("uni.log");
    let src_uni = mock_plugin_source(&trace_uni, "bundleEntry", "bundleExit", "");
    let x86_slice = dir.path().join("slice-x86");
    let arm_slice = dir.path().join("slice-arm");
    compile_macho(&src_uni, &x86_slice, "x86_64", "-bundle", &[]);
    compile_macho(&src_uni, &arm_slice, "arm64", "-bundle", &[]);

    let uni_bundle = dir.path().join("Universal.vst3");
    let macos = uni_bundle.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    write_plist(&uni_bundle, "UniBin");
    let status = Command::new("lipo")
        .args(["-create", "-output"])
        .arg(macos.join("UniBin"))
        .arg(&x86_slice)
        .arg(&arm_slice)
        .status()
        .expect("lipo is required to build a universal test bundle");
    assert!(status.success());

    let classes = vst3::scan(&uni_bundle).unwrap();
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].0.name, "Mock Effect");
    assert_eq!(
        read_trace(&trace_uni),
        vec!["entry", "factory_release", "exit"]
    );
}
