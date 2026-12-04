using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.Drawing.Text;
using System.Windows.Forms;
using Microsoft.Win32;

namespace BatteryBar
{
    // One strip window per cluster (Bluetooth / System). A cluster sits
    // either on the left edge of the taskbar or just left of the tray:
    // AppContext positions it in free space between Explorer controls.
    sealed class Bar : NativeWindow
    {
        public readonly IntPtr Taskbar;
        public event EventHandler LeftClick, RightClick;
        public bool Placed { get; private set; }

        readonly Settings settings;
        // Snapshot what the strip actually draws. Panel details can change
        // independently, and callers can reuse and mutate a Reading.
        struct StripItem
        {
            public string Kind, Text;
            public bool Charging, Alert, Blink;
            public bool IsSystem { get { return Kind == ""; } }

            public bool SameAs(StripItem other)
            {
                return Kind == other.Kind && Text == other.Text && Charging == other.Charging &&
                    Alert == other.Alert && Blink == other.Blink;
            }
        }
        static readonly StripItem Placeholder = new StripItem { Kind = "", Text = "--" };
        readonly List<StripItem> parts = new List<StripItem> { Placeholder };
        float renderedFontSize;
        int width = 1, height = 1, lastX = int.MinValue, lastDpi;
        bool lastLight;
        DateTime lastZ = DateTime.MinValue;
        static string iconFont;

        // Entry n is the exact drawn width of the first n items, including separators.
        public static readonly int[] EmptyWidths = { 0 };
        public int[] PrefixWidths { get; private set; }
        int visibleCount;
        Timer blinkTimer;
        bool blinkOff;

        public Bar(IntPtr taskbar, Settings s)
        {
            PrefixWidths = EmptyWidths;
            Taskbar = taskbar;
            settings = s;
            var cp = new CreateParams();
            cp.Caption = "TaskbarWidget";
            cp.Parent = taskbar;
            cp.Style = 0x40000000 | 0x04000000; // CHILD | CLIPSIBLINGS; shown after placement
            cp.ExStyle = 0x00080000 | 0x08000000;             // LAYERED | NOACTIVATE
            cp.Width = 1; cp.Height = 1;
            CreateHandle(cp);
        }

        public bool Alive { get { return Handle != IntPtr.Zero && Native.IsWindow(Handle) && Native.IsWindow(Taskbar); } }

        public void SetItems(List<Reading> list)
        {
            int count = Math.Max(1, list.Count);
            bool changed = parts.Count != count || renderedFontSize != settings.FontSize;
            for (int i = 0; i < count; i++)
            {
                var item = Placeholder;
                if (list.Count > 0)
                {
                    var r = list[i];
                    item.Kind = r.Text == null ? r.Kind : "";
                    item.Text = r.Text ?? (r.Pct + (settings.PercentSign ? "%" : ""));
                    item.Charging = r.Text == null && r.Charging;
                    item.Alert = r.Alert > 0;
                    item.Blink = r.Text == null && !r.Charging && r.Pct < 10;
                }
                if (i == parts.Count) parts.Add(item);
                else if (!parts[i].SameAs(item)) { parts[i] = item; changed = true; }
            }
            if (parts.Count > count) parts.RemoveRange(count, parts.Count - count);
            if (changed) Render();
        }

        void UpdateBlinkTimer(int count)
        {
            for (int i = 0; i < count; i++)
            {
                if (!parts[i].Blink) continue;
                if (blinkTimer == null)
                {
                    blinkTimer = new Timer { Interval = 750 };
                    blinkTimer.Tick += delegate { blinkOff = !blinkOff; Render(false); };
                }
                if (!blinkTimer.Enabled) blinkTimer.Start();
                return;
            }
            if (blinkTimer != null) blinkTimer.Stop();
            blinkOff = false;
        }

