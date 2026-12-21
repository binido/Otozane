#![cfg(target_os = "macos")]

#[test]
fn scanner_helper_validates_au_component_and_reports_invalid_target() {
    let scanner = std::path::Path::new(env!("CARGO_BIN_EXE_otozaned"));
    let targets = vec![
        "61756678:64656c79:6170706c".to_owned(), // Apple AUDelay
        "61756678:30303030:30303030".to_owned(), // Invalid / missing AU
    ];
    let list = otozane_plugins::scan_dirs(&[], &[], &[], &[], &targets, scanner, || false).unwrap();

    assert!(
        list.plugins
            .iter()
            .any(|p| p.plugin.uid == "61756678:64656c79:6170706c" && p.plugin.name == "AUDelay"),
        "expected AUDelay in {:?}",
        list.plugins
    );
    assert!(
        list.errors
            .iter()
            .any(|(target, _)| target == "61756678:30303030:30303030"),
        "expected error for missing AU in {:?}",
        list.errors
    );
}
