use crate::Reading;
use hidapi::{DeviceInfo, HidApi, HidDevice};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::{SocketAddr, TcpStream},
    thread,
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket, client::IntoClientRequest};
type Level = (u8, bool);
fn ghub() -> Option<Vec<Reading>> {
    let addr = SocketAddr::from(([127, 0, 0, 1], 9010));
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_millis(100)).ok()?;
    let timeout = Some(Duration::from_secs(2));
    tcp.set_read_timeout(timeout).ok()?;
    tcp.set_write_timeout(timeout).ok()?;
    let mut req = "ws://127.0.0.1:9010".into_client_request().ok()?;
    req.headers_mut()
        .insert("Sec-WebSocket-Protocol", "json".parse().ok()?);
    req.headers_mut().insert("Origin", "file://".parse().ok()?);
    let (mut ws, _) = tungstenite::client(req, tcp).ok()?;
    fn get(ws: &mut WebSocket<TcpStream>, path: &str) -> Option<Value> {
        ws.send(Message::text(
            json!({"msgId":"bb","verb":"GET","path":path}).to_string(),
        ))
        .ok()?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            let msg = ws.read().ok()?;
            if !msg.is_text() {
                continue;
            }
            let v: Value = serde_json::from_str(msg.to_text().ok()?).ok()?;
            if v["path"] == path {
                return Some(v);
            }
        }
        None
    }
    let mut rows = vec![];
    for d in get(&mut ws, "/devices/list")?
        .pointer("/payload/deviceInfos")?
        .as_array()?
    {
        if d.pointer("/capabilities/hasBatteryStatus") != Some(&Value::Bool(true)) {
            continue;
        }
        let Some(id) = d["id"].as_str() else { continue };
        let Some(v) = get(&mut ws, &format!("/battery/{id}/state")) else {
            continue;
        };
        if v.pointer("/result/code").and_then(Value::as_str) != Some("SUCCESS") {
            continue;
        }
        let Some(p) = v
            .pointer("/payload/percentage")
            .and_then(Value::as_f64)
            .filter(|v| (0.0..=100.).contains(v))
        else {
            continue;
        };
        let name = d["extendedDisplayName"]
            .as_str()
            .or_else(|| d["displayName"].as_str())
            .unwrap_or("Logitech device");
        let mut reading = Reading::battery(
            format!("logi:{name}"),
            name.into(),
            p.round() as u8,
            v.pointer("/payload/charging")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        );
        reading.source = "G HUB";
        rows.push(reading);
    }
    Some(rows)
}
fn transfer(d: &HidDevice, req: &[u8], ms: u64, accept: impl Fn(&[u8]) -> bool) -> Option<Vec<u8>> {
    d.write(req).ok()?;
    let until = Instant::now() + Duration::from_millis(ms);
    let mut buf = [0u8; 512];
    while let Some(remaining) = until.checked_duration_since(Instant::now()) {
        let n = d
            .read_timeout(&mut buf, remaining.as_millis().max(1) as i32)
            .ok()?;
        if n == 0 {
            return None;
        }
        if accept(&buf[..n]) {
            return Some(buf[..n].to_vec());
        }
    }
    None
}
const STEEL: &[(u16, &str, &str, u16, u16, i32)] = &[
    (0x1260, "Arctis 7", "a7", 0xFF43, 0x0202, 5),
    (0x12AD, "Arctis 7 (2019)", "a7", 0xFF43, 0x0202, 5),
    (0x1252, "Arctis Pro (2019)", "a7", 0xFF43, 0x0202, 5),
    (0x12C2, "Arctis 9", "a9", 0, 0, 0),
    (0x2202, "Arctis Nova 7", "n7", 0xFFC0, 0x0001, 3),
    (0x22A1, "Arctis Nova 7", "n7", 0xFFC0, 0x0001, 3),
    (
        0x227E,
        "Arctis Nova 7 Wireless Gen 2",
        "n7",
        0xFFC0,
        0x0001,
        3,
    ),
    (0x2206, "Arctis Nova 7X", "n7", 0xFFC0, 0x0001, 3),
    (0x2258, "Arctis Nova 7X v2", "n7", 0xFFC0, 0x0001, 3),
    (0x229E, "Arctis Nova 7X v2", "n7", 0xFFC0, 0x0001, 3),
    (0x22AD, "Arctis Nova 7X v2", "n7", 0xFFC0, 0x0001, 3),
    (0x223A, "Arctis Nova 7 Diablo IV", "n7", 0xFFC0, 0x0001, 3),
    (0x22A9, "Arctis Nova 7 Diablo IV", "n7", 0xFFC0, 0x0001, 3),
    (0x227A, "Arctis Nova 7 WoW", "n7", 0xFFC0, 0x0001, 3),
    (0x22A4, "Arctis Nova 7X", "n7", 0xFFC0, 0x0001, 3),
    (0x22A5, "Arctis Nova 7X", "n7", 0xFFC0, 0x0001, 3),
    (0x220A, "Arctis Nova 7", "n7", 0xFFC0, 0x0001, 3),
    (0x22A7, "Arctis Nova 7", "n7", 0xFFC0, 0x0001, 3),
    (0x12E0, "Arctis Nova Pro Wireless", "np", 0, 0, 4),
    (0x12E5, "Arctis Nova Pro Wireless X", "np", 0, 0, 4),
];
fn steel(d: &HidDevice, pid: u16, proto: &str) -> Option<Level> {
    match proto {
        "a7" => {
            let r = transfer(d, &[6, 0x18], 800, |b| b.len() >= 3)?;
            (1..=100).contains(&r[2]).then_some((r[2], false))
        }
        "a9" => {
            let r = transfer(d, &[0, 0x20], 800, |b| b.len() >= 5)?;
            (r[4] != 255).then_some((
                ((i32::from(r[3]) - 100) * 100 / 54).clamp(0, 100) as u8,
                r[4] == 1,
            ))
        }
        "n7" => {
            let r = transfer(d, &[0, 0xb0], 800, |b| b.len() >= 4)?;
            let discrete = [0x2202, 0x2206, 0x220a, 0x223a, 0x227a, 0x22a4].contains(&pid);
            (r[3] != 0).then_some((
                if discrete {
                    r[2].saturating_mul(25)
                } else {
                    r[2]
                }
                .min(100),
                matches!(r[3], 1 | 2),
            ))
        }
        _ => {
            let r = transfer(d, &[6, 0xb0], 800, |b| b.len() >= 16)?;
            (r[15] != 1).then_some(((u16::from(r[6]) * 100 / 8).min(100) as u8, r[15] == 2))
        }
    }
}
fn hyperx(d: &HidDevice, pid: u16) -> Option<Level> {
    match pid {
        0x16c4 | 0x1723 => {
            let mut req = [0; 20];
            req[..3].copy_from_slice(&[0x21, 0xff, 5]);
            let r = transfer(d, &req, 1000, |b| b.len() >= 5)?;
            let v = f64::from(u16::from_be_bytes([r[3], r[4]]));
            if v > 0x100b as f64 {
                return None;
            }
            let p = if v <= 3648. {
                0.00125 * v
            } else if v > 3975. {
                100.
            } else {
                ((((0.00000002547505 * v) - 0.0003900299) * v + 2.238321) * v - 5706.256) * v
                    + 5452299.
            };
            Some((p.round().clamp(0., 100.) as u8, false))
        }
        0x098d => {
            let get = |cmd| transfer(d, &[0x21, 0xbb, cmd], 1000, |b| b.len() >= 4).map(|r| r[3]);
            if get(3)? == 1 || get(12)? == 1 {
                return None;
            }
            let v = get(11)?;
            (v <= 100).then_some((v, false))
        }
        _ => {
            let get = |cmd| {
                transfer(d, &[6, 0xff, 0xbb, cmd, 0], 1000, |b| {
                    b.len() >= 8 && b[..4] == [6, 0xff, 0xbb, cmd]
                })
            };
            let v = get(2)?[7];
            (v <= 100).then(|| (v, get(3).is_some_and(|r| r[4] == 1)))
        }
    }
}
fn mchose(d: &HidDevice) -> Option<Level> {
    let mut req = [0; 65];
    req[0] = 0x11;
    req[1] = 0xf9;
    req[2..21].fill(255);
    let mut prev = None;
    for _ in 0..6 {
        d.send_feature_report(&req).ok()?;
        thread::sleep(Duration::from_millis(90));
        let mut buf = [0; 65];
        buf[0] = 0x11;
        if d.get_feature_report(&mut buf).ok()? < 13 || !buf[1] != 6 {
            continue;
        }
        let mut p = [0u8; 11];
        for (p, b) in p.iter_mut().zip(&buf[2..13]) {
            *p = !*b;
        }
        if p[9] > 100 || p.iter().all(|b| *b == 0) {
            continue;
        }
        if prev.replace(p) == Some(p) {
            return Some((p[9], p[10] != 0));
        }
    }
    None
}
fn razer(d: &HidDevice, len: u16) -> Option<Level> {
    if len == 64 {
        let mut req = [0; 64];
        req[..9].copy_from_slice(&[255, 10, 0, 253, 4, 18, 241, 2, 5]);
        d.send_feature_report(&req).ok()?;
        for _ in 0..8 {
            thread::sleep(Duration::from_millis(100));
            let mut b = [0; 64];
            b[0] = 255;
            if d.get_feature_report(&mut b).ok()? > 14
                && b[2..9] == [5, 254, 18, 4, 31, 8, 5]
                && b[14] > 0
            {
                return Some((b[14].min(100), matches!(b[9], 5 | 6 | 8..=10)));
            }
        }
        return None;
    }
    let cmd = |tid, id| {
        let mut b = [0; 91];
        b[2] = tid;
        b[6] = 2;
        b[7] = 7;
        b[8] = id;
        b[89] = b[3..89].iter().fold(0, |a, b| a ^ b);
        d.send_feature_report(&b).ok()?;
        for i in 0..6 {
            thread::sleep(Duration::from_millis(if i == 0 { 40 } else { 100 }));
            let mut r = [0; 91];
            if d.get_feature_report(&mut r).ok()? < 11 {
                return None;
            }
            if r[1] == 1 {
                continue;
            }
            return (r[1] == 2 && r[7] == 7 && r[8] == id).then_some(r[10]);
        }
        None
    };
    for tid in [0x1f, 0x3f, 0xff, 0x9f] {
        if let Some(v) = cmd(tid, 0x80) {
            return (v != 0).then(|| {
                (
                    ((u16::from(v) * 100 + 127) / 255) as u8,
                    cmd(tid, 0x84) == Some(1),
                )
            });
        }
    }
    None
}
fn hidpp(
    d: &HidDevice,
    id: u8,
    default: &str,
    cached: &mut Option<LogitechFeature>,
) -> Option<Reading> {
    let request = |feat: u8, fun: u8, args: &[u8]| {
        let mut req = [0; 20];
        req[..4].copy_from_slice(&[0x11, id, feat, fun << 4 | 11]);
        req[4..4 + args.len()].copy_from_slice(args);
        let v = transfer(d, &req, 500, |r| {
            r.len() >= 7
                && r[1] == id
                && ((r[2] == feat && r[3] == req[3])
                    || (matches!(r[2], 0x8f | 0xff) && r[3] == feat))
        })?;
        (v.len() >= 20 && v[2] == feat).then_some(v)
    };
    let feature = |f: u16| request(0, 0, &f.to_be_bytes()).map(|r| r[4]);
    let (f, index, name) = if let Some(found) = cached.as_ref() {
        found.clone()
    } else {
        let name_feature = feature(5)?;
        let (f, index) = [0x1004, 0x1000, 0x1001]
            .into_iter()
            .find_map(|f| feature(f).filter(|i| *i > 0).map(|index| (f, index)))?;
        let mut name = vec![];
        if name_feature > 0
            && let Some(n) = request(name_feature, 0, &[])
        {
            let len = n[4] as usize;
            while name.len() < len {
                let Some(v) = request(name_feature, 1, &[name.len() as u8]) else {
                    break;
                };
                let chunk = &v[4..20];
                let used = chunk
                    .iter()
                    .position(|b| *b == 0)
                    .unwrap_or(16)
                    .min(len - name.len());
                if used == 0 {
                    break;
                }
                name.extend_from_slice(&chunk[..used]);
            }
        }
        let name = if name.is_empty() {
            default.into()
        } else {
            String::from_utf8_lossy(&name).into_owned()
        };

        *cached = Some((f, index, name.clone()));
        (f, index, name)
    };
    let v = request(index, u8::from(f == 0x1004), &[])?;
    let (p, charging) = if f == 0x1001 {
        let mv = f64::from(u16::from_be_bytes([v[4], v[5]]));
        let curve = [
            (3500., 1.),
            (3684., 5.),
            (3733., 10.),
            (3755., 20.),
            (3778., 30.),
            (3802., 40.),
            (3830., 50.),
            (3869., 60.),
            (3922., 70.),
            (3989., 80.),
            (4067., 90.),
            (4186., 100.),
        ];
        let p = curve
            .windows(2)
            .find(|w| mv <= w[1].0)
            .map(|w| w[0].1 + (mv - w[0].0) * (w[1].1 - w[0].1) / (w[1].0 - w[0].0))
            .unwrap_or(100.);
        (p.round().clamp(1., 100.) as u8, v[6] & 128 != 0)
    } else {
        (v[4], v[6] >= 1 && v[6] <= if f == 0x1004 { 3 } else { 4 })
    };
    if !(1..=100).contains(&p) {
        return None;
    }
    Some(Reading::battery(format!("logi:{name}"), name, p, charging))
}
type LogitechFeature = (u16, u8, String);
type Probe = (Instant, Option<LogitechFeature>);
#[derive(Default)]
pub struct Scanner {
    logitech: BTreeMap<(String, u8), Probe>,
}
impl Scanner {
    pub fn scan(&mut self) -> Vec<Reading> {
        let now = Instant::now();
        self.logitech
            .retain(|_, (t, _)| now.saturating_duration_since(*t) < Duration::from_secs(600));
        let hub = ghub();
        let have_hub = hub.is_some();
        let mut rows = hub.unwrap_or_default();
        let Ok(api) = HidApi::new() else { return rows };
        let mut groups = BTreeMap::<(u16, u16), Vec<&DeviceInfo>>::new();
        for d in api.device_list() {
            groups
                .entry((d.vendor_id(), d.product_id()))
                .or_default()
                .push(d);
        }
        for ((vid, pid), group) in groups {
            if [0x0463, 0x051d, 0x09ae, 0x0764].contains(&vid)
                || group.iter().any(|d| d.usage_page() == 0x84)
            {
                continue;
            }
            if vid == 0x046d && have_hub {
                continue;
            }
            let name = group
                .iter()
                .filter_map(|d| d.product_string())
                .find(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("USB {vid:04X}:{pid:04X}"));
            for d in group {
                let page = d.usage_page();
                let usage = d.usage();
                let iface = d.interface_number();
                let open = || d.open_device(&api).ok();
                if vid == 0x046d && matches!((page, usage), (0xff00, 2) | (0xff43, 0x0202)) {
                    if let Some(ch) = open() {
                        for id in [255, 1, 2, 3, 4, 5, 6] {
                            let slot = self
                                .logitech
                                .entry((d.path().to_string_lossy().into_owned(), id))
                                .or_insert((now, None));
                            if slot.1.is_none() && slot.0 > now {
                                continue;
                            }
                            if let Some(r) = hidpp(&ch, id, &name, &mut slot.1) {
                                slot.0 = now;
                                rows.push(r);
                            } else {
                                slot.0 = now + Duration::from_secs(300);
                                slot.1 = None;
                            }
                        }
                    }
                    continue;
                }
                let path = d.path().to_string_lossy();
                if !path.to_ascii_lowercase().contains("vid_") {
                    continue;
                }
                let Some(desc) = crate::hid::Descriptor::open(&path) else {
                    continue;
                };
                let feat = desc.caps.FeatureReportByteLength;
                let (key, level) = match vid {
                    0x1038 if STEEL.iter().any(|m| m.0 == pid) => {
                        let m = STEEL.iter().find(|m| m.0 == pid).unwrap();
                        if !((m.3 != 0 && (page, usage) == (m.3, m.4))
                            || (m.5 == iface && page >= 0xff00))
                        {
                            continue;
                        }
                        ("steelseries", open().and_then(|ch| steel(&ch, pid, m.2)))
                    }
                    0x0951 | 0x03f0
                        if matches!(
                            (vid, pid),
                            (0x0951, 0x16c4 | 0x1723) | (0x03f0, 0x098d | 0x0696 | 0x018b)
                        ) && page >= 0xff00 =>
                    {
                        ("hyperx", open().and_then(|ch| hyperx(&ch, pid)))
                    }
                    0x3837 | 0x5253
                        if (page, usage) == (0xff01, 1)
                            && feat >= 21
                            && (vid == 0x3837
                                && ![0x1012, 0x1014, 0x1018, 0x4030, 0x4031, 0x4032, 0x4033]
                                    .contains(&pid)
                                || vid == 0x5253 && matches!(pid, 0x1020 | 0x1011)) =>
                    {
                        ("mchose", open().and_then(|ch| mchose(&ch)))
                    }
                    0x373b | 0x3554
                        if (page, usage) == (0xff02, 2)
                            && (vid == 0x373b
                                || matches!(pid, 0xf58a | 0xf58c | 0xf58e | 0xf58f)) =>
                    {
                        (
                            "atk",
                            open().and_then(|ch| {
                                let mut req = [0; 17];
                                req[0] = 8;
                                req[1] = 4;
                                req[16] = 0x49;
                                let b = transfer(&ch, &req, 500, |b| {
                                    b.len() >= 10 && b[..2] == [8, 4]
                                })?;
                                (b[6] <= 100 && (b[6] != 0 || b[8] != 0 || b[9] != 0))
                                    .then_some((b[6], b[7] == 1))
                            }),
                        )
                    }
                    0x1532
                        if feat == 91
                            || (page == 0xff00
                                && feat == 64
                                && desc.caps.InputReportByteLength == 64
                                && desc.caps.OutputReportByteLength == 64) =>
                    {
                        ("razer", open().and_then(|ch| razer(&ch, feat)))
                    }
                    _ => ("hid", desc.battery()),
                };
                if let Some((p, c)) = level {
                    let key = if key == "hid" {
                        format!("hid:{vid:04X}:{pid:04X}")
                    } else {
                        format!("{key}:{pid:04X}")
                    };
                    rows.push(Reading::battery(key, name.clone(), p, c));
                    break;
                }
            }
        }
        rows
    }
}
