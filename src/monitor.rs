mod disk;
mod native;
use crate::Reading;
use std::collections::HashMap;
use windows::{
    Win32::{
        Foundation::FILETIME,
        Graphics::Dxgi::*,
        System::{Performance::*, SystemInformation::*, Threading::GetSystemTimes},
    },
    core::{HSTRING, PCWSTR},
};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Demand {
    pub cpu: bool,
    pub gpu: crate::gpu::Metrics,
    pub vram: bool,
    pub ram: bool,
    pub disk: bool,
    pub ssd: bool,
    pub net: bool,
}
impl Demand {
    pub const ALL: Self = Self {
        cpu: true,
        gpu: crate::gpu::Metrics::ALL,
        vram: true,
        ram: true,
        disk: true,
        ssd: true,
        net: true,
    };
    pub fn visible(s: &crate::settings::Settings) -> Self {
        let on = |k: &str| !s.hidden.contains(k);
        Self {
            cpu: on("sys:cpu") || on("sys:cpupower"),
            gpu: crate::gpu::Metrics {
                temperature: on("sys:gpu"),
                power: on("sys:gpupower"),
                clock: on("sys:gpuclk"),
                memory: on("sys:memclk"),
            },
            vram: on("sys:vram"),
            ram: on("sys:ram"),
            disk: on("sys:disk"),
            ssd: on("sys:ssd"),
            net: on("sys:net"),
        }
    }
}
#[derive(Default, Debug, PartialEq, Eq, Clone, Copy)]
struct Fallback {
    gpu: bool,
    vram: bool,
    thermal: bool,
    disk: bool,
    net: bool,
}
#[derive(Default)]
struct Counters {
    query: PDH_HQUERY,
    gpu: PDH_HCOUNTER,
    vram: PDH_HCOUNTER,
    disk: PDH_HCOUNTER,
    thermal: PDH_HCOUNTER,
    rx: PDH_HCOUNTER,
    tx: PDH_HCOUNTER,
    buffer: Vec<u64>,
}
impl Drop for Counters {
    fn drop(&mut self) {
        unsafe {
            if !self.query.is_invalid() {
                PdhCloseQuery(self.query);
            }
        }
    }
}
impl Counters {
    fn configure(&mut self, demand: Fallback) {
        if demand == Fallback::default() {
            if !self.query.is_invalid() {
                *self = Self::default();
            }
            return;
        }
        unsafe {
            if self.query.is_invalid() && PdhOpenQueryW(PCWSTR::null(), 0, &mut self.query) != 0 {
                return;
            }
            // A rate needs two samples. Keep the handles and history of counters
            // shared by the taskbar and the open device panel.
            for (needed, path, dest) in [
                (
                    demand.gpu,
                    r"\GPU Engine(*)\Utilization Percentage",
                    &mut self.gpu,
                ),
                (
                    demand.vram,
                    r"\GPU Adapter Memory(*)\Dedicated Usage",
                    &mut self.vram,
                ),
                (
                    demand.thermal,
                    r"\Thermal Zone Information(*)\Temperature",
                    &mut self.thermal,
                ),
                (
                    demand.disk,
                    r"\PhysicalDisk(_Total)\% Idle Time",
                    &mut self.disk,
                ),
                (
                    demand.net,
                    r"\Network Interface(*)\Bytes Received/sec",
                    &mut self.rx,
                ),
                (
                    demand.net,
                    r"\Network Interface(*)\Bytes Sent/sec",
                    &mut self.tx,
                ),
            ] {
                if needed && dest.is_invalid() {
                    PdhAddEnglishCounterW(self.query, &HSTRING::from(path), 0, dest);
                } else if !needed && !dest.is_invalid() && PdhRemoveCounter(*dest) == 0 {
                    *dest = PDH_HCOUNTER::default();
                }
            }
        }
    }
    fn each(&mut self, c: PDH_HCOUNTER, mut f: impl FnMut(&[u16], f64)) -> bool {
        if c.is_invalid() {
            return false;
        }
        unsafe {
            // PDH owns the pointers inside this aligned caller-owned scratch buffer.
            let mut count = 0;
            let mut bytes = (self.buffer.len() * 8) as u32;
            let mut status = if bytes == 0 {
                PDH_MORE_DATA
            } else {
                PdhGetFormattedCounterArrayW(
                    c,
                    PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000),
                    &mut bytes,
                    &mut count,
                    Some(self.buffer.as_mut_ptr().cast()),
                )
            };
            if status == PDH_MORE_DATA {
                bytes = 0;
                PdhGetFormattedCounterArrayW(
                    c,
                    PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000),
                    &mut bytes,
                    &mut count,
                    None,
                );
                if bytes == 0 {
                    return false;
                }
                self.buffer.resize((bytes as usize).div_ceil(8), 0);
                status = PdhGetFormattedCounterArrayW(
                    c,
                    PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000),
                    &mut bytes,
                    &mut count,
                    Some(self.buffer.as_mut_ptr().cast()),
                );
            }
            if status != 0 {
                return false;
            }
            let mut valid = false;
            for row in std::slice::from_raw_parts(
                self.buffer.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
                count as usize,
            ) {
                let value = row.FmtValue.Anonymous.doubleValue;
                if row.FmtValue.CStatus <= 1
                    && value.is_finite()
                    && value >= 0.
                    && !row.szName.is_null()
                {
                    f(row.szName.as_wide(), value);
                    valid = true;
                }
            }
            valid
        }
    }
    fn sum(&mut self, c: PDH_HCOUNTER) -> Option<f64> {
        let mut total = 0.;
        self.each(c, |_, v| total += v).then_some(total)
    }
}
#[derive(Clone, Copy)]
struct CpuTime {
    idle: u64,
    total: u64,
}
fn cpu_time() -> Option<CpuTime> {
    let (mut idle, mut kernel, mut user) = Default::default();
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
    Some(CpuTime {
        idle: ticks(idle),
        total: ticks(kernel) + ticks(user),
    })
}
fn load(a: CpuTime, b: CpuTime) -> Option<f64> {
    let total = b.total.checked_sub(a.total)?;
    let idle = b.idle.checked_sub(a.idle)?;
    (total > 0 && idle <= total).then(|| 100. * (total - idle) as f64 / total as f64)
}
fn rate(v: f64) -> String {
    if v >= 1_048_576. {
        format!("{:.1}M", v / 1_048_576.)
    } else {
        if v >= 1024. {
            format!("{:.0}K", v / 1024.)
        } else {
            format!("{}", v as u64)
        }
    }
}
#[derive(Copy, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Engine {
    high: u32,
    low: u32,
    physical: u32,
    index: u32,
}
impl Engine {
    // Each sample can contain hundreds of process/engine pairs. Parse only
    // the numeric IDs from PDH's UTF-16 buffer without allocating per row.
    fn parse(name: &[u16]) -> Option<Self> {
        fn number(s: &[u16], prefix: &[u8], radix: u32) -> Option<u32> {
            if s.len() <= prefix.len() || !s.iter().zip(prefix).all(|(&a, &b)| a == u16::from(b)) {
                return None;
            }
            let mut value = 0u32;
            for &unit in &s[prefix.len()..] {
                let digit = char::from_u32(unit.into())?.to_digit(radix)?;
                value = value.checked_mul(radix)?.checked_add(digit)?;
            }
            Some(value)
        }
        let mut fields = name.split(|&c| c == b'_' as u16);
        fields.find(|v| v.iter().copied().eq("luid".encode_utf16()))?;
        let high = number(fields.next()?, b"0x", 16)?;
        let low = number(fields.next()?, b"0x", 16)?;
        fields.next()?;
        let physical = number(fields.next()?, b"", 10)?;
        fields.next()?;
        let index = number(fields.next()?, b"", 10)?;
        Some(Self {
            high,
            low,
            physical,
            index,
        })
    }
}
fn adapter_key(high: i32, low: u32) -> String {
    format!("luid_0x{:08x}_0x{low:08x}", high as u32)
}
pub struct Monitor {
    cpu: Option<CpuTime>,
    counters: Counters,
    graphics: native::Graphics,
    network: native::Network,
    thermal: native::Query,
    disk: disk::Disk,
    adapters: HashMap<String, usize>,
    gpu_engines: HashMap<Engine, f64>,
    sensors: crate::sensors::Sensors,
    selected_gpu: Option<String>,
    demand: Demand,
}
impl Monitor {
    pub fn new(demand: Demand) -> Self {
        let mut adapters = HashMap::new();
        if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
            for i in 0.. {
                let Ok(adapter) = (unsafe { factory.EnumAdapters1(i) }) else {
                    break;
                };
                if let Ok(d) = unsafe { adapter.GetDesc1() } {
                    if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                        continue;
                    }
                    adapters.insert(
                        adapter_key(d.AdapterLuid.HighPart, d.AdapterLuid.LowPart),
                        d.DedicatedVideoMemory,
                    );
                }
            }
        }
        Self {
            selected_gpu: None,
            cpu: None,
            counters: Counters::default(),
            graphics: Default::default(),
            network: Default::default(),
            thermal: Default::default(),
            disk: Default::default(),
            demand,
            adapters,
            gpu_engines: HashMap::new(),
            sensors: crate::sensors::Sensors::new(),
        }
    }
    pub fn selected_gpu(&self) -> Option<&str> {
        self.selected_gpu.as_deref()
    }
    pub fn gpu_details(&self) -> String {
        format!(
            "DXGI {:?}\r\nSelected GPU {:?}\r\n{}",
            self.adapters,
            self.selected_gpu,
            self.sensors.gpu_details()
        )
    }
    pub fn configure(&mut self, demand: Demand) {
        if demand != self.demand {
            if !demand.disk {
                self.disk = Default::default();
            }
            if !demand.net {
                self.network = Default::default();
            }
            if !demand.gpu.any() && !demand.vram {
                self.graphics = Default::default();
            } else if !demand.vram {
                self.graphics.hide_vram();
            }
            if !demand.cpu {
                self.cpu = None;
                self.thermal = Default::default();
            }
            self.demand = demand;
        }
    }
    pub fn sample(&mut self) -> Vec<Reading> {
        let mut rows = Vec::with_capacity(12);
        let mut add =
            |key: &str, name: &str, text: String| rows.push(Reading::metric(key, name, text));
        let (mut temp, watts) = if self.demand.cpu {
            self.sensors.cpu()
        } else {
            (None, None)
        };
        self.gpu_engines.clear();
        let network = if self.demand.net {
            self.network.sample()
        } else {
            Ok(None)
        };
        if self.demand.cpu && temp.is_none() {
            temp = self.thermal.thermal();
        }
        let disk_usage = if self.demand.disk {
            self.disk.sample()
        } else {
            Ok(None)
        };
        let fallback = Fallback {
            thermal: self.demand.cpu && temp.is_none(),
            gpu: (self.demand.gpu.any() || self.demand.vram)
                && !self.graphics.usage(&mut self.gpu_engines),
            vram: self.demand.vram && !self.graphics.vram(),
            net: network.is_err(),
            disk: disk_usage.is_err(),
        };
        let c = &mut self.counters;
        c.configure(fallback);
        let collected = !c.query.is_invalid() && unsafe { PdhCollectQueryData(c.query) } == 0;
        if fallback.thermal && collected {
            c.each(c.thermal, |_, kelvin| {
                let celsius = kelvin - 273.15;
                if (0.0..150.0).contains(&celsius) {
                    temp = Some(temp.unwrap_or(celsius).max(celsius));
                }
            });
        }
        if self.demand.cpu
            && let Some(now) = cpu_time()
            && let Some(v) = self.cpu.replace(now).and_then(|old| load(old, now))
        {
            let temp = temp.map_or_else(String::new, |v| format!(" {v:.0}°"));
            add("cpu", "CPU", format!("{v:.0}%{temp}"));
        }
        if let Some(w) = watts {
            add("cpupower", "CPU power", format!("{w:.0}W"));
        }
        let mut ram = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if self.demand.ram && unsafe { GlobalMemoryStatusEx(&mut ram) }.is_ok() {
            let gib = 1_073_741_824.;
            add(
                "ram",
                "RAM",
                format!(
                    "{}% {:.1}/{:.1} GB",
                    ram.dwMemoryLoad,
                    (ram.ullTotalPhys - ram.ullAvailPhys) as f64 / gib,
                    ram.ullTotalPhys as f64 / gib
                ),
            );
        }
        if self.demand.ssd
            && let Some(t) = self.sensors.ssd()
        {
            add("ssd", "SSD", format!("{t}°"));
        }
        if fallback.gpu && collected {
            c.each(c.gpu, |name, v| {
                if let Some(engine) = Engine::parse(name) {
                    *self.gpu_engines.entry(engine).or_default() += v;
                }
            });
        }
        let busiest = self
            .gpu_engines
            .iter()
            .max_by(|(ka, a), (kb, b)| a.total_cmp(b).then_with(|| kb.cmp(ka)));
        let active = busiest.map(|(e, _)| adapter_key(e.high as i32, e.low));
        let chosen = active.as_ref().or_else(|| {
            self.adapters
                .iter()
                .max_by_key(|(_, v)| **v)
                .map(|(id, _)| id)
        });
        if self.selected_gpu.as_ref() != chosen {
            self.selected_gpu = chosen.cloned();
        }
        let extra = if self.demand.gpu.any() {
            self.sensors
                .gpu(chosen.map(String::as_str), self.demand.gpu)
        } else {
            Default::default()
        };
        if let Some((_, v)) = busiest {
            add(
                "gpu",
                "GPU",
                format!(
                    "{:.0}%{}",
                    v.min(100.),
                    extra.temp.map_or_else(String::new, |t| format!(" {t:.0}°"))
                ),
            );
        }
        if let Some(v) = extra.watts {
            add("gpupower", "GPU power", format!("{v:.0}W"));
        }
        if let Some(v) = extra.clock {
            add("gpuclk", "GPU clock", format!("{v}MHz"));
        }
        if let Some(v) = extra.memory {
            add("memclk", "VRAM clock", format!("{v}MHz"));
        }
        if self.demand.vram
            && let Some(id) = chosen
            && let Some(&total) = self.adapters.get(id)
            && total > 0
        {
            let mut used = None;
            if !fallback.vram {
                used = self.graphics.memory.get(id).map(|v| *v as f64);
            } else if collected {
                c.each(c.vram, |name, bytes| {
                    let name = String::from_utf16_lossy(name).to_ascii_lowercase();
                    if name.split("_phys_").next() == Some(id.as_str()) {
                        used = Some(bytes);
                    }
                });
            }
            if let Some(used) = used {
                add(
                    "vram",
                    "VRAM",
                    format!(
                        "{:.0}% {:.1}/{:.1} GB",
                        100. * used / total as f64,
                        used / 1_073_741_824.,
                        total as f64 / 1_073_741_824.
                    ),
                );
            }
        }
        let mut disk = PDH_FMT_COUNTERVALUE::default();
        let busy = if fallback.disk
            && collected
            && !c.disk.is_invalid()
            && unsafe { PdhGetFormattedCounterValue(c.disk, PDH_FMT_DOUBLE, None, &mut disk) } == 0
            && disk.CStatus <= 1
        {
            Some((100. - unsafe { disk.Anonymous.doubleValue }).clamp(0., 100.))
        } else {
            disk_usage.ok().flatten()
        };
        if let Some(percent) = busy {
            add("disk", "Disk", format!("{percent:.0}%"));
        }
        let rate_pair = if fallback.net && collected {
            c.sum(c.rx).zip(c.sum(c.tx))
        } else {
            network.ok().flatten()
        };
        if let Some((rx, tx)) = rate_pair {
            add("net", "NET", format!("↓{} ↑{}", rate(rx), rate(tx)));
        }
        rows.sort_by_key(|r| {
            [
                "sys:cpu",
                "sys:cpupower",
                "sys:gpu",
                "sys:gpupower",
                "sys:ram",
                "sys:vram",
                "sys:disk",
                "sys:ssd",
                "sys:gpuclk",
                "sys:memclk",
                "sys:net",
            ]
            .iter()
            .position(|k| k == &r.key)
        });
        rows
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn idle_monitor_never_opens_pdh_and_releases_fallbacks() {
        let mut counters = Counters::default();
        counters.configure(Fallback::default());
        assert!(counters.query.is_invalid());
        counters.configure(Fallback {
            disk: true,
            ..Default::default()
        });
        assert!(counters.gpu.is_invalid() && counters.rx.is_invalid());
        counters.configure(Fallback::default());
        assert!(counters.query.is_invalid() && counters.disk.is_invalid());
    }
    #[test]
    fn opening_and_closing_panel_preserves_network_rate_samples() {
        use std::{thread::sleep, time::Duration};
        let taskbar = Demand {
            net: true,
            ..Default::default()
        };
        let mut monitor = Monitor::new(taskbar);
        monitor.sample();
        sleep(Duration::from_millis(1100));
        let network = |rows: Vec<Reading>| rows.iter().any(|r| r.key == "sys:net");
        if !network(monitor.sample()) {
            // Some Windows installations have no network performance counters.
            return;
        }
        for demand in [Demand::ALL, taskbar] {
            sleep(Duration::from_millis(1100));
            monitor.configure(demand);
            assert!(
                network(monitor.sample()),
                "network rate lost after changing panel visibility"
            );
        }
    }
    #[test]
    fn adapter_ids_match_dxgi_regardless_of_pdh_hex_case() {
        let name = "pid_123_luid_0x00000000_0x0000F143_phys_0_eng_12_engtype_3D";
        let engine = Engine::parse(&name.encode_utf16().collect::<Vec<_>>()).unwrap();
        assert_eq!(
            adapter_key(engine.high as i32, engine.low),
            "luid_0x00000000_0x0000f143"
        );
        assert_eq!(engine.index, 12);
        assert!(Engine::parse(&[]).is_none());
    }
    #[test]
    fn gpu_queries_follow_visible_metrics() {
        let mut s = crate::settings::Settings::parse(None);
        let gpu = Demand::visible(&s).gpu;
        assert!(gpu.temperature && gpu.power && !gpu.clock && !gpu.memory);
        s.hidden
            .extend(["sys:gpu", "sys:gpupower"].map(String::from));
        assert!(!Demand::visible(&s).gpu.any());
        s.hidden.remove("sys:memclk");
        let gpu = Demand::visible(&s).gpu;
        assert!(gpu.any() && gpu.memory && !gpu.temperature && !gpu.power && !gpu.clock);
    }
    #[test]
    fn cpu_uses_two_samples() {
        let a = CpuTime {
            idle: 30,
            total: 60,
        };
        assert_eq!(load(a, a), None);
        assert_eq!(
            load(
                a,
                CpuTime {
                    idle: 80,
                    total: 160
                }
            ),
            Some(50.)
        );
    }
}
