use crate::Reading;
use std::collections::{BTreeMap, HashMap};
use windows::{
    Win32::{
        Devices::{DeviceAndDriverInstallation::*, Properties::DEVPROPTYPE},
        Foundation::*,
    },
    core::{GUID, PCWSTR, Result},
};
const fn key(g: u128, pid: u32) -> DEVPROPKEY {
    DEVPROPKEY {
        fmtid: GUID::from_u128(g),
        pid,
    }
}
const BATTERY: DEVPROPKEY = key(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5, 2);
const FLAGS: DEVPROPKEY = key(0x2bd67d8b_8beb_48d5_87e0_6cda3428040a, 3);
const CONNECTED: DEVPROPKEY = key(0x83da6326_97a6_4088_9453_a1923f573b29, 15);
const CONTAINER: DEVPROPKEY = key(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c, 2);
const FRIENDLY: DEVPROPKEY = key(0xa45c254e_df1c_4efd_8020_67d146a850e0, 14);
const NAME: DEVPROPKEY = key(0xb725f130_47ef_101a_a5f1_02608c9eebac, 10);
struct Devices(HDEVINFO);
impl Drop for Devices {
    fn drop(&mut self) {
        unsafe {
            let _ = SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}
impl Devices {
    fn prop<'a>(
        &self,
        node: &SP_DEVINFO_DATA,
        key: &DEVPROPKEY,
        buf: &'a mut [u8],
    ) -> Option<&'a [u8]> {
        let mut len = 0;
        unsafe {
            SetupDiGetDevicePropertyW(
                self.0,
                node,
                key,
                &mut DEVPROPTYPE::default(),
                Some(buf),
                Some(&mut len),
                0,
            )
        }
        .ok()?;
        buf.get(..len as usize)
    }
}
pub fn scan() -> Result<Vec<Reading>> {
    let list = Devices(unsafe {
        SetupDiGetClassDevsW(None, PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_ALLCLASSES)
    }?);
    let mut node = SP_DEVINFO_DATA {
        cbSize: size_of::<SP_DEVINFO_DATA>() as _,
        ..Default::default()
    };
    let mut buf = [0; 1024];
    let mut links = HashMap::new();
    let mut candidates = vec![];
    for i in 0.. {
        if let Err(e) = unsafe { SetupDiEnumDeviceInfo(list.0, i, &mut node) } {
            if e.code() == ERROR_NO_MORE_ITEMS.to_hresult() {
                break;
            }
            return Err(e);
        }
        let link = list
            .prop(&node, &FLAGS, &mut buf)
            .and_then(|b| b.try_into().ok())
            .map(|b| u32::from_le_bytes(b) & 0x01000020 != 0);
        let pct = list
            .prop(&node, &BATTERY, &mut buf)
            .and_then(|b| b.first().copied())
            .filter(|p| *p <= 100);
        if link.is_none() && pct.is_none() {
            continue;
        }
        let id = list
            .prop(&node, &CONTAINER, &mut buf)
            .and_then(|b| <[u8; 16]>::try_from(b).ok())
            .map(|b| {
                format!(
                    "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                    u32::from_le_bytes(b[..4].try_into().unwrap()),
                    u16::from_le_bytes([b[4], b[5]]),
                    u16::from_le_bytes([b[6], b[7]]),
                    b[8],
                    b[9],
                    b[10],
                    b[11],
                    b[12],
                    b[13],
                    b[14],
                    b[15]
                )
            });
        if let (Some(id), Some(up)) = (&id, link) {
            *links.entry(id.clone()).or_insert(false) |= up;
        }
        let Some(pct) = pct else { continue };
        let on = link.unwrap_or_else(|| list.prop(&node, &CONNECTED, &mut buf) != Some(&[0][..]));
        let name = [FRIENDLY, NAME]
            .into_iter()
            .find_map(|key| {
                let b = list.prop(&node, &key, &mut buf)?;
                let chars = b
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|p| u16::from_le_bytes([p[0], p[1]]))
                    .take_while(|c| *c != 0)
                    .collect::<Vec<_>>();
                let s = String::from_utf16_lossy(&chars);
                (!s.trim().is_empty()).then_some(s)
            })
            .unwrap_or_else(|| "Bluetooth device".into());
        candidates.push((id, name, pct, on));
    }
    let mut result = BTreeMap::<String, Reading>::new();
    for (id, name, pct, on) in candidates {
        if !id
            .as_ref()
            .and_then(|id| links.get(id))
            .copied()
            .unwrap_or(on)
        {
            continue;
        }
        let key = format!("win:{}", id.as_deref().unwrap_or(&name));
        let row = Reading::battery(key.clone(), name, pct, false);
        if result
            .get(&key)
            .is_none_or(|old| old.name.len() > row.name.len())
        {
            result.insert(key, row);
        }
    }
    Ok(result.into_values().collect())
}
