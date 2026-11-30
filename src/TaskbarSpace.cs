using System;
using System.Collections.Generic;
using System.Drawing;
using System.Diagnostics;
using System.Windows.Automation;

namespace BatteryBar
{
    // Explorer owns the app buttons. Read their accessible bounds on a worker
    // thread so a busy/restarting Explorer never blocks the widget's UI.
    sealed class TaskbarSpace
    {
        public readonly IntPtr Taskbar;
        public readonly Native.RECT Bounds;
        public readonly int TrayLeft;
        readonly List<Rectangle> occupied;
        List<Rectangle> recentButtons;
        public readonly DateTime Measured = DateTime.UtcNow;

        TaskbarSpace(IntPtr taskbar, Native.RECT bounds, int trayLeft, List<Rectangle> buttons)
        {
            Taskbar = taskbar;
            Bounds = bounds;
            TrayLeft = trayLeft;
            occupied = buttons;
        }

        public static TaskbarSpace Measure(IntPtr taskbar)
        {
            Native.RECT bounds;
            if (!Native.GetWindowRect(taskbar, out bounds) || bounds.Right - bounds.Left < bounds.Bottom - bounds.Top) return null;
            var root = AutomationElement.FromHandle(taskbar);
            var types = new[] { ControlType.Button, ControlType.ListItem, ControlType.CheckBox, ControlType.RadioButton,
                ControlType.SplitButton, ControlType.MenuItem, ControlType.TabItem, ControlType.Edit, ControlType.Hyperlink };
            var conditions = new List<Condition>();
            foreach (var type in types) conditions.Add(new PropertyCondition(AutomationElement.ControlTypeProperty, type));
            var buttons = new List<Rectangle>();
            var cache = new CacheRequest { AutomationElementMode = AutomationElementMode.None };
            cache.Add(AutomationElement.BoundingRectangleProperty);
            cache.Add(AutomationElement.IsOffscreenProperty);
            using (cache.Activate())
            {
                foreach (AutomationElement item in root.FindAll(TreeScope.Descendants, new OrCondition(conditions.ToArray())))
                {
                    var box = item.Cached.BoundingRectangle;
                    if (box.IsEmpty || box.Width <= 0 || box.Bottom <= bounds.Top || box.Top >= bounds.Bottom || item.Cached.IsOffscreen) continue;
                    buttons.Add(Rectangle.FromLTRB((int)Math.Floor(box.Left) - bounds.Left, 0,
                        (int)Math.Ceiling(box.Right) - bounds.Left, 1));
                }
            }
            buttons.Sort((a, b) => a.Left.CompareTo(b.Left));
            Native.RECT trayBounds;
            IntPtr tray = Native.FindWindowEx(taskbar, IntPtr.Zero, "TrayNotifyWnd", null);
            int edge = Native.GetWindowRect(tray, out trayBounds) && trayBounds.Right > trayBounds.Left
                ? trayBounds.Left - bounds.Left : bounds.Right - bounds.Left - (int)(300 * Math.Max(96u, Native.GetDpiForWindow(taskbar)) / 96f);
            return FromButtons(taskbar, bounds, edge, buttons);
        }

        internal static TaskbarSpace FromButtons(IntPtr taskbar, Native.RECT bounds, int tray, List<Rectangle> buttons)
        {
            // Start/Search can temporarily expose an empty or tray-only accessibility tree.
            if (!buttons.Exists(r => r.Right > 0 && r.Left < tray && r.Right <= tray)) return null;
            return new TaskbarSpace(taskbar, bounds, tray, buttons);
        }

        // A newly occupied area is unsafe immediately. Require two successive
        // Explorer measurements before moving Devices into a newly vacated gap.
        internal void ConfirmVacatedSpace(TaskbarSpace previous)
        {
            if (previous == null || previous.Taskbar != Taskbar || !previous.Bounds.Equals(Bounds) ||
                Measured - previous.Measured >= TimeSpan.FromSeconds(5)) return;
            var combined = new List<Rectangle>(occupied);
            var current = new HashSet<Rectangle>(occupied);
            foreach (var box in previous.occupied)
                if (!current.Contains(box)) combined.Add(box);
            if (combined.Count == occupied.Count) return;
            combined.Sort((a, b) => a.Left.CompareTo(b.Left));
            recentButtons = combined;
        }

