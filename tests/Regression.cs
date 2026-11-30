using System;
using System.Collections.Generic;
using System.Drawing;
using System.Diagnostics;
using System.Linq;
using System.Reflection;
using System.Runtime.Serialization;
using System.Windows.Forms;

namespace BatteryBar
{
    static class Regression
    {
        static void Check(bool ok, string message)
        {
            if (!ok) throw new Exception(message);
        }

        [STAThread]
        static int Main()
        {
            try
            {
                DefaultLayout();
                Layout();
                StartMenuLayout();
                StableDeviceAnchor();
                RenderPartialStrip();
                Temperatures();
                NetworkCounters();
                GpuSamples();
                FreshnessAndScroll();
                TaskDefinition();
                Console.WriteLine("PASS: default and saved layouts, taskbar layout, SSD descriptors, GPU and network counters, expiry, scrolling, and startup task definition");
                return 0;
            }
            catch (Exception e) { Console.Error.WriteLine(e); return 1; }
        }

        static void DefaultLayout()
        {
            string path = System.IO.Path.Combine(System.IO.Path.GetTempPath(), Guid.NewGuid().ToString("N") + ".txt");
            try
            {
                var fresh = Settings.Load(path);
                Check(fresh.ShowSystem && fresh.SysLeft && fresh.ShowBluetooth && !fresh.BtLeft, "First-run cluster positions");
                Check(fresh.Hidden.SetEquals(new[] { "sys:disk", "sys:ssd", "sys:gpuclk", "sys:memclk" }), "First-run metrics");

                System.IO.File.WriteAllText(path, "sysleft\t0\nbtleft\t1\nhide\tsys:vram\n");
                var saved = Settings.Load(path);
                Check(!saved.SysLeft && saved.BtLeft && saved.Hidden.SetEquals(new[] { "sys:vram" }), "Saved layout overrides");
            }
            finally { System.IO.File.Delete(path); }
        }

        static void Layout()
        {
            const int tray = 800, gap = 6;
            var buttons = new List<Rectangle> { new Rectangle(300, 0, 200, 1) };
            var both = TaskbarSpace.FitSlots(TaskbarSpace.FreeSlots(buttons, tray, gap), tray, 0, gap, 100, true, 250, false);
            Check(both.SequenceEqual(new[] { 0, 550 }), "Preferred anchors");
            buttons[0] = new Rectangle(0, 0, 600, 1);
            var crowded = TaskbarSpace.FitSlots(TaskbarSpace.FreeSlots(buttons, tray, gap), tray, 0, gap, 100, true, 250, false);
            Check(crowded[0] >= 606 && crowded[1] == -1, "Relocate and overflow separately");
            buttons[0] = new Rectangle(0, 0, 800, 1);
            Check(TaskbarSpace.FitSlots(TaskbarSpace.FreeSlots(buttons, tray, gap), tray, 0, gap, 100, true, 250, false).All(x => x == -1), "Full taskbar");
            buttons.Clear();
            var restored = TaskbarSpace.FitSlots(TaskbarSpace.FreeSlots(buttons, tray, gap), tray, 0, gap, 100, false, 250, false);
            Check(restored.SequenceEqual(new[] { 444, 550 }), "Restore both in requested order");
            // Grow and shrink the app-button region across exact item boundaries.
            int[] metrics = { 0, 100, 200, 300, 400, 500 };
            foreach (int count in new[] { 5, 4, 3, 2, 1, 0, 1, 2, 3, 4, 5 })
            {
                int edge = count * 100 + gap;
                var occupied = new List<Rectangle> { new Rectangle(edge, 0, tray - edge, 1) };
                var layout = TaskbarSpace.FitItems(occupied, tray, 0, gap, Bar.EmptyWidths, false, metrics, true);
                Check(layout.SysCount == count && layout.SysX == 0, "Progressive overflow and restoration");
            }
            var split = new List<Rectangle> { new Rectangle(206, 0, 438, 1) };
            var mixed = TaskbarSpace.FitItems(split, tray, 0, gap, new[] { 0, 70, 150, 230 }, false, metrics, true);
            Check(mixed.BtCount == 2 && mixed.SysCount == 2 && mixed.SysX == 0 && mixed.BtX == 650, "Partial strips around app buttons");
            // A wide gap beyond the app buttons must not pull a left-anchored
            // strip away from a narrower gap that can still show some items.
            foreach (int scale in new[] { 100, 125, 150 })
            {
                int limit = 1000 * scale / 100, margin = 6 * scale / 100;
                var items = new[] { 0, scale, 2 * scale, 3 * scale, 4 * scale };
                var apps = new List<Rectangle> { new Rectangle(2 * scale + margin, 0, scale, 1) };
                var fit = TaskbarSpace.FitItems(apps, limit, 0, margin, new[] { 0, scale }, false, items, true);
                Check(fit.SysX == 0 && fit.SysCount == 2 && fit.BtCount == 1, "Keep partial System strip at the left edge");
                apps.Insert(0, new Rectangle(0, 0, scale / 2, 1));
                fit = TaskbarSpace.FitItems(apps, limit, 0, margin, Bar.EmptyWidths, false, items, true);
                Check(fit.SysX == scale / 2 + margin && fit.SysCount == 1, "Start after the leftmost occupied control");
                apps.Clear();
                fit = TaskbarSpace.FitItems(apps, limit, 15, margin, items, true, items, true);
                Check(fit.BtX == 15 && fit.SysX >= fit.BtX + items[fit.BtCount] + margin, "Shared left anchor with user offset");
            }
            var random = new Random(27);
            for (int sample = 0; sample < 500; sample++)
            {
                buttons.Clear();
                for (int x = random.Next(100); x < tray; x += random.Next(30, 160))
                    buttons.Add(new Rectangle(x, 0, random.Next(15, 90), 1));
                int[] widths = { random.Next(20, 210), random.Next(20, 350) };
                var pos = TaskbarSpace.FitSlots(TaskbarSpace.FreeSlots(buttons, tray, gap), tray, random.Next(200), gap, widths[0], sample % 2 == 0, widths[1], sample % 3 == 0);
                for (int i = 0; i < 2; i++)
                    if (pos[i] >= 0)
                    {
                        Check(pos[i] + widths[i] <= tray, "Tray collision");
                        foreach (var box in buttons)
                            Check(pos[i] + widths[i] <= box.Left - gap || pos[i] >= box.Right + gap, "App button collision");
                    }
                if (pos.All(x => x >= 0)) Check(pos[0] + widths[0] + gap <= pos[1] || pos[1] + widths[1] + gap <= pos[0], "Strip collision");
            }
        }

