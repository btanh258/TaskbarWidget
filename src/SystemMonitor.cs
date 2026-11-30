// System monitor ported from TraySense 1.2 (traysense.c, AGPL-3.0, DMTWEAKS).
// Same metrics, same formulas, same thresholds as TraySense:
//   CPU %  = GetSystemTimes delta            (read_cpu)
//   RAM %  = GlobalMemoryStatusEx            (read_ram)
//   GPU %  = PDH \GPU Engine(*)\Utilization Percentage, grouped by LUID,
//            summed per engine, busiest engine wins   (read_gpu_usage)
//   VRAM % = PDH \GPU Adapter Memory(*)\Dedicated Usage / DXGI total,
//            total here from Win32_VideoController.AdapterRAM (read_vram)
//   SSD temp = IOCTL_STORAGE_QUERY_PROPERTY on the Windows drive (read_disk):
//            StorageDeviceTemperatureProperty first, else the NVMe SMART
//            log page 2 (composite temp, Kelvin) — the property stays empty
//            on many NVMe drives, notably in mini PCs (new in 1.2.14) —
//            else classic ATA SMART attribute 0xC2/0xBE (new in 1.2.16),
//            else WMI MSStorageDriver_ATAPISmartData (new in 1.2.17).
//            On Bạch's machine even the plain drive-model query fails,
//            so the storage driver itself (likely RAID mode) is refusing
//            direct queries; --dump now lists every path's reason.
//   Disk util = 100 - PDH \PhysicalDisk(*)\% Idle Time on the Windows drive
//   CPU temp = PawnIO MSR/SMN when the PawnIO driver is already installed
//            (pio_temp), else PDH \Thermal Zone Information(*)\Temperature
//            fallback, Kelvin -> C   (read_therm)
//   CPU power = RAPL package energy MSR via PawnIO (read_cpu_power):
//            Intel unit 0x606 / energy 0x611, AMD 0xC0010299 /
//            0xC001029B; watts = energy delta / time (new in 1.2.7).
//   GPU temp = D3DKMT ADAPTERPERFDATA (Temperature/10) first — works for
//            AMD, NVIDIA and Intel — then ADL PMLog edge (sensor 8) / GFX
//            (sensor 28) temperature, then NVML (read_gpu_temp). The ADL
//            fallback is for AMD APUs whose D3DKMT temperature goes quiet
//            (new in 1.2.18) — same fallback LibreHardwareMonitor uses,
//            since some APUs expose GFX temp without edge temp. GPU power
//            = NVML, ADL PMLog board/ASIC power or ADL Overdrive 6 ASIC
//            power. GPU clocks = NVML, ADL PMLog sensors 1 (GPU) / 2
//            (VRAM), or ADL Overdrive N. Readings are omitted when no sensor
//            answers, exactly like TraySense's g_ok flag.
//   Network = PDH \Network Interface(*)\Bytes Received/Sent per sec,
//            summed over every interface except loopback (new in 1.2.5,
//            not a TraySense metric).
//   Speed test, hover graph and tray-icon mode are NOT ported in v1.
// C# 5 only, like the rest of this project: no interpolated strings,
// no null-conditional operator, no nameof.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Management;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

namespace BatteryBar
{
    class SystemMonitor
    {
        public string Log = "";

        readonly object gate = new object();

        // --- CPU % (GetSystemTimes delta) ---
        ulong prevIdle, prevTotal;
        bool havePrevCpu;

        // --- PDH via PerformanceCounter (cached, first sample is always 0) ---
        readonly PerformanceCounterCategory gpuEngines = new PerformanceCounterCategory("GPU Engine");
        InstanceDataCollection previousGpuSamples;
        DateTime gpuRetryAfter;
        readonly Dictionary<string, PerformanceCounter> vramCounters = new Dictionary<string, PerformanceCounter>();
        readonly List<PerformanceCounter> thermCounters = new List<PerformanceCounter>();
        PerformanceCounter diskCounter;
        string diskInstance;

        // --- Network throughput (all interfaces except loopback) ---
        readonly Dictionary<string, PerformanceCounter> netRecv = new Dictionary<string, PerformanceCounter>();
        readonly Dictionary<string, PerformanceCounter> netSent = new Dictionary<string, PerformanceCounter>();
        readonly HashSet<string> primedNetwork = new HashSet<string>();
        DateTime counterRefresh = DateTime.MinValue;
        string chosenLuid;

        // --- WMI (queried once) ---
        bool wmiTried;
        ulong vramTotal;
        string gpuName, gpuPnpId, cpuVendor;

        // --- SSD temp (Windows drive handle, opened once) ---
        IntPtr diskHandle = IntPtr.Zero;
        bool diskHandleTried;
        int diskNumber = -1;
        string diskModel;
        bool diskModelTried;
        bool wmiSmartTried, wmiSmartOk;
        string wmiSmartWhy = "";

        // --- PawnIO (tried once) ---
        const uint IoctlPioLoad = 0xA1B22084;
        const uint IoctlPioExec = 0xA1B22104;
        int pioState; // 0 untried, 1 ok, 2 no driver, 3 failed, 4 unsupported
        IntPtr pioHandle = IntPtr.Zero;
        DateTime lastPioTry;
        string pioWhy = "";
        string cpuTempSrc = "";
        int pioVendor; // 1 Intel, 2 AMD
        int tjMax = 100;
        Mutex pciMutex;

        // --- CPU power (RAPL energy counter, first sample primes it) ---
        double cpuPowerUnit;
        ulong lastCpuEnergy;
        DateTime lastCpuPowerAt;

        // --- NVML (tried once) ---
        bool nvmlTried;
        IntPtr nvmlDev = IntPtr.Zero;
        NvmlInitFn nvmlInit;
        NvmlHandleFn nvmlHandle;
        NvmlTempFn nvmlTemp;
        NvmlPowerFn nvmlPower;
        NvmlClockFn nvmlClock;

        // --- D3DKMT (GPU temperature via the display driver) ---
        bool kmtTried, kmtOk;
        uint kmtAdapter;
        string gpuTempWhy = "";
        string kmtWhy = "";
        string adlTempWhy = "";
        string gpuTempSrc = "";
        string ssdTempWhy = "";
        string gpuPowerSrc = "";

        // --- ADL (AMD GPU power/clocks via atiadlxx.dll) ---
        bool adlTried;
        IntPtr adlCtx = IntPtr.Zero;
        int adlIndex = -1;
        AdlMallocFn adlMalloc;
        AdlCreateFn adlCreate;
        AdlCountFn adlCount;
        AdlPmLogFn adlPmLog;
        AdlCurrentPowerFn adlCurrentPower;
        AdlPerformanceStatusFn adlPerformanceStatus;
        string adlInitWhy = "driver unavailable";
        string adlAdapterName;
        string gpuPowerWhy;
        readonly byte[] adlBuf = new byte[2052];
        // Share PMLog across meters and read legacy clocks together.
        bool adlFresh;
        int adlQueryStatus;
        int adlCachedIndex = -1;
        bool adlClockQueried;
        AdlPerformanceStatus adlClocks;