        public static bool LightTaskbar()
        {
            try
            {
                using (var k = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"))
                {
                    object v = k == null ? null : k.GetValue("SystemUsesLightTheme");
                    return v is int && (int)v == 1;
                }
            }
            catch { return false; }
        }

        public static string IconFont()
        {
            if (iconFont == null)
            {
                try { using (var family = new FontFamily("Segoe Fluent Icons")) iconFont = family.Name; }
                catch (ArgumentException) { iconFont = "Segoe MDL2 Assets"; }
            }
            return iconFont;
        }

        float Scale()
        {
            uint dpi = Native.GetDpiForWindow(Taskbar);
            return (dpi == 0 ? 96 : dpi) / 96f;
        }

        void Render(bool reposition = true)
        {
            if (Handle == IntPtr.Zero) return;
            int count = Math.Min(visibleCount, parts.Count);
            UpdateBlinkTimer(count);
            Native.RECT tb;
            Native.GetWindowRect(Taskbar, out tb);
            float s = Scale();
            lastDpi = (int)(s * 96);
            lastLight = LightTaskbar();
            height = Math.Max(1, tb.Bottom - tb.Top);
            Color fg = lastLight ? Color.Black : Color.White;
            // Warn amber: dark enough for a light taskbar, bright enough
            // for a dark one (1.2.23).
            Color warnFg = lastLight ? Color.FromArgb(0xB4, 0x53, 0x09) : Color.FromArgb(0xF5, 0x9E, 0x0B);

            renderedFontSize = settings.FontSize;
            using (var textFont = new Font("Segoe UI", settings.FontSize * s, GraphicsUnit.Pixel))
            using (var boldFont = new Font("Segoe UI", settings.FontSize * s, FontStyle.Bold, GraphicsUnit.Pixel))
            using (var glyphFont = new Font(IconFont(), settings.FontSize * 1.2f * s, GraphicsUnit.Pixel))
            using (var boltFont = new Font(IconFont(), settings.FontSize * 0.85f * s, GraphicsUnit.Pixel))
            using (var fmt = StringFormat.GenericTypographic)
            using (var measureBmp = new Bitmap(1, 1))
            using (var mg = Graphics.FromImage(measureBmp))
            {
                fmt.FormatFlags |= StringFormatFlags.MeasureTrailingSpaces;
                mg.TextRenderingHint = TextRenderingHint.AntiAliasGridFit;
                float pad = 6 * s, gap = 4 * s;
                float iconH = settings.FontSize * 1.25f * s; // Bluetooth SVG icon height

                // measure
                // parts: icon kind (or ""), bolt?, text, isSystem, alert.
                // A system item's text starts with its heading ("CPU 12% 54°"): the
                // heading is drawn bold, the rest regular. Items are joined
                // by " | ". Bluetooth items draw their SVG icon instead of
                // a font glyph.
                float pipeW = mg.MeasureString("|", textFont, 1000, fmt).Width;
                float separatorWidth = !parts[0].IsSystem
                    ? pipeW + 12 * s : mg.MeasureString(" | ", textFont, 1000, fmt).Width + 12 * s;
                PrefixWidths = new int[parts.Count + 1];
                float w = pad;
                var widths = new List<float[]>(); // glyph, glyphGap, bolt, label, rest
                foreach (var p in parts)
                {
                    // Bluetooth items show their SVG icon (square iconH);
                    // anything else measures its glyph string as before.
                    // (A kind name is always longer than one char; the
                    // empty-state glyph and system "" are not.)
                    bool isIcon = !p.IsSystem && p.Kind.Length > 1;
                    float gw = isIcon ? iconH : mg.MeasureString(p.Kind, glyphFont, 1000, fmt).Width;
                    float ggap = gw <= 0 ? 0 : gap;
                    float bw = p.Charging ? mg.MeasureString("", boltFont, 1000, fmt).Width : 0;
                    float lw = 0, tw;
                    if (p.IsSystem)
                    {
                        string t = p.Text;
                        int sp = t.IndexOf(' ');
                        string label = sp < 0 ? t : t.Substring(0, sp);
                        string rest = sp < 0 ? "" : t.Substring(sp);
                        lw = mg.MeasureString(label, boldFont, 1000, fmt).Width;
                        tw = mg.MeasureString(rest, textFont, 1000, fmt).Width;
                    }
                    else tw = mg.MeasureString(p.Text, textFont, 1000, fmt).Width;
                    widths.Add(new[] { gw, ggap, bw, lw, tw });
                    if (widths.Count > 1) w += separatorWidth;
                    w += gw + ggap + bw + lw + tw;
                    PrefixWidths[widths.Count] = (int)Math.Ceiling(w + pad);
                }
                if (count == 0) return;
                width = PrefixWidths[count];

                using (var bmp = new Bitmap(width, height, PixelFormat.Format32bppArgb))
                using (var g = Graphics.FromImage(bmp))
                using (var brush = new SolidBrush(fg))
                using (var warnBrush = new SolidBrush(warnFg))
                {
                    g.Clear(Color.FromArgb(1, 0, 0, 0)); // nearly invisible, but still catches clicks
                    g.TextRenderingHint = TextRenderingHint.AntiAliasGridFit;
                    float x = pad;
                    float textH = textFont.GetHeight(g), glyphH = glyphFont.GetHeight(g), boltH = boltFont.GetHeight(g);
                    for (int i = 0; i < count; i++)
                    {
                        var p = parts[i]; var wd = widths[i];
                        if (!p.Blink || !blinkOff)
                        {
                            if (!p.IsSystem && p.Kind.Length > 1)
                                Icons.Draw(g, p.Kind, p.Alert ? warnFg : fg, new RectangleF(x, (height - iconH) / 2f, wd[0], iconH), glyphFont);
                            else
                                g.DrawString(p.Kind, glyphFont, brush, x, (height - glyphH) / 2f + s, fmt);
                            float textX = x + wd[0] + wd[1];
                            if (p.Charging)
                                g.DrawString("", boltFont, brush, textX, (height - boltH) / 2f + s, fmt);
                            textX += wd[2];
                            Brush b = p.Alert ? warnBrush : brush;
                            if (p.IsSystem)
                            {
                                string t = p.Text;
                                int sp = t.IndexOf(' ');
                                string label = sp < 0 ? t : t.Substring(0, sp);
                                string rest = sp < 0 ? "" : t.Substring(sp);
                                g.DrawString(label, boldFont, b, textX, (height - textH) / 2f, fmt);
                                g.DrawString(rest, textFont, b, textX + wd[3], (height - textH) / 2f, fmt);
                            }
                            else
                            {
                                g.DrawString(p.Text, textFont, b, textX, (height - textH) / 2f, fmt);
                            }
                        }
                        // Reserve the full width in both blink phases.
                        x += wd[0] + wd[1] + wd[2] + wd[3] + wd[4];
                        if (i < count - 1)
                        {
                            // The pipe sits in the middle of the gap:
                            // drawing " | " as one string glued it to the
                            // left item (6px before it, 17px after it).
                            g.DrawString("|", textFont, brush, x + (separatorWidth - pipeW) / 2, (height - textH) / 2f, fmt);
                            x += separatorWidth;
                        }
                    }
                    Push(bmp);
                }
            }
            if (reposition) lastX = int.MinValue;
        }

        void Push(Bitmap bmp)
        {
            IntPtr screen = Native.GetDC(IntPtr.Zero);
            IntPtr mem = Native.CreateCompatibleDC(screen);
            IntPtr hb = bmp.GetHbitmap(Color.FromArgb(0));
            IntPtr old = Native.SelectObject(mem, hb);
            var size = new Native.SIZE { cx = bmp.Width, cy = bmp.Height };
            var src = new Native.POINT();
            var blend = new Native.BLENDFUNCTION { BlendOp = 0, BlendFlags = 0, SourceConstantAlpha = 255, AlphaFormat = 1 };
            Native.UpdateLayeredWindow(Handle, screen, IntPtr.Zero, ref size, mem, ref src, 0, ref blend, 2);
            Native.SelectObject(mem, old);
            Native.DeleteObject(hb);
            Native.DeleteDC(mem);
            Native.ReleaseDC(IntPtr.Zero, screen);
        }

        public void Place(int x, int count)
        {
            if (Handle == IntPtr.Zero) return;
            if (x < 0)
            {
                if (Placed) Native.SetWindowPos(Handle, IntPtr.Zero, 0, 0, 0, 0, 0x0097); // HIDE, no activate/move/size/z-order
                visibleCount = 0;
                Placed = false;
                UpdateBlinkTimer(0);
                return;
            }
            if (visibleCount != count)
            {
                visibleCount = count;
                Render();
            }
            if (!Placed || x != lastX || DateTime.UtcNow - lastZ > TimeSpan.FromSeconds(3))
            {
                Native.SetWindowPos(Handle, IntPtr.Zero, x, 0, width, height, 0x0050);
                lastX = x;
                lastZ = DateTime.UtcNow;
                Placed = true;
            }
        }

        public void RefreshAppearance()
        {
            Native.RECT tb;
            if (Native.GetWindowRect(Taskbar, out tb) && ((int)(Scale() * 96) != lastDpi ||
                LightTaskbar() != lastLight || tb.Bottom - tb.Top != height)) Render();
        }

        protected override void WndProc(ref Message m)
        {
            switch (m.Msg)
            {
                case 0x0021: m.Result = (IntPtr)3; return; // WM_MOUSEACTIVATE -> MA_NOACTIVATE
                case 0x0202: if (LeftClick != null) LeftClick(this, EventArgs.Empty); return;
                case 0x0205: if (RightClick != null) RightClick(this, EventArgs.Empty); return;
            }
            base.WndProc(ref m);
        }

        public void Destroy()
        {
            if (blinkTimer != null) { blinkTimer.Dispose(); blinkTimer = null; }
            try { if (Handle != IntPtr.Zero) DestroyHandle(); } catch { }
        }
    }
}
