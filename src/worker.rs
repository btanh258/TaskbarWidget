use crate::{
    Reading,
    layout::{Inspector, Space},
    settings::Settings,
};
use std::{
    collections::BTreeMap,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Com::*,
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};
pub const RESULT: u32 = WM_APP + 1;
pub enum Output {
    System(Vec<Reading>),
    Diagnostics(String),
    Devices(Vec<Reading>),
    Space(Option<Space>),
}
#[derive(Clone)]
struct Sink {
    hwnd: isize,
    tx: Sender<Output>,
}
impl Sink {
    fn send(&self, v: Output) {
        if self.tx.send(v).is_ok() {
            unsafe {
                let _ = PostMessageW(Some(HWND(self.hwnd as _)), RESULT, WPARAM(0), LPARAM(0));
            }
        }
    }
}
use crate::monitor::Demand;
#[derive(Clone, Copy, PartialEq, Eq)]
struct Plan {
    period: Duration,
    demand: Demand,
}
type Schedule = Option<Plan>;
fn poll(rx: Receiver<Schedule>, mut sample: impl FnMut(Plan)) {
    let mut interval = None;
    loop {
        if let Some(d) = interval {
            sample(d)
        } else {
            match rx.recv() {
                Ok(v) => {
                    interval = v;
                    continue;
                }
                Err(_) => break,
            }
        }
        match rx.recv_timeout(interval.unwrap().period) {
            Ok(v) => {
                interval = v;
                while let Ok(v) = rx.try_recv() {
                    interval = v;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}
pub struct Workers {
    system: Sender<Schedule>,
    devices: Sender<Schedule>,
    pub layout: mpsc::SyncSender<()>,
    schedule: [Schedule; 2],
}
impl Workers {
    pub fn start(hwnd: HWND, demo_mode: bool) -> (Self, Receiver<Output>) {
        let (tx, rx) = mpsc::channel();
        let sink = Sink {
            hwnd: hwnd.0 as _,
            tx,
        };
        let (system, s) = mpsc::channel();
        let send = sink.clone();
        thread::spawn(move || {
            let mut monitor = None;
            let mut diagnostic_gpu = None;
            poll(s, |plan| {
                let data = if demo_mode {
                    crate::demo(true)
                } else {
                    let m =
                        monitor.get_or_insert_with(|| crate::monitor::Monitor::new(plan.demand));
                    m.configure(plan.demand);
                    let rows = m.sample();
                    if m.selected_gpu() != diagnostic_gpu.as_deref() {
                        send.send(Output::Diagnostics(m.gpu_details()));
                        diagnostic_gpu = m.selected_gpu().map(str::to_owned);
                    }
                    rows
                };
                send.send(Output::System(data));
            });
        });
        let (devices, b) = mpsc::channel();
        let send = sink.clone();
        thread::spawn(move || {
            let mut scanner = crate::usb::Scanner::default();
            let mut seen = BTreeMap::<String, (Instant, Reading)>::new();
            poll(b, |plan| {
                let interval = plan.period;
                if demo_mode {
                    send.send(Output::Devices(crate::demo(false)));
                    return;
                }
                let now = Instant::now();
                let win = crate::devices::scan();
                if win.is_ok() {
                    seen.retain(|k, _| !k.starts_with("win:"));
                }
                for row in win.unwrap_or_default().into_iter().chain(scanner.scan()) {
                    seen.insert(row.key.clone(), (now, row));
                }
                let ttl = (interval.mul_f64(2.5) + Duration::from_secs(10))
                    .max(Duration::from_secs(1800));
                seen.retain(|_, (t, _)| now.duration_since(*t) < ttl);
                let mut rows: Vec<_> = seen.values().map(|(_, r)| r.clone()).collect();
                rows.sort_by_cached_key(|r| r.name.to_lowercase());
                send.send(Output::Devices(rows));
            });
        });
        let (layout, l) = mpsc::sync_channel(1);
        thread::spawn(move || unsafe {
            if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
                return;
            }
            let mut inspector = None;
            let mut last: Option<Space> = None;
            while l.recv().is_ok() {
                if inspector.is_none() {
                    inspector = Inspector::new().ok();
                }
                let space = inspector.as_ref().and_then(Inspector::measure);
                let mut stable = space.clone();
                if let (Some(old), Some(new)) = (&last, &mut stable)
                    && old.parent == new.parent
                    && old.bounds == new.bounds
                    && old.buttons != new.buttons
                {
                    new.buttons.extend_from_slice(&old.buttons);
                    new.buttons.sort_unstable();
                    new.buttons.dedup();
                    if Some(&*new) != space.as_ref() {
                        {
                            let _ = PostMessageW(
                                Some(HWND(sink.hwnd as _)),
                                WM_APP + 13,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                }
                if space.is_some() {
                    last = space;
                }
                sink.send(Output::Space(stable));
            }
            drop(inspector);
            CoUninitialize();
        });
        (
            Self {
                system,
                devices,
                layout,
                schedule: [None, None],
            },
            rx,
        )
    }
    pub fn configure(&mut self, s: &Settings, panel: bool, force: bool) {
        for (i, (on, seconds, tx)) in [
            (s.system, s.seconds, &self.system),
            (s.devices, s.battery_seconds, &self.devices),
        ]
        .into_iter()
        .enumerate()
        {
            let demand = if i == 0 && !panel {
                Demand::visible(s)
            } else {
                Demand::ALL
            };
            let next = (on || panel).then(|| Plan {
                period: Duration::from_secs(seconds),
                demand,
            });
            if force || next != self.schedule[i] {
                let _ = tx.send(next);
                self.schedule[i] = next;
            }
        }
    }
}
