use crate::{
    Reading,
    layout::{Inspector, Space, StableSpace, tray_overflow_open},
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
fn poll(rx: Receiver<Schedule>, mut sample: impl FnMut(Schedule)) {
    let Ok(mut schedule) = rx.recv() else {
        return;
    };
    loop {
        sample(schedule);
        if let Some(plan) = schedule {
            match rx.recv_timeout(plan.period) {
                Ok(next) => schedule = next,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else if let Ok(next) = rx.recv() {
            schedule = next;
        } else {
            break;
        }
        while let Ok(next) = rx.try_recv() {
            schedule = next;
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
                let Some(plan) = plan else {
                    // Closing Overview with the system strip disabled does not
                    // trigger another sample. Release the providers before waiting.
                    monitor = None;
                    diagnostic_gpu = None;
                    return;
                };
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
                let Some(plan) = plan else {
                    return;
                };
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
            let mut stable = StableSpace::default();
            while l.recv().is_ok() {
                if inspector.is_none() {
                    inspector = Inspector::new().ok();
                }
                let was_open = tray_overflow_open();
                let sample = inspector.as_ref().and_then(Inspector::measure);
                let space =
                    stable.observe(sample, was_open || tray_overflow_open(), Instant::now());
                if stable.needs_confirmation() {
                    let _ = PostMessageW(
                        Some(HWND(sink.hwnd as _)),
                        WM_APP + 13,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                sink.send(Output::Space(space));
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
    pub fn configure(&mut self, s: &Settings, panel: bool, force: bool, locked: bool) {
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
            let next = (!locked && (on || panel)).then(|| Plan {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_a_running_poller_releases_providers_before_waiting() {
        let (tx, rx) = mpsc::channel();
        let (events, observed) = mpsc::channel();
        let worker = thread::spawn(move || poll(rx, |s| events.send(s).unwrap()));
        let plan = Some(Plan {
            period: Duration::from_secs(60),
            demand: Demand::ALL,
        });
        for next in [plan, None, plan] {
            tx.send(next).unwrap();
            assert!(observed.recv_timeout(Duration::from_secs(3)).unwrap() == next);
        }
        drop(tx);
        worker.join().unwrap();
    }

    #[test]
    fn locked_session_stops_both_pollers_and_unlock_restores_intervals() {
        let settings = Settings::parse(None);
        let (system, sys) = mpsc::channel();
        let (devices, bt) = mpsc::channel();
        let mut workers = Workers {
            system,
            devices,
            layout: mpsc::sync_channel(1).0,
            schedule: [None, None],
        };
        workers.configure(&settings, true, false, false);
        assert_eq!(sys.try_recv().unwrap().unwrap().demand, Demand::ALL);
        assert!(bt.try_recv().unwrap().is_some());
        workers.configure(&settings, true, false, true);
        assert!(sys.try_recv().unwrap().is_none());
        assert!(bt.try_recv().unwrap().is_none());
        workers.configure(&settings, false, false, false);
        let plan = sys.try_recv().unwrap().unwrap();
        assert_eq!(plan.period, Duration::from_secs(2));
        assert_eq!(plan.demand, Demand::visible(&settings));
        assert_eq!(
            bt.try_recv().unwrap().unwrap().period,
            Duration::from_secs(60)
        );
        workers.configure(&settings, false, false, false);
        assert!(sys.try_recv().is_err());
        assert!(bt.try_recv().is_err());
    }
}
