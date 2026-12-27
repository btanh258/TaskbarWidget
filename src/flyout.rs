mod settings_view;
use crate::ui::{PANEL, instance};
use crate::{Reading, drawing::*, settings::Settings};
pub use settings_view::Tab;
use settings_view::{BATTERY_INTERVALS, SYSTEM_INTERVALS, interval_label};
use std::{cell::RefCell, collections::VecDeque, time::Instant};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, Result, w},
};
pub const ACTION: u32 = WM_APP + 20;
pub const DISMISS: u32 = WM_APP + 21;
pub const TOAST_TIMER: usize = 17;
pub const KINDS: [&str; 8] = [
    "headset",
    "mouse",
    "keyboard",
    "controller",
    "phone",
    "cellphone",
    "speaker",
    "other",
];
pub const LABELS: [&str; 8] = [
    "Headphones",
    "Mouse",
    "Keyboard",
    "Controller",
    "Phone",
    "Smartphone",
    "Speaker",
    "Other",
];
const SYSTEM: [(&str, &str, &str); 13] = [
    ("cpu", "CPU usage", "CPU"),
    ("cpupower", "CPU power", "W"),
    ("gpu", "GPU usage", "GPU"),
    ("gpupower", "GPU power", "W"),
    ("ram", "RAM usage", "RAM"),
    ("vram", "VRAM usage", "VRAM"),
    ("disk", "Storage utilization", "DISK"),
    ("ssd", "SSD temperature", "SSD"),
    ("gpuclk", "GPU clock", "MHz"),
    ("memclk", "VRAM clock", "MHz"),
    ("net", "Network", "NET"),
    ("cput", "CPU temp", "°C"),
    ("gput", "GPU temp", "°C"),
];
pub fn system_name(key: &str) -> Option<&'static str> {
    let kind = key.strip_prefix("sys:")?;
    SYSTEM.iter().find(|v| v.0 == kind).map(|v| v.1)
}
pub fn kind<'a>(key: &str, name: &str, s: &'a Settings) -> &'a str {
    if let Some(k) = s.kinds.get(key) {
        return k;
    }
    let n = name.to_lowercase();
    for (k, words) in [
        (
            "mouse",
            &[
                "mouse",
                "viper",
                "deathadder",
                "basilisk",
                "naga",
                "orochi",
                "mamba",
                "cobra",
                "superlight",
                "mx master",
                "mx anywhere",
                "g502",
                "g305",
                "g304",
                "g703",
                "trackball",
            ][..],
        ),
        (
            "keyboard",
            &[
                "keyboard",
                "keys",
                "aula",
                "blackwidow",
                "huntsman",
                "ornata",
                "g915",
                "k380",
                "mx mechanical",
            ],
        ),
        (
            "controller",
            &[
                "controller",
                "gamepad",
                "xbox",
                "dualsense",
                "dualshock",
                "joy-con",
            ],
        ),
        (
            "headset",
            &[
                "headset",
                "headphone",
                "earbud",
                "buds",
                "airpods",
                "earphone",
                "kraken",
                "blackshark",
                "arctis",
                "cloud",
                "wh-",
                "wf-",
                "quietcomfort",
                "bose",
                "beats",
                "jabra",
                "soundcore",
            ],
        ),
        ("cellphone", &["smartphone"]),
        (
            "phone",
            &[
                "phone", "pixel", "galaxy", "oneplus", "xiaomi", "redmi", "oppo", "xperia", "sm-",
            ],
        ),
        (
            "speaker",
            &["speaker", "soundbar", "boombox", "homepod", "sonos"],
        ),
    ] {
        if words.iter().any(|v| n.contains(v)) {
            return k;
        }
    }
    match key.split(':').next() {
        Some("atk" | "mchose") => "mouse",
        Some("hyperx") => "headset",
        _ => "other",
    }
}
#[derive(Clone, PartialEq)]
struct Row {
    key: String,
    name: String,
    icon: String,
    value: String,
    sub: String,
    system: bool,
    hidden: bool,
    live: bool,
    warn: bool,
}
fn rows(data: &[Vec<Reading>; 2], s: &Settings) -> Vec<Row> {
    let fresh: std::collections::BTreeMap<_, _> =
        data.iter().flatten().map(|r| (r.key.as_str(), r)).collect();
    let keys: std::collections::BTreeSet<_> = fresh
        .keys()
        .copied()
        .chain(
            s.names
                .keys()
                .filter(|k| !k.starts_with("win:"))
                .map(String::as_str),
        )
        .collect();
    let mut rows: Vec<_> = keys
        .into_iter()
        .map(|key| {
            let r = fresh.get(key).copied();
            let sys = key.strip_prefix("sys:");
            let info = sys.and_then(|k| SYSTEM.iter().find(|i| i.0 == k));
            let name = info
                .map(|i| i.1)
                .or_else(|| s.names.get(key).map(String::as_str))
                .or_else(|| r.map(|r| r.name.as_str()))
                .unwrap_or(key);
            let icon = info.map_or_else(|| kind(key, name, s), |i| i.2).to_owned();
            let hidden = s.hidden.contains(key);
            let mut value = r.map(|r| r.value.clone()).unwrap_or_default();
            let mut sub = match r {
                Some(r) => r.source,
                None if sys.is_some() => "No reading available",
                None => "Not connected",
            }
            .to_owned();
            if matches!(sys, Some("ram" | "vram"))
                && let Some((pct, usage)) = value.split_once(' ')
                && pct.ends_with('%')
            {
                sub += &format!("  ·  {}", usage.replace('/', " / "));
                value = pct.to_string();
            }
            if let Some(r) = r
                && r.battery.is_some()
            {
                if r.charging {
                    sub += "  ·  Charging";
                } else if r.battery.is_some_and(|p| p <= 15) {
                    sub += "  ·  Low";
                }
            }
            if sys == Some("net")
                && let Some((down, up)) = value.split_once(' ')
            {
                let rate = |s: &str| {
                    s.trim_start_matches(['↓', '↑'])
                        .strip_suffix('M')
                        .map(|n| format!("{n} MB/s"))
                        .or_else(|| {
                            s.trim_start_matches(['↓', '↑'])
                                .strip_suffix('K')
                                .map(|n| format!("{n} KB/s"))
                        })
                        .unwrap_or_else(|| format!("{} B/s", s.trim_start_matches(['↓', '↑'])))
                };
                sub += &format!("  ·  Down {} · Up {}", rate(down), rate(up));
            }
            if matches!(sys, Some("cpu" | "gpu" | "ssd"))
                && let Some(t) = value
                    .split_whitespace()
                    .find_map(|v| v.strip_suffix('°')?.parse::<i32>().ok())
            {
                let (warm, hot) = if sys == Some("ssd") {
                    (65, 75)
                } else {
                    (80, 90)
                };
                if t >= hot {
                    sub += "  ·  Very hot";
                } else if t >= warm {
                    sub += "  ·  Hot";
                }
            }
            if hidden {
                sub += "  ·  Hidden on taskbar";
            }
            Row {
                key: key.into(),
                name: name.into(),
                icon,
                value,
                sub,
                system: sys.is_some(),
                hidden,
                live: r.is_some(),
                warn: r.is_some_and(crate::ui::warning),
            }
        })
        .collect();
    rows.sort_by_cached_key(|r| {
        (
            r.system,
            SYSTEM
                .iter()
                .position(|v| r.key.strip_prefix("sys:") == Some(v.0))
                .unwrap_or(0),
            r.name.to_lowercase(),
            r.key.clone(),
        )
    });
    rows
}
#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    Close,
    Tab(Tab),
    Position { bluetooth: bool, left: bool },
    Interval(bool),
    Refresh,
    Icon(String),
    Eye(String),
    Command(i32),
}
#[derive(Clone)]
struct Hit {
    rect: Bounds,
    action: Action,
}
#[derive(Clone)]
struct KeyTarget {
    action: Action,
    scroll_delta: i32,
}
struct Theme {
    bg: u32,
    card: u32,
    hover: u32,
    text: u32,
    sub: u32,
    line: u32,
    warn: u32,
}
impl Theme {
    fn new(light: bool) -> Self {
        let [bg, card, hover, text, sub, line, warn] = if light {
            [
                0xfafcfe, 0xecf0f5, 0xe0eaf5, 0x141c29, 0x45556b, 0xd4dce6, 0x994300,
            ]
        } else {
            [
                0x191c21, 0x242932, 0x323b48, 0xf6f8fc, 0xc4cfdf, 0x343b46, 0xffc36a,
            ]
        };
        Self {
            bg,
            card,
            hover,
            text,
            sub,
            line,
            warn,
        }
    }
}
// Geometry is in logical pixels. Scroll offsets are in physical pixels.
struct ScrollBar {
    top: f32,
    length: f32,
    travel: f32,
    max: i32,
}
const TRACK_START: f32 = settings_view::HEADER as f32 + 6.;
impl ScrollBar {
    fn new(page: f32, max: i32, dpi: f32, offset: i32) -> Option<Self> {
        let track = page - 12.;
        if max <= 0 || track <= 8. {
            return None;
        }
        let length =
            (track * page / (page + max as f32 / dpi)).clamp(28_f32.min(track / 2.), track - 4.);
        let travel = track - length;
        let top = TRACK_START + travel * offset.clamp(0, max) as f32 / max as f32;
        Some(Self {
            top,
            length,
            travel,
            max,
        })
    }
    fn position(&self, top: f32) -> i32 {
        (((top - TRACK_START) / self.travel).clamp(0., 1.) * self.max as f32).round() as i32
    }
}
// A single compatible bitmap is sufficient while the panel is visible.
// Release it on hide so a high-DPI flyout does not grow the background footprint.
struct BackBuffer {
    dc: HDC,
    bitmap: HBITMAP,
    original: HGDIOBJ,
    size: (i32, i32),
}
impl BackBuffer {
    fn new(target: HDC, size: (i32, i32)) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(Some(target));
            if dc.is_invalid() {
                return None;
            }
            let bitmap = CreateCompatibleBitmap(target, size.0, size.1);
            if bitmap.is_invalid() {
                let _ = DeleteDC(dc);
                return None;
            }
            let original = SelectObject(dc, bitmap.into());
            if original.is_invalid() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                return None;
            }
            Some(Self {
                dc,
                bitmap,
                original,
                size,
            })
        }
    }
}
impl Drop for BackBuffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.original);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}
struct View {
    buffer: Option<BackBuffer>,
    owner: HWND,
    bar_hover: bool,
    drag: Option<f32>,
    refreshing: bool,
    tab: Tab,
    focus: Option<Action>,
    demo: bool,
    light: bool,
    dpi: f32,
    scroll: i32,
    height: i32,
    rows: Vec<Row>,
    settings: Settings,
    startup: bool,
    driver: bool,
    anchor: POINT,
    toast: Option<String>,
    updated: String,
    hits: Vec<Hit>,
    key_targets: Vec<KeyTarget>,
    hover: Option<Action>,
    pending: VecDeque<Action>,
}
impl View {
    fn max_scroll(&self) -> i32 {
        ((self.content() as f32 * self.dpi).round() as i32 - self.height).max(0)
    }
    fn bar(&self) -> Option<ScrollBar> {
        ScrollBar::new(
            self.viewport() as f32 / self.dpi,
            self.max_scroll(),
            self.dpi,
            self.scroll,
        )
    }
    fn content(&self) -> i32 {
        let body = if self.tab == Tab::Overview {
            overview_rows(&self.rows)
                .last()
                .map_or(74, |(_, y, _)| y + ROW - settings_view::HEADER + 8)
        } else {
            self.tab.body_height(self.driver)
        };
        settings_view::HEADER + body + settings_view::FOOTER
    }
    fn viewport(&self) -> i32 {
        (self.height
            - ((settings_view::HEADER + settings_view::FOOTER) as f32 * self.dpi).round() as i32)
            .max(1)
    }
    fn hit(&self, x: f32, y: f32) -> Option<Action> {
        self.hits
            .iter()
            .rev()
            .find(|h| {
                let [l, t, w, b] = h.rect;
                x >= l && x < l + w && y >= t && y < t + b
            })
            .map(|h| h.action.clone())
    }
    fn paint(&mut self, c: &Canvas) {
        let th = Theme::new(self.light);
        c.grayscale_text();
        c.clear(0xff000000 | th.bg);
        let mut hits = std::mem::take(&mut self.hits);
        hits.clear();
        let mut key_targets = std::mem::take(&mut self.key_targets);
        key_targets.clear();
        let height = self.height as f32 / self.dpi;
        let mut p = Painter {
            c,
            t: &th,
            hits: &mut hits,
            key_targets: (&mut key_targets, self.tab, self.dpi),
            hover: self.hover.as_ref(),
            offset: 0.,
            top: 0.,
            height,
        };
        p.settings(self);
        self.hits = hits;
        self.key_targets = key_targets;
    }
}
use windows::Win32::Graphics::GdiPlus::StringAlignment;
// All tabs use the same logical pixels before the DPI transform.
const ROW: i32 = 43;
const GROUP: i32 = 37;
const GROUP_TITLE_SIZE: i32 = 16;
const BODY_SIZE: i32 = 15;
const SECONDARY_SIZE: i32 = 14;

