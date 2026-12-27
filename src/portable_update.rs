use crate::maintenance::{Error, system_dir};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{self, BufRead, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};
use windows::Win32::{
    Foundation::{GENERIC_READ, HANDLE, WAIT_OBJECT_0},
    Storage::FileSystem::*,
    System::{Diagnostics::ToolHelp::*, Threading::*},
};
use windows::core::PWSTR;

// Keep every directory name stable until the next process takes over. An
// elevated updater must never follow a substituted junction or executable.
fn pin_directories(dir: &Path) -> io::Result<Vec<File>> {
    let mut pins = Vec::new();
    for part in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let file = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY.0)
            .share_mode(if part == dir {
                FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0
            } else {
                FILE_SHARE_READ.0
            })
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(part)?;
        if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(io::Error::other(
                "Move the portable widget to a folder without junctions or symbolic links to update it.",
            ));
        }
        pins.push(file);
    }
    Ok(pins)
}

fn image_file(path: &Path, rename: bool) -> io::Result<File> {
    let (access, sharing) = if rename {
        (GENERIC_READ.0 | DELETE.0, FILE_SHARE_READ.0)
    } else {
        (GENERIC_READ.0, FILE_SHARE_READ.0)
    };
    let file = OpenOptions::new()
        .access_mode(access)
        .share_mode(sharing)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err(io::Error::other(
            "The portable executable must be a regular file.",
        ));
    }
    Ok(file)
}

fn verified_image(path: &Path, digest: &str, rename: bool) -> Result<File, Error> {
    let mut file = image_file(path, rename)?;
    let mut hash = Sha256::new();
    io::copy(&mut file, &mut hash)?;
    if format!("{:x}", hash.finalize()) != digest {
        return Err("The portable update failed SHA-256 verification.".into());
    }
    Ok(file)
}

// Win32 reads FileName as a terminated UTF-16 string even though
// FileNameLength counts only the bytes before the terminator.
fn rename_info(destination: &Path) -> Result<Vec<usize>, Error> {
    let name: Vec<u16> = destination.as_os_str().encode_wide().collect();
    let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let name_bytes = name.len() * size_of::<u16>();
    // Always reserve a zero WCHAR. Word alignment may add no padding at all.
    let bytes = offset + name_bytes + size_of::<u16>();
    let mut buffer = vec![
        0usize;
        bytes
            .max(size_of::<FILE_RENAME_INFO>())
            .div_ceil(size_of::<usize>())
    ];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    unsafe {
        (*info).FileNameLength = name_bytes.try_into()?;
        let filename = buffer.as_mut_ptr().cast::<u8>().add(offset).cast::<u16>();
        std::ptr::copy_nonoverlapping(name.as_ptr(), filename, name.len());
    }
    Ok(buffer)
}

// Rename the open file itself. Never follow or replace an existing destination.
fn rename_open(file: &File, destination: &Path) -> Result<(), Error> {
    let buffer = rename_info(destination)?;
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileRenameInfo,
            buffer.as_ptr().cast(),
            (buffer.len() * size_of::<usize>()).try_into()?,
        )?;
    }
    Ok(())
}

pub fn stage(bytes: &[u8], digest: &str) -> Result<(), Error> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().ok_or("Missing portable folder")?;
    let _pins = pin_directories(dir)?;
    let mut staged = tempfile::Builder::new()
        .prefix(".TaskbarWidget-update-")
        .suffix(".exe")
        .tempfile_in(dir)?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    let mut path = staged.into_temp_path();
    let lock = verified_image(&path, digest, false)?;
    let mut helper = Command::new(&*path)
        .arg("--finish-portable-update")
        .current_dir(system_dir()?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    drop(lock);
    writeln!(helper.stdin.take().unwrap(), "{digest}")?;
    let stdout = helper.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let result = io::BufReader::new(stdout)
            .read_line(&mut line)
            .map(|_| line);
        let _ = tx.send(result);
    });
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(Ok(line)) if line.trim_end() == "READY" => {}
        other => {
            let _ = helper.kill();
            let _ = helper.wait();
            let reason = match other {
                Ok(Ok(line)) => line.trim().to_owned(),
                Ok(Err(e)) => e.to_string(),
                Err(e) => e.to_string(),
            };
            return Err(format!("Could not stage the portable update. {reason}").into());
        }
    }
    path.disable_cleanup(true);
    Ok(())
}

