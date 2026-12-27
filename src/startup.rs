// A portable startup entry launches the actual file at normal integrity.
// UAC is requested by that file, never by a new elevated scheduled task.
use crate::maintenance::{self, Error};
use std::{ffi::OsString, os::windows::ffi::OsStrExt, path::Path};
use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, VARIANT_FALSE},
        System::{Com::*, Registry::*, TaskScheduler::*, Variant::VARIANT},
    },
    core::{BSTR, Interface, PCWSTR, w},
};

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const VALUE: PCWSTR = w!("TaskbarWidget");

fn command(exe: &Path) -> Vec<u16> {
    let mut cmd = OsString::from("\"");
    cmd.push(exe);
    cmd.push("\" --portable");
    cmd.encode_wide().chain([0]).collect()
}

fn registered() -> Result<Option<Vec<u16>>, Error> {
    let mut data = vec![0u16; 1024];
    let mut size = (data.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            VALUE,
            RRF_RT_REG_SZ,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    status.ok()?;
    data.truncate(size as usize / 2);
    Ok(Some(data))
}

// Only recognize the single-action, per-user task from older installations.
// Leave it alone until the user explicitly changes the startup setting.
fn legacy_task() -> Result<Option<IRegisteredTask>, Error> {
    let old = maintenance::protected()?;
    if !old.is_file() {
        return Ok(None);
    }
    let sid = maintenance::user_sid()?;
    unsafe {
        let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let empty = VARIANT::default();
        svc.Connect(&empty, &empty, &empty, &empty)?;
        let folder = svc.GetFolder(&BSTR::from("\\"))?;
        let task = match folder.GetTask(&BSTR::from(format!("TaskbarWidget-{sid}"))) {
            Ok(task) => task,
            Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if task.Enabled()? == VARIANT_FALSE {
            return Ok(None);
        }
        let actions = task.Definition()?.Actions()?;
        let mut count = 0;
        actions.Count(&mut count)?;
        if count != 1 {
            return Ok(None);
        }
        let exec: IExecAction = actions.get_Item(1)?.cast()?;
        let (mut path, mut args) = (BSTR::new(), BSTR::new());
        exec.Path(&mut path)?;
        exec.Arguments(&mut args)?;
        if !path
            .to_string()
            .eq_ignore_ascii_case(&old.to_string_lossy())
            || args.to_string() != "--admin-logon"
        {
            return Ok(None);
        }
        Ok(Some(task))
    }
}

struct Apartment;
impl Apartment {
    fn enter() -> Result<Self, Error> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

// An entry for a previously installed or moved copy must not make this
// executable appear registered. Opting in rebinds startup to the current file.
fn matches_current(entry: Option<&[u16]>, exe: &Path) -> bool {
    entry.is_some_and(|data| data == command(exe))
}

pub fn enabled() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if matches_current(registered().ok().flatten().as_deref(), &exe) {
        return true;
    }
    if maintenance::protected().ok().as_ref() != Some(&exe) {
        return false;
    }
    let Ok(_apartment) = Apartment::enter() else {
        return false;
    };
    matches!(legacy_task(), Ok(Some(_)))
}

fn write_run(data: Option<&[u16]>) -> Result<(), Error> {
    unsafe {
        match data {
            Some(data) => RegSetKeyValueW(
                HKEY_CURRENT_USER,
                RUN,
                VALUE,
                REG_SZ.0,
                Some(data.as_ptr().cast()),
                std::mem::size_of_val(data) as _,
            )
            .ok()?,
            None => RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, VALUE).ok()?,
        }
    }
    Ok(())
}

pub fn toggle() -> Result<(), Error> {
    let exe = std::env::current_exe()?;
    let run = registered()?;
    let _apartment = Apartment::enter()?;
    let old = legacy_task()?;
    let disable = matches_current(run.as_deref(), &exe)
        || (old.is_some() && maintenance::protected()? == exe);
    let data = command(&exe);
    if !disable && data.len() > 261 {
        return Err("Move the widget to a shorter path before enabling Windows startup.".into());
    }
    let changed = !disable || run.is_some();
    if changed {
        write_run((!disable).then_some(data.as_slice()))?;
    }
    if let Some(task) = old
        && let Err(error) = unsafe { task.SetEnabled(VARIANT_FALSE) }
    {
        if changed {
            write_run(run.as_deref())?;
        }
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_keeps_the_actual_portable_name() {
        let exe = Path::new(r"D:\Widget Test\Pin của tôi.exe");
        let data = command(exe);
        assert!(matches_current(Some(&data), exe));
        assert!(!matches_current(Some(&data), Path::new("different.exe")));
        assert!(!matches_current(None, exe));
        assert_eq!(
            String::from_utf16(&data).unwrap(),
            "\"D:\\Widget Test\\Pin của tôi.exe\" --portable\0"
        );
    }
}