        public List<Reading> Poll()
        {
            lock (gate)
            {
                // The ADL query cache below is per poll: power and both
                // clocks share one driver call instead of three.
                adlFresh = false;
                adlCachedIndex = -1;
                adlClockQueried = false;
                var list = new List<Reading>();
                var log = new StringBuilder();
                log.AppendLine("System monitor at " + DateTime.Now);
                if (Poller.Demo)
                {
                    list.Add(Make("sys:cpu", "CPU usage", "cpu", 12, "CPU 12% 54°", "12% 54°", null, false));
                    list.Add(Make("sys:cpupower", "CPU power", "cpupower", 0, "CPU 20W", "20W", null, true));
                    list.Add(Make("sys:gpu", "GPU usage", "gpu", 4, "GPU 4% 44°", "4% 44°", null, false));
                    list.Add(Make("sys:gpupower", "GPU power", "gpupower", 0, "GPU 120W", "120W", null, true));
                    list.Add(Make("sys:gpuclk", "GPU clock", "gpuclk", 0, "GPU 2100MHz", "2100MHz", null, true));
                    list.Add(Make("sys:ram", "RAM usage", "ram", 61, "RAM 61% 9.8/16.0 GB", "61%", "9.8 / 16.0 GB", false));
                    list.Add(Make("sys:vram", "VRAM usage", "vram", 6, "VRAM 6% 0.5/8.0 GB", "6%", "0.5 / 8.0 GB", false));
                    list.Add(Make("sys:memclk", "VRAM clock", "memclk", 0, "VRAM 1800MHz", "1800MHz", null, true));
                    list.Add(Make("sys:disk", "Storage utilization", "disk", 12, "Disk 12%", "12%", null, false));
                    list.Add(Make("sys:ssd", "SSD temperature", "ssd", 38, "SSD 38°", "38°", null, true));
                    list.Add(Make("sys:net", "Network", "net", 0, "NET ↓1.2M ↑320K", "↓1.2M ↑320K", "Down 1.2 MB/s · Up 320 KB/s", true));
                    Log = "demo mode";
                    return list;
                }

                // CPU usage + temperature are one item: "CPU 12% 54°"
                // (temperature only when a sensor answers).
                double cpuTemp;
                bool hasCpuTemp = CpuTemp(out cpuTemp);
                double cpu = CpuPct();
                if (cpu >= 0)
                {
                    int ci = (int)Math.Round(cpu);
                    string text = "CPU " + ci + "%" + (hasCpuTemp ? " " + (int)Math.Round(cpuTemp) + "°" : "");
                    string value = ci + "%" + (hasCpuTemp ? " " + (int)Math.Round(cpuTemp) + "°" : "");
                    list.Add(Make("sys:cpu", "CPU usage", "cpu", ci, text, value, hasCpuTemp ? TempNote(cpuTemp, 80, 90) : null, false, TempLoadAlert(hasCpuTemp, cpuTemp, cpu)));
                    log.AppendLine("  cpu: " + cpu.ToString("F1") + "%" + (hasCpuTemp ? " " + cpuTemp.ToString("F0") + "C (" + cpuTempSrc + ")" : ""));
                }
                double cpuW;
                if (CpuPower(out cpuW))
                {
                    list.Add(Make("sys:cpupower", "CPU power", "cpupower", 0, "CPU " + (int)Math.Round(cpuW) + "W", (int)Math.Round(cpuW) + "W", null, true));
                    log.AppendLine("  cpu power: " + cpuW.ToString("F1") + "W");
                }
                log.AppendLine("  pawnio: " + (pioState == 1 ? "ok" : pioWhy));
                double ram;
                double ramUsed, ramTotal;
                if (RamPct(out ram, out ramUsed, out ramTotal))
                {
                    list.Add(Make("sys:ram", "RAM usage", "ram", (int)Math.Round(ram),
                        "RAM " + (int)Math.Round(ram) + "% " + ramUsed.ToString("F1") + "/" + ramTotal.ToString("F1") + " GB",
                        (int)Math.Round(ram) + "%",
                        ramUsed.ToString("F1") + " / " + ramTotal.ToString("F1") + " GB", false, ram > 80 ? 1 : 0));
                    log.AppendLine("  ram: " + ram.ToString("F1") + "% (" + ramUsed.ToString("F1") + " / " + ramTotal.ToString("F1") + " GB)");
                }
                // GPU usage + temperature are one item: "GPU 4% 44°"
                // (temperature only when a sensor answers), like the CPU.
                // Usage first: it finds the adapter LUID the temperature
                // path (D3DKMT) needs to open the adapter.
                double gpu = GpuPct();
                double gpuTemp;
                bool hasGpuTemp = GpuTemp(out gpuTemp);
                if (gpu >= 0)
                {
                    int gi = (int)Math.Round(gpu);
                    string gtext = "GPU " + gi + "%" + (hasGpuTemp ? " " + (int)Math.Round(gpuTemp) + "°" : "");
                    string gvalue = gi + "%" + (hasGpuTemp ? " " + (int)Math.Round(gpuTemp) + "°" : "");
                    string hot = hasGpuTemp ? TempNote(gpuTemp, 80, 90) : null;
                    list.Add(Make("sys:gpu", "GPU usage", "gpu", gi, gtext, gvalue, hot ?? GpuName(), false, TempLoadAlert(hasGpuTemp, gpuTemp, gpu)));
                    log.AppendLine("  gpu: " + gpu.ToString("F1") + "%" + (hasGpuTemp ? " " + gpuTemp.ToString("F0") + "C (" + gpuTempSrc + ")" : " (no temp: " + gpuTempWhy + ")") + (GpuName() == null ? "" : " (" + GpuName() + ")"));
                }
                double vramUsed;
                double vramPct;
                if (Vram(out vramUsed, out vramPct))
                {
                    if (vramPct >= 0)
                        list.Add(Make("sys:vram", "VRAM usage", "vram", (int)Math.Round(vramPct),
                            "VRAM " + (int)Math.Round(vramPct) + "% " + vramUsed.ToString("F1") + "/" + (vramTotal / 1073741824.0).ToString("F1") + " GB",
                            (int)Math.Round(vramPct) + "%",
                            vramUsed.ToString("F1") + " / " + (vramTotal / 1073741824.0).ToString("F1") + " GB", false));
                    else
                        list.Add(Make("sys:vram", "VRAM usage", "vram", 0, "VRAM " + vramUsed.ToString("F1") + " GB", vramUsed.ToString("F1") + " GB", "total unknown", true));
                    log.AppendLine("  vram: " + vramUsed.ToString("F2") + " GB used");
                }
                double t;
                if (SsdTemp(out t))
                {
                    list.Add(Make("sys:ssd", "SSD temperature", "ssd", (int)Math.Round(t), "SSD " + (int)Math.Round(t) + "°", (int)Math.Round(t) + "°", TempNote(t, 65, 75), true));
                    log.AppendLine("  ssd temp: " + t.ToString("F0") + "C");
                }
                else log.AppendLine("  ssd temp: unavailable (" + ssdTempWhy + ")");
                log.AppendLine("  drive: " + DiskModel());
                double disk = DiskBusy();
                if (disk >= 0)
                {
                    list.Add(Make("sys:disk", "Storage utilization", "disk", (int)Math.Round(disk), "Disk " + (int)Math.Round(disk) + "%", (int)Math.Round(disk) + "%", null, false));
                    log.AppendLine("  disk busy: " + disk.ToString("F1") + "%");
                }
                double w;
                if (GpuPower(out w))
                {
                    list.Add(Make("sys:gpupower", "GPU power", "gpupower", 0, "GPU " + (int)Math.Round(w) + "W", (int)Math.Round(w) + "W", gpuPowerSrc, true));
                    log.AppendLine("  gpu power: " + w.ToString("F0") + "W (" + gpuPowerSrc + ")");
                }
                else log.AppendLine("  gpu power: unavailable (" + gpuPowerWhy + ")");
                uint mhz;
                string clockSource;
                if (GpuClock(false, out mhz, out clockSource))
                {
                    list.Add(Make("sys:gpuclk", "GPU clock", "gpuclk", 0, "GPU " + mhz + "MHz", mhz + "MHz", clockSource, true));
                    log.AppendLine("  gpu clock: " + mhz + " MHz (" + clockSource + ")");
                }
                if (GpuClock(true, out mhz, out clockSource))
                {
                    list.Add(Make("sys:memclk", "VRAM clock", "memclk", 0, "VRAM " + mhz + "MHz", mhz + "MHz", clockSource, true));
                    log.AppendLine("  vram clock: " + mhz + " MHz (" + clockSource + ")");
                }
                // Network throughput, last in the cluster: down/up bytes/s
                // summed over every network interface except loopback.
                double down, up;
                if (NetSpeed(out down, out up))
                {
                    list.Add(Make("sys:net", "Network", "net", 0,
                        "NET ↓" + FmtSpeed(down) + " ↑" + FmtSpeed(up),
                        "↓" + FmtSpeed(down) + " ↑" + FmtSpeed(up),
                        "Down " + FmtSpeedFull(down) + " · Up " + FmtSpeedFull(up), true));
                    log.AppendLine("  net: down " + FmtSpeedFull(down) + ", up " + FmtSpeedFull(up));
                }
                Log = log.ToString();
                return list;
            }
        }

        static Reading Make(string key, string name, string kind, int pct, string text, string value, string detail, bool barless, int alert = 0)
        {
            return new Reading { Key = key, Name = name, Kind = kind, Source = "System", Pct = pct, Text = text, Value = value, Detail = detail, Barless = barless, Alert = alert };
        }

        // Warn thresholds (1.2.23): CPU/GPU temp over 70C, CPU/GPU load
        // over 80%, RAM over 80%. While a reading is over its threshold
        // its strip item and panel value turn amber.
        static int TempLoadAlert(bool hasTemp, double temp, double load)
        {
            return (hasTemp && temp > 70) || load > 80 ? 1 : 0;
        }

        // TraySense seg_temp thresholds: CPU/GPU 80C orange, 90C red; SSD 65C / 75C.
        static string TempNote(double t, double warm, double hot)
        {
            if (t >= hot) return "Very hot";
            if (t >= warm) return "Hot";
            return null;
        }