        static void StableDeviceAnchor()
        {
            var hwnd = new IntPtr(1);
            var bounds = new Native.RECT { Left = -1200, Right = 0, Bottom = 48 };
            var devices = new[] { 0, 60, 130 };
            foreach (bool sysLeft in new[] { true, false })
                foreach (int metricWidth in new[] { 60, 65, 60 })
                {
                    var fit = TaskbarSpace.FitItems(new List<Rectangle>(), 200, 0, 6, devices, true,
                        new[] { 0, metricWidth, 2 * metricWidth }, sysLeft);
                    Check(fit.BtX == 0 && fit.BtCount == 2, "System refresh must not displace a visible device");
                }
            // Explorer alternates between a width that just fits the first
            // device and one that misses by a pixel, then settles.
            TaskbarSpace previous = null;
            int[] edges = { 65, 66, 65, 66, 66, 65 };
            int[] expected = { 406, 406, 406, 406, 0, 406 };
            for (int i = 0; i < edges.Length; i++)
            {
                var box = Rectangle.FromLTRB(edges[i], 0, 400, 1);
                var space = TaskbarSpace.FromButtons(hwnd, bounds, 1000, new List<Rectangle> { box });
                space.ConfirmVacatedSpace(previous);
                var fit = space.Place(0, 6, devices, true, new[] { 0, 90 + i }, false);
                Check(fit.BtX == expected[i] && fit.BtCount > 0, "Stable Devices anchor during alternating measurements");
                previous = space;
            }
        }

        static void StartMenuLayout()
        {
            var hwnd = new IntPtr(1);
            var bounds = new Native.RECT { Right = 1000, Bottom = 48 };
            var buttons = new List<Rectangle> { new Rectangle(800, 0, 200, 1) };
            Check(TaskbarSpace.FromButtons(hwnd, bounds, 800, buttons) == null, "Ignore tray-only measurement");
            buttons.Insert(0, new Rectangle(300, 0, 100, 1));
            var space = TaskbarSpace.FromButtons(hwnd, bounds, 800, buttons);
            var later = space.Measured.AddMinutes(2);
            Check(space.CanReuse(hwnd, bounds, later, () => true), "Keep layout while Start is open");
            Check(!space.CanReuse(hwnd, bounds, later, () => false), "Expire stale geometry outside Start");
            Check(!space.CanReuse(new IntPtr(2), bounds, later, () => true), "Explorer replaced taskbar");
            bounds.Right++;
            Check(!space.CanReuse(hwnd, bounds, later, () => true), "Taskbar resized while Start was open");
        }

