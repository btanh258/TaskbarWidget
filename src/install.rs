use std::os::windows::ffi::OsStrExt;
use std::{ffi::OsStr, fs, io, path::PathBuf, process::Command};
use windows::{
    Win32::{
        System::{Com::*, Registry::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, Interface, PCWSTR, w},
};
const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE: PCWSTR = w!("TaskbarWidget");
pub fn startup_enabled() -> bool {
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            VALUE,
            RRF_RT_REG_SZ,
            None,
            None,
            None,
        )
        .is_ok()
    }
}
pub fn startup(on: bool) -> io::Result<()> {
    if !on {
        return unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, VALUE) }
            .ok()
            .map_err(io::Error::other);
    }
    let mut cmd = std::ffi::OsString::from("\"");
    cmd.push(std::env::current_exe()?);
    cmd.push("\" --portable");
    let data: Vec<_> = cmd.encode_wide().chain([0]).collect();
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            RUN,
            VALUE,
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as _,
        )
    }
    .ok()
    .map_err(io::Error::other)
}
pub fn installed() -> io::Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var_os("LOCALAPPDATA").ok_or_else(|| io::Error::other("LOCALAPPDATA missing"))?,
    )
    .join("Programs")
    .join("TaskbarWidget")
    .join("TaskbarWidget.exe"))
}
pub fn uninstall(admin: bool) -> Result<(), crate::maintenance::Error> {
    if crate::maintenance::elevated() {
        return Err("Open the installed widget without elevation to uninstall.".into());
    }
    if std::env::current_exe()? != installed()? {
        return Err("Open the installed copy to uninstall it.".into());
    }
    if admin || crate::maintenance::protected()?.is_file() {
        crate::maintenance::task("cleanup")?;
    }
    if startup_enabled() {
        startup(false)?;
    }
    let shortcut = crate::maintenance::known(&FOLDERID_Programs)?.join("Taskbar Widget.lnk");
    let settings = crate::settings::Settings::path();
    for path in [
        shortcut,
        settings.clone(),
        settings.with_file_name("last-check.txt"),
    ] {
        if path.is_file() {
            fs::remove_file(path)?;
        }
    }
    self_replace::self_delete()?;
    Ok(())
}
pub fn offer() -> Result<bool, Box<dyn std::error::Error>> {
    let path = installed()?;
    let current = std::env::current_exe()?;
    if current == path {
        return Ok(true);
    }
    let answer = unsafe {
        MessageBoxW(
            None,
            w!(
                "Install Taskbar Widget for this user and start it with Windows?\n\nChoose No to run the portable widget."
            ),
            w!("Taskbar Widget"),
            MB_YESNOCANCEL | MB_ICONQUESTION,
        )
    };
    if answer != IDYES {
        return Ok(answer == IDNO);
    }
    if crate::maintenance::elevated() {
        return Err("Install from the normal Windows account to register per-user startup.".into());
    }
    crate::maintenance::take_over_old()?;
    fs::create_dir_all(path.parent().unwrap())?;
    let staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    fs::copy(current, staged.path())?;
    staged.persist(&path)?;
    let programs = PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA missing")?)
        .join("Microsoft/Windows/Start Menu/Programs/Taskbar Widget.lnk");
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let shortcut: windows::core::Result<()> = (|| {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(path.as_os_str()))?;
            link.cast::<IPersistFile>()?
                .Save(&HSTRING::from(programs.as_os_str()), true)?;
            Ok(())
        })();
        CoUninitialize();
        shortcut?;
    }
    Command::new(path)
        .args([OsStr::new("--welcome"), OsStr::new("--enable-startup")])
        .spawn()?;
    Ok(false)
}
