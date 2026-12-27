// A separate executable lets the real updater replace a running parent and
// relaunch it without opening another widget on the developer's taskbar.
#[path = "../src/portable_update.rs"]
mod portable_update;
mod maintenance {
    pub type Error = Box<dyn std::error::Error>;
    pub fn system_dir() -> std::io::Result<std::path::PathBuf> {
        std::env::current_dir()
    }
}

use maintenance::Error;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::Write,
    process::Command,
    thread,
    time::{Duration, Instant},
};
use windows::Win32::UI::Shell::IsUserAnAdmin;

fn main() -> Result<(), Error> {
    let exe = env::current_exe()?;
    let elevated = unsafe { IsUserAnAdmin().as_bool() };
    match env::args_os().nth(1).as_deref().and_then(|s| s.to_str()) {
        Some("--finish-portable-update") => return portable_update::finish(),
        Some("--portable") => {
            fs::write(exe.with_extension("started"), elevated.to_string())?;
            return Ok(());
        }
        Some("--update") => {
            let release = fs::read(env::args_os().nth(2).unwrap())?;
            assert!(portable_update::stage(&release, &"0".repeat(64)).is_err());
            return portable_update::stage(&release, &format!("{:x}", Sha256::digest(&release)));
        }
        _ => {}
    }
    let dir = tempfile::tempdir()?;
    // Vary both the backup and destination path alignment on Windows x64.
    for padding in 0..4 {
        let folder = dir
            .path()
            .join(format!("Widget test{}", "x".repeat(padding)));
        fs::create_dir(&folder)?;
        check_update(&exe, &folder, elevated)?;
    }
    println!(
        "Portable update, restart and cleanup passed at all four alignments (elevated={elevated})"
    );
    Ok(())
}

fn check_update(exe: &std::path::Path, dir: &std::path::Path, elevated: bool) -> Result<(), Error> {
    let target = dir.join("Pin của tôi.exe");
    fs::copy(exe, &target)?;
    fs::OpenOptions::new()
        .append(true)
        .open(&target)?
        .write_all(b"old version")?;
    let old = Command::new(&target).arg("--update").arg(exe).status()?;
    assert!(old.success(), "update preparation failed: {old}");
    let deadline = Instant::now() + Duration::from_secs(15);
    let marker = target.with_extension("started");
    loop {
        if fs::read_to_string(&marker).ok().as_deref() == Some(&elevated.to_string())
            && fs::read_dir(dir)?.count() == 2
        {
            break;
        }
        if Instant::now() >= deadline {
            return Err("Portable restart or update file cleanup did not finish".into());
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(
        Sha256::digest(fs::read(target)?),
        Sha256::digest(fs::read(exe)?)
    );
    Ok(())
}
