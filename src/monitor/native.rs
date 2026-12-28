use super::Engine;
use std::{collections::HashMap, time::Instant};
use windows::{
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA, ERROR_NOT_ENOUGH_MEMORY, HANDLE},
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        System::Performance::*,
    },
    core::{GUID, PCWSTR},
};

// A successful first sample establishes a baseline. Only an actual API failure
// should start a PDH query, even for counters that need two samples.
type Sample<T> = Result<Option<T>, ()>;

#[derive(Default)]
pub(super) struct Network {
    last: Option<Instant>,
    totals: HashMap<u64, (u64, u64)>,
}
impl Network {
    pub fn sample(&mut self) -> Sample<(f64, f64)> {
        let mut table = std::ptr::null_mut();
        unsafe {
            GetIfTable2(&mut table).ok().map_err(|_| ())?;
            let rows =
                std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
            // Ignore filter interfaces that mirror the underlying adapter.
            // On a VM the only active interface may itself be virtual.
            let active = rows.iter().filter(|r| {
                r.OperStatus == IfOperStatusUp
                    && !matches!(r.Type, IF_TYPE_SOFTWARE_LOOPBACK | IF_TYPE_TUNNEL)
                    && r.InterfaceAndOperStatusFlags._bitfield & 2 == 0
            });
            let physical = active
                .clone()
                .any(|r| r.InterfaceAndOperStatusFlags._bitfield & 1 != 0);
            let totals = active
                .filter(|r| !physical || r.InterfaceAndOperStatusFlags._bitfield & 1 != 0)
                .map(|r| (r.InterfaceLuid.Value, (r.InOctets, r.OutOctets)))
                .collect();
            FreeMibTable(table.cast());
            Ok(self.update(Instant::now(), totals))
        }
    }
    fn update(&mut self, now: Instant, totals: HashMap<u64, (u64, u64)>) -> Option<(f64, f64)> {
        let last = self.last.replace(now);
        let old = std::mem::replace(&mut self.totals, totals);
        let seconds = now.duration_since(last?).as_secs_f64();
        let (mut rx, mut tx) = (0., 0.);
        for (id, &(a, b)) in &self.totals {
            if let Some(&(prev_a, prev_b)) = old.get(id) {
                rx += a.saturating_sub(prev_a) as f64;
                tx += b.saturating_sub(prev_b) as f64;
            }
        }
        (seconds > 0.).then(|| (rx / seconds, tx / seconds))
    }
}

// The Windows V2 providers expose the same counters as PDH without loading
// the PDH query machinery. Counterset GUID + counter ID are locale independent.
const GPU_TIME: (GUID, u32) = (GUID::from_u128(0x978c167d_4764_4d9c_9824_14747351dc81), 1);
const DEDICATED_BYTES: (GUID, u32) = (GUID::from_u128(0xbe2139c7_ab81_424d_b107_d87f7c9322ac), 2);
const ZONE_KELVIN: (GUID, u32) = (GUID::from_u128(0x52bc5412_dac2_449c_8bc2_96443888fe6b), 0);

