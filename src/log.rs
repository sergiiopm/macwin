//! Minimal diagnostic log in %TEMP%\macwin.log (only rare events, full screen and so
//! on). It starts again by itself, so that it does not grow for ever.

use std::io::Write;

pub fn log(msg: &str) {
    let path = std::env::temp_dir().join("macwin.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(f, "{now} {msg}");
    }
}