        static void RenderPartialStrip()
        {
            using (var host = new Form { ClientSize = new Size(800, 48), FormBorderStyle = FormBorderStyle.None })
            {
                var bar = new Bar(host.Handle, new Settings());
                try
                {
                    bar.SetItems(new List<Reading> {
                        new Reading { Text = "CPU 12% 54° 20W" },
                        new Reading { Text = "GPU 4% 44° 13W" },
                        new Reading { Text = "RAM 61%" }
                    });
                    var widths = (int[])bar.PrefixWidths.Clone();
                    Check(widths.Length == 4 && widths[1] < widths[2] && widths[2] < widths[3], "Measured item widths");
                    foreach (int count in new[] { 3, 2, 1, 0, 1, 2, 3 })
                    {
                        bar.Place(count == 0 ? -1 : 0, count);
                        Check(bar.Placed == (count > 0), "Partial strip visibility");
                        Native.RECT bounds;
                        if (count > 0) Check(Native.GetWindowRect(bar.Handle, out bounds) &&
                            bounds.Right - bounds.Left == widths[count], "Rendered partial strip width");
                        Check(bar.PrefixWidths.SequenceEqual(widths), "Retain full measurements for restoration");
                    }
                    int batteryWidth = 0;
                    foreach (var pct in new[] { 9, 10, 99, 100 })
                    {
                        bar.SetItems(new List<Reading> { new Reading { Kind = "mouse", Pct = pct, Charging = pct == 10 } });
                        int measured = bar.PrefixWidths[1];
                        Check(batteryWidth == 0 || measured == batteryWidth, "Stable width for battery digits and charging");
                        batteryWidth = measured;
                    }
                }
                finally { bar.Destroy(); }
            }
        }

        static void Temperatures()
        {
            byte[] descriptor = new byte[56];
            descriptor[12] = 2;
            descriptor[24] = 1; descriptor[26] = 63;
            descriptor[40] = 0; descriptor[42] = 46;
            double temp;
            Check(SystemMonitor.TryTemperatureDescriptor(descriptor, 56, out temp) && temp == 46, "Composite sensor");
            Check(SystemMonitor.TryTemperatureDescriptor(descriptor, 40, out temp) && temp == 63, "Incomplete final entry");
            Check(!SystemMonitor.TryTemperatureDescriptor(descriptor, 24, out temp), "Missing entries");
            Check(!SystemMonitor.TryTemperatureDescriptor(descriptor, 57, out temp), "Invalid returned length");
        }

        static InstanceDataCollection EngineSamples(string[] names, params int[] values)
        {
            // The public constructor lets this fixture run on machines without GPU counters.
#pragma warning disable 618
            var samples = new InstanceDataCollection("Utilization Percentage");
#pragma warning restore 618
            for (int i = 0; i < names.Length; i++)
            {
                var sample = new CounterSample(values[i], 0, 1, 1, 1, 1, PerformanceCounterType.NumberOfItems32);
                ((System.Collections.IDictionary)samples).Add(names[i], new InstanceData(names[i], sample));
            }
            return samples;
        }

        static void GpuSamples()
        {
            const string a = "luid_0x00000000_0x00000001", b = "luid_0x00000000_0x00000002";
            string[] names = { "pid_1_" + a + "_phys_0_eng_0", "pid_2_" + a + "_phys_0_eng_0",
                "pid_1_" + a + "_phys_0_eng_1", "pid_1_" + b + "_phys_0_eng_0" };
            var baseline = EngineSamples(names, 1, 1, 1, 1);
            string adapter;
            Check(SystemMonitor.BusiestEngine(null, baseline, out adapter) == 0 && adapter != null, "GPU warm-up");
            var current = EngineSamples(names, 30, 40, 65, 60);
            Check(SystemMonitor.BusiestEngine(baseline, current, out adapter) == 70 && adapter == a, "GPU process sum per adapter and engine");
            Check(SystemMonitor.BusiestEngine(baseline, EngineSamples(names, 60, 60, 5, 90), out adapter) == 100, "GPU clamp");
            var changed = EngineSamples(new[] { names[3], "pid_3_" + a + "_phys_0_eng_1" }, 75, 99);
            Check(SystemMonitor.BusiestEngine(current, changed, out adapter) == 75 && adapter == b, "New and removed GPU instances");
            Check(SystemMonitor.BusiestEngine(changed, EngineSamples(new string[0]), out adapter) == -1, "Unavailable GPU");
        }

