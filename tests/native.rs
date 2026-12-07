use std::{fs, process::Command};

#[test]
fn demo_dump_works_in_a_unicode_path_without_touching_settings() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Số đo thử.txt");
    let status = Command::new(env!("CARGO_BIN_EXE_TaskbarWidget"))
        .args(["--portable", "--demo", "--dump"])
        .arg(&file)
        .env("APPDATA", dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    let dump = fs::read_to_string(file).unwrap();
    assert!(dump.contains("sys:cpu\tCPU\t12% 54°"));
    assert!(dump.contains("Demo Keyboard\t64% (charging)"));
    assert!(!dir.path().join("TaskbarWidget/settings.txt").exists());
}

#[test]
fn dump_reports_invalid_destination_to_caller() {
    let dir = tempfile::tempdir().unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_TaskbarWidget"))
        .args(["--demo", "--dump"])
        .arg(dir.path())
        .status()
        .unwrap();
    assert!(!status.success());
}