        // ---------------- Network throughput ----------------
        // PDH \Network Interface(*)\Bytes Received/Sent/sec, summed over
        // every interface except loopback. First sample is always 0, so the
        // first poll only primes the counters and reports nothing.
        bool NetSpeed(out double down, out double up)
        {
            down = up = 0;
            RefreshCounters();
            bool sampled = false;
            var failed = new List<string>();
            foreach (var entry in netRecv)
            {
                PerformanceCounter sent;
                if (!netSent.TryGetValue(entry.Key, out sent)) continue;
                try
                {
                    double rx = entry.Value.NextValue();
                    double tx = sent.NextValue();
                    if (primedNetwork.Add(entry.Key)) continue;
                    down += rx;
                    up += tx;
                    sampled = true;
                }
                catch { failed.Add(entry.Key); }
            }
            foreach (string name in failed)
            {
                netRecv[name].Dispose();
                netSent[name].Dispose();
                netRecv.Remove(name);
                netSent.Remove(name);
                primedNetwork.Remove(name);
            }
            return sampled;
        }

        // Compact speed for the strip: "1.2M", "320K", "800".
        static string FmtSpeed(double b)
        {
            if (b >= 1048576) return (b / 1048576).ToString("F1") + "M";
            if (b >= 1024) return (b / 1024).ToString("F0") + "K";
            return ((int)b).ToString();
        }

        // Full speed for the panel sub-line: "1.2 MB/s", "320 KB/s", "800 B/s".
        static string FmtSpeedFull(double b)
        {
            if (b >= 1048576) return (b / 1048576).ToString("F1") + " MB/s";
            if (b >= 1024) return (b / 1024).ToString("F0") + " KB/s";
            return ((int)b) + " B/s";
        }

        // ---------------- CPU % ----------------
        double CpuPct()
        {
            try
            {
                SysNative.FILETIME idle, kernel, user;
                if (!SysNative.GetSystemTimes(out idle, out kernel, out user)) return -1;
                ulong id = ((ulong)idle.High << 32) | idle.Low;
                ulong tot = (((ulong)kernel.High << 32) | kernel.Low) + (((ulong)user.High << 32) | user.Low);
                double v = -1;
                if (havePrevCpu && tot > prevTotal)
                    v = 100.0 * (1.0 - (double)(id - prevIdle) / (double)(tot - prevTotal));
                prevIdle = id; prevTotal = tot; havePrevCpu = true;
                return v < 0 ? -1 : (v > 100 ? 100 : v);
            }
            catch { return -1; }
        }

        // ---------------- RAM % ----------------
        bool RamPct(out double pct, out double usedGb, out double totalGb)
        {
            pct = 0; usedGb = 0; totalGb = 0;
            try
            {
                var m = new SysNative.MEMORYSTATUSEX();
                m.Length = (uint)Marshal.SizeOf(typeof(SysNative.MEMORYSTATUSEX));
                if (!SysNative.GlobalMemoryStatusEx(ref m)) return false;
                totalGb = m.TotalPhys / 1073741824.0;
                usedGb = (m.TotalPhys - m.AvailPhys) / 1073741824.0;
                pct = 100.0 * (m.TotalPhys - m.AvailPhys) / (double)m.TotalPhys;
                return true;
            }
            catch { return false; }
        }

        // ---------------- PDH counters ----------------
        void RefreshCounters()
        {
            if (DateTime.UtcNow - counterRefresh < TimeSpan.FromSeconds(30)) return;
            counterRefresh = DateTime.UtcNow;
            try
            {
                try
                {
                    var interfaces = new PerformanceCounterCategory("Network Interface").GetInstanceNames();
                    var active = new HashSet<string>();
                    foreach (string name in interfaces)
                        if (name.IndexOf("Loopback", StringComparison.OrdinalIgnoreCase) < 0) active.Add(name);
                    SyncCounters(netRecv, "Network Interface", "Bytes Received/sec", active);
                    SyncCounters(netSent, "Network Interface", "Bytes Sent/sec", active);
                    primedNetwork.IntersectWith(active);
                }
                catch { }
                Rebuild(vramCounters, "GPU Adapter Memory", "Dedicated Usage");
                if (thermCounters.Count == 0)
                    try
                    {
                        foreach (string inst in new PerformanceCounterCategory("Thermal Zone Information").GetInstanceNames())
                            try { thermCounters.Add(new PerformanceCounter("Thermal Zone Information", "Temperature", inst, true)); } catch { }
                    }
                    catch { }
                if (diskCounter == null)
                    try
                    {
                        string drive = "C";
                        try { drive = Path.GetPathRoot(Environment.SystemDirectory).Substring(0, 1); } catch { }
                        foreach (string inst in new PerformanceCounterCategory("PhysicalDisk").GetInstanceNames())
                        {
                            if (inst.IndexOf(" " + drive + ":", StringComparison.OrdinalIgnoreCase) >= 0)
                            {
                                try { diskCounter = new PerformanceCounter("PhysicalDisk", "% Idle Time", inst, true); diskInstance = inst; } catch { }
                                break;
                            }
                        }
                    }
                    catch { }
            }
            catch { }
        }

        static void Rebuild(Dictionary<string, PerformanceCounter> map, string category, string counter)
        {
            try
            {
                var names = new PerformanceCounterCategory(category).GetInstanceNames();
                SyncCounters(map, category, counter, new HashSet<string>(names));
            }
            catch { }
        }

        internal static void SyncCounters(Dictionary<string, PerformanceCounter> map, string category, string counter, HashSet<string> keep)
        {
            var dead = new List<string>();
            foreach (string k in map.Keys) if (!keep.Contains(k)) dead.Add(k);
            foreach (string k in dead) { map[k].Dispose(); map.Remove(k); }
            foreach (string n in keep)
                if (!map.ContainsKey(n))
                    try { map[n] = new PerformanceCounter(category, counter, n, true); } catch { }
        }

        static string LuidOf(string instance)
        {
            int i = instance.IndexOf("luid_", StringComparison.OrdinalIgnoreCase);
            if (i < 0 || i + 26 > instance.Length) return null;
            return instance.Substring(i, 26).ToLowerInvariant();
        }

        double GpuPct()
        {
            if (DateTime.UtcNow < gpuRetryAfter) return -1;
            try
            {
                var current = gpuEngines.ReadCategory()["Utilization Percentage"];
                if (current == null) throw new InvalidOperationException("GPU utilization counter unavailable");
                string luid;
                double value = BusiestEngine(previousGpuSamples, current, out luid);
                previousGpuSamples = current;
                if (!string.IsNullOrEmpty(luid)) chosenLuid = luid;
                return value;
            }
            catch
            {
                previousGpuSamples = null;
                gpuRetryAfter = DateTime.UtcNow.AddSeconds(30);
                return -1;
            }
        }

        internal static double BusiestEngine(InstanceDataCollection previous, InstanceDataCollection current, out string adapter)
        {
            adapter = null;
            double best = -1;
            var byLuid = new Dictionary<string, Dictionary<int, double>>();
            foreach (InstanceData item in current.Values)
            {
                string name = item.InstanceName;
                int e = name.IndexOf("_eng_", StringComparison.OrdinalIgnoreCase);
                if (e < 0) continue;
                int start = e + 5, end = name.IndexOf('_', start);
                int engine;
                if (!int.TryParse(name.Substring(start, (end < 0 ? name.Length : end) - start), out engine)) continue;

                // A new instance has no delta yet. It still identifies its adapter
                // on the first poll, which the temperature probe needs immediately.
                float load = 0;
                if (previous != null && previous.Contains(name))
                {
                    var before = previous[name].Sample;
                    if (before.CounterType == item.Sample.CounterType && item.Sample.RawValue >= before.RawValue)
                        load = CounterSample.Calculate(before, item.Sample);
                }
                string luid = LuidOf(name) ?? "";
                Dictionary<int, double> engines;
                if (!byLuid.TryGetValue(luid, out engines)) byLuid[luid] = engines = new Dictionary<int, double>();
                double sum;
                engines.TryGetValue(engine, out sum);
                sum += load;
                engines[engine] = sum;
                if (sum > best) { best = sum; adapter = luid; }
            }
            return Math.Min(best, 100);
        }

