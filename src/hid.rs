use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::{
    Win32::{Devices::HumanInterfaceDevice::*, Foundation::HANDLE, Storage::FileSystem::*},
    core::HSTRING,
};
struct Preparsed(PHIDP_PREPARSED_DATA);
impl Drop for Preparsed {
    fn drop(&mut self) {
        unsafe {
            HidD_FreePreparsedData(self.0);
        }
    }
}
pub struct Descriptor {
    device: OwnedHandle,
    pre: Preparsed,
    pub caps: HIDP_CAPS,
}
impl Descriptor {
    pub fn open(path: &str) -> Option<Self> {
        unsafe {
            let h = CreateFileW(
                &HSTRING::from(path),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
            .ok()?;
            let device = OwnedHandle::from_raw_handle(h.0);
            let mut data = PHIDP_PREPARSED_DATA::default();
            if !HidD_GetPreparsedData(h, &mut data) {
                return None;
            }
            let pre = Preparsed(data);
            let mut caps = HIDP_CAPS::default();
            HidP_GetCaps(data, &mut caps).ok().ok()?;
            Some(Self { device, pre, caps })
        }
    }
    pub fn battery(&self) -> Option<(u8, bool)> {
        unsafe {
            let mut pct = None;
            let mut charging = false;
            for (ty, mut count, len) in [
                (
                    HidP_Feature,
                    self.caps.NumberFeatureValueCaps,
                    self.caps.FeatureReportByteLength,
                ),
                (
                    HidP_Input,
                    self.caps.NumberInputValueCaps,
                    self.caps.InputReportByteLength,
                ),
            ] {
                if count == 0 || len == 0 {
                    continue;
                }
                let mut caps = vec![HIDP_VALUE_CAPS::default(); count as usize];
                if HidP_GetValueCaps(ty, caps.as_mut_ptr(), &mut count, self.pre.0).is_err() {
                    continue;
                }
                for cap in caps.iter().take(count as usize) {
                    if cap.UsagePage == 0x84 {
                        return None;
                    }
                    let (a, b) = if cap.IsRange {
                        (cap.Anonymous.Range.UsageMin, cap.Anonymous.Range.UsageMax)
                    } else {
                        (cap.Anonymous.NotRange.Usage, cap.Anonymous.NotRange.Usage)
                    };
                    for (page, usage) in [
                        (6, 0x20),
                        (0x85, 0x65),
                        (0x85, 0x66),
                        (0x85, 0x44),
                        (0x85, 0x45),
                    ] {
                        if cap.UsagePage != page || !(a..=b).contains(&usage) {
                            continue;
                        }
                        let mut buf = vec![0; len as usize];
                        buf[0] = cap.ReportID;
                        let h = HANDLE(self.device.as_raw_handle());
                        let ok = if ty == HidP_Feature {
                            HidD_GetFeature(h, buf.as_mut_ptr().cast(), len as u32)
                        } else {
                            HidD_GetInputReport(h, buf.as_mut_ptr().cast(), len as u32)
                        };
                        if !ok {
                            continue;
                        }
                        let mut v = 0;
                        if HidP_GetUsageValue(
                            ty,
                            page,
                            Some(cap.LinkCollection),
                            usage,
                            &mut v,
                            self.pre.0,
                            &buf,
                        )
                        .is_err()
                        {
                            continue;
                        }
                        if page == 0x85 && matches!(usage, 0x44 | 0x45) {
                            if v != 0 {
                                charging = usage == 0x44
                            }
                        } else {
                            let (lo, hi) = if cap.LogicalMax > cap.LogicalMin {
                                (cap.LogicalMin, cap.LogicalMax)
                            } else {
                                (0, 100)
                            };
                            pct = Some(
                                ((i64::from(v) - i64::from(lo)) * 100
                                    / (i64::from(hi) - i64::from(lo)))
                                .clamp(0, 100) as u8,
                            );
                        }
                    }
                }
            }
            let pct = pct?;
            // Some firmware exposes Charging and Discharging as buttons rather
            // than numeric values. Read only collections that declare them.
            for (ty, mut count, len) in [
                (
                    HidP_Feature,
                    self.caps.NumberFeatureButtonCaps,
                    self.caps.FeatureReportByteLength,
                ),
                (
                    HidP_Input,
                    self.caps.NumberInputButtonCaps,
                    self.caps.InputReportByteLength,
                ),
            ] {
                if count == 0 || len == 0 {
                    continue;
                }
                let mut caps = vec![HIDP_BUTTON_CAPS::default(); count.into()];
                if HidP_GetButtonCaps(ty, caps.as_mut_ptr(), &mut count, self.pre.0).is_err() {
                    continue;
                }
                for cap in caps
                    .iter()
                    .take(count.into())
                    .filter(|c| c.UsagePage == 0x85)
                {
                    let (a, b) = if cap.IsRange {
                        (cap.Anonymous.Range.UsageMin, cap.Anonymous.Range.UsageMax)
                    } else {
                        (cap.Anonymous.NotRange.Usage, cap.Anonymous.NotRange.Usage)
                    };
                    if a > 0x45 || b < 0x44 {
                        continue;
                    }
                    let h = HANDLE(self.device.as_raw_handle());
                    let mut report = vec![0; len.into()];
                    report[0] = cap.ReportID;
                    let ok = if ty == HidP_Feature {
                        HidD_GetFeature(h, report.as_mut_ptr().cast(), len.into())
                    } else {
                        HidD_GetInputReport(h, report.as_mut_ptr().cast(), len.into())
                    };
                    if !ok {
                        continue;
                    }
                    let mut usages = [0u16; 128];
                    let mut used = usages.len() as u32;
                    if HidP_GetUsages(
                        ty,
                        0x85,
                        Some(cap.LinkCollection),
                        usages.as_mut_ptr(),
                        &mut used,
                        self.pre.0,
                        &mut report,
                    )
                    .is_ok()
                    {
                        let active = &usages[..(used as usize).min(usages.len())];
                        if active.contains(&0x44) {
                            charging = true
                        } else if active.contains(&0x45) {
                            charging = false
                        }
                    }
                }
            }
            Some((pct, charging))
        }
    }
}
