//! Glasspier was called WinDock until 0.1.7. What that version left is taken over once: the
//! settings, how it starts with Windows, and its Start menu shortcut. Each part is moved only while
//! the new one is not there yet, and whatever fails stays as it was.
//!
//! (The window classes `WinDock.*` and the mutex keep their name: nobody sees them, and each
//! version finds the other one running.)

use std::path::Path;
use std::{fs, io};

use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, REG_VALUE_TYPE, RRF_RT_ANY,
};

/// Copy the settings of WinDock in `old` to `new`, for the program `exe`. True if it was done now.
/// `new` is there with everything in it or not at all.
pub fn settings(old: &Path, new: &Path, exe: &str) -> io::Result<bool> {
    if new.exists() || !old.exists() {
        return Ok(false);
    }
    let part = new.with_extension("new");
    let _ = fs::remove_dir_all(&part);
    let all = copy_folder(old, &part).and_then(|_| {
        let config = part.join("config.toml");
        match fs::read_to_string(&config).ok().and_then(|t| toml::from_str::<toml::Value>(&t).ok()) {
            Some(mut v) => {
                update_paths(&mut v, &old.to_string_lossy(), &new.to_string_lossy(), exe);
                fs::write(&config, toml::to_string_pretty(&v).map_err(io::Error::other)?)
            }
            None => Ok(()), // (none, or with a mistake: `config::load` tells the user)
        }
    });
    let done = all.and_then(|_| fs::rename(&part, new));
    if done.is_err() {
        let _ = fs::remove_dir_all(&part);
    }
    done.map(|_| true)
}

fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for f in fs::read_dir(from)? {
        let (f, to) = (f?, |n| to.join(n));
        if f.file_type()?.is_dir() {
            copy_folder(&f.path(), &to(f.file_name()))?;
        } else if f.path().extension().is_none_or(|e| e != "log") {
            fs::copy(f.path(), to(f.file_name()))?;
        }
    }
    Ok(())
}

/// Pinned things that are in the folder of the settings, or are WinDock itself.
fn update_paths(v: &mut toml::Value, old: &str, new: &str, exe: &str) {
    match v {
        toml::Value::String(s) => {
            let inside = s.get(..old.len()).is_some_and(|p| p.to_lowercase() == old.to_lowercase());
            if inside && s[old.len()..].starts_with('\\') {
                *s = format!("{new}{}", &s[old.len()..]);
            } else if let Some((folder, name)) = s.rsplit_once('\\') {
                match name.to_lowercase().as_str() {
                    "windock.exe" => *s = exe.into(),
                    "windock.lnk" => *s = format!("{folder}\\Glasspier.lnk"),
                    _ => {}
                }
            }
        }
        toml::Value::Array(a) => a.iter_mut().for_each(|v| update_paths(v, old, new, exe)),
        toml::Value::Table(t) => t.iter_mut().for_each(|(_, v)| update_paths(v, old, new, exe)),
        _ => {}
    }
}

const OLD: PCWSTR = w!("WinDock");
const NEW: PCWSTR = w!("Glasspier");

/// The value `WinDock` in the registry key that lists what starts with Windows, and whether the
/// Task Manager has it switched off (`approved`), become ours.
pub fn run_value(run: PCWSTR, approved: PCWSTR, exe: &str) -> bool {
    if read(run, OLD).is_none() {
        return false;
    }
    let ours: Vec<u8> = format!("\"{exe}\"").encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    if !write(run, REG_SZ, &ours) {
        return false;
    }
    if let Some((kind, bytes)) = read(approved, OLD) {
        write(approved, kind, &bytes);
    }
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, approved, OLD);
        RegDeleteKeyValueW(HKEY_CURRENT_USER, run, OLD).is_ok()
    }
}

fn read(key: PCWSTR, name: PCWSTR) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
    let (mut kind, mut n) = (REG_VALUE_TYPE::default(), 2048u32);
    let mut b = vec![0u8; n as usize];
    unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_ANY, Some(&mut kind), Some(b.as_mut_ptr() as *mut _), Some(&mut n)).ok().ok()? };
    b.truncate(n as usize);
    Some((kind, b))
}

