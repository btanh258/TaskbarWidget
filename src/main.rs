#![windows_subsystem = "windows"]
// Each Win32 callback runs on its registering thread. Win32 operations are
// contained in the platform modules, with owned buffers kept across each call.
mod devices;
mod drawing;
mod flyout;
mod gpu;
mod hid;
mod install;
mod layout;
mod maintenance;
mod monitor;
mod portable_update;
mod sensors;
mod settings;
mod ui;
mod usb;
mod worker;
use std::{ffi::OsString, path::Path, thread, time::Duration};
use windows::{
    Win32::UI::WindowsAndMessaging::*,
    core::{HSTRING, w},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    pub key: String,
    pub name: String,
    pub value: String,
    pub battery: Option<u8>,
    pub charging: bool,
    pub source: &'static str,
}
impl Reading {
    fn metric(key: &str, name: &str, value: String) -> Self {
        Self {
            key: format!("sys:{key}"),
            name: name.into(),
            value,
            battery: None,
            charging: false,
            source: "System",
        }
    }
    fn battery(key: String, name: String, pct: u8, charging: bool) -> Self {
        let source = match key.split(':').next() {
            Some("win") => "Windows",
            Some("demo") => "Demo",
            Some("logi") => "Logitech",
            Some("razer") => "Razer",
            Some("atk") => "ATK",
            Some("mchose") => "MCHOSE",
            Some("hyperx") => "HyperX",
            Some("steelseries") => "SteelSeries",
            _ => "HID",
        };
        Self {
            key,
            source,
            name,
            value: format!("{pct}%"),
            battery: Some(pct),
            charging,
        }
    }
}
fn demo(system: bool) -> Vec<Reading> {
    if system {
        [
            ("cpu", "CPU", "12% 54°"),
            ("cpupower", "CPU power", "20W"),
            ("gpu", "GPU", "4% 44°"),
            ("gpupower", "GPU power", "120W"),
            ("ram", "RAM", "61% 9.8/16.0 GB"),
            ("vram", "VRAM", "6% 0.5/8.0 GB"),
            ("disk", "Disk", "12%"),
            ("ssd", "SSD", "38°"),
            ("gpuclk", "GPU clock", "2100MHz"),
            ("memclk", "VRAM clock", "1800MHz"),
            ("net", "NET", "↓1.2M ↑320K"),
        ]
        .map(|(k, n, v)| Reading::metric(k, n, v.into()))
        .to_vec()
    } else {
        [
            ("demo:1", "Demo Headphones", 30, false),
            ("demo:3", "Demo Keyboard", 64, true),
            ("demo:2", "Demo Mouse", 93, false),
            ("demo:4", "Demo Phone", 78, false),
            ("demo:5", "Demo Smartphone", 45, false),
        ]
        .map(|(k, n, p, c)| Reading::battery(k.into(), n.into(), p, c))
        .to_vec()
    }
}
fn dump(path: &Path, demo_mode: bool) -> std::io::Result<()> {
    let mut out = String::from("Taskbar Widget / Rust\r\n");
    let (metrics, devices) = if demo_mode {
        (demo(true), demo(false))
    } else {
        let batteries = thread::spawn(|| {
            let rows = devices::scan().map_err(|e| e.to_string());
            let hid = usb::Scanner::default().scan();
            let diagnostic = format!(
                "Windows Bluetooth: {}; HID / G HUB readings: {}",
                rows.as_ref()
                    .map(|v| v.len().to_string())
                    .unwrap_or_else(|e| e.clone()),
                hid.len()
            );
            let mut all = rows.unwrap_or_default();
            all.extend(hid);
            (all, diagnostic)
        });
        let mut m = monitor::Monitor::new(monitor::Demand::ALL);
        m.sample();
        thread::sleep(Duration::from_secs(1));
        let s = m.sample();
        out += &m.gpu_details();
        out += "\r\n";
        let (b, note) = batteries
            .join()
            .map_err(|_| std::io::Error::other("device scan failed"))?;
        out += &note;
        out += "\r\n";
        (s, b)
    };
    for r in metrics.iter().chain(&devices) {
        out += &format!(
            "{}\t{}\t{}{}\r\n",
            r.key,
            r.name,
            r.value,
            if r.charging { " (charging)" } else { "" }
        );
    }
    for k in [
        "cpu", "cpupower", "gpu", "gpupower", "gpuclk", "ram", "vram", "memclk", "ssd", "disk",
        "net",
    ] {
        if !metrics.iter().any(|r| r.key == format!("sys:{k}")) {
            out += &format!("sys:{k}\tNo reading available\r\n");
        }
    }
    std::fs::write(path, out)
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let has = |s: &str| args.iter().any(|a| a == s);
    if args.as_slice() == [OsString::from("--finish-portable-update")] {
        return portable_update::finish();
    }
    if let Some(i) = args.iter().position(|s| s == "--dump") {
        let path = args.get(i + 1).ok_or("--dump requires an output path")?;
        return Ok(dump(Path::new(path), has("--demo"))?);
    }
    if has("/configure-startup") {
        if args.len() != 3 {
            return Err("Missing startup mode or user SID.".into());
        }
        return maintenance::configure(
            args[1].to_str().unwrap_or(""),
            args[2].to_str().unwrap_or(""),
        );
    }
    if has("/install-pawnio") {
        return maintenance::install_driver();
    }
    let admin = has("--admin-logon")
        && std::env::current_exe()? == maintenance::protected()?
        && maintenance::elevated();
    if admin {
        maintenance::take_over_old()?;
    }
    if !admin && !has("--portable") && !has("--demo") && !install::offer()? {
        return Ok(());
    }
    if has("--enable-startup") && std::env::current_exe()? == install::installed()? {
        if settings::Settings::load().admin {
            maintenance::task("on")?;
            if install::startup_enabled() {
                install::startup(false)?
            }
        } else {
            install::startup(true)?;
        }
    }
    ui::run(
        has("--demo"),
        has("--welcome") || has("--demo-settings"),
        has("--demo-settings"),
    )?;
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        if std::env::args_os().any(|a| a == "--dump") {
            eprintln!("{e}");
        } else {
            unsafe {
                MessageBoxW(
                    None,
                    &HSTRING::from(e.to_string()),
                    w!("Taskbar Widget"),
                    MB_ICONERROR,
                );
            }
        }
        std::process::exit(1)
    }
}
