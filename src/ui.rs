use crate::drawing::{BOLD, CENTER, Canvas, GLYPH, LEFT, NORMAL};
use crate::flyout::{self, Action, Panel};
use crate::maintenance::Update;
use crate::{
    Reading,
    layout::{self, Space},
    settings::Settings,
    worker::{Output, RESULT, Workers},
};
use std::{
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::*,
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
            Threading::CreateMutexW,
        },
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, Result, w},
};
const OWNER: PCWSTR = w!("TaskbarWidget.Rust.Controller");
const BAR: PCWSTR = w!("TaskbarWidget.Rust.Strip");
pub(crate) const PANEL: PCWSTR = w!("TaskbarWidget.Rust.Panel");
const OPEN: u32 = WM_APP + 2;
const TRAY: u32 = WM_APP + 3;
#[derive(Clone, PartialEq, Eq)]
struct Item {
    label: String,
    value: String,
    kind: Option<String>,
    charging: bool,
    warn: bool,
    blink: bool,
}
#[derive(Default)]
struct Segment {
    label: f32,
    value: f32,
    bolt: f32,
}
struct Paint {
    items: Vec<Item>,
    widths: Vec<i32>,
    segments: Vec<Segment>,
    visible: usize,
    light: bool,
    off: bool,
    dirty: bool,
    size: i32,
    scale: f32,
    separator: f32,
}
impl Paint {
    fn new(hwnd: HWND, items: Vec<Item>, size: i32, dpi: u32, light: bool) -> Self {
        let scale = dpi as f32 / 96.;
        let mut p = Self {
            items,
            widths: vec![],
            segments: vec![],
            visible: 0,
            light,
            off: false,
            dirty: true,
            size: (size as f32 * scale).round().max(8.) as i32,
            scale,
            separator: 0.,
        };
        p.measure(hwnd, &[]);
        p
    }
    fn measure(&mut self, hwnd: HWND, previous: &[Item]) {
        unsafe {
            let dc = GetDC(Some(hwnd));
            if let Some(c) = Canvas::for_measurement(dc) {
                self.widths.clear();

                if self.separator == 0.
                    || previous.first().is_some_and(|r| r.kind.is_none())
                        != self.items.first().is_some_and(|r| r.kind.is_none())
                {
                    self.separator = c.measure(
                        if self.items.first().is_some_and(|r| r.kind.is_none()) {
                            " | "
                        } else {
                            "|"
                        },
                        NORMAL,
                        self.size,
                    ) + 12. * self.scale;
                }
                self.segments
                    .resize_with(self.items.len(), Segment::default);
                let mut width = 12. * self.scale;
                for (i, r) in self.items.iter().enumerate() {
                    // Measurements are valid for this Paint's font and DPI. Only
                    // retain one segment per item, even for rapidly changing values.
                    let old = previous.get(i);
                    let mut seg = std::mem::take(&mut self.segments[i]);
                    if old.is_none_or(|o| o.label != r.label) {
                        seg.label = c.measure(&r.label, BOLD, self.size);
                    }
                    if old.is_none_or(|o| o.value != r.value) {
                        seg.value = c.measure(&r.value, NORMAL, self.size);
                    }
                    if old.is_none_or(|o| o.charging != r.charging) {
                        seg.bolt = if r.charging {
                            c.measure("\u{e945}", GLYPH, self.bolt_size())
                        } else {
                            0.
                        };
                    }
                    width += if i > 0 { self.separator } else { 0. };
                    width += seg.label
                        + seg.value
                        + seg.bolt
                        + if r.kind.is_some() {
                            self.icon_size() + 4. * self.scale
                        } else {
                            0.
                        };
                    self.widths.push(width.ceil() as _);
                    self.segments[i] = seg;
                }
            }
            ReleaseDC(Some(hwnd), dc);
        }
    }
    fn icon_size(&self) -> f32 {
        self.size as f32 * 1.25
    }
    fn bolt_size(&self) -> i32 {
        (self.size as f32 * 0.85).round() as i32
    }
    fn push(&self, hwnd: HWND, height: i32) -> bool {
        unsafe {
            let Some(&width) = self.visible.checked_sub(1).and_then(|i| self.widths.get(i)) else {
                return false;
            };
            if width <= 0 || height <= 0 {
                return false;
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as _,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return false;
            }
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return false;
            };
            let old = SelectObject(dc, bmp.into());
            let drawn = Canvas::bitmap(width, height, bits.cast(), |c| {
                c.clear(0x01000000);
                let fg = if self.light { 0 } else { 0xffffff };
                let warn = if self.light { 0xb45309 } else { 0xf59e0b };
                let mut x = 6. * self.scale;
                let h = height as f32;
                for (i, (r, m)) in self
                    .items
                    .iter()
                    .zip(&self.segments)
                    .take(self.visible)
                    .enumerate()
                {
                    if i > 0 {
                        c.text(
                            "|",
                            NORMAL,
                            self.size,
                            fg,
                            [x, 0., self.separator, h],
                            CENTER,
                        );
                        x += self.separator;
                    }
                    let draw = !r.blink || !self.off;
                    let color = if r.warn { warn } else { fg };
                    if let Some(icon) = &r.kind {
                        let sz = self.icon_size();
                        if draw {
                            c.icon(icon, color, [x, (h - sz) / 2., sz, sz]);
                        }
                        x += sz + 4. * self.scale;
                    }
                    if draw {
                        if r.charging {
                            c.text(
                                "\u{e945}",
                                GLYPH,
                                self.bolt_size(),
                                fg,
                                [x, 0., m.bolt + 1., h],
                                LEFT,
                            );
                        }
                        if !r.label.is_empty() {
                            c.text(
                                &r.label,
                                BOLD,
                                self.size,
                                color,
                                [x + m.bolt, 0., m.label + 1., h],
                                LEFT,
                            );
                        }
                        c.text(
                            &r.value,
                            NORMAL,
                            self.size,
                            color,
                            [x + m.label + m.bolt, 0., m.value + 1., h],
                            LEFT,
                        );
                    }
                    x += m.label + m.bolt + m.value;
                }
            });
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as _,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as _,
                ..Default::default()
            };
            let ok = drawn
                && UpdateLayeredWindow(
                    hwnd,
                    None,
                    None,
                    Some(&SIZE {
                        cx: width,
                        cy: height,
                    }),
                    Some(dc),
                    Some(&POINT::default()),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .is_ok();
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            ok
        }
    }
}
// Focus changes and title/flash notifications are frequent, but do not
// add or remove taskbar buttons. Keep the structural events immediate.
fn layout_event(event: u32) -> bool {
    matches!(
        event & !HSHELL_HIGHBIT,
        HSHELL_WINDOWCREATED
            | HSHELL_WINDOWDESTROYED
            | HSHELL_WINDOWREPLACED
            | HSHELL_WINDOWREPLACING
            | HSHELL_MONITORCHANGED
            | HSHELL_ACCESSIBILITYSTATE
    )
}