struct Painter<'a> {
    c: &'a Canvas,
    t: &'a Theme,
    hits: &'a mut Vec<Hit>,
    key_targets: (&'a mut Vec<KeyTarget>, Tab, f32),
    hover: Option<&'a Action>,
    offset: f32,
    top: f32,
    height: f32,
}
impl Painter<'_> {
    fn rect(&self, [x, y, w, h]: Bounds) -> Bounds {
        [x, y - self.offset, w, h]
    }
    fn text(
        &self,
        v: &str,
        face: &'static str,
        size: i32,
        color: u32,
        r: Bounds,
        a: StringAlignment,
    ) {
        self.c.text(v, face, size, color, self.rect(r), a);
    }
    fn fill(&self, r: Bounds, rad: f32, color: u32) {
        self.c.fill(self.rect(r), rad, color);
    }
    fn hit(&mut self, r: Bounds, action: Action, rad: f32, card: bool, highlight: bool) {
        let [x, y, w, h] = self.rect(r);
        let (keys, tab, dpi) = &mut self.key_targets;
        if !matches!(action,Action::Tab(t) if t!=*tab) {
            let dy = if self.top == 0. {
                0.
            } else if y < self.top {
                y - self.top
            } else {
                (y + h - self.height).max(0.)
            };
            keys.push(KeyTarget {
                action: action.clone(),
                scroll_delta: (dy * *dpi).round() as i32,
            });
        }
        let b = (y + h).min(self.height);
        let t = y.max(self.top);
        if b <= t {
            return;
        }
        if highlight && self.hover == Some(&action) {
            self.fill(r, rad, self.t.hover);
        } else if card {
            self.fill(r, rad, self.t.card);
        }
        self.hits.push(Hit {
            rect: [x, t, w, b - t],
            action,
        });
    }
    fn glyph(&mut self, r: Bounds, label: &str, a: Action) {
        self.hit(r, a, 6., false, true);
        self.text(label, GLYPH, 14, self.t.text, r, CENTER);
    }
    fn group_heading(&self, label: &str, top: f32) {
        self.text(
            label,
            SEGOE_UI_BOLD,
            GROUP_TITLE_SIZE,
            self.t.sub,
            [18., top + 10., 350., 25.],
            LEFT,
        );
    }
    fn overview(&mut self, v: &View) {
        if v.rows.is_empty() {
            self.text(
                "No readings available yet.",
                BOLD,
                BODY_SIZE,
                self.t.sub,
                [16., self.top + 8., 384., 60.],
                CENTER,
            );
        }
        for (row, y, group_start) in overview_rows(&v.rows) {
            let y = y as f32;
            if group_start {
                self.group_heading(
                    if row.system { "System" } else { "Bluetooth" },
                    y - GROUP as f32,
                );
            }
            let tile = if row.system {
                [16., y + 7., 37., 29.]
            } else {
                [20., y + 7., 29., 29.]
            };
            if row.system {
                if y + ROW as f32 - self.offset > self.top && y - self.offset < self.height {
                    self.fill(tile, 6., self.t.card);
                }
            } else {
                self.hit(tile, Action::Icon(row.key.clone()), 6., true, true);
            }
            let eye = [364., y + 5., 32., 32.];
            self.hit(eye, Action::Eye(row.key.clone()), 5., false, true);
            if y + ROW as f32 - self.offset <= self.top || y - self.offset >= self.height {
                continue;
            }
            let main = if row.hidden || !row.live {
                self.t.sub
            } else {
                self.t.text
            };
            if row.system {
                self.text(&row.icon, BOLD, 11, main, tile, CENTER);
            } else {
                self.c
                    .icon(&row.icon, main, self.rect([25., y + 12., 19., 19.]));
            }
            let value = if row.live { &row.value } else { "—" };
            let vw = if row.system { 106. } else { 55. };
            self.text(
                &row.name,
                BOLD,
                BODY_SIZE,
                main,
                [57., y, 300. - vw, ROW as f32],
                LEFT,
            );
            self.text(
                value,
                BOLD,
                BODY_SIZE,
                if row.warn { self.t.warn } else { main },
                [357. - vw, y, vw, ROW as f32],
                RIGHT,
            );
            self.text(
                if row.hidden { "\u{ed1a}" } else { "\u{e890}" },
                GLYPH,
                14,
                self.t.sub,
                eye,
                CENTER,
            );
            self.fill([20., y + ROW as f32 - 1., 376., 1.], 0., self.t.line);
        }
    }
}
fn overview_rows(rows: &[Row]) -> impl Iterator<Item = (&Row, i32, bool)> {
    let mut group = None;
    let mut y = settings_view::HEADER;
    rows.iter().map(move |row| {
        let first = group != Some(row.system);
        if first {
            y += GROUP;
            group = Some(row.system);
        }
        let top = y;
        y += ROW;
        (row, top, first)
    })
}
pub struct Panel {
    pub window: HWND,
    state: Box<RefCell<View>>,
    pub hidden_at: Option<Instant>,
}
impl Panel {
    pub fn new(owner: HWND, demo: bool) -> Result<Self> {
        unsafe {
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                PANEL,
                w!("Taskbar Widget"),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                1,
                1,
                Some(owner),
                None,
                Some(instance()?),
                None,
            )?;
            let state = Box::new(RefCell::new(View {
                buffer: None,
                owner,
                bar_hover: false,
                drag: None,
                demo,
                refreshing: false,
                tab: Tab::Overview,
                focus: None,
                light: false,
                dpi: 1.,
                scroll: 0,
                height: 1,
                rows: vec![],
                settings: Settings::parse(None),
                startup: false,
                driver: false,
                anchor: POINT::default(),
                toast: None,
                updated: "Checking devices...".into(),
                hits: vec![],
                key_targets: vec![],
                hover: None,
                pending: VecDeque::new(),
            }));
            SetWindowLongPtrW(
                window,
                GWLP_USERDATA,
                (&*state as *const RefCell<View>) as _,
            );
            let rounding = 2i32;
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const rounding).cast(),
                4,
            );
            Ok(Self {
                window,
                state,
                hidden_at: None,
            })
        }
    }
    pub fn needs_readings(&self) -> bool {
        // Tools can copy a full diagnostics snapshot. The other settings
        // tabs only need the metrics already visible on the taskbar.
        self.visible() && matches!(self.state.borrow().tab, Tab::Overview | Tab::Tools)
    }
    pub fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.window).as_bool() }
    }
    pub fn open(
        &self,
        anchor: POINT,
        settings: bool,
        data: &[Vec<Reading>; 2],
        s: &Settings,
        light: bool,
    ) {
        unsafe {
            {
                let mut v = self.state.borrow_mut();
                v.anchor = anchor;
                v.tab = if settings {
                    Tab::Bluetooth
                } else {
                    Tab::Overview
                };
                v.refreshing = false;
                v.focus = None;
                v.hits.clear();
                v.key_targets.clear();
                v.scroll = 0;
                v.hover = None;
                v.toast = None;
                v.rows = rows(data, s);
                v.settings = s.clone();
                v.light = light;
            }
            if settings {
                self.refresh_options();
            }
            self.layout();
            let _ = ShowWindow(self.window, SW_SHOW);
            let _ = SetForegroundWindow(self.window);
            self.redraw();
        }
    }
    pub fn select_tab(&self, tab: Tab) {
        if matches!(tab, Tab::Tools | Tab::General) {
            self.refresh_options();
        }
        {
            let mut v = self.state.borrow_mut();
            v.tab = tab;
            v.scroll = 0;
            v.hits.clear();
            v.key_targets.clear();
            v.hover = None;
            if v.focus.is_some() {
                v.focus = Some(Action::Tab(tab));
            }
        }
        self.layout();
        self.redraw();
    }
    pub fn pick_interval(&self, bt: bool) -> Option<i32> {
        unsafe {
            let (mut p, current) = {
                let v = self.state.borrow();
                let r = v
                    .hits
                    .iter()
                    .find(|h| h.action == Action::Interval(bt))?
                    .rect;
                (
                    POINT {
                        x: (r[0] * v.dpi).round() as _,
                        y: ((r[1] + r[3]) * v.dpi).round() as _,
                    },
                    if bt {
                        v.settings.battery_seconds
                    } else {
                        v.settings.seconds
                    },
                )
            };
            let _ = ClientToScreen(self.window, &mut p);
            let menu = CreatePopupMenu().ok()?;
            let values = if bt {
                BATTERY_INTERVALS
            } else {
                SYSTEM_INTERVALS
            };
            for (i, &n) in values.iter().enumerate() {
                let flags = if n == current {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                let _ = AppendMenuW(
                    menu,
                    flags,
                    (if bt { 30 } else { 20 }) + i,
                    &HSTRING::from(interval_label(n)),
                );
            }
            let id = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY,
                p.x,
                p.y,
                None,
                self.window,
                None,
            )
            .0;
            let _ = DestroyMenu(menu);
            (id != 0).then_some(id)
        }
    }
    pub fn refresh_options(&self) {
        let demo = self.state.borrow().demo;
        let startup = !demo && crate::startup::enabled();
        let mut v = self.state.borrow_mut();
        v.startup = startup;
        v.driver = crate::sensors::driver_present();
    }
    pub fn update(&self, data: &[Vec<Reading>; 2], s: &Settings, light: bool) {
        if !self.visible() {
            return;
        }
        let (layout, changed) = {
            let mut v = self.state.borrow_mut();
            let theme = v.light != light;
            v.light = light;
            if v.tab != Tab::Overview {
                let changed = v.settings != *s;
                if changed {
                    v.settings.clone_from(s);
                }
                (theme, theme || changed)
            } else {
                let next = rows(data, s);
                let changed = v.rows != next;
                let old = v.content();
                if changed {
                    v.rows = next;
                }
                if v.settings != *s {
                    v.settings.clone_from(s);
                }
                (old != v.content() || theme, changed || theme)
            }
        };
        if layout {
            self.layout();
        }
        if changed {
            self.redraw();
        }
    }
    pub fn polled(&self) {
        let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        let mut v = self.state.borrow_mut();
        let updated = format!("Updated {:02}:{:02}", t.wHour, t.wMinute);
        if v.updated != updated || v.refreshing {
            v.refreshing = false;
            v.updated = updated;
            drop(v);
            if self.visible() {
                self.redraw();
            }
        }
    }
    pub fn begin_refresh(&self) -> bool {
        let mut v = self.state.borrow_mut();
        if v.refreshing {
            return false;
        }
        v.refreshing = true;
        v.toast = None;
        drop(v);
        self.redraw();
        true
    }
    pub fn toast(&self, msg: &str) {
        self.state.borrow_mut().toast = Some(msg.into());
        unsafe {
            SetTimer(Some(self.window), TOAST_TIMER, 2500, None);
        }
        self.redraw();
    }
    pub fn take_action(&self) -> Option<Action> {
        self.state.borrow_mut().pending.pop_front()
    }
    pub fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.window), None, false);
        }
    }
    fn layout(&self) {
        unsafe {
            let anchor = self.state.borrow().anchor;
            let mon = MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as _,
                ..Default::default()
            };
            if !GetMonitorInfoW(mon, &mut mi).as_bool() {
                return;
            }
            let mut dx = 96;
            let mut dy = 96;
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let width = settings_view::WIDTH;
            let scale = (dx.max(48) as f32 / 96.)
                .min(((mi.rcWork.right - mi.rcWork.left) as f32 / (width + 24) as f32).max(0.1));
            let px = |x: i32| (x as f32 * scale).round() as i32;
            let wa = mi.rcWork;
            let gap = px(12);
            let (content, light) = {
                let v = self.state.borrow();
                (px(v.content()), v.light)
            };
            let w = px(width);
            let mut bottom = wa.bottom - gap;
            if wa.bottom == mi.rcMonitor.bottom
                && let Ok(bar) = FindWindowW(w!("Shell_TrayWnd"), None)
            {
                let mut br = RECT::default();
                if GetWindowRect(bar, &mut br).is_ok()
                    && br.left < wa.right
                    && br.right > wa.left
                    && br.top > wa.top
                {
                    bottom = bottom.min(br.top - gap);
                }
            }
            let desired = px(settings_view::HEIGHT);
            let height = desired.min((bottom - wa.top - gap).max(1));
            let x =
                (anchor.x - w / 2).clamp(wa.left + gap, (wa.right - w - gap).max(wa.left + gap));
            {
                let mut v = self.state.borrow_mut();
                v.dpi = scale;
                v.height = height;
                v.scroll = v.scroll.clamp(0, (content - height).max(0));
            }
            let dark = (!light) as i32;
            let _ = DwmSetWindowAttribute(
                self.window,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                4,
            );
            let _ = SetWindowPos(
                self.window,
                Some(HWND_TOPMOST),
                x,
                bottom - height,
                w,
                height,
                SWP_NOACTIVATE,
            );
        }
    }
    pub fn copy(&self, text: &str) {
        unsafe {
            let Ok(edit) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("EDIT"),
                &HSTRING::from(text),
                WS_CHILD | WINDOW_STYLE(4),
                0,
                0,
                1,
                1,
                Some(self.window),
                None,
                instance().ok(),
                None,
            ) else {
                return;
            };
            SendMessageW(edit, 0x00b1, Some(WPARAM(0)), Some(LPARAM(-1)));
            SendMessageW(edit, WM_COPY, None, None);
            let _ = DestroyWindow(edit);
        }
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        unsafe {
            SetWindowLongPtrW(self.window, GWLP_USERDATA, 0);
            let _ = DestroyWindow(self.window);
        }
    }
}
fn scroll(hwnd: HWND, state: &RefCell<View>, amount: i32, absolute: bool) {
    unsafe {
        let mut v = state.borrow_mut();
        let max = v.max_scroll();
        let pos = (if absolute {
            amount
        } else {
            v.scroll.saturating_add(amount)
        })
        .clamp(0, max);
        if pos == v.scroll {
            return;
        }
        v.scroll = pos;
        v.hover = None;
        v.hits.clear();
        v.key_targets.clear();
        drop(v);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollbar_scales_and_clamps_dragging() {
        assert!(ScrollBar::new(296., 0, 1., 0).is_none());
        assert!(ScrollBar::new(12., 20, 1., 0).is_none());
        for dpi in [1., 1.25, 1.5, 2.] {
            let max = (800. * dpi) as i32;
            let bar = ScrollBar::new(296., max, dpi, max / 2).unwrap();
            assert_eq!(bar.position(bar.top), max / 2);
            assert_eq!(bar.position(-20.), 0);
            assert_eq!(bar.position(500.), max);
            assert!((bar.top + bar.length / 2. - 256.).abs() < 0.01);
        }
    }
    #[test]
    fn editing_icons_and_hiding_devices_preserves_row_order() {
        let mut s = Settings::parse(Some(
            "name\twin:gone\tOld mouse\nname\thid:gone\tHeadphones\n",
        ));
        let data = [crate::demo(true), crate::demo(false)];
        let before = rows(&data, &s);
        s.kinds.insert("demo:1".into(), "keyboard".into());
        s.hidden.insert("demo:1".into());
        let after = rows(&data, &s);
        assert!(
            before
                .iter()
                .map(|r| &r.key)
                .eq(after.iter().map(|r| &r.key))
        );
        let item = &after[0];
        assert_eq!(item.icon, "keyboard");
        assert!(item.sub.ends_with("Hidden on taskbar"));
        assert!(!after.iter().any(|r| r.key == "win:gone"));
        assert_eq!(
            after.iter().find(|r| r.key == "hid:gone").unwrap().sub,
            "Not connected"
        );
        let ram = after.iter().find(|r| r.key == "sys:ram").unwrap();
        assert_eq!(
            (&*ram.value, &*ram.sub),
            ("61%", "System  ·  9.8 / 16.0 GB")
        );
    }
    #[test]
    fn overview_rows_keep_their_positions_when_values_change() {
        let mut data = [crate::demo(true), crate::demo(false)];
        let s = Settings::parse(None);
        let positions = |rows: &[Row]| {
            overview_rows(rows)
                .map(|(r, y, start)| (r.key.clone(), y, start))
                .collect::<Vec<_>>()
        };
        let before = positions(&rows(&data, &s));
        data[1][0].battery = Some(99);
        data[0][0].value = "80% 71°".into();
        assert_eq!(before, positions(&rows(&data, &s)));
        assert_eq!(before.iter().filter(|(_, _, start)| *start).count(), 2);
        assert_eq!(before[0].1, settings_view::HEADER + GROUP);
        assert_eq!(Tab::ALL[0], Tab::Overview);
    }
    #[test]
    fn overview_and_settings_share_row_spacing() {
        let data = [crate::demo(true), crate::demo(false)];
        let all = rows(&data, &Settings::parse(None));
        let mut next = settings_view::HEADER;
        for (_, y, first) in overview_rows(&all) {
            if first {
                next += 37;
            }
            assert_eq!(y, next);
            next += 43;
        }
        assert_eq!(Tab::System.body_height(false), 2 * 37 + 3 * 43 + 6);
    }
    #[test]
    fn portable_settings_tabs_fit_the_reviewed_frame() {
        let body = settings_view::HEIGHT - settings_view::HEADER - settings_view::FOOTER;
        for tab in [Tab::Bluetooth, Tab::System, Tab::General, Tab::Tools] {
            for driver in [true, false] {
                assert!(tab.body_height(driver) <= body, "{tab:?} overflows");
            }
        }
        assert_eq!(
            Tab::Tools.body_height(false) - Tab::Tools.body_height(true),
            ROW
        );
        assert_eq!(Tab::Overview.navigate(0x25), Tab::Tools);
        assert_eq!(Settings::parse(Some("offset\t-10")).offset, -10);
    }
}

// Resolve the row by its stable key before entering the native menu loop.
fn row_menu(hwnd: HWND, state: &RefCell<View>, lp: LPARAM) {
    unsafe {
        let mut point = POINT {
            x: lp.0 as i16 as i32,
            y: (lp.0 >> 16) as i16 as i32,
        };
        let keyboard = lp.0 == -1;
        let selected = {
            let v = state.borrow();
            if v.tab != Tab::Overview {
                return;
            }
            let row = if keyboard {
                let Some(action @ (Action::Icon(key) | Action::Eye(key))) = v.focus.as_ref() else {
                    return;
                };
                let Some(hit) = v.hits.iter().find(|h| h.action == *action) else {
                    return;
                };
                point = POINT {
                    x: ((hit.rect[0] + 8.) * v.dpi) as i32,
                    y: ((hit.rect[1] + hit.rect[3]) * v.dpi) as i32,
                };
                let _ = ClientToScreen(hwnd, &mut point);
                v.rows.iter().find(|r| &r.key == key)
            } else {
                let mut client = point;
                let _ = ScreenToClient(hwnd, &mut client);
                let x = client.x as f32 / v.dpi;
                let y = client.y as f32 / v.dpi;
                if !(16.0..400.0).contains(&x)
                    || y < settings_view::HEADER as f32
                    || y >= (v.height as f32 / v.dpi - settings_view::FOOTER as f32)
                {
                    return;
                }
                let logical = y + v.scroll as f32 / v.dpi;
                overview_rows(&v.rows)
                    .find(|(_, top, _)| logical >= *top as f32 && logical < (*top + ROW) as f32)
                    .map(|(r, _, _)| r)
            };
            row.map(|r| (r.key.clone(), r.system, r.hidden, r.sub.clone(), v.owner))
        };
        let Some((key, system, hidden, detail, owner)) = selected else {
            return;
        };
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        if !system {
            let _ = AppendMenuW(menu, MF_STRING, 1, w!("Change icon"));
        }
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            2,
            if hidden {
                w!("Show on taskbar")
            } else {
                w!("Hide from taskbar")
            },
        );
        if !detail.is_empty() {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &HSTRING::from(detail));
        }
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            None,
            hwnd,
            None,
        )
        .0;
        let _ = DestroyMenu(menu);
        let action = match id {
            1 if !system => Action::Icon(key),
            2 => Action::Eye(key),
            _ => return,
        };
        state.borrow_mut().pending.push_back(action);
        let _ = PostMessageW(Some(owner), ACTION, WPARAM(0), LPARAM(0));
    }
}
pub unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<View>;
        let Some(state) = ptr.as_ref() else {
            return DefWindowProcW(hwnd, msg, wp, lp);
        };
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_SHOWWINDOW if wp.0 == 0 => {
                state.borrow_mut().buffer = None;
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let mut v = state.borrow_mut();
                let size = (r.right, r.bottom);
                if v.buffer.as_ref().is_none_or(|b| b.size != size) {
                    v.buffer = BackBuffer::new(dc, size);
                }
                if let Some(mem) = v.buffer.as_ref().map(|b| b.dc) {
                    if let Some(c) = Canvas::from_dc(mem, v.dpi) {
                        v.paint(&c);
                    }
                    if let Ok(icon) = LoadIconW(instance().ok(), windows::core::PCWSTR(1usize as _))
                    {
                        let px = |n: f32| (n * v.dpi).round() as i32;
                        let _ = DrawIconEx(
                            mem,
                            px(20.),
                            px(16.),
                            icon,
                            px(32.),
                            px(32.),
                            0,
                            None,
                            DI_NORMAL,
                        );
                    }
                    let _ = BitBlt(dc, 0, 0, r.right, r.bottom, Some(mem), 0, 0, SRCCOPY);
                }
                drop(v);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_CONTEXTMENU => {
                row_menu(hwnd, state, lp);
                LRESULT(0)
            }
            WM_CAPTURECHANGED | WM_CANCELMODE => {
                state.borrow_mut().drag = None;
                let _ = InvalidateRect(Some(hwnd), None, false);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_LBUTTONDOWN | WM_MOUSEMOVE | WM_LBUTTONUP => {
                let mut v = state.borrow_mut();
                let x = (lp.0 as i16) as f32 / v.dpi;
                let y = ((lp.0 >> 16) as i16) as f32 / v.dpi;
                let bar = v.bar();
                let over = bar.is_some()
                    && x >= settings_view::WIDTH as f32 - 16.
                    && x < settings_view::WIDTH as f32
                    && y >= settings_view::HEADER as f32
                    && y < v.height as f32 / v.dpi - settings_view::FOOTER as f32;
                if over != v.bar_hover {
                    v.bar_hover = over;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                if let Some(grab) = v.drag {
                    drop(v);
                    if msg == WM_LBUTTONUP {
                        let _ = ReleaseCapture();
                    } else if let Some(bar) = bar {
                        scroll(hwnd, state, bar.position(y - grab), true);
                    }
                    return LRESULT(0);
                }
                if msg == WM_LBUTTONDOWN {
                    if let Some(bar) = bar.filter(|_| over) {
                        v.focus = None;
                        let grab = y - bar.top;
                        if (0. ..=bar.length).contains(&grab) {
                            v.drag = Some(grab);
                            drop(v);
                            let _ = SetCapture(hwnd);
                        } else {
                            let page = v.viewport();
                            drop(v);
                            scroll(hwnd, state, if grab < 0. { -page } else { page }, false);
                        }
                    }
                    return LRESULT(0);
                }
                let hit = if over { None } else { v.hit(x, y) };
                if msg == WM_LBUTTONUP {
                    v.focus = None;
                    if let Some(a) = hit {
                        v.pending.push_back(a);
                        let _ = PostMessageW(Some(v.owner), ACTION, WPARAM(0), LPARAM(0));
                    }
                } else {
                    let cursor = if hit.is_some() { IDC_HAND } else { IDC_ARROW };
                    if v.hover != hit {
                        v.hover = hit;
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as _,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        ..Default::default()
                    });
                    if let Ok(cur) = LoadCursorW(None, cursor) {
                        SetCursor(Some(cur));
                    }
                }
                LRESULT(0)
            }
            0x02a3 => {
                state.borrow_mut().bar_hover = false;
                state.borrow_mut().hover = None;
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = ((wp.0 >> 16) as i16) as f32;
                let d = state.borrow().dpi;
                scroll(hwnd, state, (-delta * 68. * d / 120.).round() as _, false);
                LRESULT(0)
            }
            WM_KEYDOWN if matches!(wp.0, 9 | 13 | 32 | 35 | 36 | 37 | 39) => {
                let mut v = state.borrow_mut();
                match wp.0 {
                    9 => {
                        let n = v.key_targets.len();
                        if n > 0 {
                            let reverse = GetKeyState(VK_SHIFT.0 as _) < 0;
                            let i = v
                                .key_targets
                                .iter()
                                .position(|h| Some(&h.action) == v.focus.as_ref());
                            let next = match (i, reverse) {
                                (Some(i), true) => (i + n - 1) % n,
                                (Some(i), false) => (i + 1) % n,
                                (None, true) => n - 1,
                                (None, false) => 0,
                            };
                            let next = v.key_targets[next].clone();
                            v.focus = Some(next.action);
                            drop(v);
                            if next.scroll_delta != 0 {
                                scroll(hwnd, state, next.scroll_delta, false);
                            }
                            let _ = InvalidateRect(Some(hwnd), None, false);
                        }
                    }
                    13 | 32 => {
                        if let Some(a) = v.focus.clone() {
                            v.pending.push_back(a);
                            let _ = PostMessageW(Some(v.owner), ACTION, WPARAM(0), LPARAM(0));
                        }
                    }
                    key if v.focus.is_none() || matches!(v.focus, Some(Action::Tab(_))) => {
                        let t = v.tab.navigate(key);
                        v.focus = Some(Action::Tab(t));
                        v.pending.push_back(Action::Tab(t));
                        let _ = PostMessageW(Some(v.owner), ACTION, WPARAM(0), LPARAM(0));
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_KEYDOWN if wp.0 == 33 || wp.0 == 34 => {
                let v = state.borrow();
                let page = v.viewport();
                drop(v);
                scroll(hwnd, state, if wp.0 == 33 { -page } else { page }, false);
                LRESULT(0)
            }
            WM_TIMER if wp.0 == TOAST_TIMER => {
                let _ = KillTimer(Some(hwnd), TOAST_TIMER);
                state.borrow_mut().toast = None;
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            }
            WM_ACTIVATE if wp.0 & 65535 == 0 && !state.borrow().demo => {
                let _ = PostMessageW(Some(state.borrow().owner), DISMISS, WPARAM(1), LPARAM(0));
                LRESULT(0)
            }
            WM_CLOSE | WM_KEYDOWN if msg == WM_CLOSE || wp.0 == 27 => {
                let _ = PostMessageW(Some(state.borrow().owner), DISMISS, WPARAM(0), LPARAM(0));
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}