        bool Vram(out double usedGb, out double pct)
        {
            usedGb = 0; pct = -1;
            try
            {
                RefreshCounters();
                if (vramCounters.Count == 0) return false;
                EnsureWmi();
                var byLuid = new Dictionary<string, double>();
                foreach (var kv in vramCounters)
                {
                    float v;
                    try { v = kv.Value.NextValue(); } catch { continue; }
                    string luid = LuidOf(kv.Key) ?? "";
                    double cur;
                    byLuid.TryGetValue(luid, out cur);
                    byLuid[luid] = cur + v;
                }
                double used = 0;
                bool found = false;
                if (chosenLuid != null)
                {
                    double u;
                    if (byLuid.TryGetValue(chosenLuid, out u)) { used = u; found = true; }
                }
                if (!found)
                    foreach (double u in byLuid.Values) if (u > used) used = u;
                if (used <= 0) return false;
                usedGb = used / 1073741824.0;
                // AdapterRAM is a 32-bit WMI value: 0xFFFFFFFF means "over 4 GB, unknown".
                if (vramTotal > 0 && vramTotal != 0xFFFFFFFF && vramTotal < 68719476736UL)
                    pct = 100.0 * used / (double)vramTotal;
                return true;
            }
            catch { return false; }
        }

        double DiskBusy()
        {
            try
            {
                RefreshCounters();
                if (diskCounter == null) return -1;
                double idle = diskCounter.NextValue();
                double busy = 100.0 - idle;
                return busy < 0 ? 0 : busy > 100 ? 100 : busy;
            }
            catch { return -1; }
        }

        // ---------------- WMI: GPU name / VRAM total / CPU vendor ----------------
        void EnsureWmi()
        {
            if (wmiTried) return;
            wmiTried = true;
            try
            {
                using (var s = new ManagementObjectSearcher("SELECT AdapterRAM, Name, PNPDeviceID FROM Win32_VideoController"))
                foreach (ManagementObject o in s.Get())
                {
                    try
                    {
                        object ram = o["AdapterRAM"];
                        if (ram != null)
                        {
                            ulong r = Convert.ToUInt64(ram);
                            if (r > vramTotal)
                            {
                                vramTotal = r;
                                gpuName = o["Name"] as string;
                                gpuPnpId = o["PNPDeviceID"] as string;
                            }
                        }
                    }
                    catch { }
                    try { o.Dispose(); } catch { }
                }
            }
            catch { }
            try
            {
                using (var s = new ManagementObjectSearcher("SELECT Manufacturer FROM Win32_Processor"))
                foreach (ManagementObject o in s.Get())
                {
                    cpuVendor = o["Manufacturer"] as string;
                    try { o.Dispose(); } catch { }
                    break;
                }
            }
            catch { }
        }

        string GpuName()
        {
            EnsureWmi();
            return gpuName;
        }

        // ---------------- SSD temp ----------------
        const uint StorageDeviceTemperatureProperty = 52;
        const uint StorageDeviceProtocolSpecificProperty = 50;
        const uint ProtocolTypeNvme = 3;