#[repr(C)]
struct Request {
    id: PERF_COUNTER_IDENTIFIER,
    name: [u16; 4],
}
#[derive(Default)]
pub(super) struct Query {
    handle: HANDLE,
    buffer: Vec<u64>,
}
impl Drop for Query {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                PerfCloseQueryHandle(self.handle);
            }
        }
    }
}
impl Query {
    fn open(&mut self, (guid, id): (GUID, u32)) -> Option<()> {
        let mut req = Request {
            id: PERF_COUNTER_IDENTIFIER {
                CounterSetGuid: guid,
                Size: size_of::<Request>() as u32,
                CounterId: id,
                InstanceId: u32::MAX,
                ..Default::default()
            },
            name: [b'*' as u16, 0, 0, 0],
        };
        unsafe {
            let mut handle = HANDLE::default();
            if PerfOpenQueryHandle(PCWSTR::null(), &mut handle) != 0 {
                return None;
            }
            let status =
                PerfAddCounters(handle, (&raw mut req).cast(), size_of::<Request>() as u32);
            if status != 0 || req.id.Status != 0 {
                PerfCloseQueryHandle(handle);
                return None;
            }
            self.handle = handle;
        }
        Some(())
    }
    fn read(&mut self, counter: (GUID, u32), visit: impl FnMut(&[u16], u32, u64)) -> Option<()> {
        if self.handle.is_invalid() {
            self.open(counter)?;
        }
        for _ in 0..3 {
            let mut size = 0;
            let capacity = (self.buffer.len() * 8) as u32;
            let ptr = (!self.buffer.is_empty()).then(|| self.buffer.as_mut_ptr().cast());
            let status = unsafe { PerfQueryCounterData(self.handle, ptr, capacity, &mut size) };
            if status == 0 && size <= capacity {
                // Storage is aligned for the data header and fully initialized.
                let bytes = unsafe {
                    std::slice::from_raw_parts(self.buffer.as_ptr().cast::<u8>(), size as usize)
                };
                return instances(bytes, visit);
            }
            if ![
                ERROR_NOT_ENOUGH_MEMORY.0,
                ERROR_MORE_DATA.0,
                ERROR_INSUFFICIENT_BUFFER.0,
            ]
            .contains(&status)
                || size <= capacity
                || size > 16 * 1024 * 1024
            {
                break;
            }
            self.buffer.resize((size as usize).div_ceil(8), 0);
        }
        None
    }
    pub fn thermal(&mut self) -> Option<f64> {
        let mut temp: Option<f64> = None;
        self.read(ZONE_KELVIN, |_, _, kelvin| {
            let celsius = kelvin as f64 - 273.15;
            if (0.0..150.0).contains(&celsius) {
                temp = Some(temp.unwrap_or(celsius).max(celsius));
            }
        })?;
        temp
    }
}

// Only one multi-instance, single-counter block is requested per handle.
// Validate every provider-controlled length before slicing the next record.
fn instances(bytes: &[u8], mut visit: impl FnMut(&[u16], u32, u64)) -> Option<()> {
    fn field(b: &[u8], offset: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(
            b.get(offset..offset + 4)?.try_into().ok()?,
        ))
    }
    let total = field(bytes, 0)? as usize;
    if field(bytes, 4)? != 1 {
        return None;
    }
    let counter = bytes.get(size_of::<PERF_DATA_HEADER>()..total)?;
    if field(counter, 0)? != 0 || field(counter, 4)? != PERF_MULTIPLE_INSTANCES.0 as u32 {
        return None;
    }
    let multi = counter.get(size_of::<PERF_COUNTER_HEADER>()..field(counter, 8)? as usize)?;
    let count = field(multi, 4)?;
    let mut rows = multi.get(size_of::<PERF_MULTI_INSTANCES>()..field(multi, 0)? as usize)?;
    if count == 0 {
        return None;
    }
    for _ in 0..count {
        let (instance, tail) = rows.split_at_checked(field(rows, 0)? as usize)?;
        let id = field(instance, 4)?;
        let name = instance.get(size_of::<PERF_INSTANCE_HEADER>()..)?;
        // Any u16 bit pattern is valid. Reject odd byte counts and misalignment.
        let (before, units, after) = unsafe { name.align_to::<u16>() };
        if !before.is_empty() || !after.is_empty() {
            return None;
        }
        let end = units.iter().position(|&v| v == 0)?;
        let (data, next) = tail.split_at_checked(field(tail, 4)? as usize)?;
        let value = match field(data, 0)? {
            4 => field(data, 8)? as u64,
            8 => u64::from_ne_bytes(data.get(8..16)?.try_into().ok()?),
            _ => return None,
        };
        visit(&units[..end], id, value);
        rows = next;
    }
    Some(())
}