        static void NetworkCounters()
        {
            const string category = "Network Interface", counter = "Bytes Received/sec";
            var names = new PerformanceCounterCategory(category).GetInstanceNames();
            if (names.Length == 0) { Console.WriteLine("Network counter check skipped: no interfaces"); return; }
            var map = new Dictionary<string, PerformanceCounter>();
            var active = new HashSet<string> { names[0] };
            try
            {
                SystemMonitor.SyncCounters(map, category, counter, active);
                var first = map[names[0]];
                SystemMonitor.SyncCounters(map, category, counter, active);
                Check(ReferenceEquals(first, map[names[0]]), "Active network counter was reset");
                SystemMonitor.SyncCounters(map, category, counter, new HashSet<string>());
                Check(map.Count == 0, "Disconnected adapter was retained");
                SystemMonitor.SyncCounters(map, category, counter, active);
                Check(!ReferenceEquals(first, map[names[0]]), "Reconnected adapter was not renewed");
            }
            finally { foreach (var item in map.Values) item.Dispose(); }
        }

        const BindingFlags Hidden = BindingFlags.NonPublic | BindingFlags.Instance;
        static void FreshnessAndScroll()
        {
            // Build only the UI model. Do not start pollers, install, or write user settings.
            var app = (AppContext)FormatterServices.GetUninitializedObject(typeof(AppContext));
            var settings = new Settings();
            var latest = new Dictionary<string, Reading>();
            var seen = new Dictionary<string, DateTime>();
            typeof(AppContext).GetField("Latest").SetValue(app, latest);
            typeof(AppContext).GetField("Settings").SetValue(app, settings);
            typeof(AppContext).GetField("seen", Hidden).SetValue(app, seen);
            foreach (string key in new[] { "sys:cpu", "mouse" })
            {
                latest[key] = new Reading { Key = key, Name = key, Kind = key == "mouse" ? "mouse" : "cpu" };
                seen[key] = DateTime.UtcNow.AddSeconds(-10);
            }
            Check(app.Fresh().Single().Key == "mouse", "System and Bluetooth expiry");
            for (int i = 0; i < 40; i++) settings.Names["device" + i] = "Device " + i;
            using (var form = new Flyout(app))
            {
                var t = typeof(Flyout);
                t.GetMethod("Relayout", Hidden).Invoke(form, null);
                Check(Screen.PrimaryScreen.WorkingArea.Contains(form.Bounds), "Long panel outside working area");
                var scroll = (VScrollBar)t.GetField("scroll", Hidden).GetValue(form);
                int end = scroll.Maximum - scroll.LargeChange + 1;
                Check(end > 0, "Missing scroll range");
                t.GetMethod("ScrollBy", Hidden).Invoke(form, new object[] { int.MaxValue });
                Check(scroll.Value == end, "Last device not reachable");
                t.GetField("settingsPage", Hidden).SetValue(form, true);
                t.GetField("s", Hidden).SetValue(form, 2f);
                t.GetMethod("Relayout", Hidden).Invoke(form, null);
                Check(Screen.PrimaryScreen.WorkingArea.Contains(form.Bounds) && scroll.Maximum >= scroll.LargeChange, "Scaled Settings viewport");
            }
        }

        static void TaskDefinition()
        {
            // Construct the native definition in memory without registering or running a task.
            dynamic service = Activator.CreateInstance(Type.GetTypeFromProgID("Schedule.Service"));
            service.Connect();
            dynamic task = StartupTask.Definition(service);
            Check((string)task.Actions.Item(1).Path == StartupTask.Exe, "Task target");
            Check((string)task.Actions.Item(1).WorkingDirectory == StartupTask.DirectoryPath, "Task working directory");
            var xml = new System.Xml.XmlDocument();
            xml.LoadXml((string)task.XmlText);
            var ns = new System.Xml.XmlNamespaceManager(xml.NameTable);
            ns.AddNamespace("t", xml.DocumentElement.NamespaceURI);
            Check((int)task.Principal.RunLevel == 1 && xml.SelectSingleNode("//t:LogonTrigger/t:UserId", ns).InnerText == StartupTask.UserSid, "Task principal");
            Check(!StartupTask.IsProtectedCopy && !Program.IsInstalledCopy, "Test must run outside install directories");
        }
    }
}
