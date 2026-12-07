use std::io::Write;
use std::{
    collections::{BTreeSet, HashMap},
    fs, io,
    path::PathBuf,
};
use windows::{
    Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW},
    core::HSTRING,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub system: bool,
    pub devices: bool,
    pub sys_left: bool,
    pub bt_left: bool,
    pub seconds: u64,
    pub battery_seconds: u64,
    pub font: i32,
    pub offset: i32,
    pub percent: bool,
    pub auto_update: bool,
    pub admin: bool,
    pub hidden: BTreeSet<String>,
    pub names: HashMap<String, String>,
    pub kinds: HashMap<String, String>,
    lines: Vec<String>,
}
impl Settings {
    pub fn path() -> PathBuf {
        PathBuf::from(std::env::var_os("APPDATA").expect("Windows roaming profile"))
            .join("TaskbarWidget")
            .join("settings.txt")
    }
    pub fn load() -> Self {
        Self::parse(fs::read_to_string(Self::path()).ok().as_deref())
    }
    pub(crate) fn parse(text: Option<&str>) -> Self {
        let mut s = Self {
            system: true,
            devices: true,
            sys_left: text.is_none(),
            bt_left: false,
            seconds: 2,
            battery_seconds: 60,
            font: 12,
            offset: 0,
            percent: true,
            auto_update: true,
            admin: false,
            hidden: BTreeSet::new(),
            names: HashMap::new(),
            kinds: HashMap::new(),
            lines: vec![],
        };
        if text.is_none() {
            s.hidden
                .extend(["sys:disk", "sys:ssd", "sys:gpuclk", "sys:memclk"].map(String::from));
        }
        for line in text.unwrap_or("").trim_start_matches('\u{feff}').lines() {
            let mut fields = line.split('\t');
            let Some((k, v)) = fields.next().zip(fields.next()) else {
                continue;
            };
            let on = v == "1";
            match k {
                "sysshow" => s.system = on,
                "btshow" => s.devices = on,
                "sysleft" => s.sys_left = on,
                "btleft" => s.bt_left = on,
                "percent" => s.percent = on,
                "update" => s.auto_update = on,
                "admin" => s.admin = on,
                "sysinterval" => s.seconds = v.parse::<u64>().unwrap_or(2).clamp(1, 60),
                "interval" => {
                    s.battery_seconds = v.parse::<u64>().unwrap_or(60).clamp(10, i32::MAX as u64)
                }
                "font" => s.font = v.parse::<f32>().unwrap_or(12.).round().clamp(8., 72.) as i32,
                "offset" => s.offset = v.parse::<i32>().unwrap_or(0),
                "hide" => {
                    s.hidden.insert(v.into());
                }
                "kind" | "name" => {
                    if let Some(value) = fields.next() {
                        if k == "kind" {
                            s.kinds.insert(v.into(), value.into());
                        } else {
                            s.names.insert(v.into(), value.into());
                        }
                    }
                }
                _ => s.lines.push(line.to_owned()),
            }
        }
        s
    }
    pub fn save(&self) -> io::Result<()> {
        let mut lines = self.lines.clone();
        for (key, on) in [
            ("sysshow", self.system),
            ("btshow", self.devices),
            ("sysleft", self.sys_left),
            ("btleft", self.bt_left),
            ("percent", self.percent),
            ("admin", self.admin),
            ("update", self.auto_update),
        ] {
            lines.push(format!("{key}\t{}", on as u8));
        }
        for (k, v) in [
            ("sysinterval", self.seconds),
            ("interval", self.battery_seconds),
            ("font", self.font as u64),
        ] {
            lines.push(format!("{k}\t{v}"));
        }
        lines.push(format!("offset\t{}", self.offset));
        lines.extend(self.hidden.iter().map(|k| format!("hide\t{k}")));
        for (key, map) in [("kind", &self.kinds), ("name", &self.names)] {
            let mut pairs: Vec<_> = map.iter().collect();
            pairs.sort_unstable_by_key(|(k, _)| *k);
            for (id, v) in pairs {
                if !id.contains(['\r', '\n', '\t']) && !v.contains(['\r', '\n', '\t']) {
                    lines.push(format!("{key}\t{id}\t{v}"));
                }
            }
        }
        let path = Self::path();
        fs::create_dir_all(path.parent().unwrap())?;
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        tmp.write_all((lines.join("\r\n") + "\r\n").as_bytes())?;
        tmp.as_file().sync_all()?;
        let temp = tmp.into_temp_path();
        unsafe {
            MoveFileExW(
                &HSTRING::from(temp.as_os_str()),
                &HSTRING::from(path.as_os_str()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        }
        .map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_run_and_old_settings() {
        assert!(Settings::parse(None).sys_left);
        let s = Settings::parse(Some(
            "\u{feff}sysshow\t0\nsysinterval\t0\nhide\tsys:net\nname\tx\tMouse\nadmin\t1\n",
        ));
        assert!(!s.system && !s.sys_left && s.seconds == 1);
        assert_eq!(s.names["x"], "Mouse");
        assert_eq!(s.hidden.len(), 1);
        assert!(s.admin);
    }
}
