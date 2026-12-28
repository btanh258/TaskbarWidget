use windows::{
    Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS},
        System::{
            Performance::*,
            Registry::{HKEY_PERFORMANCE_DATA, RegCloseKey, RegQueryValueExW},
        },
    },
    core::w,
};

// PhysicalDisk is a V1 provider. Request only that object instead of
// loading PDH's counter name catalog when Overview first becomes visible.
#[derive(Default)]
pub(super) struct Disk {
    buffer: Vec<u8>,
    previous: Option<(u64, u64)>,
}

impl Drop for Disk {
    fn drop(&mut self) {
        if !self.buffer.is_empty() {
            unsafe {
                let _ = RegCloseKey(HKEY_PERFORMANCE_DATA);
            }
        }
    }
}

impl Disk {
    pub fn sample(&mut self) -> Result<Option<f64>, ()> {
        let Some(now) = self.read() else {
            self.previous = None;
            return Err(());
        };
        Ok(self.previous.replace(now).and_then(|old| busy(old, now)))
    }

    fn read(&mut self) -> Option<(u64, u64)> {
        if self.buffer.is_empty() {
            self.buffer.resize(8192, 0);
        }
        loop {
            let mut n = self.buffer.len() as u32;
            let status = unsafe {
                RegQueryValueExW(
                    HKEY_PERFORMANCE_DATA,
                    w!("234"),
                    None,
                    None,
                    Some(self.buffer.as_mut_ptr()),
                    Some(&mut n),
                )
            };
            match status {
                ERROR_SUCCESS => return parse(self.buffer.get(..n as usize)?),
                // For this pseudo-key the returned byte count is undefined on overflow.
                ERROR_MORE_DATA if self.buffer.len() < 1024 * 1024 => {
                    self.buffer.resize(self.buffer.len() * 2, 0)
                }
                _ => return None,
            }
        }
    }
}

fn busy((old_idle, old_time): (u64, u64), (idle, time): (u64, u64)) -> Option<f64> {
    let elapsed = time.checked_sub(old_time)?;
    let idle = idle.checked_sub(old_idle)?;
    (elapsed > 0).then(|| (100. - 100. * idle as f64 / elapsed as f64).clamp(0., 100.))
}

fn parse(data: &[u8]) -> Option<(u64, u64)> {
    // Read only fixed integer fields, then validate the lengths and offsets
    // of variable-sized records before advancing to the next one.
    macro_rules! field {
        ($bytes:expr,$ty:ty,$name:ident) => {{
            let start = std::mem::offset_of!($ty, $name);
            u32::from_le_bytes($bytes.get(start..start + 4)?.try_into().ok()?) as usize
        }};
    }
    fn take<'a>(data: &mut &'a [u8], min: usize) -> Option<&'a [u8]> {
        let n = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
        if n < min {
            return None;
        }
        let (chunk, next) = data.split_at_checked(n)?;
        *data = next;
        Some(chunk)
    }
    fn value(block: &[u8], at: usize) -> Option<u64> {
        Some(u64::from_le_bytes(
            block.get(at..)?.get(..8)?.try_into().ok()?,
        ))
    }

    if !data.starts_with(b"P\0E\0R\0F\0") {
        return None;
    }
    let mut objects = data.get(
        field!(data, PERF_DATA_BLOCK, HeaderLength)..field!(data, PERF_DATA_BLOCK, TotalByteLength),
    )?;
    for _ in 0..field!(data, PERF_DATA_BLOCK, NumObjectTypes) {
        let obj = take(&mut objects, size_of::<PERF_OBJECT_TYPE>())?;
        // The disk provider can return LogicalDisk alongside PhysicalDisk.
        if field!(obj, PERF_OBJECT_TYPE, ObjectNameTitleIndex) != 234 {
            continue;
        }
        let (definitions, mut instances) =
            obj.split_at_checked(field!(obj, PERF_OBJECT_TYPE, DefinitionLength))?;
        let mut defs = definitions.get(field!(obj, PERF_OBJECT_TYPE, HeaderLength)..)?;
        let (mut idle, mut timestamp) = (None, None);
        for _ in 0..field!(obj, PERF_OBJECT_TYPE, NumCounters) {
            let d = take(&mut defs, size_of::<PERF_COUNTER_DEFINITION>())?;
            if field!(d, PERF_COUNTER_DEFINITION, CounterNameTitleIndex) != 1482
                || field!(d, PERF_COUNTER_DEFINITION, CounterSize) != 8
            {
                continue;
            }
            let offset = field!(d, PERF_COUNTER_DEFINITION, CounterOffset);
            match field!(d, PERF_COUNTER_DEFINITION, CounterType) {
                0x20570500 => idle = Some(offset), // PERF_PRECISION_100NS_TIMER
                0x40030500 => timestamp = Some(offset), // PERF_PRECISION_TIMESTAMP
                _ => {}
            }
        }
        for _ in 0..field!(obj, PERF_OBJECT_TYPE, NumInstances) {
            let inst = take(&mut instances, size_of::<PERF_INSTANCE_DEFINITION>())?;
            let name = inst
                .get(field!(inst, PERF_INSTANCE_DEFINITION, NameOffset)..)?
                .get(..field!(inst, PERF_INSTANCE_DEFINITION, NameLength))?;
            let block = take(&mut instances, 4)?;
            if name == b"_\0T\0o\0t\0a\0l\0\0\0" {
                return Some((value(block, idle?)?, value(block, timestamp?)?));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_rate_uses_elapsed_time_and_ignores_resets() {
        assert_eq!(busy((30, 50), (105, 150)), Some(25.));
        assert_eq!(busy((30, 50), (150, 150)), Some(0.));
        assert_eq!(busy((30, 50), (30, 50)), None);
        assert_eq!(busy((30, 50), (10, 150)), None);
        assert_eq!(busy((30, 50), (90, 40)), None);
    }

    #[test]
    fn physical_disk_uses_declared_offsets_and_rejects_truncated_blocks() {
        let mut data = [0u8; 296];
        data[..8].copy_from_slice(b"P\0E\0R\0F\0");
        // One 64-byte object with two 40-byte counter definitions,
        // a 40-byte instance name and a 24-byte counter block.
        for (at, value) in [
            (20, 296u32),
            (24, 88),
            (28, 1),
            (88, 208),
            (92, 144),
            (96, 64),
            (100, 234),
            (120, 2),
            (128, 1),
            (152, 40),
            (156, 1482),
            (180, 0x20570500),
            (184, 8),
            (188, 16),
            (192, 40),
            (196, 1482),
            (220, 0x40030500),
            (224, 8),
            (228, 8),
            (232, 40),
            (248, 24),
            (252, 14),
            (272, 24),
        ] {
            data[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        data[256..270].copy_from_slice(b"_\0T\0o\0t\0a\0l\0\0\0");
        data[280..288].copy_from_slice(&1000u64.to_le_bytes());
        data[288..].copy_from_slice(&700u64.to_le_bytes());
        assert_eq!(parse(&data), Some((700, 1000)));
        for len in 0..data.len() {
            assert_eq!(parse(&data[..len]), None);
        }
        for at in [24, 88, 92, 96, 152, 188, 192, 228, 232, 248, 252, 272] {
            let mut bad = data;
            bad[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
            assert_eq!(parse(&bad), None);
        }
    }
}
