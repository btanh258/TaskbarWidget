use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs,
    io::{self, BufRead, Write},
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::*,
        Security::{Authorization::ConvertSidToStringSidW, *},
        System::{Com::CoTaskMemFree, SystemInformation::GetSystemDirectoryW, Threading::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

pub type Error = Box<dyn std::error::Error>;
pub fn elevated() -> bool {
    unsafe { IsUserAnAdmin().as_bool() }
}
fn system_dir() -> io::Result<PathBuf> {
    let mut buf = [0u16; 512];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..n])))
}
pub fn known(folder: &windows::core::GUID) -> Result<PathBuf, Error> {
    unsafe {
        let p = SHGetKnownFolderPath(folder, KF_FLAG_DEFAULT, None)?;
        let path = PathBuf::from(OsString::from_wide(p.as_wide()));
        CoTaskMemFree(Some(p.0.cast()));
        Ok(path)
    }
}
fn user_sid() -> Result<String, Error> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut len = 0;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        let mut buf = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
        let rc = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            len,
            &mut len,
        );
        let _ = CloseHandle(token);
        rc?;
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut s = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut s)?;
        let id = s.to_string();
        LocalFree(Some(HLOCAL(s.0.cast())));
        Ok(id?)
    }
}
fn elevated_run(exe: &Path, args: &str) -> Result<u32, Error> {
    unsafe {
        let file = HSTRING::from(exe.as_os_str());
        let params = HSTRING::from(args);
        let directory = HSTRING::from(system_dir()?.as_os_str());
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as _,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            lpDirectory: PCWSTR(directory.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut info)?;
        let wait = WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1;
        let rc = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        rc?;
        if wait != WAIT_OBJECT_0 {
            return Err("Helper process failed".into());
        }
        Ok(code)
    }
}
pub fn protected() -> Result<PathBuf, Error> {
    Ok(known(&FOLDERID_ProgramFiles)?
        .join("TaskbarWidget")
        .join(user_sid()?)
        .join("TaskbarWidget.exe"))
}
pub fn task(op: &str) -> Result<(), Error> {
    if op == "on"
        && ![crate::install::installed()?, protected()?].contains(&std::env::current_exe()?)
    {
        return Err("Install Taskbar Widget before enabling administrator startup.".into());
    }
    let sid = user_sid()?;
    if elevated() {
        return configure(op, &sid);
    }
    if elevated_run(
        &std::env::current_exe()?,
        &format!("/configure-startup {op} {sid}"),
    )? != 0
    {
        return Err("Windows could not change administrator startup.".into());
    }
    Ok(())
}
fn admin_shell(script: &str, sid: &str) -> Result<Command, Error> {
    let sys = system_dir()?;
    let ps = sys.join("WindowsPowerShell/v1.0");
    let mut cmd = Command::new(ps.join("powershell.exe"));
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        script,
    ])
    .env("PSModulePath", ps.join("Modules"))
    .env("TASKBAR_EXPECT_SID", sid)
    .current_dir(sys)
    .creation_flags(CREATE_NO_WINDOW.0);
    Ok(cmd)
}
pub fn configure(op: &str, sid: &str) -> Result<(), Error> {
    if !matches!(op, "on" | "off" | "cleanup") || sid != user_sid()? || !elevated() {
        return Err("Administrator permission for the same Windows user is required.".into());
    }
    let result = admin_shell(
        concat!(
            include_str!("admin-paths.ps1"),
            "\n",
            include_str!("admin-startup.ps1")
        ),
        sid,
    )?
    .env("TASKBAR_OPERATION", op)
    .env("TASKBAR_SOURCE", std::env::current_exe()?)
    .output()?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).into_owned().into());
    }
    Ok(())
}
fn curl(url: &str, dest: Option<&Path>) -> Result<Vec<u8>, Error> {
    let sys = system_dir()?;
    let mut c = Command::new(sys.join("curl.exe"));
    c.current_dir(sys).creation_flags(CREATE_NO_WINDOW.0).args([
        "--disable",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "8",
        "--max-time",
        "60",
        "--user-agent",
        "TaskbarWidget",
    ]);
    if let Some(p) = dest {
        c.arg("--output").arg(p);
    }
    let output = c.arg(url).output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(output.stdout)
}
pub fn install_driver() -> Result<(), Error> {
    // The installer verifies its own elevation through UAC. Keep the verified
    // file open without write/delete sharing from verification until exit.
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("PawnIO_setup.exe");
    curl(
        "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe",
        Some(&path),
    )?;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&path)?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    if format!("{:x}", hash.finalize())
        != "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032"
    {
        return Err("The PawnIO installer failed SHA-256 verification.".into());
    }
    let code = elevated_run(&path, "-install -silent")?;
    if !matches!(code, 0 | 3010) {
        return Err(format!("PawnIO installer exited with code {code}").into());
    }
    Ok(())
}
pub enum Update {
    Current,
    Declined,
    Restart,
    RestartByHelper,
}

