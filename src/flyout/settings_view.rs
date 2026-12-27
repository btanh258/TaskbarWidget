use super::*;

pub(super) const WIDTH: i32 = 416;
pub(super) const HEIGHT: i32 = 452;
pub(super) const HEADER: i32 = 108;
pub(super) const FOOTER: i32 = 48;
const ROW: i32 = 41;
const GROUP: i32 = 37;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Overview,
    Bluetooth,
    System,
    General,
    Tools,
}
impl Tab {
    pub(super) const ALL: [Self; 5] = [
        Self::Overview,
        Self::Bluetooth,
        Self::System,
        Self::General,
        Self::Tools,
    ];
    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Bluetooth => "Bluetooth",
            Self::System => "System",
            Self::General => "General",
            Self::Tools => "Tools",
        }
    }
    pub(super) fn navigate(self, key: usize) -> Self {
        let i = Self::ALL
            .iter()
            .position(|&t| t == self)
            .unwrap_or_default();
        match key {
            0x24 => Self::Overview,
            0x23 => Self::Tools,
            0x25 => Self::ALL[(i + Self::ALL.len() - 1) % Self::ALL.len()],
            _ => Self::ALL[(i + 1) % Self::ALL.len()],
        }
    }
    fn groups(self) -> &'static [(&'static str, &'static [Control])] {
        use Control::*;
        match self {
            Self::Overview => &[],
            Self::Bluetooth => &[
                (
                    "Taskbar",
                    &[
                        Switch("Show Bluetooth devices", 2),
                        Position(true),
                        Switch("Show % sign", 5),
                    ],
                ),
                ("Battery readings", &[Interval(true)]),
            ],
            Self::System => &[
                (
                    "Taskbar",
                    &[Switch("Show system metrics", 1), Position(false)],
                ),
                ("System readings", &[Interval(false)]),
            ],
            Self::General => &[
                ("Appearance", &[Step(true), Step(false)]),
                (
                    "Startup",
                    &[
                        Switch("Start with Windows", 49),
                        Switch("Run as administrator", 51),
                    ],
                ),
            ],
            Self::Tools => &[
                (
                    "Updates",
                    &[
                        Switch("Check for updates automatically", 52),
                        Tool("Check for updates", 53),
                    ],
                ),
                (
                    "Support",
                    &[
                        Tool("Copy diagnostics", 55),
                        Tool("Help", 56),
                        Tool("Install PawnIO driver", 54),
                        Tool("Uninstall widget", 57),
                    ],
                ),
            ],
        }
    }
    pub(super) fn body_height(self, driver: bool) -> i32 {
        10 + self
            .groups()
            .iter()
            .map(|(_, rows)| GROUP + ROW * rows.iter().filter(|r| r.visible(driver)).count() as i32)
            .sum::<i32>()
    }
}
#[derive(Clone, Copy)]
enum Control {
    Switch(&'static str, i32),
    Position(bool),
    Interval(bool),
    Step(bool),
    Tool(&'static str, i32),
}
impl Control {
    fn visible(self, driver: bool) -> bool {
        !matches!(self, Self::Tool(_,54) if driver)
    }
}

pub(super) const BATTERY_INTERVALS: &[u64] = &[15, 30, 60, 120, 300, 600];
pub(super) const SYSTEM_INTERVALS: &[u64] = &[1, 2, 5, 10];
pub(super) fn interval_label(n: u64) -> String {
    if n >= 60 && n % 60 == 0 {
        format!("{} min", n / 60)
    } else {
        format!("{n} sec")
    }
}

impl Painter<'_> {
    fn frame(&self, r: Bounds, radius: f32, border: u32, inside: u32) {
        self.fill(r, radius, border);
        let [x, y, w, h] = r;
        self.fill(
            [x + 1., y + 1., w - 2., h - 2.],
            (radius - 1.).max(0.),
            inside,
        );
    }
    pub(super) fn settings(&mut self, v: &View) {
        let (accent, edge, selected, knob, danger) = if v.light {
            (0x00518a, 0xa9b7c8, 0xd0e8ff, 0xffffff, 0x992233)
        } else {
            (0x9cd8ff, 0x606d80, 0x203e58, 0x12283c, 0xffb5ba)
        };
        let width = WIDTH as f32;
        // The native application icon is composited after the GDI+ pass.
        self.text(
            "Taskbar Widget",
            BOLD,
            20,
            self.t.text,
            [59., 12., 230., 42.],
            LEFT,
        );
        if v.tab == Tab::Overview {
            self.glyph([324., 12., 32., 32.], "\u{e72c}", Action::Refresh);
        }
        self.glyph([365., 12., 32., 32.], "\u{e711}", Action::Close);
        self.frame([12., 59., 392., 40.], 8., self.t.line, self.t.card);
        let mut x = 16.;
        for (tab, w) in Tab::ALL.into_iter().zip([85., 88., 68., 76., 59.]) {
            let r = [x, 63., w, 32.];
            let active = tab == v.tab;
            if active {
                self.frame(r, 5., self.t.line, selected);
            }
            self.hit(r, Action::Tab(tab), 5., false, !active);
            self.text(
                tab.label(),
                BOLD,
                14,
                if active { accent } else { self.t.text },
                r,
                CENTER,
            );
            x += w + 2.;
        }
        self.top = HEADER as f32;
        let frame_height = self.height;
        self.height = (frame_height - FOOTER as f32).max(self.top);
        self.offset = v.scroll as f32 / v.dpi;
        self.c.clip([0., self.top, width, self.height - self.top]);
        if v.tab == Tab::Overview {
            self.overview(v);
        }
        let mut y = self.top;
        for &(label, controls) in v.tab.groups() {
            self.text(
                label,
                SEGOE_UI_BOLD,
                13,
                self.t.sub,
                [18., y + 10., 350., 25.],
                LEFT,
            );
            y += GROUP as f32;
            let mut controls = controls
                .iter()
                .copied()
                .filter(|c| c.visible(v.driver))
                .peekable();
            while let Some(control) = controls.next() {
                let label = match control {
                    Control::Switch(s, _) | Control::Tool(s, _) => s,
                    Control::Step(true) => "Text size",
                    Control::Step(false) => "Taskbar offset",
                    Control::Position(_) => "Taskbar position",
                    Control::Interval(true) => "Check every",
                    Control::Interval(false) => "Refresh every",
                };
                let row = [20., y, 376., ROW as f32];
                match control {
                    Control::Switch(_, id) => {
                        let on = match id {
                            1 => v.settings.system,
                            2 => v.settings.devices,
                            5 => v.settings.percent,
                            49 => v.startup || v.settings.admin,
                            51 => v.settings.admin,
                            52 => v.settings.auto_update,
                            _ => false,
                        };
                        self.hit(row, Action::Command(id), 4., false, true);
                        self.frame(
                            [358., y + 10., 38., 20.],
                            10.,
                            if on { accent } else { self.t.sub },
                            if on { accent } else { self.t.bg },
                        );
                        self.fill(
                            [if on { 381. } else { 363. }, y + 15., 10., 10.],
                            5.,
                            if on { knob } else { self.t.sub },
                        );
                    }
                    Control::Position(bt) => {
                        let left = if bt {
                            v.settings.bt_left
                        } else {
                            v.settings.sys_left
                        };
                        self.frame([282., y + 7., 114., 27.], 5., edge, self.t.bg);
                        for (choose_left, r, text) in [
                            (true, [283., y + 8., 56., 25.], "Left"),
                            (false, [339., y + 8., 56., 25.], "Right"),
                        ] {
                            if choose_left == left {
                                self.fill(r, 4., self.t.card);
                            }
                            self.hit(
                                r,
                                Action::Position {
                                    bluetooth: bt,
                                    left: choose_left,
                                },
                                4.,
                                false,
                                choose_left != left,
                            );
                            self.text(
                                text,
                                if choose_left == left {
                                    SEGOE_UI_BOLD
                                } else {
                                    BOLD
                                },
                                14,
                                if choose_left == left {
                                    accent
                                } else {
                                    self.t.text
                                },
                                r,
                                CENTER,
                            );
                        }
                        self.fill([339., y + 8., 1., 25.], 0., edge);
                    }
                    Control::Interval(bt) => {
                        let r = [298., y + 7., 98., 27.];
                        self.frame(r, 5., edge, self.t.bg);
                        self.hit(r, Action::Interval(bt), 5., false, true);
                        self.text(
                            &interval_label(if bt {
                                v.settings.battery_seconds
                            } else {
                                v.settings.seconds
                            }),
                            BOLD,
                            14,
                            self.t.text,
                            [305., y, 60., 41.],
                            LEFT,
                        );
                        self.text(
                            "\u{e70d}",
                            GLYPH,
                            11,
                            self.t.sub,
                            [369., y, 24., 41.],
                            CENTER,
                        );
                    }
                    Control::Step(font) => {
                        let n = if font {
                            v.settings.font
                        } else {
                            v.settings.offset
                        };
                        self.frame([270., y + 7., 126., 27.], 5., edge, self.t.bg);
                        for (plus, x) in [(false, 271.), (true, 363.)] {
                            let r = [x, y + 8., 32., 25.];
                            let enabled = !font || if plus { n < 30 } else { n > 8 };
                            if enabled {
                                self.hit(
                                    r,
                                    Action::Command(match (font, plus) {
                                        (true, true) => 41,
                                        (true, false) => 42,
                                        (false, true) => 43,
                                        (false, false) => 44,
                                    }),
                                    4.,
                                    false,
                                    true,
                                );
                            }
                            self.text(
                                if plus { "+" } else { "−" },
                                NORMAL,
                                16,
                                if enabled { self.t.text } else { edge },
                                r,
                                CENTER,
                            );
                        }
                        for x in [303., 362.] {
                            self.fill([x, y + 8., 1., 25.], 0., self.t.line);
                        }
                        self.text(
                            &format!("{n} px"),
                            BOLD,
                            14,
                            self.t.text,
                            [304., y, 58., 41.],
                            CENTER,
                        );
                    }
                    Control::Tool(_, id) => {
                        self.hit(row, Action::Command(id), 4., false, true);
                        self.text(
                            match id {
                                53 => "\u{e72c}",
                                55 => "\u{e8c8}",
                                56 => "\u{e8a7}",
                                _ => "\u{e76c}",
                            },
                            GLYPH,
                            13,
                            self.t.sub,
                            [365., y, 31., 41.],
                            CENTER,
                        );
                    }
                }
                let color = if matches!(control, Control::Tool(_, 57)) {
                    danger
                } else {
                    self.t.text
                };
                self.text(label, BOLD, 15, color, [18., y, 252., 41.], LEFT);
                y += ROW as f32;
                if controls.peek().is_some() {
                    self.fill([20., y - 1., 376., 1.], 0., self.t.line);
                }
            }
        }
        self.height = frame_height;
        self.top = 0.;
        self.offset = 0.;
        self.c.clip([0., 0., width, frame_height]);
        if let Some(bar) = v.bar() {
            let active = v.bar_hover || v.drag.is_some();
            let w = if active { 6. } else { 4. };
            let center = width - 8.;
            if active {
                self.fill(
                    [center - 3., TRACK_START, 6., bar.travel + bar.length],
                    3.,
                    self.t.line,
                );
            }
            self.fill(
                [center - w / 2., bar.top, w, bar.length],
                w / 2.,
                if active { accent } else { self.t.sub },
            );
        }
        let bottom = frame_height - FOOTER as f32;
        self.fill([0., bottom, width, 1.], 0., self.t.line);
        self.text(
            v.toast.as_deref().unwrap_or(if v.tab == Tab::Overview {
                if v.refreshing {
                    "Refreshing…"
                } else {
                    &v.updated
                }
            } else {
                concat!("Taskbar Widget · v", env!("CARGO_PKG_VERSION"))
            }),
            BOLD,
            13,
            if v.toast.is_some() {
                accent
            } else {
                self.t.sub
            },
            [16., bottom, 288., FOOTER as f32],
            LEFT,
        );
        let quit = [312., bottom + 10., 86., 28.];
        self.frame(quit, 5., edge, self.t.bg);
        self.hit(quit, Action::Command(50), 5., false, true);
        self.text("Quit widget", BOLD, 13, self.t.text, quit, CENTER);
        if let Some(focus) = &v.focus
            && let Some(hit) = self.hits.iter().find(|h| &h.action == focus)
        {
            let [x, y, w, h] = hit.rect;
            self.fill([x + 3., y + h - 2., w - 6., 2.], 1., accent);
        }
    }
}
