use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::RECT,
        System::Com::*,
        UI::{Accessibility::*, HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::{Result, w},
};
#[derive(Clone, Debug, PartialEq)]
pub struct Space {
    pub parent: isize,
    pub bounds: RECT,
    pub tray: i32,
    pub dpi: u32,
    pub buttons: Vec<(i32, i32)>,
}

impl Space {
    fn frame() -> Option<Self> {
        unsafe {
            let tb = FindWindowW(w!("Shell_TrayWnd"), None).ok()?;
            let mut bounds = RECT::default();
            GetWindowRect(tb, &mut bounds).ok()?;
            let width = bounds.right - bounds.left;
            if width <= bounds.bottom - bounds.top {
                return None;
            }
            let dpi = GetDpiForWindow(tb).max(96);
            let tray = FindWindowExW(Some(tb), None, w!("TrayNotifyWnd"), None)
                .ok()
                .and_then(|h| {
                    let mut r = RECT::default();
                    GetWindowRect(h, &mut r).ok()?;
                    Some(r.left - bounds.left)
                })
                .unwrap_or(width - 300 * dpi as i32 / 96)
                .clamp(0, width);
            Some(Self {
                parent: tb.0 as _,
                bounds,
                tray,
                dpi,
                buttons: Vec::new(),
            })
        }
    }

    // A cheap Win32 check between full UI Automation scans. Buttons may
    // change independently, so shell events and a periodic full scan remain.
    pub fn frame_unchanged(&self) -> bool {
        Self::frame().is_some_and(|next| {
            next.parent == self.parent
                && next.bounds == self.bounds
                && next.tray == self.tray
                && next.dpi == self.dpi
        })
    }
}

pub fn tray_overflow_open() -> bool {
    [
        w!("TopLevelWindowForOverflowXamlIsland"),
        w!("NotifyIconOverflowWindow"),
    ]
    .into_iter()
    .any(|class| unsafe { FindWindowW(class, None).is_ok_and(|h| IsWindowVisible(h).as_bool()) })
}

#[derive(Default)]
pub struct StableSpace {
    current: Option<Space>,
    pending: Option<(Space, Instant)>,
}
impl StableSpace {
    pub const SETTLE: Duration = Duration::from_millis(500);

    pub fn needs_confirmation(&self) -> bool {
        self.pending.is_some()
    }

    pub fn observe(
        &mut self,
        sample: Option<Space>,
        overflow: bool,
        now: Instant,
    ) -> Option<Space> {
        let Some(next) = sample else {
            self.pending = None;
            return if overflow { self.current.clone() } else { None };
        };
        let same_taskbar = self.current.as_ref().is_some_and(|old| {
            old.parent == next.parent && old.bounds == next.bounds && old.dpi == next.dpi
        });
        if same_taskbar && self.current.as_ref() != Some(&next) {
            if overflow {
                self.pending = None;
                return self.current.clone();
            }
            match &self.pending {
                Some((previous, since)) if previous == &next => {
                    if now.duration_since(*since) < Self::SETTLE {
                        return self.current.clone();
                    }
                }
                _ => {
                    self.pending = Some((next, now));
                    return self.current.clone();
                }
            }
        }
        self.pending = None;
        self.current = Some(next);
        self.current.clone()
    }
}