fn stage_admin_update(bytes: &[u8], digest: &str) -> Result<(), Error> {
    let mut child = admin_shell(
        concat!(
            include_str!("admin-paths.ps1"),
            "\n",
            include_str!("admin-update.ps1")
        ),
        &user_sid()?,
    )?
    .env("TASKBAR_UPDATE_PARENT", std::process::id().to_string())
    .env("TASKBAR_UPDATE_SHA256", digest)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()?;
    let write = child.stdin.take().unwrap().write_all(bytes);
    let mut line = String::new();
    io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut line)?;
    if line.trim_end() != "READY" {
        let output = child.wait_with_output()?;
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Windows could not stage the update. {}", message.trim()).into());
    }
    write?;
    Ok(())
}

fn verify_release(bytes: &[u8], digest: &str) -> Result<(), Error> {
    if bytes.len() < 100000 || !bytes.starts_with(b"MZ") {
        return Err("Invalid release executable.".into());
    }
    if digest != format!("{:x}", Sha256::digest(bytes)) {
        return Err("Release digest mismatch.".into());
    }
    Ok(())
}
pub fn update() -> Result<Update, Error> {
    use serde_json::Value;
    let raw = curl(
        "https://api.github.com/repos/btanh258/TaskbarWidget/releases/latest",
        None,
    )?;
    let release: Value = serde_json::from_slice(&raw)?;
    let tag = release["tag_name"].as_str().ok_or("Missing release tag")?;
    let numeric = |s: &str| {
        s.trim_start_matches(['v', 'V'])
            .split('.')
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
    };
    if numeric(tag)? <= numeric(env!("CARGO_PKG_VERSION"))? {
        return Ok(Update::Current);
    }
    let asset = release["assets"]
        .as_array()
        .and_then(|v| v.iter().find(|x| x["name"] == "TaskbarWidget.exe"))
        .ok_or("Release executable missing")?;
    let url = asset["browser_download_url"]
        .as_str()
        .ok_or("Release URL missing")?;
    if !url.starts_with("https://github.com/btanh258/TaskbarWidget/releases/download/") {
        return Err("Unexpected release URL.".into());
    }
    let digest = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .ok_or("Release SHA-256 missing")?;
    let admin = elevated();
    if admin && std::env::current_exe()? != protected()? {
        return Err(
            "Open this portable or per-user copy without administrator privileges to update it."
                .into(),
        );
    }
    if !ask(&format!("Install Taskbar Widget {tag} and restart?")) {
        return Ok(Update::Declined);
    }
    let result = apply_update(url, digest, admin);
    if let Err(e) = &result {
        notice(&format!("Taskbar Widget could not update.\n\n{e}"));
        return Ok(Update::Declined);
    }
    result
}

fn apply_update(url: &str, digest: &str, admin: bool) -> Result<Update, Error> {
    let bytes = curl(url, None)?;
    verify_release(&bytes, digest)?;
    if admin {
        stage_admin_update(&bytes, digest)?;
        return Ok(Update::RestartByHelper);
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("TaskbarWidget.exe");
    fs::write(&path, bytes)?;
    self_replace::self_replace(&path)?;
    Ok(Update::Restart)
}
pub fn notice(text: &str) {
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("Taskbar Widget"), MB_OK);
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;

    #[test]
    fn rejects_incomplete_or_modified_releases_before_staging() {
        let mut image = vec![0; 100000];
        image[..2].copy_from_slice(b"MZ");
        let hash = format!("{:x}", Sha256::digest(&image));
        assert!(verify_release(&image, &hash).is_ok());
        image[100] = 1;
        assert!(verify_release(&image, &hash).is_err());
        assert!(verify_release(b"MZ", &hash).is_err());
        image[0] = 0;
        assert!(verify_release(&image, &format!("{:x}", Sha256::digest(&image))).is_err());
    }
}
pub fn ask(text: &str) -> bool {
    unsafe {
        MessageBoxW(
            None,
            &HSTRING::from(text),
            w!("Taskbar Widget"),
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    }
}
pub fn take_over_old() -> Result<(), Error> {
    // The managed version listens for this named event. Signal it only during
    // an installation / migration explicitly selected in the install dialog.
    if let Ok(h) = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, w!("TaskbarWidget.Exit")) } {
        unsafe {
            let _ = SetEvent(h);
            let _ = CloseHandle(h);
        }
    }
    if let Ok(h) = unsafe { FindWindowW(w!("TaskbarWidget.Rust.Controller"), None) } {
        unsafe {
            let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    for _ in 0..50 {
        if unsafe { FindWindowW(w!("TaskbarWidget.Rust.Controller"), None) }.is_err()
            && unsafe {
                OpenMutexW(
                    SYNCHRONIZATION_ACCESS_RIGHTS(0x100000),
                    false,
                    w!("TaskbarWidget.Single"),
                )
            }
            .map(|h| unsafe {
                let _ = CloseHandle(h);
            })
            .is_err()
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err("The running widget is still using the installed executable.".into())
}