#[derive(Default)]
pub(super) struct Graphics {
    usage: Query,
    previous: HashMap<(Engine, u32), u64>,
    timestamp: Option<Instant>,
    memory_query: Query,
    pub memory: HashMap<String, u64>,
}
impl Graphics {
    pub fn usage(&mut self, out: &mut HashMap<Engine, f64>) -> bool {
        let now = Instant::now();
        let elapsed = self.timestamp.map(|t| now.duration_since(t).as_secs_f64());
        let mut current = HashMap::with_capacity(self.previous.len());
        let ok = self.usage.read(GPU_TIME, |name, id, ticks| {
            if let Some(engine) = Engine::parse(name) {
                let key = (engine, id);
                current.insert(key, ticks);
                // Difference each process independently. Exited processes must
                // not subtract their cumulative time from a still busy engine.
                if let Some(&old) = self.previous.get(&key)
                    && let Some(delta) = ticks.checked_sub(old)
                    && let Some(seconds) = elapsed.filter(|s| *s > 0.)
                {
                    *out.entry(engine).or_default() += delta as f64 / (seconds * 100_000.);
                }
            }
        });
        if ok.is_none() || current.is_empty() {
            out.clear();
            return false;
        }
        self.timestamp = Some(now);
        self.previous = current;
        true
    }
    pub fn vram(&mut self) -> bool {
        self.memory.clear();
        self.memory_query
            .read(DEDICATED_BYTES, |name, _, bytes| {
                let mut id = String::from_utf16_lossy(name).to_ascii_lowercase();
                if let Some(pos) = id.find("_phys_") {
                    id.truncate(pos);
                }
                let total = self.memory.entry(id).or_default();
                *total = total.saturating_add(bytes);
            })
            .is_some()
            && !self.memory.is_empty()
    }
    pub fn hide_vram(&mut self) {
        self.memory_query = Default::default();
        self.memory.clear();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn network_uses_per_interface_deltas_and_excludes_new_and_reset_totals() {
        let mut n = Network::default();
        let t = Instant::now();
        assert_eq!(
            n.update(
                t,
                HashMap::from([(1, (300, 100)), (2, (500, 700)), (3, (900, 200))])
            ),
            None
        );
        assert_eq!(
            n.update(
                t + std::time::Duration::from_secs(2),
                HashMap::from([(1, (500, 200)), (2, (10, 0)), (4, (9000, 9000))])
            ),
            Some((100., 50.))
        );
    }

    #[test]
    fn reads_single_and_double_word_counters_and_rejects_truncation() {
        let mut b = [0u64; 13];
        let data = unsafe { std::slice::from_raw_parts_mut(b.as_mut_ptr().cast::<u8>(), 104) };
        for (i, v) in [
            (0, 104u32),
            (4, 1),
            (52, 4),
            (56, 56),
            (64, 40),
            (68, 1),
            (72, 16),
            (76, 5),
            (80, 65),
            (88, 8),
            (92, 16),
            (96, 293),
            (100, 1),
        ] {
            data[i..i + 4].copy_from_slice(&v.to_ne_bytes());
        }
        for (size, expected) in [(4u8, 293u64), (8, 293 + (1u64 << 32))] {
            data[88] = size;
            let mut seen = None;
            assert_eq!(
                instances(data, |name, id, v| {
                    assert_eq!(name, &[65]);
                    seen = Some((id, v));
                }),
                Some(())
            );
            assert_eq!(seen, Some((5, expected)));
        }
        for n in 0..data.len() {
            assert_eq!(instances(&data[..n], |_, _, _| panic!()), None);
        }
    }
    #[test]
    fn invalid_provider_lengths_never_escape_the_buffer() {
        let mut b = [0u8; 96];
        for (i, v) in [
            (0, 96u32),
            (4, 1),
            (52, 4),
            (56, 48),
            (64, 32),
            (68, 1),
            (72, 16),
            (88, 8),
            (92, 16),
        ] {
            b[i..i + 4].copy_from_slice(&v.to_ne_bytes());
        }
        assert_eq!(instances(&b, |_, _, _| panic!()), None);
        b[72..76].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert_eq!(instances(&b, |_, _, _| panic!()), None);
    }
}
