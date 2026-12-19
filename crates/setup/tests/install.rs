use std::path::Path;

use mydlm_setup::install::{
    installed_complete, registrations_match, SetupError,
};
use mydlm_setup::install::{install_with, uninstall_with, InstallOptions, RegistryRoots, MARKER_FILE};
use mydlm_setup::layout::{
    expected_files, InstallSource, CHROME_EXT_DIR, FIREFOX_EXT_DIR, SETUP_EXE,
};
use mydlm_setup::parity::{parity_report, ParityStatus};
use mydlm_setup::sign::{sign_args, SignKind};

fn make_dist(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    for name in expected_files() {
        std::fs::write(root.join(name), b"stub").unwrap();
    }
    std::fs::write(root.join(SETUP_EXE), b"stub").unwrap();
    for dir in [CHROME_EXT_DIR, FIREFOX_EXT_DIR] {
        let d = root.join(dir);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("manifest.json"),
            br#"{"manifest_version":3,"name":"MyDLM","version":"1.0.0"}"#,
        )
        .unwrap();
    }
}

fn scratch_prefix(tag: &str) -> String {
    format!(
        "Software\\MyDLM\\SetupTest-{}-{}-{tag}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )
}

fn cleanup_key(prefix: &str) {
    let _ = mydlm_bridge::registry::reg_delete_tree(mydlm_bridge::registry::HIVE_CURRENT_USER, prefix);
}

#[test]
fn install_registers_verifies_and_uninstalls() {
    let base = tempfile::tempdir().unwrap();
    let dist = base.path().join("dist");
    let dest = base.path().join("install");
    make_dist(&dist);
    let prefix = scratch_prefix("a");
    let roots = RegistryRoots::scoped(&prefix);
    let opts = InstallOptions { allow_overwrite: false, run_key: None, uninstall_key: None };
    let src = InstallSource::new(&dist).with_extension_ids(vec!["abcdefghijklmnop".into()]);
    let report = install_with(&src, &dest, &roots, &opts).unwrap();
    assert_eq!(report.files_copied, 12);
    assert!(installed_complete(&dest));
    assert!(dest.join(MARKER_FILE).is_file());
    assert!(report.chrome_manifest.is_file());
    assert!(report.firefox_manifest.is_file());
    assert!(registrations_match(&dest, &roots));

    let report = parity_report(&dest, &roots);
    assert_eq!(report.failed, 0, "{report:#?}");
    assert!(report.passed);
    assert!(report.verified >= 7);
    let md = report.to_markdown();
    assert!(md.contains("| verified |"));
    assert!(report.items.iter().any(|i| i.id == "update-checker"));
    assert!(report.items.iter().any(|i| i.status == ParityStatus::Pending));

    let un = uninstall_with(&dest, &roots, true).unwrap();
    assert!(un.registry_removed);
    assert!(un.dir_removed, "install dir should be removed");
    assert!(!dest.exists());
    assert!(!registrations_match(&dest, &roots));
    cleanup_key(&prefix);
}

#[test]
fn install_refuses_unmarked_non_empty_target() {
    let base = tempfile::tempdir().unwrap();
    let dist = base.path().join("dist");
    let dest = base.path().join("install");
    make_dist(&dist);
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("important.txt"), b"keep me").unwrap();
    let prefix = scratch_prefix("b");
    let roots = RegistryRoots::scoped(&prefix);
    let opts = InstallOptions { allow_overwrite: false, run_key: None, uninstall_key: None };
    let src = InstallSource::new(&dist);
    let err = install_with(&src, &dest, &roots, &opts).unwrap_err();
    assert!(matches!(err, SetupError::UnsafeInstallDir(_)));
    assert!(dest.join("important.txt").is_file());

    let opts = InstallOptions { allow_overwrite: true, run_key: None, uninstall_key: None };
    install_with(&src, &dest, &roots, &opts).unwrap();
    assert!(dest.join("important.txt").is_file());
    uninstall_with(&dest, &roots, true).unwrap();
    cleanup_key(&prefix);
}

#[test]
fn missing_payload_and_marker_are_errors() {
    let base = tempfile::tempdir().unwrap();
    let dist = base.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    let err = InstallSource::new(&dist).validate().unwrap_err();
    assert!(matches!(err, SetupError::MissingFile(_)));

    let prefix = scratch_prefix("c");
    let roots = RegistryRoots::scoped(&prefix);
    let empty = base.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let err = uninstall_with(&empty, &roots, true).unwrap_err();
    assert!(matches!(err, SetupError::MarkerMissing(_)));
}

#[test]
fn sign_helpers_build_arguments() {
    let args = sign_args(
        Path::new("C:\\dist\\mydlm-engine.exe"),
        SignKind::Exe,
        None,
        Some("0011AABB"),
        "http://ts.example",
    );
    assert_eq!(args[0], "sign");
    assert!(args.windows(2).any(|w| w == ["/sha1", "0011AABB"]));
}