pub struct Inspector {
    automation: IUIAutomation,
    filter: IUIAutomationCondition,
    cache: IUIAutomationCacheRequest,
}
impl Inspector {
    pub fn new() -> Result<Self> {
        unsafe {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let types = [
                UIA_ButtonControlTypeId,
                UIA_ListItemControlTypeId,
                UIA_CheckBoxControlTypeId,
                UIA_RadioButtonControlTypeId,
                UIA_SplitButtonControlTypeId,
                UIA_MenuItemControlTypeId,
                UIA_TabItemControlTypeId,
                UIA_EditControlTypeId,
                UIA_HyperlinkControlTypeId,
            ];
            let conditions = types
                .into_iter()
                .map(|id| {
                    automation
                        .CreatePropertyCondition(UIA_ControlTypePropertyId, &id.0.into())
                        .map(Some)
                })
                .collect::<Result<Vec<_>>>()?;
            let filter = automation.CreateOrConditionFromNativeArray(&conditions)?;
            let cache = automation.CreateCacheRequest()?;
            cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
            cache.AddProperty(UIA_IsOffscreenPropertyId)?;
            cache.SetAutomationElementMode(AutomationElementMode_None)?;
            Ok(Self {
                automation,
                filter,
                cache,
            })
        }
    }
    pub fn measure(&self) -> Option<Space> {
        unsafe {
            let mut space = Space::frame()?;
            let tb = windows::Win32::Foundation::HWND(space.parent as _);
            let bounds = space.bounds;
            let tray = space.tray;
            let root = self.automation.ElementFromHandle(tb).ok()?;
            let elements = root
                .FindAllBuildCache(TreeScope_Descendants, &self.filter, &self.cache)
                .ok()?;
            let mut buttons = vec![];
            for i in 0..elements.Length().ok()? {
                let element = elements.GetElement(i).ok()?;
                if element.CachedIsOffscreen().ok()?.as_bool() {
                    continue;
                }
                let r = element.CachedBoundingRectangle().ok()?;
                if r.bottom > bounds.top
                    && r.top < bounds.bottom
                    && r.right > r.left
                    && r.right > bounds.left
                    && r.left < bounds.left + tray
                {
                    buttons.push((r.left - bounds.left, r.right - bounds.left));
                }
            }
            if buttons.is_empty() {
                return None;
            }
            buttons.sort_unstable();
            buttons.dedup();
            space.buttons = buttons;
            Some(space)
        }
    }
}
pub fn shell_menu_open() -> bool {
    use windows::{
        Win32::{Foundation::CloseHandle, System::Threading::*},
        core::PWSTR,
    };
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut name = [0u16; 512];
        let mut n = name.len() as u32;
        let ok =
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(name.as_mut_ptr()), &mut n)
                .is_ok();
        let _ = CloseHandle(h);
        ok && String::from_utf16_lossy(&name[..n as usize])
            .rsplit('\\')
            .next()
            .is_some_and(|file| {
                [
                    "StartMenuExperienceHost.exe",
                    "SearchHost.exe",
                    "SearchApp.exe",
                    "SearchUI.exe",
                ]
                .iter()
                .any(|s| file.eq_ignore_ascii_case(s))
            })
    }
}
pub fn slots(buttons: &[(i32, i32)], tray: i32, gap: i32) -> Vec<(i32, i32)> {
    let mut slots = vec![];
    let mut x = 0;
    for &(a, b) in buttons {
        let end = (a - gap).min(tray);
        if x < end {
            slots.push((x, end));
        }
        x = x.max(b.saturating_add(gap));
    }
    if x < tray {
        slots.push((x, tray));
    }
    slots
}
/// Widths are cumulative, including separators. Consume only the visible prefix.
pub fn place(
    slots: &mut Vec<(i32, i32)>,
    widths: &[i32],
    left: bool,
    offset: i32,
    tray: i32,
    gap: i32,
) -> Option<(i32, usize)> {
    for order in 0..slots.len() {
        let i = if left { order } else { slots.len() - 1 - order };
        let (a, b) = slots[i];
        let (start, end) = if left {
            (a.max(offset), b)
        } else {
            (a, b.min(tray - offset))
        };
        if end <= start {
            continue;
        }
        let n = widths.partition_point(|&w| w <= end - start);
        if n == 0 {
            continue;
        }
        let w = widths[n - 1];
        let x = if left { start } else { end - w };
        slots.remove(i);
        let mut j = i;
        if a < x - gap {
            slots.insert(j, (a, x - gap));
            j += 1;
        }
        if x + w + gap < b {
            slots.insert(j, (x + w + gap, b));
        }
        return Some((x, n));
    }
    None
}

pub fn fit(
    space: &Space,
    widths: [&[i32]; 2],
    left: [bool; 2],
    offset: i32,
    gap: i32,
) -> [Option<(i32, usize)>; 2] {
    let free = slots(&space.buttons, space.tray, gap);
    let first = if left[1] && !widths[1].is_empty() {
        1
    } else {
        0
    };
    let second = 1 - first;
    let mut probe = free.clone();
    let anchor = place(
        &mut probe,
        widths[first],
        left[first],
        offset,
        space.tray,
        gap,
    );
    let Some((_, max_count)) = anchor else {
        let mut result = [None, None];
        result[second] = place(
            &mut free.clone(),
            widths[second],
            left[second],
            offset,
            space.tray,
            gap,
        );
        return result;
    };
    // A left-anchored device keeps its slot when the system text changes.
    let min = if first == 1 && left[first] {
        max_count
    } else {
        0
    };
    let mut best = [None, None];
    let mut score = None;
    for n in (min..=max_count).rev() {
        let mut slots = free.clone();
        let a = place(
            &mut slots,
            &widths[first][..n],
            left[first],
            offset,
            space.tray,
            gap,
        );
        if let Some((x, _)) = a
            && left[first] == left[second]
        {
            if left[first] {
                for slot in &mut slots {
                    slot.0 = slot.0.max(x + widths[first][n - 1] + gap);
                }
            } else {
                for slot in &mut slots {
                    slot.1 = slot.1.min(x - gap);
                }
            }
        }
        let b = place(
            &mut slots,
            widths[second],
            left[second],
            offset,
            space.tray,
            gap,
        );
        let count = n + b.map_or(0, |(_, n)| n);
        let distance = |group: usize, p: Option<(i32, usize)>| {
            p.map_or(0, |(x, n)| {
                let ideal = if left[group] {
                    offset
                } else {
                    space.tray - offset - widths[group][n - 1]
                };
                i64::from(x).abs_diff(ideal as i64) as i64
            })
        };
        let rank = (
            count,
            usize::from(a.is_some()) + usize::from(b.is_some()),
            -(distance(first, a) + distance(second, b)),
        );
        if score.is_none_or(|old| rank > old) {
            score = Some(rank);
            best[first] = a;
            best[second] = b;
        }
    }
    best
}
#[cfg(test)]
mod tests {
    use super::*;