        bool SsdTemp(out double temp)
        {
            temp = 0;
            try
            {
                if (!diskHandleTried)
                {
                    diskHandleTried = true;
                    string drive = "C";
                    try { drive = Path.GetPathRoot(Environment.SystemDirectory).Substring(0, 1); } catch { }
                    IntPtr vol = SysNative.CreateFile(@"\\.\" + drive + ":", 0, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
                    if (vol != IntPtr.Zero && vol != new IntPtr(-1))
                    {
                        try
                        {
                            byte[] buf = new byte[32];
                            uint got;
                            GCHandle hb = GCHandle.Alloc(buf, GCHandleType.Pinned);
                            try
                            {
                                if (SysNative.DeviceIoControl(vol, 0x00560000, IntPtr.Zero, 0, hb.AddrOfPinnedObject(), (uint)buf.Length, out got, IntPtr.Zero) && got >= 32 && BitConverter.ToUInt32(buf, 0) > 0)
                                {
                                    uint num = BitConverter.ToUInt32(buf, 8);
                                    diskNumber = (int)num;
                                    diskHandle = SysNative.CreateFile(@"\\.\PhysicalDrive" + num, 0, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
                                }
                            }
                            finally { hb.Free(); }
                        }
                        finally { SysNative.CloseHandle(vol); }
                    }
                }
                if (diskHandle == IntPtr.Zero || diskHandle == new IntPtr(-1)) { ssdTempWhy = "no drive handle"; return false; }
                byte[] q = new byte[12];
                Array.Copy(BitConverter.GetBytes(StorageDeviceTemperatureProperty), 0, q, 0, 4); // StorageDeviceTemperatureProperty
                Array.Copy(BitConverter.GetBytes(0u), 0, q, 4, 4); // PropertyStandardQuery
                byte[] b = new byte[512];
                uint outLen;
                GCHandle h = GCHandle.Alloc(b, GCHandleType.Pinned);
                try
                {
                    IntPtr inPtr = Marshal.AllocHGlobal(q.Length);
                    try
                    {
                        Marshal.Copy(q, 0, inPtr, q.Length);
                        if (!SysNative.DeviceIoControl(diskHandle, 0x002D1400, inPtr, (uint)q.Length, h.AddrOfPinnedObject(), (uint)b.Length, out outLen, IntPtr.Zero)) { ssdTempWhy = "property refused"; return SsdTempFallback(out temp); }
                    }
                    finally { Marshal.FreeHGlobal(inPtr); }
                }
                finally { h.Free(); }
                if (TryTemperatureDescriptor(b, outLen, out temp)) { ssdTempWhy = ""; return true; }
                ssdTempWhy = "property: no valid temperature";
                return SsdTempFallback(out temp);
            }
            catch { ssdTempWhy = "property exception"; return SsdTempFallback(out temp); }
        }

        internal static bool TryTemperatureDescriptor(byte[] data, uint length, out double temp)
        {
            temp = 0;
            const int header = 24, entry = 16;
            if (length < header || length > data.Length) return false;
            int count = BitConverter.ToUInt16(data, 12);
            for (int i = 0; i < count && header + (i + 1) * entry <= length; i++)
            {
                int offset = header + i * entry;
                short t = BitConverter.ToInt16(data, offset + 2);
                if (t <= 0 || t >= 150) continue;
                if (BitConverter.ToUInt16(data, offset) == 0) { temp = t; return true; }
                temp = Math.Max(temp, t);
            }
            return temp > 0;
        }

        // NVMe log, then classic ATA SMART, then WMI SMART: whichever
        // answers. The dump line lists every path's reason, so a failure
        // says exactly which doors are closed.
        bool SsdTempFallback(out double temp)
        {
            string why = ssdTempWhy; // property-path reason (may be "")
            if (NvmeSsdTemp(out temp)) return true;
            if (why.Length > 0) why += "; ";
            why += "NVMe: " + ssdTempWhy;
            if (AtaSsdTemp(out temp)) return true;
            why += "; ATA: " + ssdTempWhy;
            if (WmiSsdTemp(out temp)) return true;
            ssdTempWhy = why + "; WMI: " + ssdTempWhy;
            return false;
        }

        // WMI SMART (root\WMI, MSStorageDriver_ATAPISmartData): a different
        // channel from the IOCTLs above — some drivers that refuse direct
        // queries still publish SMART data here. A dead WMI path is
        // remembered after the first attempt, so it costs nothing per poll.
        bool WmiSsdTemp(out double temp)
        {
            temp = 0;
            if (wmiSmartTried && !wmiSmartOk) { ssdTempWhy = wmiSmartWhy; return false; }
            wmiSmartTried = true;
            wmiSmartWhy = "WMI SMART: no temp attribute";
            try
            {
                using (var searcher = new ManagementObjectSearcher(@"root\WMI", "SELECT VendorSpecific FROM MSStorageDriver_ATAPISmartData"))
                using (var results = searcher.Get())
                {
                    foreach (ManagementObject obj in results)
                    {
                        byte[] data = obj["VendorSpecific"] as byte[];
                        if (data == null || data.Length < 2 + 12) continue;
                        for (int i = 0; i < 30; i++)
                        {
                            int off = 2 + i * 12;
                            if (off + 12 > data.Length) break;
                            byte id = data[off];
                            if (id == 0) break;
                            if (id == 0xC2 || id == 0xBE)
                            {
                                wmiSmartOk = true;
                                int t = data[off + 5];
                                if (t > 0 && t < 120) { temp = t; ssdTempWhy = ""; return true; }
                                wmiSmartWhy = "WMI SMART: temp out of range";
                                ssdTempWhy = wmiSmartWhy;
                                return false;
                            }
                        }
                    }
                }
                ssdTempWhy = wmiSmartWhy;
                return false;
            }
            catch (Exception e)
            {
                wmiSmartWhy = "WMI SMART failed (" + e.GetType().Name + ")";
                ssdTempWhy = wmiSmartWhy;
                return false;
            }
        }

        // Classic ATA SMART (SMART_RCV_DRIVE_DATA): the fallback for SATA
        // SSDs, which answer neither the temperature property nor the NVMe
        // log. Reads attribute 0xC2 (temperature), else 0xBE.
        bool AtaSsdTemp(out double temp)
        {
            temp = 0;
            ssdTempWhy = "ATA SMART refused";
            try
            {
                if (diskHandle == IntPtr.Zero || diskHandle == new IntPtr(-1) || diskNumber < 0) { ssdTempWhy = "no drive handle"; return false; }
                // SENDCMDINPARAMS: cBufferSize + IDEREGS + drive number.
                byte[] q = new byte[32];
                Array.Copy(BitConverter.GetBytes(512u), 0, q, 0, 4);
                q[4] = 0xD0; // SMART READ DATA
                q[5] = 1;
                q[6] = 1;
                q[7] = 0x4F;
                q[8] = 0xC2;
                q[9] = (byte)(0xA0 | (diskNumber << 4));
                q[10] = 0xB0; // SMART
                q[12] = (byte)diskNumber;
                // SENDCMDOUTPARAMS (16) + 512 bytes of SMART data.
                byte[] b = new byte[16 + 512];
                uint outLen;
                GCHandle h = GCHandle.Alloc(b, GCHandleType.Pinned);
                try
                {
                    IntPtr inPtr = Marshal.AllocHGlobal(32);
                    try
                    {
                        Marshal.Copy(q, 0, inPtr, 32);
                        if (!SysNative.DeviceIoControl(diskHandle, 0x0007C088, inPtr, 32, h.AddrOfPinnedObject(), (uint)b.Length, out outLen, IntPtr.Zero)) return false;
                    }
                    finally { Marshal.FreeHGlobal(inPtr); }
                }
                finally { h.Free(); }
                if (outLen < 16 + 512) { ssdTempWhy = "ATA SMART reply too short (outLen=" + outLen + ")"; return false; }
                if (b[4] != 0) { ssdTempWhy = "ATA SMART driver error"; return false; }
                // SMART data: 2-byte revision, then 12-byte attributes.
                for (int i = 0; i < 30; i++)
                {
                    int off = 16 + 2 + i * 12;
                    byte id = b[off];
                    if (id == 0) break;
                    if (id == 0xC2 || id == 0xBE)
                    {
                        int t = b[off + 5];
                        if (t > 0 && t < 120) { temp = t; ssdTempWhy = ""; return true; }
                    }
                }
                ssdTempWhy = "ATA SMART: no temp attribute";
                return false;
            }
            catch { ssdTempWhy = "exception"; return false; }
        }

        // Drive model for --dump (cached): StorageDeviceProperty on the
        // same physical-drive handle. Tells us NVMe vs SATA when the
        // temperature paths disagree with the drive.
        string DiskModel()
        {
            if (diskModelTried) return diskModel ?? "unknown";
            diskModelTried = true;
            diskModel = "unknown";
            try
            {
                if (diskHandle == IntPtr.Zero || diskHandle == new IntPtr(-1)) return diskModel;
                byte[] q = new byte[12];
                Array.Copy(BitConverter.GetBytes(0u), 0, q, 0, 4); // StorageDeviceProperty
                Array.Copy(BitConverter.GetBytes(0u), 0, q, 4, 4); // PropertyStandardQuery
                byte[] b = new byte[1024];
                uint outLen;
                GCHandle h = GCHandle.Alloc(b, GCHandleType.Pinned);
                try
                {
                    IntPtr inPtr = Marshal.AllocHGlobal(q.Length);
                    try
                    {
                        Marshal.Copy(q, 0, inPtr, q.Length);
                        if (!SysNative.DeviceIoControl(diskHandle, 0x002D1400, inPtr, (uint)q.Length, h.AddrOfPinnedObject(), (uint)b.Length, out outLen, IntPtr.Zero)) { diskModel = "unknown (query refused)"; return diskModel; }
                    }
                    finally { Marshal.FreeHGlobal(inPtr); }
                }
                finally { h.Free(); }
                if (outLen < 36) { diskModel = "unknown (short reply outLen=" + outLen + ")"; return diskModel; }
                int vOff = BitConverter.ToInt32(b, 12);
                int pOff = BitConverter.ToInt32(b, 16);
                string model = (ReadAscii(b, vOff) + " " + ReadAscii(b, pOff)).Trim();
                if (model.Length > 0) diskModel = model;
                return diskModel;
            }
            catch { return diskModel ?? "unknown"; }
        }

        static string ReadAscii(byte[] b, int off)
        {
            if (off <= 0 || off >= b.Length) return "";
            int end = off;
            while (end < b.Length && b[end] != 0) end++;
            try { return Encoding.ASCII.GetString(b, off, end - off).Trim(); } catch { return ""; }
        }

        // NVMe SMART log (log page 2) via IOCTL_STORAGE_QUERY_PROPERTY:
        // the temperature property above stays empty on many NVMe drives
        // (notably in mini PCs), while the drive always answers its SMART
        // log. Composite temperature is log bytes 1-2, Kelvin.
        bool NvmeSsdTemp(out double temp)
        {
            temp = 0;
            ssdTempWhy = "no NVMe SMART temp";
            try
            {
                if (diskHandle == IntPtr.Zero || diskHandle == new IntPtr(-1)) { ssdTempWhy = "no drive handle"; return false; }
                // STORAGE_PROPERTY_QUERY (8) + STORAGE_PROTOCOL_SPECIFIC_DATA (40).
                byte[] q = new byte[8 + 40 + 512];
                Array.Copy(BitConverter.GetBytes(StorageDeviceProtocolSpecificProperty), 0, q, 0, 4);    // StorageDeviceProtocolSpecificProperty
                Array.Copy(BitConverter.GetBytes(0u), 0, q, 4, 4);    // PropertyStandardQuery
                Array.Copy(BitConverter.GetBytes(ProtocolTypeNvme), 0, q, 8, 4);    // ProtocolTypeNvme
                Array.Copy(BitConverter.GetBytes(2u), 0, q, 12, 4);   // NVMeDataTypeLogPage
                Array.Copy(BitConverter.GetBytes(0x02u), 0, q, 16, 4); // SMART/Health log page
                Array.Copy(BitConverter.GetBytes(0u), 0, q, 20, 4);   // SubValue
                Array.Copy(BitConverter.GetBytes(40u), 0, q, 24, 4);  // ProtocolDataOffset
                Array.Copy(BitConverter.GetBytes(512u), 0, q, 28, 4); // ProtocolDataLength
                byte[] b = new byte[8 + 40 + 512];
                uint outLen;
                GCHandle h = GCHandle.Alloc(b, GCHandleType.Pinned);
                try
                {
                    IntPtr inPtr = Marshal.AllocHGlobal(q.Length);
                    try
                    {
                        Marshal.Copy(q, 0, inPtr, q.Length);
                        if (!SysNative.DeviceIoControl(diskHandle, 0x002D1400, inPtr, (uint)q.Length, h.AddrOfPinnedObject(), (uint)b.Length, out outLen, IntPtr.Zero)) { ssdTempWhy = "NVMe query refused"; return false; }
                    }
                    finally { Marshal.FreeHGlobal(inPtr); }
                }
                finally { h.Free(); }
                if (outLen < 8 + 40 + 3) { ssdTempWhy = "NVMe reply too short (outLen=" + outLen + ")"; return false; }
                // Descriptor: Version + Size (8), then ProtocolSpecificData;
                // ProtocolDataOffset is relative to that struct.
                uint offset = BitConverter.ToUInt32(b, 24);
                if (offset < 40 || offset > outLen - 11) { ssdTempWhy = "invalid NVMe data offset"; return false; }
                int baseOff = 8 + (int)offset;
                uint dataLen = BitConverter.ToUInt32(b, 28);
                if (dataLen < 3 || baseOff + 3 > outLen) { ssdTempWhy = "NVMe log too short (outLen=" + outLen + " dataLen=" + dataLen + " off=" + baseOff + ")"; return false; }
                ushort kelvin = BitConverter.ToUInt16(b, baseOff + 1);
                double c = kelvin - 273.15;
                if (c > 0 && c < 120) { temp = c; ssdTempWhy = ""; return true; }
                ssdTempWhy = "NVMe temp out of range";
                return false;
            }
            catch { ssdTempWhy = "exception"; return false; }
        }

        // ---------------- CPU temp: PawnIO, else Thermal Zone ----------------
        bool CpuTemp(out double temp)
        {
            temp = 0;
            try
            {
                double t;
                if (PioTemp(out t)) { temp = t; cpuTempSrc = "PawnIO"; return true; }
                RefreshCounters();
                double mx = 0;
                foreach (var c in thermCounters)
                {
                    try
                    {
                        float v = c.NextValue();
                        if (v > mx) mx = v;
                    }
                    catch { }
                }
                if (mx > 200) { temp = mx - 273.15; cpuTempSrc = "Thermal Zone"; return true; }
                return false;
            }
            catch { return false; }
        }

        bool PioTemp(out double temp)
        {
            temp = 0;
            if (!PioInit()) return false;
            try
            {
                ulong v;
                if (pioVendor == 1)
                {
                    if (!PioExec("ioctl_read_msr", 0x1B1, out v)) return false;
                    temp = tjMax - (double)((v >> 16) & 0x7F);
                }
                else
                {
                    bool locked = false;
                    try
                    {
                        if (pciMutex != null) locked = pciMutex.WaitOne(20);
                        if (!PioExec("ioctl_read_smn", 0x00059800, out v)) return false;
                        double c = ((v >> 21) & 0x7FF) / 8.0;
                        if ((v & 0x80000) != 0) c -= 49.0;
                        temp = c;
                    }
                    finally { if (locked && pciMutex != null) pciMutex.ReleaseMutex(); }
                }
                return temp > 0 && temp < 125;
            }
            catch { return false; }
        }

        // ---------------- CPU power (RAPL) ----------------
        // Same as TraySense's read_cpu_power: the package energy MSR via
        // PawnIO (needs the driver, like CPU temperature). Intel: unit
        // MSR 0x606, energy MSR 0x611; AMD: 0xC0010299 / 0xC001029B.
        // Power is the energy delta over time; the first sample only
        // primes the counter, so the reading appears from the 2nd poll.
        bool CpuPower(out double watts)
        {
            watts = 0;
            if (!PioInit()) return false;
            try
            {
                ulong v;
                if (cpuPowerUnit == 0)
                {
                    if (!PioExec("ioctl_read_msr", pioVendor == 1 ? 0x606 : 0xC0010299, out v)) return false;
                    cpuPowerUnit = 1.0 / (double)(1UL << (int)((v >> 8) & 0x1F));
                    if (cpuPowerUnit <= 0) return false;
                }
                if (!PioExec("ioctl_read_msr", pioVendor == 1 ? 0x611 : 0xC001029B, out v)) return false;
                ulong e = v & 0xFFFFFFFFUL;
                DateTime now = DateTime.UtcNow;
                if (lastCpuPowerAt != DateTime.MinValue && now > lastCpuPowerAt)
                {
                    double dt = (now - lastCpuPowerAt).TotalSeconds;
                    double w = (double)((e - lastCpuEnergy) & 0xFFFFFFFFUL) * cpuPowerUnit / dt;
                    lastCpuEnergy = e; lastCpuPowerAt = now;
                    if (w >= 0 && w < 1000) { watts = w; return true; }
                    return false;
                }
                lastCpuEnergy = e; lastCpuPowerAt = now;
                return false;
            }
            catch { return false; }
        }

        bool PioInit()
        {
            // A failed probe is retried every 30s, not cached forever:
            // right after login the driver may not be started yet, and
            // caching the failure killed CPU temp/power until the app
            // was restarted (1.2.21). Unsupported CPUs never retry.
            if (pioState != 0)
            {
                if (pioState == 1) return true;
                if (pioState == 4) return false;
                if ((DateTime.UtcNow - lastPioTry).TotalSeconds < 30) return false;
                pioState = 0;
            }
            lastPioTry = DateTime.UtcNow;
            pioState = 3;
            pioWhy = "failed";
            try
            {
                EnsureWmi();
                string m = (cpuVendor ?? "").ToLowerInvariant();
                if (m.IndexOf("intel") >= 0) pioVendor = 1;
                else if (m.IndexOf("amd") >= 0) pioVendor = 2;
                else { pioState = 4; pioWhy = "unsupported CPU"; return false; }
                pioHandle = SysNative.CreateFile(@"\\?\GLOBALROOT\Device\PawnIO", 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
                if (pioHandle == IntPtr.Zero || pioHandle == new IntPtr(-1)) { pioState = 2; pioWhy = "no driver (err " + Marshal.GetLastWin32Error() + ")"; return false; }
                string res = pioVendor == 1 ? "IntelMSR.bin" : "AMDFamily17.bin";
                byte[] bin;
                using (var s = Assembly.GetExecutingAssembly().GetManifestResourceStream(res))
                {
                    if (s == null) { pioWhy = "no module resource"; return false; }
                    bin = new byte[s.Length];
                    if (s.Read(bin, 0, bin.Length) != bin.Length) { pioWhy = "no module resource"; return false; }
                }
                uint got;
                GCHandle h = GCHandle.Alloc(bin, GCHandleType.Pinned);
                try
                {
                    if (!SysNative.DeviceIoControl(pioHandle, IoctlPioLoad, h.AddrOfPinnedObject(), (uint)bin.Length, IntPtr.Zero, 0, out got, IntPtr.Zero)) { pioWhy = "module load failed"; return false; }
                }
                finally { h.Free(); }
                if (pioVendor == 1)
                {
                    ulong v;
                    if (PioExec("ioctl_read_msr", 0x1A2, out v))
                    {
                        int tj = (int)((v >> 16) & 0xFF);
                        if (tj >= 60 && tj <= 130) tjMax = tj;
                    }
                }
                else
                {
                    try { pciMutex = new Mutex(false, @"Global\Access_PCI"); } catch { pciMutex = null; }
                }
                pioState = 1;
                pioWhy = "";
                return true;
            }
            catch { pioWhy = "exception"; return false; }
        }

        bool PioExec(string fn, ulong input, out ulong output)
        {
            output = 0;
            try
            {
                byte[] buf = new byte[40];
                byte[] name = Encoding.ASCII.GetBytes(fn);
                Array.Copy(name, 0, buf, 0, Math.Min(name.Length, 31));
                Array.Copy(BitConverter.GetBytes(input), 0, buf, 32, 8);
                byte[] outBuf = new byte[8];
                uint got;
                GCHandle hi = GCHandle.Alloc(buf, GCHandleType.Pinned);
                GCHandle ho = GCHandle.Alloc(outBuf, GCHandleType.Pinned);
                try
                {
                    if (!SysNative.DeviceIoControl(pioHandle, IoctlPioExec, hi.AddrOfPinnedObject(), 40, ho.AddrOfPinnedObject(), 8, out got, IntPtr.Zero)) return false;
                }
                finally { hi.Free(); ho.Free(); }
                if (got < 8) return false;
                output = BitConverter.ToUInt64(outBuf, 0);
                return true;
            }
            catch { return false; }
        }

        // ---------------- GPU temp / power / clocks (NVML) ----------------
        bool NvmlInit()
        {
            if (nvmlTried) return nvmlDev != IntPtr.Zero;
            nvmlTried = true;
            try
            {
                IntPtr lib = SysNative.LoadLibrary("nvml.dll");
                if (lib == IntPtr.Zero) lib = SysNative.LoadLibrary(@"C:\Program Files\NVIDIA Corporation\NVSMI\nvml.dll");
                if (lib == IntPtr.Zero) return false;
                nvmlInit = GetProc<NvmlInitFn>(lib, "nvmlInit_v2");
                nvmlHandle = GetProc<NvmlHandleFn>(lib, "nvmlDeviceGetHandleByIndex_v2");
                nvmlTemp = GetProc<NvmlTempFn>(lib, "nvmlDeviceGetTemperature");
                nvmlPower = GetProc<NvmlPowerFn>(lib, "nvmlDeviceGetPowerUsage");
                nvmlClock = GetProc<NvmlClockFn>(lib, "nvmlDeviceGetClockInfo");
                if (nvmlInit == null || nvmlHandle == null) return false;
                if (nvmlInit() != 0) return false;
                IntPtr dev = IntPtr.Zero;
                if (nvmlHandle(0, ref dev) != 0) return false;
                nvmlDev = dev;
                return true;
            }
            catch { return false; }
        }

        static T GetProc<T>(IntPtr lib, string name) where T : class
        {
            try
            {
                IntPtr p = SysNative.GetProcAddress(lib, name);
                if (p == IntPtr.Zero) return null;
                return Marshal.GetDelegateForFunctionPointer(p, typeof(T)) as T;
            }
            catch { return null; }
        }

        bool GpuTemp(out double temp)
        {
            temp = 0;
            try
            {
                // TraySense's read_gpu_temp order: D3DKMT first (AMD, Intel,
                // NVIDIA on Windows 10+), then ADL PMLog (AMD APUs whose
                // D3DKMT temperature goes quiet), then NVML (NVIDIA only).
                if (KmtTemp(out temp)) { gpuTempWhy = ""; gpuTempSrc = "D3DKMT"; return true; }
                if (AdlTemp(out temp)) { gpuTempWhy = ""; gpuTempSrc = "ADL"; return true; }
                if (NvmlInit() && nvmlTemp != null)
                {
                    uint t = 0;
                    if (nvmlTemp(nvmlDev, 0, ref t) == 0 && t != 0) { temp = t; gpuTempWhy = ""; gpuTempSrc = "NVML"; return true; }
                }
                gpuTempWhy = (kmtOk ? "D3DKMT: " + kmtWhy : "D3DKMT: no adapter") + "; ADL: " + adlTempWhy + "; NVML: " + (nvmlDev == IntPtr.Zero ? "unavailable" : "no reading");
                return false;
            }
            catch { gpuTempWhy = "exception"; return false; }
        }

        // AMD GPU temperature via ADL PMLog: sensor 8 = edge, 28 = GFX.
        // Some APUs expose the GFX temperature without the edge one, so
        // try both — the same fallback LibreHardwareMonitor uses. Values
        // are °C directly. Shares the per-poll ADL query with power and
        // clocks, so this adds no driver call.
        bool AdlTemp(out double temp)
        {
            temp = 0;
            adlTempWhy = "unavailable";
            try
            {
                if (!AdlInit()) return false;
                if (!AdlQuery(adlIndex)) { adlTempWhy = "query failed"; return false; }
                bool sup;
                foreach (int sensor in new[] { 8, 28 })
                {
                    int v = AdlSensor(sensor, out sup);
                    if (sup && v > 0 && v < 150) { temp = v; adlTempWhy = ""; return true; }
                }
                adlTempWhy = "no temp sensor";
                return false;
            }
            catch { adlTempWhy = "exception"; return false; }
        }

        bool GpuPower(out double watts)
        {
            watts = 0;
            try
            {
                if (NvmlInit() && nvmlPower != null)
                {
                    uint mw = 0;
                    if (nvmlPower(nvmlDev, ref mw) == 0)
                    {
                        watts = mw / 1000.0;
                        if (watts > 0 && watts < 1000) { gpuPowerSrc = "NVML"; return true; }
                    }
                }
                if (AdlInit()) return AdlPower(out watts);
                gpuPowerWhy = "NVML: no reading; ADL: " + adlInitWhy;
                return false;
            }
            catch (Exception ex) { gpuPowerWhy = ex.GetType().Name; return false; }
        }

        bool GpuClock(bool memory, out uint mhz, out string source)
        {
            mhz = 0;
            source = null;
            try
            {
                if (NvmlInit() && nvmlClock != null)
                {
                    uint c = 0;
                    if (nvmlClock(nvmlDev, memory ? 2 : 0, ref c) == 0 && c != 0)
                    {
                        mhz = c;
                        source = "NVML";
                        return true;
                    }
                }
                return AdlInit() && AdlClock(memory, out mhz, out source);
            }
            catch { return false; }
        }

        // ---------------- AMD GPU power / clocks (ADL) ----------------
        static IntPtr AdlAlloc(int size)
        {
            try { return Marshal.AllocHGlobal(size > 0 ? size : 1); }
            catch { return IntPtr.Zero; }
        }

        bool AdlInit()
        {
            if (adlTried) return adlCtx != IntPtr.Zero && adlIndex >= 0;
            adlTried = true;
            try
            {
                IntPtr lib = SysNative.LoadLibrary("atiadlxx.dll");
                if (lib == IntPtr.Zero) lib = SysNative.LoadLibrary("atiadlxy.dll");
                if (lib == IntPtr.Zero) return false;
                adlCreate = GetProc<AdlCreateFn>(lib, "ADL2_Main_Control_Create");
                adlCount = GetProc<AdlCountFn>(lib, "ADL2_Adapter_NumberOfAdapters_Get");
                var info = GetProc<AdlInfoFn>(lib, "ADL2_Adapter_AdapterInfo_Get");
                adlPmLog = GetProc<AdlPmLogFn>(lib, "ADL2_New_QueryPMLogData_Get");
                adlCurrentPower = GetProc<AdlCurrentPowerFn>(lib, "ADL2_Overdrive6_CurrentPower_Get");
                adlPerformanceStatus = GetProc<AdlPerformanceStatusFn>(lib, "ADL2_OverdriveN_PerformanceStatus_Get");
                adlInitWhy = "adapter enumeration API missing";
                if (adlCreate == null || adlCount == null || info == null) return false;
                adlMalloc = new AdlMallocFn(AdlAlloc);
                IntPtr ctx = IntPtr.Zero;
                int status = adlCreate(adlMalloc, 1, out ctx);
                if (status != 0 || ctx == IntPtr.Zero) { adlInitWhy = "create status " + status; return false; }
                adlCtx = ctx;
                int n = 0;
                status = adlCount(adlCtx, ref n);
                if (status != 0 || n <= 0 || n > 256) { adlInitWhy = "count " + n + ", status " + status; return false; }
                var adapters = new AdlAdapterInfo[n];
                int size = Marshal.SizeOf(typeof(AdlAdapterInfo));
                for (int i = 0; i < n; i++) adapters[i].Size = size;
                status = info(adlCtx, adapters, size * n);
                if (status != 0) { adlInitWhy = "adapter info status " + status; return false; }
                EnsureWmi();
                int match = MatchAdlAdapter(adapters, gpuPnpId, gpuName);
                if (match < 0) { adlInitWhy = "no matching adapter for " + (gpuName ?? "unknown GPU"); return false; }
                adlIndex = adapters[match].Index;
                adlAdapterName = adapters[match].Name;
                return true;
            }
            catch (Exception ex) { adlInitWhy = ex.GetType().Name; return false; }
        }

        internal static int MatchAdlAdapter(AdlAdapterInfo[] adapters, string pnp, string name)
        {
            int match = -1;
            bool ambiguous = false;
            for (int i = 0; i < adapters.Length; i++)
            {
                var a = adapters[i];
                if (a.Exist == 0 && a.Present == 0) continue;
                if (!string.IsNullOrEmpty(pnp) && (string.Equals(a.Pnp, pnp, StringComparison.OrdinalIgnoreCase)
                    || string.Equals(a.Udid, pnp, StringComparison.OrdinalIgnoreCase))) return i;
                if (!string.IsNullOrEmpty(name) && !string.Equals(a.Name, name, StringComparison.OrdinalIgnoreCase)) continue;
                if (match < 0) match = i;
                else if (a.Bus != adapters[match].Bus || a.Device != adapters[match].Device || a.Function != adapters[match].Function)
                    ambiguous = true;
            }
            return ambiguous ? -1 : match;
        }

        bool AdlQuery(int index)
        {
            if (adlCtx == IntPtr.Zero || adlPmLog == null) return false;
            // Reuse this poll's query: power and both clocks read the
            // same adapter, so one driver call serves all three.
            if (adlFresh && adlCachedIndex == index) return adlQueryStatus == 0;
            try
            {
                Array.Clear(adlBuf, 0, adlBuf.Length);
                byte[] sz = BitConverter.GetBytes(2052);
                adlBuf[0] = sz[0]; adlBuf[1] = sz[1]; adlBuf[2] = sz[2]; adlBuf[3] = sz[3];
                GCHandle h = GCHandle.Alloc(adlBuf, GCHandleType.Pinned);
                try
                {
                    adlQueryStatus = adlPmLog(adlCtx, index, h.AddrOfPinnedObject());
                    adlFresh = true;
                    adlCachedIndex = index;
                    return adlQueryStatus == 0;
                }
                finally { h.Free(); }
            }
            catch { return false; }
        }

        // Sensor i in the last query: supported flag at 4+i*8, value at 8+i*8.
        int AdlSensor(int id, out bool supported)
        {
            supported = BitConverter.ToInt32(adlBuf, 4 + id * 8) != 0;
            return BitConverter.ToInt32(adlBuf, 8 + id * 8);
        }

        internal bool AdlPower(out double watts)
        {
            watts = 0;
            string pmWhy;
            if (AdlQuery(adlIndex))
            {
                bool supported;
                int v = AdlSensor(73, out supported);
                if (supported && v > 0 && v < 1000) { watts = v; gpuPowerSrc = "ADL PMLog board"; return true; }
                v = AdlSensor(23, out supported);
                if (supported && v > 0 && v < 1000) { watts = v; gpuPowerSrc = "ADL PMLog ASIC"; return true; }
                pmWhy = "no valid power sensor";
            }
            else pmWhy = adlPmLog == null ? "API missing" : "status " + adlQueryStatus;

            string odWhy = "API missing";
            if (adlCurrentPower != null)
            {
                // Overdrive 6 type 0 = ASIC total power, in watts with 8 fractional bits.
                int raw;
                int status = adlCurrentPower(adlCtx, adlIndex, 0, out raw);
                if (status == 0 && raw > 0 && raw < 1000 * 256)
                {
                    watts = raw / 256.0;
                    gpuPowerSrc = "ADL Overdrive 6 ASIC";
                    return true;
                }
                odWhy = status == 0 ? "raw value " + raw : "status " + status;
            }
            gpuPowerWhy = adlAdapterName + " (ADL #" + adlIndex + "), PMLog: " + pmWhy + ", Overdrive 6: " + odWhy;
            return false;
        }

        internal bool AdlClock(bool memory, out uint mhz, out string source)
        {
            mhz = 0;
            source = null;
            if (AdlQuery(adlIndex))
            {
                bool supported;
                int value = AdlSensor(memory ? 2 : 1, out supported);
                if (supported && value > 0 && value <= 10000)
                {
                    mhz = (uint)value;
                    source = "ADL PMLog";
                    return true;
                }
            }
            if (adlPerformanceStatus == null) return false;
            if (!adlClockQueried)
            {
                adlClockQueried = true;
                adlClocks = new AdlPerformanceStatus();
                AdlPerformanceStatus status;
                if (adlPerformanceStatus(adlCtx, adlIndex, out status) == 0) adlClocks = status;
            }
            // Overdrive N clocks are in 10 kHz units.
            int raw = memory ? adlClocks.MemoryClock : adlClocks.CoreClock;
            if (raw < 100 || raw > 10000 * 100) return false;
            mhz = (uint)((raw + 50) / 100);
            source = "ADL Overdrive N";
            return true;
        }

        // ---------------- GPU temp / power (D3DKMT) ----------------
        // Same as TraySense's kmt_perf/kmt_temp: open the adapter found by
        // the GPU usage counters (chosenLuid) and read ADAPTERPERFDATA
        // (type 62). This is what makes AMD (and Intel) GPU temperature
        // work — NVML alone only covers NVIDIA.
        bool KmtInit()
        {
            if (kmtTried) return kmtOk;
            kmtTried = true;
            try
            {
                if (chosenLuid == null || chosenLuid.Length != 26) return false;
                uint high, low;
                if (!uint.TryParse(chosenLuid.Substring(7, 8), System.Globalization.NumberStyles.HexNumber, null, out high)) return false;
                if (!uint.TryParse(chosenLuid.Substring(18, 8), System.Globalization.NumberStyles.HexNumber, null, out low)) return false;
                var o = new SysNative.KmtOpen();
                o.Luid = new SysNative.KmtLuid { LowPart = low, HighPart = (int)high };
                if (SysNative.D3DKMTOpenAdapterFromLuid(ref o) != 0) return false;
                kmtAdapter = o.Adapter;
                kmtOk = true;
                return true;
            }
            catch { return false; }
        }

        bool KmtPerf(out SysNative.KmtPerf p)
        {
            p = new SysNative.KmtPerf();
            if (!KmtInit()) return false;
            int size = Marshal.SizeOf(typeof(SysNative.KmtPerf));
            IntPtr buf = Marshal.AllocHGlobal(size);
            try
            {
                Marshal.StructureToPtr(p, buf, false);
                var q = new SysNative.KmtQai { Adapter = kmtAdapter, Type = 62, Data = buf, Size = (uint)size };
                if (SysNative.D3DKMTQueryAdapterInfo(ref q) != 0) { kmtWhy = "query failed"; return false; }
                p = (SysNative.KmtPerf)Marshal.PtrToStructure(buf, typeof(SysNative.KmtPerf));
                return true;
            }
            catch { return false; }
            finally { Marshal.FreeHGlobal(buf); }
        }

        bool KmtTemp(out double temp)
        {
            temp = 0;
            try
            {
                SysNative.KmtPerf p;
                if (!KmtPerf(out p)) return false;
                if (p.Temperature == 0) { kmtWhy = "temp 0"; return false; }
                temp = p.Temperature / 10.0;
                if (temp <= 0 || temp >= 150) { kmtWhy = "temp out of range"; return false; }
                kmtWhy = "";
                return true;
            }
            catch { kmtWhy = "exception"; return false; }
        }
    }

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int NvmlInitFn();
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int NvmlHandleFn(uint index, ref IntPtr device);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int NvmlTempFn(IntPtr device, int sensorType, ref uint temp);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int NvmlPowerFn(IntPtr device, ref uint powerMw);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int NvmlClockFn(IntPtr device, int clockType, ref uint clockMHz);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    delegate IntPtr AdlMallocFn(int size);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int AdlCreateFn(AdlMallocFn alloc, int enumConnected, out IntPtr context);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int AdlCountFn(IntPtr context, ref int count);
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Ansi)]
    struct AdlAdapterInfo
    {
        public int Size, Index;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string Udid;
        public int Bus, Device, Function, Vendor;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string Name;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string Display;
        public int Present, Exist;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string DriverPath;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string DriverPathExt;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string Pnp;
        public int DisplayIndex;
    }
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int AdlInfoFn(IntPtr context, [In, Out] AdlAdapterInfo[] adapters, int size);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int AdlCurrentPowerFn(IntPtr context, int adapterIndex, int powerType, out int value);
    [StructLayout(LayoutKind.Sequential)]
    struct AdlPerformanceStatus
    {
        public int CoreClock, MemoryClock, DcefClock, GfxClock, UvdClock, VceClock;
        public int GpuActivityPercent, CoreLevel, MemoryLevel, DcefLevel, GfxLevel, UvdLevel, VceLevel;
        public int BusSpeed, BusLanes, MaxBusLanes, Vddc, Vddci;
    }
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int AdlPerformanceStatusFn(IntPtr context, int adapterIndex, out AdlPerformanceStatus status);
    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    delegate int AdlPmLogFn(IntPtr context, int adapterIndex, IntPtr log);

