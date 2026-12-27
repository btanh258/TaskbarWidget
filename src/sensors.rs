use std::{
    ffi::c_void,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{IO::DeviceIoControl, Threading::*},
    },
    core::{HSTRING, w},
};
fn open(path: &str, access: u32) -> Option<OwnedHandle> {
    let h = unsafe {
        CreateFileW(
            &HSTRING::from(path),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .ok()?;
    Some(unsafe { OwnedHandle::from_raw_handle(h.0) })
}
pub(crate) fn driver_present() -> bool {
    let file = unsafe {
        CreateFileW(
            w!(r"\\?\GLOBALROOT\Device\PawnIO"),
            0x80000000,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    };
    match file {
        Ok(h) => {
            unsafe {
                let _ = CloseHandle(h);
            }
            true
        }
        Err(e) => e.code() == windows::core::HRESULT::from_win32(ERROR_ACCESS_DENIED.0),
    }
}
fn control(h: &OwnedHandle, code: u32, input: &[u8], output: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    unsafe {
        DeviceIoControl(
            HANDLE(h.as_raw_handle()),
            code,
            (!input.is_empty()).then(|| input.as_ptr().cast()),
            input.len() as _,
            (!output.is_empty()).then(|| output.as_mut_ptr().cast()),
            output.len() as _,
            Some(&mut n),
            None,
        )
    }
    .ok()?;
    (n as usize <= output.len()).then_some(n as usize)
}
struct Package {
    driver: OwnedHandle,
    intel: bool,
    tj: f64,
    unit: Option<f64>,
    energy: Option<(Instant, u32)>,
    pci: Option<OwnedHandle>,
}
impl Package {
    fn new() -> Option<Self> {
        let vendor = std::env::var("PROCESSOR_IDENTIFIER").ok()?;
        let intel = vendor.contains("GenuineIntel");
        if !intel && !vendor.contains("AuthenticAMD") {
            return None;
        }
        let driver = open(r"\\?\GLOBALROOT\Device\PawnIO", 0xc0000000)?;
        let module: &[u8] = if intel {
            include_bytes!("../pawnio/IntelMSR.bin")
        } else {
            include_bytes!("../pawnio/AMDFamily17.bin")
        };
        control(&driver, 0xa1b22084, module, &mut [])?;
        let pci = if intel {
            None
        } else {
            unsafe { CreateMutexW(None, false, w!("Global\\Access_PCI")) }
                .ok()
                .map(|h| unsafe { OwnedHandle::from_raw_handle(h.0) })
        };
        let mut s = Self {
            driver,
            intel,
            tj: 100.,
            unit: None,
            energy: None,
            pci,
        };
        if intel && let Some(v) = s.read(b"ioctl_read_msr", 0x1a2) {
            let t = (v >> 16) & 255;
            if (60..=130).contains(&t) {
                s.tj = t as f64;
            }
        }
        Some(s)
    }
    fn read(&self, name: &[u8], reg: u64) -> Option<u64> {
        let mut req = [0; 40];
        req[..name.len()].copy_from_slice(name);
        req[32..].copy_from_slice(&reg.to_le_bytes());
        let mut out = [0; 8];
        (control(&self.driver, 0xa1b22104, &req, &mut out)? == 8).then(|| u64::from_le_bytes(out))
    }
    fn sample(&mut self) -> (Option<f64>, Option<f64>) {
        let temp = if self.intel {
            self.read(b"ioctl_read_msr", 0x1b1)
                .map(|v| self.tj - ((v >> 16) & 127) as f64)
        } else {
            self.pci.as_ref().and_then(|m| unsafe {
                let h = HANDLE(m.as_raw_handle());
                if !matches!(WaitForSingleObject(h, 20), WAIT_OBJECT_0 | WAIT_ABANDONED) {
                    return None;
                }
                let value = self.read(b"ioctl_read_smn", 0x59800);
                let _ = ReleaseMutex(h);
                value.map(|v| {
                    ((v >> 21) & 2047) as f64 / 8. - if v & 0x80000 != 0 { 49. } else { 0. }
                })
            })
        }
        .filter(|v| *v > 0. && *v < 125.);
        if self.unit.is_none() {
            self.unit = self
                .read(
                    b"ioctl_read_msr",
                    if self.intel { 0x606 } else { 0xc0010299 },
                )
                .map(|v| 1. / (1u64 << ((v >> 8) & 31)) as f64);
        }
        let watts = self
            .read(
                b"ioctl_read_msr",
                if self.intel { 0x611 } else { 0xc001029b },
            )
            .and_then(|value| {
                let now = Instant::now();
                let old = self.energy.replace((now, value as u32))?;
                Some(
                    (value as u32).wrapping_sub(old.1) as f64 * self.unit?
                        / now.duration_since(old.0).as_secs_f64(),
                )
            })
            .filter(|v| (0.0..1000.).contains(v));
        (temp, watts)
    }
}
fn system_disk() -> Option<(OwnedHandle, u32)> {
    let drive = std::env::var("SystemDrive").ok()?;
    let volume = open(&format!(r"\\.\{drive}"), 0)?;
    let mut b = [0; 128];
    if control(&volume, 0x00560000, &[], &mut b)? < 32 {
        return None;
    }
    let n = u32::from_le_bytes(b[8..12].try_into().ok()?);
    Some((open(&format!(r"\\.\PhysicalDrive{n}"), 0)?, n))
}
fn disk_temp(disk: &OwnedHandle) -> Option<i16> {
    let mut buf = [0; 568];
    let mut req = [0; 12];
    req[0] = 52;
    if let Some(n) = control(disk, 0x2d1400, &req, &mut buf)
        && n >= 24
    {
        let mut hottest = None;
        for s in buf[24..n]
            .as_chunks::<16>()
            .0
            .iter()
            .take(u16::from_le_bytes([buf[12], buf[13]]) as usize)
        {
            let t = i16::from_le_bytes([s[2], s[3]]);
            if (1..150).contains(&t) {
                if s[..2] == [0, 0] {
                    return Some(t);
                }
                hottest = Some(hottest.unwrap_or(t).max(t));
            }
        }
        if hottest.is_some() {
            return hottest;
        }
    }
    // Storage protocol-specific NVMe SMART / health information log.
    let mut q = [0u8; 560];
    for (offset, value) in [(0, 50u32), (8, 3), (12, 2), (16, 2), (24, 40), (28, 512)] {
        q[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    let n = control(disk, 0x2d1400, &q, &mut buf)?;
    if n < 48 {
        return None;
    }
    let p = 8usize.checked_add(u32::from_le_bytes(buf[24..28].try_into().ok()?) as usize)?;
    if p < 48 || u32::from_le_bytes(buf[28..32].try_into().ok()?) < 3 {
        return None;
    }
    let b = buf.get(..n)?.get(p + 1..p + 3)?;
    let t = i32::from(u16::from_le_bytes([b[0], b[1]])) - 273;
    (1..150).contains(&t).then_some(t as i16)
}
fn ata_temperature(disk: &OwnedHandle, n: u32) -> Option<i16> {
    let drive = u8::try_from(n).ok()?;
    let mut q = [0u8; 32];
    q[..4].copy_from_slice(&512u32.to_le_bytes());
    q[4..11].copy_from_slice(&[0xd0, 1, 1, 0x4f, 0xc2, 0xa0 | (drive << 4), 0xb0]);
    q[12] = drive;
    let mut b = [0; 528];
    if control(disk, 0x7c088, &q, &mut b)? < b.len() || b[4] != 0 {
        return None;
    }
    b[18..]
        .as_chunks::<12>()
        .0
        .iter()
        .take(30)
        .take_while(|a| a[0] != 0)
        .find(|a| matches!(a[0], 0xc2 | 0xbe) && (1..120).contains(&a[5]))
        .map(|a| i16::from(a[5]))
}
fn wmi_temperature() -> Option<i16> {
    use windows::{
        Win32::System::{Com::*, Ole::*, Variant::*, Wmi::*},
        core::{BSTR, w},
    };
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let read = || {
            let locator: IWbemLocator =
                CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
            let empty = BSTR::default();
            let service = locator
                .ConnectServer(
                    &BSTR::from(r"ROOT\WMI"),
                    &empty,
                    &empty,
                    &empty,
                    0,
                    &empty,
                    None,
                )
                .ok()?;
            let rows = service
                .ExecQuery(
                    &BSTR::from("WQL"),
                    &BSTR::from("SELECT VendorSpecific FROM MSStorageDriver_ATAPISmartData"),
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .ok()?;
            for _ in 0..32 {
                let mut row = [None];
                let mut n = 0;
                rows.Next(1500, &mut row, &mut n).ok().ok()?;
                let obj = row[0].take()?;
                let mut v = VARIANT::default();
                obj.Get(w!("VendorSpecific"), 0, &mut v, None, None).ok()?;
                let inner = &v.Anonymous.Anonymous;
                if inner.vt != (VT_ARRAY | VT_UI1) {
                    continue;
                }
                let a = inner.Anonymous.parray;
                if a.is_null() || SafeArrayGetDim(a) != 1 || SafeArrayGetElemsize(a) != 1 {
                    continue;
                }
                let len = i64::from(SafeArrayGetUBound(a, 1).ok()?)
                    - i64::from(SafeArrayGetLBound(a, 1).ok()?)
                    + 1;
                if !(14..=65536).contains(&len) {
                    continue;
                }
                let mut p = std::ptr::null_mut();
                SafeArrayAccessData(a, &mut p).ok()?;
                let t = if p.is_null() {
                    None
                } else {
                    let data = std::slice::from_raw_parts(p.cast::<u8>(), len as usize);
                    data[2..]
                        .as_chunks::<12>()
                        .0
                        .iter()
                        .take(30)
                        .find(|a| matches!(a[0], 0xc2 | 0xbe) && (1..120).contains(&a[5]))
                        .map(|a| i16::from(a[5]))
                };
                let _ = SafeArrayUnaccessData(a);
                if t.is_some() {
                    return t;
                }
            }
            None
        };
        let t = read();
        CoUninitialize();
        t
    }
}
#[repr(C)]
struct OpenAdapter {
    luid: LUID,
    handle: u32,
}
#[repr(C)]
struct Query {
    handle: u32,
    kind: u32,
    data: *mut c_void,
    size: u32,
}
#[repr(C)]
#[derive(Default)]
struct Performance {
    index: u32,
    memory: u64,
    max_memory: u64,
    max_oc: u64,
    bw: u64,
    pcie: u64,
    fan: u32,
    power: u32,
    temp: u32,
    state: u8,
}
#[link(name = "gdi32")]
unsafe extern "system" {
    fn D3DKMTOpenAdapterFromLuid(open: *mut OpenAdapter) -> i32;
    fn D3DKMTCloseAdapter(adapter: *const u32) -> i32;
    fn D3DKMTQueryAdapterInfo(query: *const Query) -> i32;
}
struct Adapter {
    key: String,
    handle: u32,
}
impl Drop for Adapter {
    fn drop(&mut self) {
        unsafe {
            D3DKMTCloseAdapter(&self.handle);
        }
    }
}
impl Adapter {
    fn new(key: &str) -> Option<Self> {
        let (hi, lo) = key.strip_prefix("luid_0x")?.split_once("_0x")?;
        let luid = LUID {
            HighPart: u32::from_str_radix(hi, 16).ok()? as i32,
            LowPart: u32::from_str_radix(lo, 16).ok()?,
        };
        let mut open = OpenAdapter { luid, handle: 0 };
        (unsafe { D3DKMTOpenAdapterFromLuid(&mut open) } == 0).then(|| Self {
            key: key.into(),
            handle: open.handle,
        })
    }
}
#[derive(Default)]
pub struct Gpu {
    pub temp: Option<f64>,
    pub watts: Option<f64>,
    pub clock: Option<u32>,
    pub memory: Option<u32>,
}
pub struct Sensors {
    package: Option<Package>,
    next_probe: Instant,
    disk: std::cell::OnceCell<Option<(OwnedHandle, u32)>>,
    last_disk: Option<(Instant, Option<i16>)>,
    wmi_failed: bool,
    adapter: Option<Adapter>,
    vendor: std::cell::OnceCell<crate::gpu::Vendor>,
}
impl Sensors {
    pub fn new() -> Self {
        Self {
            package: None,
            next_probe: Instant::now(),
            disk: Default::default(),
            last_disk: None,
            wmi_failed: false,
            adapter: None,
            vendor: Default::default(),
        }
    }
    pub fn cpu(&mut self) -> (Option<f64>, Option<f64>) {
        if self.package.is_none() && Instant::now() >= self.next_probe {
            self.package = Package::new();
            self.next_probe = Instant::now() + Duration::from_secs(30);
        }
        self.package
            .as_mut()
            .map(Package::sample)
            .unwrap_or_default()
    }
    pub fn gpu_details(&self) -> String {
        self.vendor
            .get()
            .map(|v| v.details())
            .unwrap_or_else(|| "GPU sensors inactive".into())
    }
    pub fn gpu(&mut self, key: Option<&str>, metrics: crate::gpu::Metrics) -> Gpu {
        let mut result = self
            .vendor
            .get_or_init(crate::gpu::Vendor::new)
            .sample(key, metrics);
        if !metrics.temperature && (!metrics.memory || result.memory.is_some()) {
            return result;
        }
        let Some(key) = key else { return result };
        if self.adapter.as_ref().is_none_or(|a| a.key != key) {
            self.adapter = Adapter::new(key);
        }
        if let Some(a) = &self.adapter {
            let mut p = Performance::default();
            let q = Query {
                handle: a.handle,
                kind: 62,
                data: (&raw mut p).cast(),
                size: size_of::<Performance>() as _,
            };
            let rc = unsafe { D3DKMTQueryAdapterInfo(&q) };
            if rc == 0 {
                if metrics.temperature && (1..1500).contains(&p.temp) {
                    result.temp = Some(f64::from(p.temp) / 10.);
                }
                if metrics.memory
                    && result.memory.is_none()
                    && (1_000_000..10_000_000_000).contains(&p.memory)
                {
                    result.memory = Some((p.memory / 1_000_000) as _);
                }
            } else if rc as u32 == 0xc0000008 {
                self.adapter = None;
            }
        }
        result
    }
    pub fn ssd(&mut self) -> Option<i16> {
        if let Some((at, v)) = self.last_disk
            && at.elapsed() < Duration::from_secs(15)
        {
            return v;
        }
        let v = self
            .disk
            .get_or_init(system_disk)
            .as_ref()
            .and_then(|(disk, n)| disk_temp(disk).or_else(|| ata_temperature(disk, *n)))
            .or_else(|| {
                if self.wmi_failed {
                    return None;
                }
                let t = wmi_temperature();
                self.wmi_failed = t.is_none();
                t
            });
        self.last_disk = Some((Instant::now(), v));
        v
    }
}