// Only the process that launched this helper can be the update target.
fn parent_image() -> Result<(OwnedHandle, PathBuf), Error> {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let _snapshot = OwnedHandle::from_raw_handle(snapshot.0);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as _,
            ..Default::default()
        };
        Process32FirstW(snapshot, &mut entry)?;
        while entry.th32ProcessID != std::process::id() {
            Process32NextW(snapshot, &mut entry)?;
        }
        let process = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            entry.th32ParentProcessID,
        )?;
        let handle = OwnedHandle::from_raw_handle(process.0);
        let mut name = vec![0u16; 32768];
        let mut len = name.len() as u32;
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(name.as_mut_ptr()),
            &mut len,
        )?;
        Ok((
            handle,
            std::ffi::OsString::from_wide(&name[..len as usize]).into(),
        ))
    }
}

pub fn finish() -> Result<(), Error> {
    let mut ready = false;
    let result = handoff(&mut ready);
    if !ready && let Err(error) = result {
        // The old widget is still running and will present this error.
        writeln!(io::stdout(), "{error}")?;
        return Ok(());
    }
    result
}

fn handoff(ready: &mut bool) -> Result<(), Error> {
    let mut digest = String::new();
    io::stdin().read_line(&mut digest)?;
    let digest = digest.trim_end();
    let staged = std::env::current_exe()?;
    let (parent, target) = parent_image()?;
    let dir = target.parent().ok_or("Missing portable folder")?;
    if staged.parent() != Some(dir)
        || staged == target
        || !staged
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with(".TaskbarWidget-update-") && s.ends_with(".exe"))
    {
        return Err("Unexpected portable update location.".into());
    }
    let _pins = pin_directories(dir)?;
    let image = verified_image(&staged, digest, true)?;
    let old = image_file(&target, true)?;
    let backup = staged.with_extension("bak");
    writeln!(io::stdout(), "READY")?;
    io::stdout().flush()?;
    *ready = true;
    if unsafe { WaitForSingleObject(HANDLE(parent.as_raw_handle()), 30000) } != WAIT_OBJECT_0 {
        return Err("The previous portable widget did not exit.".into());
    }
    rename_open(&old, &backup)
        .map_err(|e| format!("Could not back up the current widget before updating. {e}"))?;
    let install = rename_open(&image, &target);
    drop(image);
    if let Err(error) = install {
        rename_open(&old, &target)?;
        return Err(format!(
            "Could not rename the update. The original file was restored. {error}"
        )
        .into());
    }
    let launch = (|| -> Result<(), Error> {
        let _lock = verified_image(&target, digest, false)?;
        Command::new(&target)
            .arg("--portable")
            .current_dir(system_dir()?)
            .spawn()?;
        Ok(())
    })();
    if let Err(error) = launch {
        // Reopen only our verified image before moving it out of the way.
        rename_open(&verified_image(&target, digest, true)?, &staged)?;
        rename_open(&old, &target)?;
        return Err(error);
    }
    // Delete the old image by handle so a substituted name is never removed.
    let disposition = FILE_DISPOSITION_INFO {
        DeleteFile: true.into(),
    };
    unsafe {
        SetFileInformationByHandle(
            HANDLE(old.as_raw_handle()),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn rename_path_includes_terminator_for_every_alignment() {
        use super::*;
        // The original failure used a 110 UTF-16 unit backup path, for which
        // the header and name exactly fill 30 words on x64.
        for len in 92..=112 {
            let prefix = r"C:\Program Files\Thử 🖥\";
            let suffix = r"\.TaskbarWidget-update-123456.bak";
            let fill = len - prefix.encode_utf16().count() - suffix.len();
            let path = format!("{prefix}{}{suffix}", "x".repeat(fill));
            let buf = rename_info(Path::new(&path)).unwrap();
            let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
            assert!(std::mem::size_of_val(buf.as_slice()) >= offset + (len + 1) * 2);
            let info = buf.as_ptr().cast::<FILE_RENAME_INFO>();
            unsafe {
                assert_eq!((*info).FileNameLength as usize, len * 2);
                let first = buf.as_ptr().cast::<u8>().add(offset).cast::<u16>();
                let name = std::slice::from_raw_parts(first, len + 1);
                assert!(name.iter().copied().eq(path.encode_utf16().chain([0])));
            }
        }
    }
}