    fn measured(tray: i32) -> Space {
        Space {
            parent: 1,
            bounds: RECT {
                left: 0,
                top: 1000,
                right: 1400,
                bottom: 1048,
            },
            tray,
            dpi: 96,
            buttons: vec![(400, 680)],
        }
    }

    #[test]
    fn opening_and_closing_overflow_keeps_the_right_aligned_battery_in_place() {
        let base = measured(1200);
        let mut transient = measured(1160);
        transient.buttons.push((1000, 1050));
        let mut stable = StableSpace::default();
        let start = Instant::now();
        for (ms, sample, open) in [
            (0, Some(&base), false),
            (100, Some(&transient), false), // Opening animation before the popup is visible.
            (650, Some(&transient), true),
            (2000, None, true),
            (3000, Some(&transient), true),
            (3100, Some(&transient), false),
            (3600, Some(&base), false),
        ] {
            let space = stable
                .observe(sample.cloned(), open, start + Duration::from_millis(ms))
                .unwrap();
            assert_eq!(
                fit(&space, [&[], &[100]], [true, false], 0, 6)[1],
                Some((1100, 1))
            );
        }
        assert!(!stable.needs_confirmation());
    }

    #[test]
    fn confirms_persistent_geometry_and_accepts_a_new_taskbar_immediately() {
        let mut stable = StableSpace::default();
        let start = Instant::now();
        let base = measured(1200);
        let next = measured(1120);
        for (ms, sample, expected, pending) in [
            (0, base.clone(), &base, false),
            (10, measured(1180), &base, true),
            (200, next.clone(), &base, true),
            (510, next.clone(), &base, true),
            (700, next.clone(), &next, false),
        ] {
            assert_eq!(
                stable
                    .observe(Some(sample), false, start + Duration::from_millis(ms))
                    .as_ref(),
                Some(expected)
            );
            assert_eq!(stable.needs_confirmation(), pending);
        }
        let recreated = Space { parent: 2, ..base };
        assert_eq!(
            stable.observe(
                Some(recreated.clone()),
                true,
                start + Duration::from_secs(1)
            ),
            Some(recreated)
        );
        assert_eq!(
            stable.observe(None, false, start + Duration::from_secs(2)),
            None
        );
    }

    #[test]
    fn two_clusters_share_space_without_covering_buttons() {
        let mut space = Space {
            parent: 1,
            bounds: RECT::default(),
            dpi: 96,
            tray: 800,
            buttons: vec![],
        };
        let widths = [40, 90, 140, 220];
        for start in (0..=800).step_by(37) {
            space.buttons = vec![(start, (start + 147).min(800))];
            for flags in [[true, true], [false, false], [true, false], [false, true]] {
                let fit = fit(&space, [&widths, &widths], flags, 3, 6);
                for (x, n) in fit.into_iter().flatten() {
                    assert!(x >= 0 && x + widths[n - 1] <= 800);
                    assert!(x + widths[n - 1] <= start - 6 || x >= space.buttons[0].1 + 6);
                }
                if let [Some((a, i)), Some((b, j))] = fit {
                    assert!(a + widths[i - 1] + 6 <= b || b + widths[j - 1] + 6 <= a);
                }
            }
        }
    }
    #[test]
    fn progressive_fit() {
        let mut s = slots(&[(206, 644)], 800, 6);
        assert_eq!(
            place(&mut s, &[100, 200, 300], true, 0, 800, 6),
            Some((0, 2))
        );
        assert_eq!(
            place(&mut s, &[70, 150, 230], false, 0, 800, 6),
            Some((650, 2))
        );
    }
}