// GetMessageW also returns timers from other windows on the UI thread
// and callbacks owned by Windows. Dispatch those to their actual handlers.
fn owner_timer(msg: &MSG, owner: HWND) -> bool {
    msg.hwnd == owner && msg.lParam.0 == 0 && matches!(msg.wParam.0, 1..=4)
}

const SESSION_CHANGE: u32 = WM_APP + 14;
static SHELL_MESSAGES: std::sync::OnceLock<(u32, u32)> = std::sync::OnceLock::new();
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let paint = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Paint;
        if let Some(&(shell, created)) = SHELL_MESSAGES.get()
            && (msg == shell || msg == created)
        {
            let _ = PostMessageW(
                Some(hwnd),
                if msg == shell {
                    WM_APP + 11
                } else {
                    WM_APP + 12
                },
                wp,
                LPARAM(0),
            );
            return LRESULT(0);
        }
        match msg {
            WM_WTSSESSION_CHANGE => {
                let _ = PostMessageW(Some(hwnd), SESSION_CHANGE, wp, lp);
                LRESULT(0)
            }
            TRAY if matches!(lp.0 as u32, WM_LBUTTONUP | WM_RBUTTONUP) => {
                let _ = PostMessageW(Some(hwnd), WM_APP + 22, wp, lp);
                LRESULT(0)
            }
            WM_SETTINGCHANGE | WM_DISPLAYCHANGE | WM_THEMECHANGED => {
                if let Ok(owner) = FindWindowW(OWNER, None) {
                    let _ = PostMessageW(Some(owner), WM_APP + 8, WPARAM(0), LPARAM(0));
                }
                LRESULT(0)
            }
            WM_ERASEBKGND if !paint.is_null() => LRESULT(1),
            WM_NCDESTROY => {
                if !paint.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(paint));
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_MOUSEACTIVATE if !paint.is_null() => LRESULT(MA_NOACTIVATE as _),
            WM_RBUTTONUP if !paint.is_null() => {
                if let Ok(h) = FindWindowW(OWNER, None) {
                    let _ = {
                        let mut pt = POINT {
                            x: lp.0 as i16 as i32,
                            y: (lp.0 >> 16) as i16 as i32,
                        };
                        let _ = ClientToScreen(hwnd, &mut pt);
                        PostMessageW(
                            Some(h),
                            OPEN,
                            WPARAM(2),
                            LPARAM(((pt.y as isize & 65535) << 16) | (pt.x as isize & 65535)),
                        )
                    };
                }
                LRESULT(0)
            }
            WM_CLOSE if !paint.is_null() => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = PostMessageW(Some(hwnd), WM_APP + 4, WPARAM(0), LPARAM(0));
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
pub(crate) fn instance() -> Result<HINSTANCE> {
    Ok(unsafe { GetModuleHandleW(None) }?.into())
}
fn light_theme() -> bool {
    unsafe {
        let mut v = 0u32;
        let mut n = 4;
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut v).cast()),
            Some(&mut n),
        )
        .is_ok()
            && v == 1
    }
}
pub(crate) fn warning(r: &Reading) -> bool {
    if let Some(n) = r.battery {
        return n < 20 && !r.charging;
    }
    let temp = r
        .value
        .split_whitespace()
        .filter_map(|p| p.strip_suffix('°')?.parse::<i32>().ok())
        .max();
    let load = r
        .value
        .split_once('%')
        .and_then(|p| p.0.parse::<i32>().ok())
        .is_some_and(|n| n > 80);
    match r.key.as_str() {
        "sys:cpu" | "sys:gpu" => load || temp.is_some_and(|t| t > 70),
        "sys:ram" => load,
        _ => false,
    }
}
fn items(rows: &[Reading], s: &Settings) -> Vec<Item> {
    let mut entries = vec![];
    for r in rows.iter().filter(|r| !s.hidden.contains(&r.key)) {
        let parent = match r.key.as_str() {
            "sys:cpupower" => Some("sys:cpu"),
            "sys:gpupower" | "sys:gpuclk" => Some("sys:gpu"),
            "sys:memclk" => Some("sys:vram"),
            _ => None,
        };
        if let Some(k) = parent
            && rows.iter().any(|r| r.key == k)
            && !s.hidden.contains(k)
        {
            continue;
        }
        let mut text = if let Some(p) = r.battery {
            format!("{p}{}", if s.percent { "%" } else { "" })
        } else {
            r.value.clone()
        };
        let extra: &[&str] = match r.key.as_str() {
            "sys:cpu" => &["sys:cpupower"],
            "sys:gpu" => &["sys:gpupower", "sys:gpuclk"],
            "sys:vram" => &["sys:memclk"],
            _ => &[],
        };
        for k in extra {
            if !s.hidden.contains(*k)
                && let Some(m) = rows.iter().find(|r| &r.key == k)
            {
                text.push(' ');
                text += &m.value;
            }
        }
        let label = if r.battery.is_some() {
            String::new()
        } else {
            match r.key.as_str() {
                "sys:cpupower" => "CPU",
                "sys:gpupower" | "sys:gpuclk" => "GPU",
                "sys:memclk" => "VRAM",
                _ => &r.name,
            }
            .to_owned()
        };
        entries.push(Item {
            value: if label.is_empty() {
                text
            } else {
                format!(" {text}")
            },
            label,
            kind: r.battery.map(|_| flyout::kind(&r.key, &r.name, s).into()),
            charging: r.charging,
            warn: warning(r),
            blink: r.battery.is_some_and(|p| p < 10 && !r.charging),
        });
    }
    entries
}
#[derive(Default)]
struct Strip {
    hwnd: Option<HWND>,
    parent: isize,
    dpi: u32,
    size: i32,
    pos: Option<(i32, i32, i32)>,
}
impl Strip {
    fn update(
        &mut self,
        space: &Space,
        size: i32,
        light: bool,
        items: Vec<Item>,
    ) -> Result<&mut Paint> {
        unsafe {
            if self.parent != space.parent || self.hwnd.is_none_or(|h| !IsWindow(Some(h)).as_bool())
            {
                self.destroy();
                let h = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_NOACTIVATE,
                    BAR,
                    w!("Taskbar Widget"),
                    WS_CHILD | WS_CLIPSIBLINGS,
                    0,
                    0,
                    1,
                    1,
                    Some(HWND(space.parent as _)),
                    None,
                    Some(instance()?),
                    None,
                )?;
                self.hwnd = Some(h);
                self.parent = space.parent;
            }
            let h = self.hwnd.unwrap();
            let mut p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Paint;
            if p.is_null() || self.size != size || self.dpi != space.dpi {
                let next = Box::new(Paint::new(h, items, size, space.dpi, light));
                let old = p;
                p = Box::into_raw(next);
                SetWindowLongPtrW(h, GWLP_USERDATA, p as _);
                if !old.is_null() {
                    drop(Box::from_raw(old));
                }
                self.size = size;
                self.dpi = space.dpi;
            } else if (*p).items != items || (*p).light != light {
                let paint = &mut *p;
                paint.dirty |= paint.light != light
                    || paint.items.get(..paint.visible) != items.get(..paint.visible);
                paint.light = light;
                if paint.items != items {
                    let previous = std::mem::replace(&mut paint.items, items);
                    paint.measure(h, &previous);
                    paint.visible = paint.visible.min(paint.items.len());
                }
            }
            Ok(&mut *p)
        }
    }
    fn show(&mut self, placement: Option<(i32, usize)>, height: i32) -> bool {
        unsafe {
            let Some(h) = self.hwnd else { return false };
            let Some((x, n)) = placement else {
                self.hide();
                return false;
            };
            let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Paint;
            if p.is_null() {
                return false;
            }
            let (pos, visibility_changed) = {
                let p = &mut *p;
                let changed = p.visible != n;
                p.visible = n;
                ((x, p.widths[n - 1], height), changed)
            };
            if (*p).dirty || visibility_changed || self.pos != Some(pos) {
                if !(*p).push(h, height) {
                    self.hide();
                    return false;
                }
                (*p).dirty = false;
            }
            if self.pos != Some(pos) {
                if SetWindowPos(
                    h,
                    Some(HWND_TOP),
                    x,
                    0,
                    pos.1,
                    height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )
                .is_err()
                {
                    self.pos = None;
                    return false;
                }
                self.pos = Some(pos);
            }
            true
        }
    }
    fn hide(&mut self) {
        if self.pos.take().is_some()
            && let Some(h) = self.hwnd
        {
            unsafe {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
    fn blink(&self, toggle: bool) -> bool {
        unsafe {
            let Some(h) = self.hwnd.filter(|_| self.pos.is_some()) else {
                return false;
            };
            let p = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut Paint;
            let Some(p) = p.as_mut() else { return false };
            let active = p.items.iter().take(p.visible).any(|i| i.blink);
            if !active {
                p.off = false;
            }
            if toggle && active {
                p.off = !p.off;
                if let Some((_, _, height)) = self.pos {
                    p.push(h, height);
                }
            }
            active
        }
    }
    fn destroy(&mut self) {
        if let Some(h) = self.hwnd.take() {
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
        self.pos = None;
    }
}
impl Drop for Strip {
    fn drop(&mut self) {
        self.destroy()
    }
}
struct App {
    owner: HWND,
    demo: bool,
    update_status: Option<Receiver<(Update, Option<String>)>>,
    diagnostics: String,
    panel: Panel,
    settings: Settings,
    workers: Workers,
    rx: Receiver<Output>,
    space: Option<Space>,
    space_at: Instant,
    rows: [Vec<Reading>; 2],
    bars: [Strip; 2],
    tray: bool,
    blink: bool,
    locked: bool,
    light: bool,
}
impl App {
    fn tracking(&self) -> bool {
        !self.locked && (self.settings.system || self.settings.devices)
    }
    fn request_layout(&self) {
        if self.tracking() {
            let _ = self.workers.layout.try_send(());
        }
    }
    fn configure_workers(&mut self, force: bool) {
        self.workers.configure(
            &self.settings,
            self.panel.needs_readings(),
            force,
            self.locked,
        );
    }
    fn tray(&mut self, on: bool) {
        if self.tray == on {
            return;
        }
        unsafe {
            let mut d = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as _,
                hWnd: self.owner,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: TRAY,
                ..Default::default()
            };
            d.hIcon = LoadIconW(Some(instance().unwrap_or_default()), PCWSTR(1usize as _))
                .or_else(|_| LoadIconW(None, IDI_APPLICATION))
                .unwrap_or_default();
            for (a, b) in d.szTip.iter_mut().zip("Taskbar Widget".encode_utf16()) {
                *a = b;
            }
            if Shell_NotifyIconW(if on { NIM_ADD } else { NIM_DELETE }, &d).as_bool() || !on {
                self.tray = on;
            }
        }
    }
    fn render(&mut self) {
        self.panel.update(&self.rows, &self.settings, self.light);
        let mut visible = false;
        if let Some(space) = self
            .space
            .as_ref()
            .filter(|s| unsafe { IsWindow(Some(HWND(s.parent as _))).as_bool() })
        {
            let gap = (6 * space.dpi as i32 + 95) / 96;
            let mut widths: [Vec<i32>; 2] = Default::default();
            for (i, enabled) in [self.settings.system, self.settings.devices]
                .into_iter()
                .enumerate()
            {
                if enabled && !self.rows[i].is_empty() {
                    let data = items(&self.rows[i], &self.settings);
                    if let Ok(p) = self.bars[i].update(space, self.settings.font, self.light, data)
                    {
                        widths[i].clone_from(&p.widths);
                    }
                }
            }
            let fits = layout::fit(
                space,
                [&widths[0], &widths[1]],
                [self.settings.sys_left, self.settings.bt_left],
                (self.settings.offset.saturating_mul(space.dpi as i32) / 96)
                    .clamp(0, space.tray.max(0)),
                gap,
            );
            for (bar, fit) in self.bars.iter_mut().zip(fits) {
                visible |= bar.show(fit, space.bounds.bottom - space.bounds.top);
            }
        } else {
            for bar in &mut self.bars {
                bar.hide();
            }
        }
        self.tray(!visible);
        let blinking = !self.locked && self.bars[1].blink(false);
        if blinking != self.blink {
            unsafe {
                if blinking {
                    SetTimer(Some(self.owner), 3, 750, None);
                } else {
                    let _ = KillTimer(Some(self.owner), 3);
                }
            }
            self.blink = blinking;
        }
    }
    fn remember_names(&mut self, rows: &[Reading]) {
        if self.demo {
            return;
        }
        let mut changed = false;
        for r in rows {
            let name = flyout::system_name(&r.key).unwrap_or(&r.name);
            if self.settings.names.get(&r.key).map(String::as_str) != Some(name) {
                self.settings.names.insert(r.key.clone(), name.into());
                changed = true;
            }
        }
        if changed {
            let _ = self.settings.save();
        }
    }
    fn collect(&mut self) {
        let mut changed = false;
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Output::Diagnostics(text) => self.diagnostics = text,
                Output::System(rows) => {
                    self.remember_names(&rows);
                    if self.rows[0] != rows {
                        self.rows[0] = rows;
                        changed = true;
                    }
                }
                Output::Devices(rows) => {
                    self.panel.polled();
                    self.remember_names(&rows);
                    if self.rows[1] != rows {
                        self.rows[1] = rows;
                        changed = true;
                    }
                }
                Output::Space(s) => {
                    if s.is_some() {
                        self.space_at = Instant::now();
                    }
                    if (s.is_some()
                        || self.space_at.elapsed() > Duration::from_secs(5)
                            && !layout::shell_menu_open())
                        && self.space != s
                    {
                        self.space = s;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.render();
        }
    }
    fn panel(&mut self, show: bool, anchor: Option<POINT>, settings: bool) {
        if show {
            let p = anchor.unwrap_or_else(|| {
                let mut r = RECT::default();
                if let Some(h) = self.bars.iter().find_map(|b| b.pos.and(b.hwnd))
                    && unsafe { GetWindowRect(h, &mut r) }.is_ok()
                {
                    return POINT {
                        x: (r.left + r.right) / 2,
                        y: r.top,
                    };
                }
                unsafe {
                    let _ = SystemParametersInfoW(
                        SPI_GETWORKAREA,
                        0,
                        Some((&raw mut r).cast()),
                        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                    );
                }
                POINT {
                    x: r.right,
                    y: r.bottom - 1,
                }
            });
            self.panel
                .open(p, settings, &self.rows, &self.settings, self.light);
        } else {
            unsafe {
                let _ = ShowWindow(self.panel.window, SW_HIDE);
            }
        }
        self.configure_workers(false);
    }
    fn action(&mut self, a: Action) {
        match a {
            Action::Close => self.panel(false, None, false),
            Action::Tab(tab) => {
                self.panel.select_tab(tab);
                self.configure_workers(false);
                self.panel.update(&self.rows, &self.settings, self.light);
            }
            Action::Position { bluetooth, left } => {
                let current = if bluetooth {
                    self.settings.bt_left
                } else {
                    self.settings.sys_left
                };
                if current != left {
                    self.command(if bluetooth { 4 } else { 3 });
                }
            }
            Action::Interval(bt) => {
                if let Some(id) = self.panel.pick_interval(bt) {
                    self.command(id);
                }
            }
            Action::Refresh => {
                if self.panel.begin_refresh() {
                    self.configure_workers(true);
                }
            }
            Action::Command(id) => self.command(id),
            Action::Eye(key) => {
                if !self.settings.hidden.remove(&key) {
                    self.settings.hidden.insert(key);
                }
                self.preferences_changed();
            }
            Action::Icon(key) => {
                if key.starts_with("sys:") {
                    self.panel.toast("System stats use a fixed label");
                    return;
                }
                let name = self.rows[1]
                    .iter()
                    .find(|r| r.key == key)
                    .map(|r| r.name.as_str())
                    .or_else(|| self.settings.names.get(&key).map(String::as_str))
                    .unwrap_or("");
                let k = flyout::kind(&key, name, &self.settings);
                let i = flyout::KINDS
                    .iter()
                    .position(|v| *v == k)
                    .map_or(0, |i| (i + 1) % flyout::KINDS.len());
                self.settings.kinds.insert(key, flyout::KINDS[i].into());
                self.preferences_changed();
                self.panel.toast(&format!("Icon: {}", flyout::LABELS[i]));
            }
        }
    }
    fn preferences_changed(&mut self) {
        if let Err(e) = self.settings.save() {
            crate::maintenance::notice(&e.to_string());
        }
        self.configure_workers(false);
        if self.space.is_none() {
            self.request_layout();
        }
        self.render();
    }
    fn check_updates(&mut self, manual: bool) {
        if self.update_status.is_some() || (!manual && (self.demo || !self.settings.auto_update)) {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_status = Some(rx);
        let hwnd = self.owner.0 as usize;
        std::thread::spawn(move || {
            let (restart, note) = match crate::maintenance::update() {
                Ok(Update::Current) => (
                    Update::Current,
                    Some("You are running the latest release.".to_owned()),
                ),
                Ok(action) => (action, None),
                Err(e) => (Update::Declined, Some(e.to_string())),
            };
            let _ = tx.send((restart, note.filter(|_| manual)));
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as _)), WM_APP + 7, WPARAM(0), LPARAM(0));
            }
        });
    }
    fn command(&mut self, id: i32) {
        unsafe {
            let s = &mut self.settings;
            match id {
                1 => s.system = !s.system,
                2 => s.devices = !s.devices,
                3 => s.sys_left = !s.sys_left,
                4 => s.bt_left = !s.bt_left,
                5 => s.percent = !s.percent,
                20..=23 => s.seconds = [1, 2, 5, 10][(id - 20) as usize],
                30..=35 => s.battery_seconds = [15, 30, 60, 120, 300, 600][(id - 30) as usize],
                41 => s.font = (s.font + 1).min(30),
                42 => s.font = (s.font - 1).max(8),
                43 => s.offset = s.offset.saturating_add(10),
                44 => s.offset = s.offset.saturating_sub(10),
                49 if s.admin => {
                    if let Err(e) = crate::maintenance::task("off") {
                        crate::maintenance::notice(&e.to_string());
                        return;
                    }
                    s.admin = false;
                }
                49 => {
                    if let Err(e) = crate::install::startup(!crate::install::startup_enabled()) {
                        MessageBoxW(
                            Some(self.panel.window),
                            &HSTRING::from(e.to_string()),
                            w!("Taskbar Widget"),
                            MB_ICONERROR,
                        );
                    }
                    self.panel.refresh_options();
                    self.panel.redraw();
                    return;
                }
                51 => {
                    let on = !s.admin;
                    let result =
                        crate::maintenance::task(if on { "on" } else { "off" }).and_then(|_| {
                            if on && crate::install::startup_enabled() {
                                crate::install::startup(false)?;
                            }
                            if !on {
                                crate::install::startup(true)?;
                            }
                            Ok(())
                        });
                    if let Err(e) = result {
                        crate::maintenance::notice(&e.to_string());
                        return;
                    }
                    s.admin = on;
                    self.panel.refresh_options();
                }
                52 => s.auto_update = !s.auto_update,
                53 => {
                    self.panel.toast("Checking for updates...");
                    self.check_updates(true);
                    return;
                }
                54 => {
                    if crate::maintenance::ask(
                        "Download and install the verified PawnIO driver for CPU temperature and power readings?",
                    ) {
                        std::thread::spawn(|| {
                            if let Err(e) = crate::maintenance::install_driver() {
                                crate::maintenance::notice(&e.to_string())
                            }
                        });
                    }
                    return;
                }
                55 => {
                    let mut text = format!(
                        "Taskbar Widget {} / Rust\r\n{}\r\n",
                        env!("CARGO_PKG_VERSION"),
                        self.diagnostics
                    );
                    for row in self.rows.iter().flatten() {
                        text += &format!(
                            "{}\t{}\t{}{}\r\n",
                            row.key,
                            row.name,
                            row.value,
                            if row.charging { " (charging)" } else { "" }
                        );
                    }
                    self.panel.copy(&text);
                    self.panel.toast("Copied");
                    return;
                }
                56 => {
                    ShellExecuteW(
                        Some(self.owner),
                        w!("open"),
                        w!("https://github.com/btanh258/TaskbarWidget"),
                        None,
                        None,
                        SW_SHOWNORMAL,
                    );
                    return;
                }
                57 => {
                    if crate::maintenance::ask(
                        "Remove Taskbar Widget, its startup entry, shortcut and saved settings?",
                    ) {
                        match crate::install::uninstall(s.admin) {
                            Ok(()) => PostQuitMessage(0),
                            Err(e) => crate::maintenance::notice(&e.to_string()),
                        }
                    }
                    return;
                }
                50 => {
                    PostQuitMessage(0);
                    return;
                }
                _ => return,
            }
            self.preferences_changed();
        }
    }
}
pub fn run(demo: bool, welcome: bool, open_settings: bool) -> Result<()> {
    unsafe {
        let mutex = CreateMutexW(None, false, w!("TaskbarWidget.Rust.Single"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(h) = FindWindowW(OWNER, None) {
                let _ = PostMessageW(Some(h), OPEN, WPARAM(1), LPARAM(0));
            }
            let _ = CloseHandle(mutex);
            return Ok(());
        }
        let instance = instance()?;
        for class in [OWNER, BAR, PANEL] {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(if class == PANEL {
                    flyout::proc
                } else {
                    window_proc
                }),
                hInstance: instance,
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: if class == PANEL {
                    GetSysColorBrush(COLOR_WINDOW)
                } else {
                    HBRUSH::default()
                },
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err(windows::core::Error::from_thread());
            }
        }
        let owner = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            OWNER,
            w!("TaskbarWidget Rust"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance),
            None,
        )?;
        let panel = Panel::new(owner, demo)?;
        let (workers, rx) = Workers::start(owner, demo);
        let mut app = App {
            owner,
            demo,
            update_status: None,
            diagnostics: String::new(),
            panel,
            settings: Settings::load(),
            workers,
            rx,
            space: None,
            space_at: Instant::now(),
            rows: Default::default(),
            bars: Default::default(),
            tray: false,
            blink: false,
            locked: false,
            light: light_theme(),
        };
        app.tray(true);
        app.configure_workers(true);
        app.request_layout();
        let shell = RegisterWindowMessageW(w!("SHELLHOOK"));
        let created = RegisterWindowMessageW(w!("TaskbarCreated"));
        let _ = SHELL_MESSAGES.set((shell, created));
        let hook = RegisterShellHookWindow(owner).as_bool() && shell != 0;
        let session = WTSRegisterSessionNotification(owner, NOTIFY_FOR_THIS_SESSION).is_ok();
        SetTimer(Some(owner), 1, 10000, None);
        if welcome {
            app.panel(true, None, open_settings);
        }
        if !demo {
            SetTimer(Some(owner), 4, 10_000, None);
        }
        let mut restart = false;
        let mut msg = MSG::default();
        loop {
            let status = GetMessageW(&mut msg, None, 0, 0).0;
            if status <= 0 {
                break;
            }
            match msg.message {
                RESULT => app.collect(),
                SESSION_CHANGE | WM_WTSSESSION_CHANGE => {
                    let locked = match msg.wParam.0 as u32 {
                        WTS_SESSION_LOCK => true,
                        WTS_SESSION_UNLOCK => false,
                        _ => continue,
                    };
                    if locked != app.locked {
                        app.locked = locked;
                        app.configure_workers(false);
                        app.render();
                        app.request_layout();
                    }
                }
                OPEN => {
                    if msg.wParam.0 == 2 {
                        if app.panel.visible() {
                            app.panel(false, None, false);
                        } else if app
                            .panel
                            .hidden_at
                            .is_none_or(|t| t.elapsed() > Duration::from_millis(400))
                        {
                            let anchor = POINT {
                                x: msg.lParam.0 as i16 as i32,
                                y: (msg.lParam.0 >> 16) as i16 as i32,
                            };
                            app.panel(true, Some(anchor), false);
                        }
                    } else {
                        app.panel(true, None, false);
                    }
                }
                n if (n == TRAY || n == WM_APP + 22)
                    && matches!(msg.lParam.0 as u32, WM_RBUTTONUP | WM_LBUTTONUP) =>
                {
                    let mut p = POINT::default();
                    let _ = GetCursorPos(&mut p);
                    app.panel(true, Some(p), false);
                }
                flyout::ACTION => {
                    while let Some(a) = app.panel.take_action() {
                        app.action(a);
                    }
                }
                flyout::DISMISS => {
                    if app.panel.visible() {
                        if msg.wParam.0 == 1 {
                            app.panel.hidden_at = Some(Instant::now());
                        }
                        app.panel(false, None, false);
                    }
                }
                n if n == WM_APP + 4 => {
                    if msg.hwnd == app.panel.window {
                        app.panel(false, None, false);
                    } else {
                        break;
                    }
                }
                n if n == WM_APP + 13 => {
                    SetTimer(Some(owner), 2, 500, None);
                }
                n if n == WM_APP + 7 => {
                    if let Some((apply, note)) =
                        app.update_status.take().and_then(|rx| rx.try_recv().ok())
                    {
                        if let Some(note) = note {
                            app.panel.toast(&note);
                        }
                        if matches!(apply, Update::Restart | Update::RestartByHelper) {
                            restart = matches!(apply, Update::Restart);
                            break;
                        }
                    }
                }
                WM_TIMER if !owner_timer(&msg, owner) => {
                    DispatchMessageW(&msg);
                }
                WM_TIMER if msg.wParam.0 == 4 => {
                    SetTimer(Some(owner), 4, 86_400_000, None);
                    app.check_updates(false);
                }
                WM_TIMER if msg.wParam.0 == 3 => {
                    app.bars[1].blink(true);
                }
                WM_TIMER => {
                    if msg.wParam.0 == 2 {
                        let _ = KillTimer(Some(owner), 2);
                    }
                    // Never skip a confirmation, an Explorer restart or a frame change.
                    if msg.wParam.0 == 1
                        && hook
                        && app.tracking()
                        && app.space_at.elapsed() < Duration::from_secs(29)
                        && app.space.as_ref().is_some_and(Space::frame_unchanged)
                    {
                        continue;
                    }
                    app.request_layout();
                }
                n if n == created || n == WM_APP + 12 => {
                    app.tray = false;
                    app.space = None;
                    app.render();
                    app.request_layout();
                }
                n if n == shell || n == WM_APP + 11 => {
                    if app.tracking() && (app.space.is_none() || layout_event(msg.wParam.0 as u32))
                    {
                        SetTimer(Some(owner), 2, 250, None);
                    }
                }
                n if n == WM_APP + 8
                    || matches!(n, WM_SETTINGCHANGE | WM_THEMECHANGED | WM_DISPLAYCHANGE) =>
                {
                    app.light = light_theme();
                    app.render();
                    app.request_layout();
                }
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        if session {
            let _ = WTSUnRegisterSessionNotification(owner);
        }
        let _ = DeregisterShellHookWindow(owner);
        app.tray(false);
        drop(app);
        let _ = DestroyWindow(owner);
        let _ = CloseHandle(mutex);
        if restart && let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).arg("--portable").spawn();
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn foreign_timers_never_trigger_layout_or_update_checks() {
        let owner = HWND(42usize as _);
        let mut timer = MSG {
            hwnd: owner,
            message: WM_TIMER,
            wParam: WPARAM(1),
            ..Default::default()
        };
        assert!(owner_timer(&timer, owner));
        timer.hwnd = HWND::default();
        assert!(!owner_timer(&timer, owner));
        timer.hwnd = owner;
        timer.wParam = WPARAM(31676);
        assert!(!owner_timer(&timer, owner));
        timer.wParam = WPARAM(4);
        timer.lParam = LPARAM(1);
        assert!(!owner_timer(&timer, owner));
    }
    #[test]
    fn shell_notifications_distinguish_focus_from_layout_changes() {
        for event in [HSHELL_WINDOWACTIVATED, HSHELL_REDRAW, HSHELL_APPCOMMAND] {
            assert!(!layout_event(event));
            assert!(!layout_event(event | HSHELL_HIGHBIT));
        }
        for event in [
            HSHELL_WINDOWCREATED,
            HSHELL_WINDOWDESTROYED,
            HSHELL_WINDOWREPLACED,
            HSHELL_MONITORCHANGED,
        ] {
            assert!(layout_event(event));
        }
    }
    #[test]
    fn low_battery_blinks_only_below_ten_while_discharging() {
        let s = Settings::parse(None);
        for (pct, charging, blink) in [(9, false, true), (10, false, false), (9, true, false)] {
            let r = Reading::battery("win:one".into(), "Mouse".into(), pct, charging);
            assert_eq!(items(&[r], &s)[0].blink, blink);
        }
    }
    #[test]
    fn hidden_power_is_not_merged() {
        let s = Settings::parse(Some("hide\tsys:gpupower\n"));
        let row = items(
            &[
                Reading::metric("gpu", "GPU", "4%".into()),
                Reading::metric("gpupower", "GPU power", "45W".into()),
            ],
            &s,
        );
        assert_eq!(row.len(), 1);
        assert_eq!(row[0].label, "GPU");
        assert_eq!(row[0].value, " 4%");
    }
}
