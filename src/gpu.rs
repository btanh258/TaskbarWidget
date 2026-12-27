use crate::sensors::Gpu;
use libloading::Library;
use std::{collections::HashMap, ffi::c_void, path::PathBuf};
use windows::Win32::Graphics::Dxgi::*;
fn system_library(name: &str) -> Option<Library> {
    let mut buffer = [0u16; 512];
    let n = unsafe {
        windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut buffer))
    } as usize;
    if n == 0 || n >= buffer.len() {
        return None;
    }
    unsafe { Library::new(PathBuf::from(String::from_utf16_lossy(&buffer[..n])).join(name)) }.ok()
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Metrics {
    pub temperature: bool,
    pub power: bool,
    pub clock: bool,
    pub memory: bool,
}
impl Metrics {
    pub const ALL: Self = Self {
        temperature: true,
        power: true,
        clock: true,
        memory: true,
    };
    pub fn any(self) -> bool {
        self.temperature || self.power || self.clock || self.memory
    }
}

struct Nvml {
    lib: Library,
    devices: Vec<*mut c_void>,
}
impl Nvml {
    fn new() -> Option<Self> {
        unsafe {
            let lib = system_library("nvml.dll")?;
            let init = lib
                .get::<unsafe extern "C" fn() -> i32>(b"nvmlInit_v2")
                .ok()?;
            let handle = lib
                .get::<unsafe extern "C" fn(u32, *mut *mut c_void) -> i32>(
                    b"nvmlDeviceGetHandleByIndex_v2",
                )
                .ok()?;
            if init() != 0 {
                return None;
            }
            let mut devices = vec![];
            for i in 0..64 {
                let mut d = std::ptr::null_mut();
                if handle(i, &mut d) != 0 {
                    break;
                }
                devices.push(d);
            }
            Some(Self { lib, devices })
        }
    }
    fn sample(&self, luid: &str, want: Metrics) -> Gpu {
        unsafe {
            let Some(d) = self.devices.iter().find(|&&d| {
                type Luid = unsafe extern "C" fn(*mut c_void, *mut u8, u32, *mut u32) -> i32;
                if let Ok(f) = self.lib.get::<Luid>(b"nvmlDeviceGetLuid") {
                    let mut b = [0; 8];
                    let mut node = 0;
                    if f(d, b.as_mut_ptr(), 8, &mut node) == 0 {
                        return format!(
                            "luid_0x{:08x}_0x{:08x}",
                            u32::from_le_bytes(b[4..].try_into().unwrap()),
                            u32::from_le_bytes(b[..4].try_into().unwrap())
                        ) == luid;
                    }
                }
                self.devices.len() == 1
            }) else {
                return Gpu::default();
            };
            type Value = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;
            let get = |sym: &[u8], kind| {
                let f = self.lib.get::<Value>(sym).ok()?;
                let mut v = 0;
                (f(*d, kind, &mut v) == 0 && v > 0).then_some(v)
            };
            let watts = if want.power {
                self.lib
                    .get::<unsafe extern "C" fn(*mut c_void, *mut u32) -> i32>(
                        b"nvmlDeviceGetPowerUsage",
                    )
                    .ok()
                    .and_then(|f| {
                        let mut v = 0;
                        (f(*d, &mut v) == 0 && v > 0).then_some(v as f64 / 1000.)
                    })
            } else {
                None
            };
            Gpu {
                temp: if want.temperature {
                    get(b"nvmlDeviceGetTemperature", 0).map(f64::from)
                } else {
                    None
                },
                watts,
                clock: if want.clock {
                    get(b"nvmlDeviceGetClockInfo", 0)
                } else {
                    None
                },
                memory: if want.memory {
                    get(b"nvmlDeviceGetClockInfo", 2)
                } else {
                    None
                },
            }
        }
    }
}
impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            if let Ok(f) = self
                .lib
                .get::<unsafe extern "C" fn() -> i32>(b"nvmlShutdown")
            {
                f();
            }
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Info {
    size: i32,
    index: i32,
    udid: [u8; 256],
    bus: i32,
    device: i32,
    function: i32,
    vendor: i32,
    name: [u8; 256],
    display: [u8; 256],
    present: i32,
    exist: i32,
    paths: [u8; 768],
    display_index: i32,
}
type Context = *mut c_void;
struct Adl {
    lib: Library,
    ctx: Context,
    adapters: Vec<Info>,
}
unsafe extern "system" fn allocate(n: i32) -> *mut c_void {
    if n <= 0 {
        return std::ptr::null_mut();
    }
    unsafe { windows::Win32::System::Com::CoTaskMemAlloc(n as usize) }
}
impl Adl {
    fn new() -> Option<Self> {
        unsafe {
            let lib = system_library("atiadlxx.dll").or_else(|| system_library("atiadlxy.dll"))?;
            type Create = unsafe extern "C" fn(
                unsafe extern "system" fn(i32) -> *mut c_void,
                i32,
                *mut Context,
            ) -> i32;
            let mut ctx = std::ptr::null_mut();
            if lib.get::<Create>(b"ADL2_Main_Control_Create").ok()?(allocate, 1, &mut ctx) != 0 {
                return None;
            }
            let mut s = Self {
                lib,
                ctx,
                adapters: vec![],
            };
            let mut n = 0;
            if s.lib
                .get::<unsafe extern "C" fn(Context, *mut i32) -> i32>(
                    b"ADL2_Adapter_NumberOfAdapters_Get",
                )
                .ok()?(ctx, &mut n)
                != 0
                || !(1..=256).contains(&n)
            {
                return None;
            }
            let mut blank: Info = std::mem::zeroed();
            blank.size = size_of::<Info>() as i32;
            s.adapters.resize(n as usize, blank);
            if s.lib
                .get::<unsafe extern "C" fn(Context, *mut Info, i32) -> i32>(
                    b"ADL2_Adapter_AdapterInfo_Get",
                )
                .ok()?(ctx, s.adapters.as_mut_ptr(), n * blank.size)
                != 0
            {
                return None;
            }
            Some(s)
        }
    }
    fn sample(&self, name: &str, want: Metrics) -> Gpu {
        unsafe {
            let mut result = Gpu::default();
            let mut bus = None;
            let matching: Vec<_> = self
                .adapters
                .iter()
                .filter(|a| {
                    let n = a.name.split(|v| *v == 0).next().unwrap_or_default();
                    (a.present != 0 || a.exist != 0) && n.eq_ignore_ascii_case(name.as_bytes())
                })
                .collect();
            for a in &matching {
                let id = (a.bus, a.device, a.function);
                if bus.replace(id).is_some_and(|v| v != id) {
                    return result;
                }
            }
            for a in matching {
                type Query = unsafe extern "C" fn(Context, i32, *mut i32) -> i32;
                type One = unsafe extern "C" fn(Context, i32, i32, *mut i32) -> i32;
                let mut log = [0i32; 513];
                log[0] = size_of_val(&log) as i32;
                let ok = self
                    .lib
                    .get::<Query>(b"ADL2_New_QueryPMLogData_Get")
                    .is_ok_and(|f| f(self.ctx, a.index, log.as_mut_ptr()) == 0);
                let sensor = |id: usize| {
                    (ok && log[1 + id * 2] != 0 && log[2 + id * 2] > 0)
                        .then_some(log[2 + id * 2] as u32)
                };
                let query = |sym: &[u8], kind| {
                    let f = self.lib.get::<One>(sym).ok()?;
                    let mut v = 0;
                    (f(self.ctx, a.index, kind, &mut v) == 0 && v > 0).then_some(v)
                };
                if want.power {
                    result.watts = result
                        .watts
                        .or_else(|| {
                            sensor(73)
                                .or_else(|| sensor(23))
                                .filter(|v| *v < 1000)
                                .map(f64::from)
                        })
                        .or_else(|| {
                            (0..4).find_map(|i| {
                                query(b"ADL2_Overdrive6_CurrentPower_Get", i)
                                    .filter(|v| *v < 256000)
                                    .map(|v| v as f64 / 256.)
                            })
                        });
                }
                if want.temperature {
                    result.temp = result
                        .temp
                        .or_else(|| {
                            sensor(8)
                                .or_else(|| sensor(28))
                                .filter(|v| *v < 150)
                                .map(f64::from)
                        })
                        .or_else(|| {
                            query(b"ADL2_OverdriveN_Temperature_Get", 1)
                                .map(|v| v as f64 / 1000.)
                                .filter(|v| *v > 0. && *v < 150.)
                        })
                        .or_else(|| {
                            let f = self
                                .lib
                                .get::<One>(b"ADL2_Overdrive5_Temperature_Get")
                                .ok()?;
                            let mut t = [8, 0];
                            (f(self.ctx, a.index, 0, t.as_mut_ptr()) == 0
                                && (1..150000).contains(&t[1]))
                            .then_some(t[1] as f64 / 1000.)
                        });
                }
                if want.clock {
                    result.clock = result.clock.or_else(|| sensor(1));
                }
                if want.memory {
                    result.memory = result.memory.or_else(|| sensor(2));
                }
                if ((want.clock && result.clock.is_none())
                    || (want.memory && result.memory.is_none()))
                    && let Ok(f) = self
                        .lib
                        .get::<Query>(b"ADL2_OverdriveN_PerformanceStatus_Get")
                {
                    let mut data = [0; 64];
                    if f(self.ctx, a.index, data.as_mut_ptr()) == 0 {
                        let mhz =
                            |v: i32| (100..1_000_000).contains(&v).then_some((v / 100) as u32);
                        if want.clock {
                            result.clock = result.clock.or_else(|| mhz(data[0]));
                        }
                        if want.memory {
                            result.memory = result.memory.or_else(|| mhz(data[1]));
                        }
                    }
                }
                if (!want.clock || result.clock.is_some())
                    && (!want.memory || result.memory.is_some())
                    && (!want.temperature || result.temp.is_some())
                    && (!want.power || result.watts.is_some())
                {
                    break;
                }
            }
            result
        }
    }
}
impl Drop for Adl {
    fn drop(&mut self) {
        unsafe {
            if let Ok(f) = self
                .lib
                .get::<unsafe extern "C" fn(Context) -> i32>(b"ADL2_Main_Control_Destroy")
            {
                f(self.ctx);
            }
        }
    }
}
pub struct Vendor {
    map: HashMap<String, (u32, String)>,
    amd: Option<Adl>,
    nv: Option<Nvml>,
}
impl Vendor {
    pub fn new() -> Self {
        let mut map = HashMap::new();
        if let Ok(f) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
            for i in 0.. {
                let Ok(a) = (unsafe { f.EnumAdapters1(i) }) else {
                    break;
                };
                if let Ok(d) = unsafe { a.GetDesc1() } {
                    let n = d
                        .Description
                        .iter()
                        .position(|v| *v == 0)
                        .unwrap_or(d.Description.len());
                    map.insert(
                        format!(
                            "luid_0x{:08x}_0x{:08x}",
                            d.AdapterLuid.HighPart as u32, d.AdapterLuid.LowPart
                        ),
                        (d.VendorId, String::from_utf16_lossy(&d.Description[..n])),
                    );
                }
            }
        }
        let amd = map
            .values()
            .any(|(v, _)| *v == 0x1002)
            .then(Adl::new)
            .flatten();
        let nv = map
            .values()
            .any(|(v, _)| *v == 0x10de)
            .then(Nvml::new)
            .flatten();
        Self { map, amd, nv }
    }
    pub fn details(&self) -> String {
        format!(
            "Driver adapters {:?}, AMD ADL {:?}, NVIDIA NVML {}",
            self.map,
            self.amd.as_ref().map(|d| d
                .adapters
                .iter()
                .map(|a| (
                    a.index,
                    String::from_utf8_lossy(a.name.split(|v| *v == 0).next().unwrap_or_default())
                        .into_owned()
                ))
                .collect::<Vec<_>>()),
            self.nv.is_some()
        )
    }
    pub fn sample(&self, key: Option<&str>, want: Metrics) -> Gpu {
        let Some((key, (vendor, name))) = key.and_then(|k| self.map.get(k).map(|v| (k, v))) else {
            return Gpu::default();
        };
        match vendor {
            0x1002 => self.amd.as_ref().map(|d| d.sample(name, want)),
            0x10de => self.nv.as_ref().map(|d| d.sample(key, want)),
            _ => None,
        }
        .unwrap_or_default()
    }
}