    static class SysNative
    {
        [StructLayout(LayoutKind.Sequential)]
        public struct FILETIME { public uint Low; public uint High; }

        [StructLayout(LayoutKind.Sequential)]
        public struct MEMORYSTATUSEX
        {
            public uint Length;
            public uint MemoryLoad;
            public ulong TotalPhys;
            public ulong AvailPhys;
            public ulong TotalPageFile;
            public ulong AvailPageFile;
            public ulong TotalVirtual;
            public ulong AvailVirtual;
            public ulong AvailExtendedVirtual;
        }

        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool GetSystemTimes(out FILETIME idle, out FILETIME kernel, out FILETIME user);
        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool GlobalMemoryStatusEx(ref MEMORYSTATUSEX buf);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        public static extern IntPtr CreateFile(string path, uint access, uint share, IntPtr sec, uint disp, uint flags, IntPtr template);
        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool CloseHandle(IntPtr h);
        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool DeviceIoControl(IntPtr h, uint code, IntPtr inBuf, uint inLen, IntPtr outBuf, uint outLen, out uint returned, IntPtr overlapped);
        [DllImport("kernel32.dll", CharSet = CharSet.Ansi, SetLastError = true)]
        public static extern IntPtr LoadLibrary(string path);
        [DllImport("kernel32.dll", CharSet = CharSet.Ansi, SetLastError = true)]
        public static extern IntPtr GetProcAddress(IntPtr lib, string name);

        // D3DKMT (gdi32.dll): open the GPU adapter by LUID, then query
        // ADAPTERPERFDATA (type 62) for temperature (decidegrees C) and
        // relative power (tenths of a percent).
        [StructLayout(LayoutKind.Sequential)]
        public struct KmtLuid { public uint LowPart; public int HighPart; }
        [StructLayout(LayoutKind.Sequential)]
        public struct KmtOpen { public KmtLuid Luid; public uint Adapter; }
        [StructLayout(LayoutKind.Sequential)]
        public struct KmtQai { public uint Adapter; public uint Type; public IntPtr Data; public uint Size; }
        [StructLayout(LayoutKind.Sequential)]
        public struct KmtPerf
        {
            public uint PhysIdx;
            public ulong MemFreq, MaxMemFreq, MaxMemFreqOC, MemBw, PcieBw;
            public uint FanRPM, Power, Temperature;
            public byte PowerStateOverride;
        }
        [DllImport("gdi32.dll")]
        public static extern int D3DKMTOpenAdapterFromLuid(ref KmtOpen open);
        [DllImport("gdi32.dll")]
        public static extern int D3DKMTQueryAdapterInfo(ref KmtQai query);
    }
}
