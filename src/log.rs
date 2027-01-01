//! A small journal, `%APPDATA%\Glasspier\glasspier.log`: when Glasspier started, why it ended, monitors
//! coming and going, panics. Glasspier has no console and ends without a crash report when it quits
//! by itself: without this file nobody can tell why it went away. No window titles, file names or
//! app names ever go in it.

use std::io::Write;
use std::path::{Path, PathBuf};

use windows::Win32::System::SystemInformation::GetLocalTime;

/// The older half is dropped when the file grows past this.
const MAX_BYTES: usize = 64 * 1024;

fn path() -> PathBuf {
    crate::config::dir().join("glasspier.log")
}

/// The newer half of `text`, from the start of a line.
fn newer_half(text: &str) -> &str {
    let mut mid = text.len() / 2;
    while !text.is_char_boundary(mid) {
        mid += 1;
    }
    match text[mid..].find('\n') {
        Some(i) => &text[mid + i + 1..],
        None => "",
    }
}

fn append(path: &Path, line: &str) -> std::io::Result<()> {
    if std::fs::metadata(path).map(|m| m.len() as usize > MAX_BYTES).unwrap_or(false) {
        let bytes = std::fs::read(path)?;
        std::fs::write(path, newer_half(&String::from_utf8_lossy(&bytes)))?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(format!("{line}\r\n").as_bytes())
}

pub fn write(what: &str) {
    if cfg!(test) {
        return; // tests must not write in the user's journal
    }
    let t = unsafe { GetLocalTime() };
    let _ = std::fs::create_dir_all(crate::config::dir());
    let _ = append(
        &path(),
        &format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02} [{}] {}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, std::process::id(), what
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_journal_keeps_its_newer_half_in_whole_lines() {
        assert_eq!(newer_half("one\ntwo\nthree\nfour\n"), "four\n");
        assert_eq!(newer_half("ổổổổ\nổ\n"), "ổ\n");
        assert_eq!(newer_half(""), "");
    }

    #[test]
    fn the_journal_never_grows_past_its_limit() {
        let p = std::env::temp_dir().join(format!("glasspier-log-test-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&p);
        for i in 0..3000 {
            append(&p, &format!("line {i} {}", "x".repeat(60))).unwrap();
        }
        let text = std::fs::read_to_string(&p).unwrap();
        let _ = std::fs::remove_file(&p);
        assert!(text.len() <= MAX_BYTES + 100, "{}", text.len());
        assert!(text.ends_with(&format!("line 2999 {}\r\n", "x".repeat(60))));
        assert!(text.starts_with("line "));
    }
}