fn write(key: PCWSTR, kind: REG_VALUE_TYPE, bytes: &[u8]) -> bool {
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key, NEW, kind.0, Some(bytes.as_ptr() as *const _), bytes.len() as u32).is_ok() }
}

/// The task that starts us as administrator: `create` ours, then `delete` WinDock's. Only an
/// administrator can delete it; until then it finds no program to start. True if ours is there.
pub fn task(old: bool, new: bool, elevated: bool, create: impl FnOnce() -> bool, delete: impl FnOnce() -> bool) -> bool {
    if !old {
        return new;
    }
    let ours = new || create();
    if ours && elevated {
        delete();
    }
    ours
}

/// The Start menu shortcut.
pub fn shortcut(old: &Path, new: &Path, create: impl FnOnce(&Path) -> bool) -> bool {
    old.exists() && (new.exists() || create(new)) && fs::remove_file(old).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::PathBuf;
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{RegDeleteTreeW, REG_BINARY};

    /// A folder of its own for a test, gone at its end.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("glasspier-moved-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(p.join("WinDock").join("Pins")).unwrap();
            Folder(p)
        }
        fn old(&self) -> PathBuf {
            self.0.join("WinDock")
        }
        fn new_(&self) -> PathBuf {
            self.0.join("Glasspier")
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const EXE: &str = r"C:\Apps\glasspier.exe";

    #[test]
    fn the_settings_come_along_once() {
        let f = Folder::new("once");
        let (old, new) = (f.old(), f.new_());
        let pin = old.join("Pins").join("Chrome – Nam.lnk");
        fs::write(&pin, "link").unwrap();
        // (as a path may be written by hand: in another case)
        let config = format!(
            "language = \"vi\"\npinned = [{:?}, {:?}, {:?}, {:?}]\n",
            pin.to_string_lossy().to_uppercase(),
            r"D:\x\WinDock.exe",
            r"C:\Menu\WinDock.lnk",
            r"C:\Other\app.exe",
        );
        fs::write(old.join("config.toml"), &config).unwrap();
        fs::write(old.join("window_state.toml"), "a = 1").unwrap();
        fs::write(old.join("taskbar_state.txt"), "2").unwrap();
        fs::write(old.join("windock.log"), "old").unwrap();

        assert!(settings(&old, &new, EXE).unwrap());
        let v: toml::Value = toml::from_str(&fs::read_to_string(new.join("config.toml")).unwrap()).unwrap();
        assert_eq!(v["language"].as_str(), Some("vi"));
        let pins: Vec<&str> = v["pinned"].as_array().unwrap().iter().map(|p| p.as_str().unwrap()).collect();
        assert!(Path::new(pins[0]).exists() && pins[0].starts_with(&*new.to_string_lossy()), "{}", pins[0]);
        assert_eq!(pins[1..], [EXE, r"C:\Menu\Glasspier.lnk", r"C:\Other\app.exe"]);
        assert_eq!(fs::read_to_string(new.join("window_state.toml")).unwrap(), "a = 1");
        assert_eq!(fs::read_to_string(new.join("taskbar_state.txt")).unwrap(), "2");
        assert!(!new.join("windock.log").exists());
        assert_eq!(fs::read_to_string(old.join("config.toml")).unwrap(), config, "the old version still has its own");

        // what is changed from then on is not replaced again
        fs::write(new.join("config.toml"), "language = \"en\"").unwrap();
        assert!(!settings(&old, &new, EXE).unwrap());
        assert_eq!(fs::read_to_string(new.join("config.toml")).unwrap(), "language = \"en\"");
    }

    #[test]
    fn settings_with_a_mistake_come_along_as_they_are() {
        let f = Folder::new("mistake");
        fs::write(f.old().join("config.toml"), "pinned = [").unwrap();
        assert!(settings(&f.old(), &f.new_(), EXE).unwrap());
        assert_eq!(fs::read_to_string(f.new_().join("config.toml")).unwrap(), "pinned = [");
    }

    #[test]
    fn a_file_that_cannot_be_read_leaves_nothing_half_done() {
        let f = Folder::new("locked");
        fs::write(f.old().join("config.toml"), "language = \"vi\"").unwrap();
        fs::write(f.old().join("window_state.toml"), "a = 1").unwrap();
        let lock = fs::OpenOptions::new().read(true).share_mode(0).open(f.old().join("window_state.toml")).unwrap();
        assert!(settings(&f.old(), &f.new_(), EXE).is_err());
        assert!(!f.new_().exists(), "it would pass for done");
        drop(lock);
        assert!(settings(&f.old(), &f.new_(), EXE).unwrap(), "and the next start does it");
        assert!(f.new_().join("window_state.toml").exists());
        assert_eq!(fs::read_dir(&f.0).unwrap().count(), 2, "nothing else is left there");
    }

    #[test]
    fn who_never_had_windock_gets_no_folder() {
        let f = Folder::new("none");
        fs::remove_dir_all(f.old()).unwrap();
        assert!(!settings(&f.old(), &f.new_(), EXE).unwrap());
        assert!(!f.new_().exists());
    }

    fn write(key: &HSTRING, name: PCWSTR, kind: REG_VALUE_TYPE, bytes: &[u8]) {
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key, name, kind.0, Some(bytes.as_ptr() as *const _), bytes.len() as u32).ok().unwrap() }
    }

    fn read(key: &HSTRING, name: PCWSTR) -> Option<Vec<u8>> {
        let (mut b, mut n) = (vec![0u8; 600], 600u32);
        unsafe { RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_ANY, None, Some(b.as_mut_ptr() as *mut _), Some(&mut n)).ok().ok()? };
        b.truncate(n as usize);
        Some(b)
    }

    #[test]
    fn it_still_starts_with_windows() {
        let root = format!("Software\\GlasspierTest{}", std::process::id());
        let (run, approved) = (HSTRING::from(format!("{root}\\Run")), HSTRING::from(format!("{root}\\Approved")));
        let go = || run_value(PCWSTR(run.as_ptr()), PCWSTR(approved.as_ptr()), EXE);
        let wide = |s: &str| s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        assert!(!go(), "nothing to take over");
        write(&run, w!("WinDock"), REG_SZ, &wide("\"C:\\old\\windock.exe\""));
        // switched off in the Task Manager: it stays off
        write(&approved, w!("WinDock"), REG_BINARY, &[3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(go());
        let now = (read(&run, w!("Glasspier")), read(&approved, w!("Glasspier")), read(&run, w!("WinDock")), read(&approved, w!("WinDock")));
        assert!(!go(), "once");
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(&root));
        }
        assert_eq!(now, (Some(wide(&format!("\"{EXE}\""))), Some(vec![3, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]), None, None));
    }

    #[test]
    fn the_old_task_goes_only_when_the_new_one_is_there() {
        // (old, new, administrator, creating works) -> (created, deleted, result)
        let run = |old, new, admin, works| {
            let (c, d) = (Cell::new(false), Cell::new(false));
            let r = task(old, new, admin, || { c.set(true); works }, || { d.set(true); true });
            (c.get(), d.get(), r)
        };
        assert_eq!(run(true, false, true, true), (true, true, true));
        assert_eq!(run(true, false, true, false), (true, false, false), "keep what starts us");
        assert_eq!(run(true, false, false, true), (true, false, true), "the next start deletes it");
        assert_eq!(run(true, true, true, true), (false, true, true));
        assert_eq!(run(true, true, false, true), (false, false, true));
        assert_eq!(run(false, false, true, true), (false, false, false));
    }

    #[test]
    fn the_shortcut_gets_the_new_name() {
        let f = Folder::new("link");
        let (old, new) = (f.0.join("WinDock.lnk"), f.0.join("Glasspier.lnk"));
        assert!(!shortcut(&old, &new, |_| panic!("the user has none")));
        fs::write(&old, "").unwrap();
        assert!(!shortcut(&old, &new, |_| false));
        assert!(old.exists(), "it could not be made");
        assert!(shortcut(&old, &new, |p| fs::write(p, "").is_ok()));
        assert!(new.exists() && !old.exists());
    }
}
