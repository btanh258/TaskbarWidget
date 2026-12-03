using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Threading;
using System.Windows.Forms;
using Microsoft.Win32;

[assembly: System.Reflection.AssemblyFileVersion(BatteryBar.Program.Version + ".0")]

namespace BatteryBar
{
    static class Program
    {
        public const string Version = "1.2.36";
        public const string Repo = "https://github.com/btanh258/TaskbarWidget";
        const string MutexName = "TaskbarWidget.Single";
        public const string ShowEvent = "TaskbarWidget.ShowSettings";
        public const string ExitEvent = "TaskbarWidget.Exit";

        public static string InstallDir { get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Programs", "TaskbarWidget"); } }
        public static string InstalledExe { get { return Path.Combine(InstallDir, "TaskbarWidget.exe"); } }
        public static string Shortcut { get { return Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.Programs), "Taskbar Widget.lnk"); } }
        public static bool IsInstalledCopy { get { return string.Equals(Path.GetFullPath(Application.ExecutablePath), Path.GetFullPath(InstalledExe), StringComparison.OrdinalIgnoreCase); } }

        [STAThread]
        static void Main(string[] args)
        {
            // TaskbarWidget.exe --dump file.txt : write what every source sees, then quit
            if (args.Length >= 2 && args[0] == "--dump")
            {
                var p = new Poller();
                p.PollAll(true);
                var sys = new SystemMonitor();
                sys.Poll();
                Thread.Sleep(1000); // establish a delta for CPU, power and network counters
                sys.Poll();
                File.WriteAllText(args[1], p.Log + "\r\n" + sys.Log);
                return;
            }
            // TaskbarWidget.exe /install-pawnio : the elevated copy installs
            // the PawnIO driver, then restarts the app unelevated and exits.
            // It runs before the single-instance mutex so the install never
            // fights the running copy.
            if (args.Contains("/install-pawnio"))
            {
                if (PawnIo.IsAdmin())
                {
                    if (!PawnIo.Present())
                    {
                        string why;
                        if (!PawnIo.Install(out why))
                            MessageBox.Show(why, "Taskbar Widget – PawnIO", MessageBoxButtons.OK, MessageBoxIcon.Warning);
                    }
                    PawnIo.RestartUnelevated();
                }
                return;
            }
            if (args.Length == 3 && args[0] == "/configure-startup")
            {
                Environment.ExitCode = 1;
                try
                {
                    if (args[2] != StartupTask.UserSid) throw new InvalidOperationException("Use the same Windows account for administrator startup.");
                    if (args[1] == "cleanup" && PawnIo.IsAdmin()) StartupTask.Uninstall();
                    else if (args[1] == "on" || args[1] == "off") StartupTask.Configure(args[1] == "on");
                    else return;
                    Environment.ExitCode = 0;
                }
                catch (Exception e) { MessageBox.Show(e.Message, "Taskbar Widget"); }
                return;
            }
            if (args.Contains("--admin-logon") && StartupTask.IsProtectedCopy && PawnIo.IsAdmin())
            {
                Signal(ExitEvent);
                for (int i = 0; i < 50 && Running(); i++) Thread.Sleep(100);
            }
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);

            bool welcome = args.Contains("--welcome");
            Poller.Demo = args.Contains("--demo");
            bool oldPortableTask = false;
            if (!IsInstalledCopy && !StartupTask.IsProtectedCopy && !Poller.Demo && PawnIo.IsAdmin())
                try { oldPortableTask = StartupTask.LegacyRegistered(true); } catch { }
            if (!oldPortableTask && !IsInstalledCopy && !StartupTask.IsProtectedCopy && !args.Contains("--portable"))
            {
                var answer = MessageBox.Show(
                    "Install Taskbar Widget for this Windows user?\n\n" +
                    "Yes: install, start with Windows, add it to the Start menu.\n" +
                    "No: just run it from here this time.",
                    "Taskbar Widget " + Version, MessageBoxButtons.YesNoCancel, MessageBoxIcon.Question);
                if (answer == DialogResult.Cancel) return;
                if (answer == DialogResult.Yes)
                {
                    try { Installer.Install(); }
                    catch (Exception e) { MessageBox.Show("Install failed: " + e.Message, "Taskbar Widget"); }
                    return;
                }
                welcome = true;
            }