        internal bool CanReuse(IntPtr taskbar, Native.RECT bounds, DateTime now, Func<bool> shellMenuOpen)
        {
            return taskbar == Taskbar && bounds.Equals(Bounds) &&
                (now - Measured < TimeSpan.FromSeconds(5) || shellMenuOpen());
        }

        internal static bool ShellMenuOpen()
        {
            int pid;
            Native.GetWindowThreadProcessId(Native.GetForegroundWindow(), out pid);
            if (pid == 0) return false;
            try
            {
                using (var process = Process.GetProcessById(pid))
                {
                    string name = process.ProcessName;
                    return name == "StartMenuExperienceHost" || name == "SearchHost" || name == "SearchApp" || name == "SearchUI";
                }
            }
            catch (ArgumentException) { return false; }
            catch (InvalidOperationException) { return false; }
            catch (System.ComponentModel.Win32Exception) { return false; }
        }

        internal struct Layout
        {
            public int BtX, SysX, BtCount, SysCount;
        }

        public Layout Place(int offset, int gap, int[] bt, bool btLeft, int[] sys, bool sysLeft)
        {
            var buttons = btLeft && bt.Length > 1 ? recentButtons ?? occupied : occupied;
            return FitItems(buttons, TrayLeft, offset, gap, bt, btLeft, sys, sysLeft);
        }

        internal static Layout FitItems(List<Rectangle> occupied, int tray, int offset, int gap,
            int[] bt, bool btLeft, int[] sys, bool sysLeft)
        {
            var free = FreeSlots(occupied, tray, gap);
            // Pin the leading left cluster before maximizing the visible item count.
            // With both on the left, Bluetooth precedes System.
            Layout anchored;
            if (btLeft && TryLeftAnchor(free, tray, offset, gap, bt, sys, sysLeft, true, out anchored)) return anchored;
            if (sysLeft && TryLeftAnchor(free, tray, offset, gap, sys, bt, btLeft, false, out anchored)) return anchored;
            // Widths increase with the number of complete items. Discard counts that
            // could not fit even if the other cluster were absent.
            int maxWidth = 0;
            foreach (var slot in free) maxWidth = Math.Max(maxWidth, slot.Width);
            int maxBt = Array.FindLastIndex(bt, width => width <= maxWidth);
            int maxSys = Array.FindLastIndex(sys, width => width <= maxWidth);
            for (int total = maxBt + maxSys; total > 0; total--)
            {
                Layout best = new Layout();
                for (int devices = Math.Min(maxBt, total); devices >= Math.Max(0, total - maxSys); devices--)
                {
                    int metrics = total - devices;
                    var pos = FitSlots(free, tray, offset, gap, bt[devices], btLeft, sys[metrics], sysLeft);
                    if ((devices > 0 && pos[0] < 0) || (metrics > 0 && pos[1] < 0)) continue;
                    var fit = new Layout { BtX = pos[0], SysX = pos[1], BtCount = devices, SysCount = metrics };
                    // At equal item counts prefer showing something from both clusters.
                    if (devices > 0 && metrics > 0) return fit;
                    if (best.BtCount + best.SysCount == 0) best = fit;
                }
                if (best.BtCount + best.SysCount > 0) return best;
            }
            return new Layout();
        }

        static bool TryLeftAnchor(List<Rectangle> free, int tray, int offset, int gap, int[] leading, int[] other,
            bool otherLeft, bool leadingIsBt, out Layout result)
        {
            result = new Layout();
            if (leading.Length < 2) return false;

            int anchor = -1, room = 0;
            foreach (var slot in free)
            {
                int x = Math.Max(slot.Left, offset);
                if (slot.Right - x < leading[1]) continue;
                anchor = x;
                room = slot.Right - x;
                break;
            }
            if (anchor < 0) return false;

            int bestCount = 0, bestGroups = 0, bestDistance = int.MaxValue;
            // A changing CPU/NET label must not evict a device from a left
            // strip that still fits. Lay out System in the remaining space.
            int firstCount = leadingIsBt ? Array.FindLastIndex(leading, width => width <= room) : 1;
            for (int n = firstCount; n < leading.Length && leading[n] <= room; n++)
            {
                int end = anchor + leading[n];
                int otherCount = 0, otherX = -1, distance = int.MaxValue;
                foreach (var slot in free)
                {
                    // The second left cluster follows the first. A right cluster
                    // may also use free space before the anchor.
                    if (!otherLeft)
                        FitOther(slot.Left, Math.Min(slot.Right, anchor - gap), tray - offset, false,
                            other, ref otherCount, ref otherX, ref distance);
                    FitOther(Math.Max(slot.Left, end + gap), slot.Right, otherLeft ? end + gap : tray - offset,
                        otherLeft, other, ref otherCount, ref otherX, ref distance);
                }
                int count = n + otherCount, groups = otherCount > 0 ? 2 : 1;
                if (count < bestCount || (count == bestCount && (groups < bestGroups ||
                    (groups == bestGroups && distance >= bestDistance)))) continue;
                bestCount = count;
                bestGroups = groups;
                bestDistance = distance;
                result = leadingIsBt ? new Layout { BtX = anchor, BtCount = n, SysX = otherX, SysCount = otherCount }
                    : new Layout { SysX = anchor, SysCount = n, BtX = otherX, BtCount = otherCount };
            }
            return true;
        }

