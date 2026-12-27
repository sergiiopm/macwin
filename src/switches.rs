//! Switches of your own at the end of the menu of environments, to turn something on and
//! off without opening a terminal.
//!
//! They are listed in `%APPDATA%\macwin\switches.txt`, one per line. Without that file
//! there are none, and the menu does not change.
//!
//! ```text
//! Proxy | Local proxy | C:\tools\proxy.conf | enabled = yes | C:\tools\proxy.ps1
//! ```
//!
//! title of the section | name | file to look at | text that the file has when the switch
//! is on | PowerShell script, which is run with `on` or `off`.
//!
//! The script may take a second, so it runs in a thread and, meanwhile, the menu already
//! shows what was asked for.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug, PartialEq)]
pub struct Switch {
    pub section: String,
    pub name: String,
    file: PathBuf,
    mark: String,
    script: PathBuf,
}

/// What was asked for of the scripts that are still running.
static PENDING: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

/// The switches of the file, except those whose script is not there.
pub fn load() -> Vec<Switch> {
    let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
    let path = Path::new(&base).join("macwin").join("switches.txt");
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines().filter_map(Switch::parse).filter(|s| s.script.is_file()).collect()
}

impl Switch {
    fn parse(line: &str) -> Option<Switch> {
        let line = line.trim_start_matches('\u{FEFF}').trim();
        if line.starts_with('#') {
            return None;
        }
        let parts: Vec<&str> = line.split('|').map(str::trim).collect();
        let [section, name, file, mark, script] = parts[..] else {
            return None;
        };
        if [name, file, mark, script].contains(&"") {
            return None;
        }
        Some(Switch {
            section: section.into(),
            name: name.into(),
            file: file.into(),
            mark: mark.into(),
            script: script.into(),
        })
    }

    pub fn is_on(&self) -> bool {
        if let Some((_, on)) = PENDING.lock().unwrap().iter().find(|(script, _)| *script == self.script) {
            return *on;
        }
        std::fs::read_to_string(&self.file).is_ok_and(|text| text.contains(&self.mark))
    }

    /// Runs the script without blocking the bar.
    pub fn set(&self, on: bool) {
        let script = self.script.clone();
        let name = self.name.clone();
        PENDING.lock().unwrap().push((script.clone(), on));
        std::thread::spawn(move || {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let word = if on { "on" } else { "off" };
            let result = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
                .arg(&script)
                .arg(word)
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            crate::log::log(&match result {
                Ok(out) if out.status.success() => format!("switch {name} {word}"),
                Ok(out) => format!("switch {name} failed, {}", String::from_utf8_lossy(&out.stderr).trim()),
                Err(e) => format!("switch {name} could not run PowerShell, {e}"),
            });
            PENDING.lock().unwrap().retain(|(pending, _)| *pending != script);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_line() {
        let line = r"Proxy | Local proxy | C:\tools\proxy.conf | enabled = yes | C:\tools\proxy.ps1";
        let switch = Switch::parse(line).unwrap();
        assert_eq!(switch.section, "Proxy");
        assert_eq!(switch.name, "Local proxy");
        assert_eq!(switch.mark, "enabled = yes");
        assert_eq!(switch.script, Path::new(r"C:\tools\proxy.ps1"));
    }

    #[test]
    fn ignores_what_is_not_a_switch() {
        assert!(Switch::parse("# a comment | with | five | parts | here").is_none());
        assert!(Switch::parse("").is_none());
        assert!(Switch::parse("Proxy | Local proxy | file").is_none());
        assert!(Switch::parse(r"Proxy | Local proxy | file | | C:\tools\proxy.ps1").is_none());
    }
}