            bool created;
            using (var mutex = new Mutex(true, MutexName, out created))
            {
                if (!created) { Native.AllowSetForegroundWindow(-1); Signal(ShowEvent); return; }
                Application.Run(new AppContext(welcome));
            }
        }

        public static void Signal(string name)
        {
            try { using (var e = EventWaitHandle.OpenExisting(name)) e.Set(); } catch { }
        }

        public static bool Running()
        {
            try { using (Mutex.OpenExisting(MutexName)) return true; } catch { return false; }
        }
    }

    static class Installer
    {
        const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";

        public static void Install()
        {
            Program.Signal(Program.ExitEvent); // stop an older running copy
            for (int i = 0; i < 50 && Program.Running(); i++) Thread.Sleep(100);
            Directory.CreateDirectory(Program.InstallDir);
            File.Copy(Application.ExecutablePath, Program.InstalledExe, true);
            RefreshAdminTask();
            if (!AdminTaskOn) SetStartup(true, Program.InstalledExe);
            MakeShortcut();
            Process.Start(Program.InstalledExe, "--welcome");
        }

        public static bool StartupEnabled()
        {
            using (var k = Registry.CurrentUser.OpenSubKey(RunKey))
                return k != null && k.GetValue("TaskbarWidget") != null;
        }

        public static void SetStartup(bool on, string exe)
        {
            using (var key = Registry.CurrentUser.CreateSubKey(RunKey))
                WriteRunValue(key, on ? StartupCommand(exe) : null);
        }

        static string StartupCommand(string exe)
        {
            bool installed = string.Equals(exe, Program.InstalledExe, StringComparison.OrdinalIgnoreCase) ||
                string.Equals(exe, StartupTask.Exe, StringComparison.OrdinalIgnoreCase);
            return "\"" + exe + "\"" + (installed ? "" : " --portable");
        }

        static void WriteRunValue(RegistryKey key, object value)
        {
            if (value == null) key.DeleteValue("TaskbarWidget", false);
            else key.SetValue("TaskbarWidget", value);
        }

        public static void ChangeStartup(bool admin, bool startup, bool removeTask)
        {
            // Open the user's Run key for writing before touching Task Scheduler.
            using (var key = Registry.CurrentUser.CreateSubKey(RunKey))
            {
                if (admin)
                {
                    StartupTask.Change(true);
                    WriteRunValue(key, null);
                    return;
                }
                object previous = key.GetValue("TaskbarWidget");
                string exe = StartupTask.IsProtectedCopy && File.Exists(Program.InstalledExe) ? Program.InstalledExe : Application.ExecutablePath;
                WriteRunValue(key, startup ? StartupCommand(exe) : null);
                try { if (removeTask) StartupTask.Change(false); }
                catch { WriteRunValue(key, previous); throw; }
            }
        }

        public static bool AdminTaskOn;
        public static bool LegacyTaskOn;
        public static bool TaskQueryDenied;

        public static void RefreshAdminTask()
        {
            TaskQueryDenied = false;
            try { AdminTaskOn = StartupTask.Registered(); } catch { TaskQueryDenied = true; }
            try { LegacyTaskOn = StartupTask.LegacyRegistered(); } catch { TaskQueryDenied = true; }
        }

        static void MakeShortcut()
        {
            try
            {
                Type t = Type.GetTypeFromProgID("WScript.Shell");
                object shell = Activator.CreateInstance(t);
                object lnk = t.InvokeMember("CreateShortcut", System.Reflection.BindingFlags.InvokeMethod, null, shell, new object[] { Program.Shortcut });
                Type lt = lnk.GetType();
                lt.InvokeMember("TargetPath", System.Reflection.BindingFlags.SetProperty, null, lnk, new object[] { Program.InstalledExe });
                lt.InvokeMember("Description", System.Reflection.BindingFlags.SetProperty, null, lnk, new object[] { "Battery levels and system stats on the taskbar" });
                lt.InvokeMember("Save", System.Reflection.BindingFlags.InvokeMethod, null, lnk, null);
            }
            catch { }
        }

        // Remove startup entry, shortcut, settings and (after exit) the installed files.
        public static void Uninstall()
        {
            RefreshAdminTask();
            if (AdminTaskOn || LegacyTaskOn || Settings.Load().RunAsAdmin || Directory.Exists(StartupTask.DirectoryPath))
                StartupTask.Uninstall();
            SetStartup(false, null);
            try { File.Delete(Program.Shortcut); } catch { }
            try { Directory.Delete(Settings.Dir, true); } catch { }
            if (File.Exists(Program.InstalledExe)) RemoveAfterExit(Program.InstalledExe);
        }

        internal static void RemoveAfterExit(string exe)
        {
            // Pass paths as environment data, so cmd never parses a path as batch source.
            var psi = new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "cmd.exe"),
                "/d /v:off /c for /L %i in (1,1,30) do @(del /f /q \"%WIDGET_FILE%\" >nul 2>&1 & if not exist \"%WIDGET_FILE%\" (rd \"%WIDGET_DIR%\" >nul 2>&1 & exit) & \"%SystemRoot%\\System32\\ping.exe\" -n 2 127.0.0.1 >nul)");
            psi.UseShellExecute = false;
            psi.CreateNoWindow = true;
            psi.WorkingDirectory = Environment.SystemDirectory;
            psi.EnvironmentVariables["WIDGET_FILE"] = exe;
            psi.EnvironmentVariables["WIDGET_DIR"] = Path.GetDirectoryName(exe);
            using (Process.Start(psi)) { }
        }
    }

    class Settings
    {
        public static readonly string Dir = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "TaskbarWidget");
        static string FilePath { get { return Path.Combine(Dir, "settings.txt"); } }

        public int Interval = 60;      // seconds between battery checks
        public int SysInterval = 2;    // seconds between system checks (TraySense default)
        public bool ShowBluetooth = true; // show the battery/Bluetooth cluster
        public bool BtLeft = false;    // Bluetooth cluster: true = left edge of taskbar, false = tray side
        public bool ShowSystem = true; // show CPU/RAM/GPU/... on the taskbar
        public bool SysLeft = false;   // System cluster: true = left edge of taskbar, false = tray side
        public float FontSize = 12;    // px at 100% scaling
        public int Offset = 0;         // extra px to the left of the tray
        public bool PercentSign = true;
        public bool AutoUpdate = true; // check GitHub releases for updates
        public bool AskPawnIo = true; // offer the PawnIO driver install once (1.2.19)
        public bool RunAsAdmin = false; // auto-start elevated via a logon task (1.2.22)
        public readonly HashSet<string> Hidden = new HashSet<string>();
        public readonly Dictionary<string, string> Kind = new Dictionary<string, string>();
        public readonly Dictionary<string, string> Names = new Dictionary<string, string>();

        public static Settings Load() { return Load(FilePath); }

        internal static Settings Load(string path)
        {
            var s = new Settings();
            string ver = "";
            try
            {
                if (!File.Exists(path))
                {
                    // First-run strip: CPU, GPU, RAM, VRAM and NET on the left,
                    // with connected device batteries beside the notification area.
                    s.SysLeft = true;
                    s.Hidden.UnionWith(new[] { "sys:disk", "sys:ssd", "sys:gpuclk", "sys:memclk" });
                    return s;
                }
                foreach (string line in File.ReadAllLines(path))
                {
                    string[] p = line.Split('\t');
                    if (p.Length < 2) continue;
                    switch (p[0])
                    {
                        case "ver": ver = p[1]; break;
                        case "interval": s.Interval = Math.Max(10, int.Parse(p[1])); break;
                        case "sysinterval": s.SysInterval = Math.Max(1, Math.Min(60, int.Parse(p[1]))); break;
                        case "btshow": s.ShowBluetooth = p[1] == "1"; break;
                        case "btleft": s.BtLeft = p[1] == "1"; break;
                        case "sysshow": s.ShowSystem = p[1] == "1"; break;
                        case "sysleft": s.SysLeft = p[1] == "1"; break;
                        case "font": s.FontSize = Math.Max(8, float.Parse(p[1], System.Globalization.CultureInfo.InvariantCulture)); break;
                        case "offset": s.Offset = int.Parse(p[1]); break;
                        case "percent": s.PercentSign = p[1] == "1"; break;
                        case "update": s.AutoUpdate = p[1] == "1"; break;
                        case "pioask": s.AskPawnIo = p[1] == "1"; break;
                        case "admin": s.RunAsAdmin = p[1] == "1"; break;
                        case "hide": s.Hidden.Add(p[1]); break;
                        case "kind": if (p.Length > 2) s.Kind[p[1]] = p[2]; break;
                        case "name": if (p.Length > 2) s.Names[p[1]] = p[2]; break;
                    }
                }
            }
            catch { }
            // 1.1.0 / 1.2.5: CPU/GPU temperature merged into the usage item,
            // so the old sys:cput / sys:gput rows are gone for good
            // (otherwise they would linger as "Not connected" in the panel).
            s.Names.Remove("sys:cput");
            s.Kind.Remove("sys:cput");
            s.Hidden.Remove("sys:cput");
            s.Names.Remove("sys:gput");
            s.Kind.Remove("sys:gput");
            s.Hidden.Remove("sys:gput");
            // 1.2.7: GPU power is shown merged into the GPU item now, so
            // unhide it on upgrade (it was hidden by default before).
            // 1.2.14: GPU/VRAM clock are shown merged into the GPU/VRAM
            // items now, so unhide them on upgrade too. These run ONLY
            // when the stored version is older than the change: running
            // them on every load meant hiding the items again never
            // survived a restart (1.2.21). A file with no version (older
            // than 1.2.21) is left alone, so a hidden item stays hidden
            // across this upgrade.
            if (ver != "" && CompareVer(ver, "1.2.7") < 0) s.Hidden.Remove("sys:gpupower");
            if (ver != "" && CompareVer(ver, "1.2.14") < 0) { s.Hidden.Remove("sys:gpuclk"); s.Hidden.Remove("sys:memclk"); }
            return s;
        }

        static int CompareVer(string a, string b)
        {
            string[] pa = (a ?? "").Split('.'), pb = (b ?? "").Split('.');
            for (int i = 0; i < Math.Max(pa.Length, pb.Length); i++)
            {
                int x = 0, y = 0;
                if (i < pa.Length) int.TryParse(pa[i], out x);
                if (i < pb.Length) int.TryParse(pb[i], out y);
                if (x != y) return x - y;
            }
            return 0;
        }

        public void Save()
        {
            try
            {
                Directory.CreateDirectory(Dir);
                var lines = new List<string>();
                lines.Add("ver\t" + Program.Version);
                lines.Add("interval\t" + Interval);
                lines.Add("sysinterval\t" + SysInterval);
                lines.Add("btshow\t" + (ShowBluetooth ? "1" : "0"));
                lines.Add("btleft\t" + (BtLeft ? "1" : "0"));
                lines.Add("sysshow\t" + (ShowSystem ? "1" : "0"));
                lines.Add("sysleft\t" + (SysLeft ? "1" : "0"));
                lines.Add("font\t" + FontSize.ToString(System.Globalization.CultureInfo.InvariantCulture));
                lines.Add("offset\t" + Offset);
                lines.Add("percent\t" + (PercentSign ? "1" : "0"));
                lines.Add("update\t" + (AutoUpdate ? "1" : "0"));
                lines.Add("pioask\t" + (AskPawnIo ? "1" : "0"));
                lines.Add("admin\t" + (RunAsAdmin ? "1" : "0"));
                foreach (var h in Hidden) lines.Add("hide\t" + h);
                foreach (var k in Kind) lines.Add("kind\t" + k.Key + "\t" + k.Value);
                foreach (var n in Names) lines.Add("name\t" + n.Key + "\t" + n.Value);
                File.WriteAllLines(FilePath, lines);
            }
            catch { }
        }
    }

    class AppContext : ApplicationContext
    {
        public readonly Settings Settings = Settings.Load();
        public readonly Poller Poller = new Poller();
        public readonly SystemMonitor Sys = new SystemMonitor();
        public readonly Updater Updater = new Updater();
        public readonly Dictionary<string, Reading> Latest = new Dictionary<string, Reading>();
        readonly Dictionary<string, DateTime> seen = new Dictionary<string, DateTime>();
        readonly Control ui = new Control();
        readonly System.Windows.Forms.Timer timer = new System.Windows.Forms.Timer();
        readonly AutoResetEvent wake = new AutoResetEvent(false);
        readonly AutoResetEvent sysWake = new AutoResetEvent(false);
        Bar btBar, sysBar; // one strip window per cluster
        List<Reading> shownBt = new List<Reading>(), shownSys = new List<Reading>();
        readonly NotifyIcon overflowIcon = new NotifyIcon();
        TaskbarSpace taskbarSpace;
        bool measuring;
        volatile bool panelVisible;
        Flyout form;
        public DateTime LastPoll = DateTime.MinValue;
        bool polledOnce;

        public AppContext(bool welcome)
        {
            ui.CreateControl();
            IntPtr force = ui.Handle;

            overflowIcon.Icon = System.Drawing.Icon.ExtractAssociatedIcon(Application.ExecutablePath);
            overflowIcon.Text = "Taskbar Widget";
            overflowIcon.MouseClick += delegate { ShowSettings(); };
            timer.Interval = 1000;
            timer.Tick += delegate { KeepBar(); };
            timer.Start();
            KeepBar();

            var poll = new Thread(PollLoop);
            poll.IsBackground = true;
            poll.Start();

            // System stats refresh every few seconds (TraySense: 2s), on their
            // own thread: the battery interval (60s) would be far too slow,
            // and polling HID devices every 2s would be far too fast.
            var sysPoll = new Thread(SystemLoop);
            sysPoll.IsBackground = true;
            sysPoll.Start();

            var events = new Thread(WaitEvents);
            events.IsBackground = true;
            events.Start();

            Updater.Start(this);

            Installer.RefreshAdminTask();
            if (!Poller.Demo) ui.BeginInvoke(new Action(ReconcileStartup));

            // PawnIO: if CPU temperature/power are wanted but the driver is
            // missing, offer to install it once, shortly after startup
            // (TraySense asked the same way when CPU temp was enabled).
            // 30s, not 8s: right after login the driver may still be
            // starting, and a prompt then would be a false alarm.
            var pioTimer = new System.Windows.Forms.Timer();
            pioTimer.Interval = 30000;
            pioTimer.Tick += delegate
            {
                pioTimer.Stop();
                MaybeAskPawnIo();
            };
            pioTimer.Start();

            if (welcome) ShowSettings();
            if (Environment.GetCommandLineArgs().Contains("--demo-settings")) { form = new Flyout(this); form.Open(true); }
        }

        public void Refresh() { wake.Set(); sysWake.Set(); }
        public void RefreshSystem() { sysWake.Set(); }
        public void SetPanelVisible(bool visible)
        {
            panelVisible = visible;
            // Opening the panel needs fresh readings even for a hidden strip.
            if (visible && !Settings.ShowBluetooth) wake.Set();
            if (visible && !Settings.ShowSystem) sysWake.Set();
        }
        public void UiBeginInvoke(Action a) { try { ui.BeginInvoke(a); } catch { } }

        void MaybeAskPawnIo()
        {
            if (Poller.Demo) return;
            if (!Settings.AskPawnIo) return;
            if (!Settings.ShowSystem || Settings.Hidden.Contains("sys:cpu")) return;
            if (PawnIo.Present()) return;
            AskPawnIoInstall();
        }

        // The Settings pill calls this directly; the startup check goes
        // through MaybeAskPawnIo so a decline is only asked once.
        public void AskPawnIoInstall()
        {
            if (PawnIo.Present()) return;
            var r = MessageBox.Show(
                "Taskbar Widget needs the PawnIO driver to read CPU temperature and CPU power.\n\n" +
                "PawnIO is a small, signed, open-source driver (the one LibreHardwareMonitor uses). " +
                "It is downloaded from GitHub and verified before it runs, and can be removed any time from Settings > Apps.\n\n" +
                "Windows will ask for permission. Install it now?",
                "Taskbar Widget – CPU temperature", MessageBoxButtons.YesNo, MessageBoxIcon.Question);
            if (r != DialogResult.Yes) { Settings.AskPawnIo = false; Settings.Save(); return; }
            if (PawnIo.RelaunchAdmin("/install-pawnio")) ExitThread();
        }

        void ReconcileStartup()
        {
            // Older versions may already have a highest-privilege task pointing
            // into LocalAppData (or a portable directory). Replace/remove it.
            if (!Program.IsInstalledCopy && !StartupTask.IsProtectedCopy)
            {
                if (Installer.LegacyTaskOn)
                    try { if (StartupTask.LegacyRegistered(true)) ApplyStartupMode(false, true); }
                    catch (Exception e) { StartupError(e); }
                return;
            }
            if (Installer.LegacyTaskOn || (Settings.RunAsAdmin && Installer.TaskQueryDenied && !Installer.AdminTaskOn))
            {
                ApplyStartupMode(Settings.RunAsAdmin, true);
                return;
            }
            if (!Installer.TaskQueryDenied && Settings.RunAsAdmin != Installer.AdminTaskOn)
            {
                Settings.RunAsAdmin = Installer.AdminTaskOn;
                Settings.Save();
            }
            if (Installer.AdminTaskOn && !PawnIo.IsAdmin() && (Program.IsInstalledCopy || StartupTask.IsProtectedCopy))
            {
                try
                {
                    if (Program.IsInstalledCopy && !StartupTask.IsCurrentVersion()) StartupTask.Change(true);
                    StartupTask.Run();
                }
                catch (Exception e) { StartupError(e); }
            }
        }

        static void StartupError(Exception e)
        {
            MessageBox.Show("Couldn't change startup. " + e.Message, "Taskbar Widget", MessageBoxButtons.OK, MessageBoxIcon.Warning);
        }

        public void ApplyAdminStartup(bool on) { ApplyStartupMode(on, true); }
        public void ApplyStartup(bool on) { ApplyStartupMode(on && Settings.RunAsAdmin, on); }

        void ApplyStartupMode(bool admin, bool startup)
        {
            try
            {
                if (admin && !Program.IsInstalledCopy && !StartupTask.IsProtectedCopy)
                    throw new InvalidOperationException("Install Taskbar Widget before enabling administrator startup.");
                Installer.ChangeStartup(admin, startup, Installer.AdminTaskOn || Installer.LegacyTaskOn || Settings.RunAsAdmin);
                Settings.RunAsAdmin = admin;
                Settings.Save();
                Installer.RefreshAdminTask();
                if (admin && !(StartupTask.IsProtectedCopy && PawnIo.IsAdmin())) StartupTask.Run();
            }
            catch (Exception e) { Installer.RefreshAdminTask(); StartupError(e); }
        }

        void SystemLoop()
        {
            while (true)
            {
                if (!panelVisible && !Settings.ShowSystem) { sysWake.WaitOne(); continue; }
                List<Reading> list;
                try { list = Sys.Poll(); }
                catch (Exception e) { list = new List<Reading>(); Sys.Log += "system poll failed: " + e + "\r\n"; }
                try { ui.BeginInvoke(new Action(() => Apply(list))); } catch { return; }
                sysWake.WaitOne(Settings.SysInterval * 1000);
            }
        }

        void PollLoop()
        {
            while (true)
            {
                if (!panelVisible && !Settings.ShowBluetooth) { wake.WaitOne(); continue; }
                List<Reading> list;
                bool windowsSnapshotComplete = false;
                try { list = Poller.PollAll(false, out windowsSnapshotComplete); }
                catch (Exception e) { windowsSnapshotComplete = false; list = new List<Reading>(); Poller.Log += "poll failed: " + e + "\r\n"; }
                try { Directory.CreateDirectory(Settings.Dir); File.WriteAllText(Path.Combine(Settings.Dir, "last-check.txt"), Poller.Log + "\r\n" + Sys.Log); } catch { }
                try { ui.BeginInvoke(new Action(() => Apply(list, windowsSnapshotComplete))); } catch { return; }
                wake.WaitOne(Settings.Interval * 1000);
            }
        }

        void WaitEvents()
        {
            using (var show = new EventWaitHandle(false, EventResetMode.AutoReset, Program.ShowEvent))
            using (var exit = new EventWaitHandle(false, EventResetMode.AutoReset, Program.ExitEvent))
            {
                while (true)
                {
                    int i = WaitHandle.WaitAny(new WaitHandle[] { show, exit });
                    try
                    {
                        if (i == 0) ui.BeginInvoke(new Action(ShowSettings));
                        else { ui.BeginInvoke(new Action(ExitThread)); return; }
                    }
                    catch { return; }
                }
            }
        }

        internal void RemoveMissingWindowsDevices(List<Reading> list)
        {
            var current = new HashSet<string>(list.Select(r => r.Key));
            foreach (var key in Latest.Keys.Where(k => k.StartsWith("win:", StringComparison.Ordinal) && !current.Contains(k)).ToList())
            {
                Latest.Remove(key);
                seen.Remove(key);
            }
        }

        void Apply(List<Reading> list, bool windowsSnapshotComplete = false)
        {
            if (windowsSnapshotComplete) RemoveMissingWindowsDevices(list);
            polledOnce = true;
            LastPoll = DateTime.Now;
            bool newName = false;
            foreach (var r in list)
            {
                // Bluetooth devices warn under 20% battery (1.2.26, was
                // 10% in 1.2.25), like the system thresholds in 1.2.23.
                // Charging devices don't warn: the battery is going up,
                // not about to die. System readings keep the Alert their
                // own poller set.
                if (!Kinds.IsSystem(r.Kind)) r.Alert = r.Pct < 20 && !r.Charging ? 1 : 0;
                Latest[r.Key] = r;
                seen[r.Key] = DateTime.UtcNow;
                string old;
                if (!Settings.Names.TryGetValue(r.Key, out old) || old != r.Name) { Settings.Names[r.Key] = r.Name; newName = true; }
            }
            if (newName && !Poller.Demo) Settings.Save();
            try { Redraw(); }
            catch (Exception e) { try { File.AppendAllText(Path.Combine(Settings.Dir, "last-check.txt"), "redraw failed: " + e + "\r\n"); } catch { } }
            if (form != null && !form.IsDisposed) form.Refill();
        }

        public string KindOf(Reading r)
        {
            string k;
            return Settings.Kind.TryGetValue(r.Key, out k) ? k : r.Kind;
        }

        // Readings that are fresh (a missed check or two is tolerated) and not hidden.
        public List<Reading> Fresh()
        {
            // devices nap (mice sleep after a few idle minutes): keep the last value a while
            var keep = TimeSpan.FromSeconds(Math.Max(Settings.Interval * 2.5 + 10, 1800));
            var systemKeep = TimeSpan.FromSeconds(Settings.SysInterval * 3);
            var now = DateTime.UtcNow;
            return Latest.Values.Where(r => now - seen[r.Key] < (Kinds.IsSystem(r.Kind) ? systemKeep : keep)).ToList();
        }

        public void Redraw()
        {
            var bt = new List<Reading>();
            var sys = new List<Reading>();
            foreach (var r in Fresh())
            {
                if (Settings.Hidden.Contains(r.Key)) continue;
                var c = new Reading { Key = r.Key, Name = r.Name, Pct = r.Pct, Charging = r.Charging, Source = r.Source, Kind = KindOf(r), Text = r.Text, Value = r.Value, Detail = r.Detail, Barless = r.Barless, Alert = r.Alert };
                if (Kinds.IsSystem(c.Kind)) { if (Settings.ShowSystem) sys.Add(c); }
                else if (Settings.ShowBluetooth) bt.Add(c);
            }
            // Bluetooth sorts by name, not by icon kind: changing an icon
            // must not move the item on the strip. System keeps its fixed
            // kind order (system kinds never change).
            bt.Sort((a, b) => { int c = string.Compare(a.Name, b.Name, StringComparison.OrdinalIgnoreCase); return c != 0 ? c : string.Compare(a.Key, b.Key, StringComparison.Ordinal); });
            sys.Sort((a, b) => Kinds.Order(a.Kind) != Kinds.Order(b.Kind) ? Kinds.Order(a.Kind) - Kinds.Order(b.Kind) : string.Compare(a.Name, b.Name, StringComparison.OrdinalIgnoreCase));
            // Power and clocks are their own rows in the panel (own eye
            // toggle), but on the strip they join their usage item:
            // "CPU 12% 54° 20W", "GPU 4% 44° 120W 2100MHz",
            // "VRAM 6% 0.5/8.0 GB 1800MHz". Hidden extras are already
            // filtered out above, so they only merge when shown.
            MergeInto(sys, "cpu", "cpupower");
            MergeInto(sys, "gpu", "gpupower");
            MergeInto(sys, "gpu", "gpuclk");
            MergeInto(sys, "vram", "memclk");
            shownBt = bt;
            shownSys = sys;
            UpdateBar(ref btBar, bt);
            UpdateBar(ref sysBar, sys);
            LayoutBars();
        }

        // Append a visible extra reading (power, clock) to its usage
        // item's strip text, and drop the standalone extra item. If the
        // usage item is missing the extra item stays on its own.
        static void MergeInto(List<Reading> sys, string usageKind, string extraKind)
        {
            Reading extra = null, usage = null;
            foreach (var r in sys)
            {
                if (r.Kind == extraKind) extra = r;
                else if (r.Kind == usageKind) usage = r;
            }
            if (extra == null || usage == null) return;
            usage.Text += " " + extra.Value;
            sys.Remove(extra);
        }

        // Feed one cluster's strip; destroy it when the cluster is empty
        // (before the first poll the Bluetooth strip shows "--" instead).
        void UpdateBar(ref Bar b, List<Reading> items)
        {
            if (items.Count == 0)
            {
                if (!polledOnce) { if (b != null) b.SetItems(items); return; }
                if (b != null) { b.Destroy(); b = null; }
                return;
            }
            if (b != null) b.SetItems(items);
        }

        // Place the two clusters: each sits on the left edge of the taskbar
        // or on the tray side, per its Position setting. On a shared side
        // Bluetooth is always left of System.
        public void LayoutBars()
        {
            Bar bar = btBar ?? sysBar;
            if (bar == null) { overflowIcon.Visible = true; return; }
            Native.RECT tb;
            var layout = new TaskbarSpace.Layout();
            if (taskbarSpace != null && Native.GetWindowRect(bar.Taskbar, out tb)
                && taskbarSpace.CanReuse(bar.Taskbar, tb, DateTime.UtcNow, TaskbarSpace.ShellMenuOpen))
            {
                float scale = Scale();
                int tray = taskbarSpace.TrayLeft;
                int offset = (int)Math.Max(0, Math.Min(tray, Settings.Offset * scale));
                layout = taskbarSpace.Place(offset, (int)Math.Ceiling(6 * scale),
                    btBar == null ? Bar.EmptyWidths : btBar.PrefixWidths, Settings.BtLeft, sysBar == null ? Bar.EmptyWidths : sysBar.PrefixWidths, Settings.SysLeft);
            }
            if (btBar != null) btBar.Place(layout.BtCount > 0 ? layout.BtX : -1, layout.BtCount);
            if (sysBar != null) sysBar.Place(layout.SysCount > 0 ? layout.SysX : -1, layout.SysCount);
            overflowIcon.Visible = layout.BtCount + layout.SysCount == 0;
        }

        void MeasureButtons(IntPtr tb)
        {
            if (measuring) return;
            measuring = true;
            ThreadPool.QueueUserWorkItem(delegate
            {
                TaskbarSpace space = null;
                try { space = TaskbarSpace.Measure(tb); }
                catch (Exception) { } // Explorer may disappear during a scan
                UiBeginInvoke(delegate
                {
                    measuring = false;
                    if (space != null)
                    {
                        space.ConfirmVacatedSpace(taskbarSpace);
                        taskbarSpace = space;
                    }
                    LayoutBars();
                });
            });
        }

        void KeepBar()
        {
            if (seen.Count > 0)
            {
                var current = new HashSet<string>(Fresh().Select(r => r.Key));
                var expired = seen.Keys.Where(k => !current.Contains(k)).ToList();
                foreach (string key in expired) { seen.Remove(key); Latest.Remove(key); }
                if (expired.Count > 0)
                {
                    Redraw();
                    if (form != null && !form.IsDisposed) form.Refill();
                }
            }
            IntPtr tb = Native.FindWindow("Shell_TrayWnd", null);
            if (tb == IntPtr.Zero) return;
            bool btNeed = Settings.ShowBluetooth && (!polledOnce || shownBt.Count > 0);
            bool sysNeed = Settings.ShowSystem && shownSys.Count > 0;
            bool made = EnsureBar(ref btBar, tb, btNeed) | EnsureBar(ref sysBar, tb, sysNeed);
            if (btBar != null || sysBar != null) MeasureButtons(tb);
            if (btBar != null) btBar.RefreshAppearance();
            if (sysBar != null) sysBar.RefreshAppearance();
            if (made) Redraw();
            else LayoutBars();
        }

        // Create a cluster's strip when needed, destroy it when not (or when
        // the taskbar died). Returns true when a strip was (re)created.
        bool EnsureBar(ref Bar b, IntPtr tb, bool need)
        {
            if (b == null || b.Taskbar != tb || !b.Alive)
            {
                if (b != null) b.Destroy();
                b = null;
                if (!need) return false;
                try
                {
                    b = new Bar(tb, Settings);
                    // Left click on a strip does nothing; right click opens
                    // the panel. (The old right-click menu is gone: Refresh
                    // and Quit live as buttons inside the panel.)
                    b.RightClick += delegate { ToggleFlyout(); };
                    return true;
                }
                catch { b = null; return false; }
            }
            if (!need) { b.Destroy(); b = null; }
            return false;
        }

        public void ShowSettings()
        {
            if (form == null || form.IsDisposed) form = new Flyout(this);
            form.Open(false);
        }

        // Clicking the strip opens the flyout; clicking it again (which first closes it) does not reopen.
        void ToggleFlyout()
        {
            if (form != null && !form.IsDisposed && (form.Visible || DateTime.UtcNow - form.HiddenAt < TimeSpan.FromMilliseconds(400))) { form.Hide(); return; }
            if (form == null || form.IsDisposed) form = new Flyout(this);
            form.Open(false, Cursor.Position);
        }

        public float Scale()
        {
            IntPtr tb = Native.FindWindow("Shell_TrayWnd", null);
            uint d = tb == IntPtr.Zero ? 96 : Native.GetDpiForWindow(tb);
            return (d == 0 ? 96 : d) / 96f;
        }

        public bool BarRect(out Native.RECT r)
        {
            r = new Native.RECT();
            bool any = false;
            Native.RECT t;
            if (btBar != null && btBar.Placed && Native.GetWindowRect(btBar.Handle, out t)) { r = t; any = true; }
            if (sysBar != null && sysBar.Placed && Native.GetWindowRect(sysBar.Handle, out t))
            {
                if (!any) { r = t; any = true; }
                else { r.Left = Math.Min(r.Left, t.Left); r.Right = Math.Max(r.Right, t.Right); r.Top = Math.Min(r.Top, t.Top); r.Bottom = Math.Max(r.Bottom, t.Bottom); }
            }
            return any;
        }

        protected override void ExitThreadCore()
        {
            timer.Stop();
            ui.Dispose();
            overflowIcon.Dispose();
            if (btBar != null) btBar.Destroy();
            if (sysBar != null) sysBar.Destroy();
            if (form != null && !form.IsDisposed) form.Close();
            base.ExitThreadCore();
        }
    }
}