        static void FitOther(int left, int right, int edge, bool onLeft, int[] widths, ref int count, ref int x, ref int distance)
        {
            int n = Array.BinarySearch(widths, right - left);
            if (n < 0) n = ~n - 1;
            if (n <= 0 || n < count) return;
            int desired = onLeft ? edge : edge - widths[n];
            int pos = Math.Max(left, Math.Min(desired, right - widths[n]));
            int delta = Math.Abs(pos - desired);
            if (n == count && delta >= distance) return;
            count = n;
            x = pos;
            distance = delta;
        }

        internal static List<Rectangle> FreeSlots(List<Rectangle> occupied, int tray, int gap)
        {
            var free = new List<Rectangle>();
            int edge = 0;
            foreach (var box in occupied)
            {
                int end = Math.Min(tray, box.Left - gap);
                if (end > edge) free.Add(new Rectangle(edge, 0, end - edge, 1));
                edge = Math.Max(edge, box.Right + gap);
            }
            if (tray > edge) free.Add(new Rectangle(edge, 0, tray - edge, 1));

            return free;
        }

        internal static int[] FitSlots(List<Rectangle> free, int tray, int offset, int gap, int bt, bool btLeft, int sys, bool sysLeft)
        {
            var widths = new[] { bt, sys };
            var left = new[] { btLeft, sysLeft };
            int[] best = { -1, -1 };
            long bestCost = long.MaxValue;
            // Try either cluster first and both edges of each gap. Prefer keeping
            // both visible, then the requested anchors. Preserve BT/System order
            // when both share an edge.
            for (int first = 0; first < 2; first++)
            {
                int second = 1 - first;
                foreach (int x in Candidates(free, widths[first], left[first], tray, offset))
                {
                    var rest = new List<Rectangle>();
                    foreach (var slot in free)
                    {
                        if (x < 0 || x >= slot.Right || x + widths[first] <= slot.Left) { rest.Add(slot); continue; }
                        int before = x - gap - slot.Left, after = slot.Right - x - widths[first] - gap;
                        if (before > 0) rest.Add(new Rectangle(slot.Left, 0, before, 1));
                        if (after > 0) rest.Add(new Rectangle(slot.Right - after, 0, after, 1));
                    }
                    foreach (int y in Candidates(rest, widths[second], left[second], tray, offset))
                    {
                        var pos = new int[2];
                        pos[first] = x; pos[second] = y;
                        long cost = 0;
                        for (int i = 0; i < 2; i++)
                        {
                            if (widths[i] == 0) continue;
                            int anchor = left[i] ? offset : tray - offset - widths[i];
                            cost += pos[i] < 0 ? 8L * tray + 1 : Math.Abs((long)pos[i] - anchor);
                        }
                        if (left[0] == left[1] && pos[0] >= 0 && pos[1] >= 0 && pos[0] > pos[1]) cost += 3L * tray;
                        if (cost < bestCost) { bestCost = cost; best = pos; }
                    }
                }
            }
            return best;
        }

        static IEnumerable<int> Candidates(List<Rectangle> free, int width, bool left, int tray, int offset)
        {
            if (width > 0)
                foreach (var slot in free)
                {
                    if (slot.Width < width) continue;
                    int last = slot.Right - width;
                    int preferred = left ? offset : tray - width - offset;
                    yield return Math.Max(slot.Left, Math.Min(last, preferred));
                    yield return slot.Left;
                    yield return last;
                }
            yield return -1;
        }
    }
}
