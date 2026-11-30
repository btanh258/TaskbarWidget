using System;
using System.Collections.Generic;
using System.Drawing;
using System.Windows.Automation;

namespace BatteryBar
{
    // Explorer owns the app buttons. Read their accessible bounds on a worker
    // thread so a busy/restarting Explorer never blocks the widget's UI.
    sealed class TaskbarSpace
    {
        public readonly IntPtr Taskbar;
        public readonly Native.RECT Bounds;
        readonly List<Rectangle> occupied;
        public readonly DateTime Measured = DateTime.UtcNow;

        TaskbarSpace(IntPtr taskbar, Native.RECT bounds, List<Rectangle> buttons)
        {
            Taskbar = taskbar;
            Bounds = bounds;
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
            return new TaskbarSpace(taskbar, bounds, buttons);
        }

        public int[] Place(int tray, int offset, int gap, int bt, bool btLeft, int sys, bool sysLeft)
        {
            // No reliable app-button geometry yet. Let the notification icon
            // provide access until Explorer publishes its accessible tree.
            if (!occupied.Exists(r => r.Right > 0 && r.Left < tray && r.Right <= tray))
                return new[] { -1, -1 };
            return Fit(occupied, tray, offset, gap, bt, btLeft, sys, sysLeft);
        }

        internal static int[] Fit(List<Rectangle> occupied, int tray, int offset, int gap, int bt, bool btLeft, int sys, bool sysLeft)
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
