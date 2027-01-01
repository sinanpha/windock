//! Windows' notifications for the macOS-style panel. They stay in memory while the panel is open
//! and are never written anywhere.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::HSTRING;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus as Access};
use windows::UI::Notifications::{NotificationKinds, UserNotification};

use crate::i18n::tr;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Notice {
    pub id: u32,
    pub app: String,
    /// The app's AppUserModelID.
    pub app_id: String,
    pub title: String,
    pub body: String,
    /// Unix seconds.
    pub when: i64,
}

/// None: Windows does not let Glasspier read them.
pub type List = Option<Vec<Notice>>;

/// How long a removed one stays hidden though Windows still lists it.
const GONE: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Shown {
    /// None: not read yet.
    list: Option<List>,
    /// Removed here, since when: a list that was being read meanwhile still has them.
    gone: Vec<(u32, Instant)>,
}

impl Shown {
    /// Take over what Windows lists. True if that is something new.
    fn read(&mut self, mut new: List) -> bool {
        self.gone.retain(|(id, t)| t.elapsed() < GONE && new.iter().flatten().any(|n| n.id == *id));
        if let Some(l) = &mut new {
            l.retain(|n| !self.gone.iter().any(|(id, _)| *id == n.id));
        }
        let new = Some(new);
        std::mem::replace(&mut self.list, new.clone()) != new
    }

    fn remove(&mut self, ids: &[u32]) {
        self.gone.extend(ids.iter().map(|id| (*id, Instant::now())));
        if let Some(Some(l)) = &mut self.list {
            l.retain(|n| !ids.contains(&n.id));
        }
    }
}

enum Ask {
    Remove(Vec<u32>),
    Allow,
}

pub struct Watcher {
    tx: Sender<Ask>,
    shown: Arc<Mutex<Shown>>,
}

impl Watcher {
    pub fn start(hwnd: HWND, msg: u32) -> Self {
        let (tx, rx) = channel::<Ask>();
        let shown = Arc::new(Mutex::new(Shown::default()));
        let (shared, hwnd) = (shown.clone(), hwnd.0 as isize);
        std::thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            loop {
                let new = read();
                if shared.lock().is_ok_and(|mut s| s.read(new)) {
                    unsafe {
                        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
                    }
                }
                match rx.recv_timeout(Duration::from_millis(1500)) {
                    Ok(Ask::Remove(ids)) => remove(&ids),
                    Ok(Ask::Allow) => {
                        let _ = UserNotificationListener::Current().and_then(|l| l.RequestAccessAsync()?.join());
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            unsafe { CoUninitialize() };
        });
        Self { tx, shown }
    }

    /// None: not read yet.
    pub fn list(&self) -> Option<List> {
        self.shown.lock().ok()?.list.clone()
    }

    pub fn remove(&self, ids: Vec<u32>) {
        if let Ok(mut s) = self.shown.lock() {
            s.remove(&ids);
        }
        let _ = self.tx.send(Ask::Remove(ids));
    }

    pub fn ask_access(&self) {
        let _ = self.tx.send(Ask::Allow);
    }
}

fn read() -> List {
    let l = UserNotificationListener::Current().ok()?;
    if l.GetAccessStatus().ok()? != Access::Allowed {
        return None;
    }
    let all = l.GetNotificationsAsync(NotificationKinds::Toast).ok()?.join().ok()?;
    let mut out: Vec<Notice> = all.into_iter().filter_map(|n| notice(&n)).collect();
    out.sort_by_key(|n| std::cmp::Reverse((n.when, n.id)));
    Some(out)
}

fn notice(n: &UserNotification) -> Option<Notice> {
    let binding = n.Notification().and_then(|n| n.Visual()?.GetBinding(&HSTRING::from("ToastGeneric")));
    let all = binding.and_then(|b| b.GetTextElements()).map(|t| t.into_iter().filter_map(|t| Some(t.Text().ok()?.to_string())).collect());
    let (title, body) = texts(all.unwrap_or_default());
    let app = n.AppInfo().ok();
    Some(Notice {
        id: n.Id().ok()?,
        app: app.as_ref().and_then(|a| a.DisplayInfo().ok()?.DisplayName().ok()).map(|s| s.to_string()).unwrap_or_default(),
        app_id: app.as_ref().and_then(|a| a.AppUserModelId().ok()).map(|s| s.to_string()).unwrap_or_default(),
        title,
        body,
        when: unix(n.CreationTime().ok()?.UniversalTime),
    })
}

/// Title and body. Some apps send only a picture.
fn texts(all: Vec<String>) -> (String, String) {
    let mut all = all.iter().map(|t| one_line(t)).filter(|t| !t.is_empty());
    let title = all.next().unwrap_or_else(|| tr("Thông báo mới").into());
    (title, all.collect::<Vec<_>>().join(" "))
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Windows counts 100 ns steps since 1601.
fn unix(ticks: i64) -> i64 {
    ticks / 10_000_000 - 11_644_473_600
}

fn remove(ids: &[u32]) {
    let Ok(l) = UserNotificationListener::Current() else { return };
    for id in ids {
        let _ = l.RemoveNotification(*id);
    }
}

/// The notifications of each app together, the app with the newest first.
pub fn by_app(list: &[Notice]) -> Vec<Vec<&Notice>> {
    let mut out: Vec<Vec<&Notice>> = vec![];
    for n in list {
        match out.iter_mut().find(|g| g[0].app_id == n.app_id && g[0].app == n.app) {
            Some(g) => g.push(n),
            None => out.push(vec![n]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notifications_are_grouped_by_app_with_the_newest_app_first() {
        let n = |id, app: &str| Notice { id, app: app.into(), app_id: app.into(), ..Default::default() };
        let list = [n(9, "mail"), n(8, "chat"), n(7, "mail"), n(6, "chat"), n(5, "cal")];
        let ids: Vec<Vec<u32>> = by_app(&list).iter().map(|g| g.iter().map(|n| n.id).collect()).collect();
        assert_eq!(ids, [vec![9, 7], vec![8, 6], vec![5]]);
    }

    #[test]
    fn a_removed_one_does_not_come_back_from_a_list_read_before() {
        let n = |id| Notice { id, ..Default::default() };
        let all = || Some(vec![n(3), n(2), n(1)]);
        let mut s = Shown::default();
        assert!(s.read(all()));
        s.remove(&[2]);
        assert_eq!(s.list, Some(Some(vec![n(3), n(1)])));
        assert!(!s.read(all()));
        assert_eq!(s.list, Some(Some(vec![n(3), n(1)])));
        // once Windows has let go of it, it is forgotten here too
        assert!(!s.read(Some(vec![n(3), n(1)])));
        assert!(s.gone.is_empty());
        // one that Windows keeps is shown again after a while
        s.remove(&[3]);
        s.gone[0].1 = Instant::now().checked_sub(GONE).unwrap();
        assert!(s.read(Some(vec![n(3), n(1)])));
        assert_eq!(s.list, Some(Some(vec![n(3), n(1)])));
    }

    #[test]
    fn one_without_a_text_is_listed_too() {
        assert_eq!(texts(vec![]), (tr("Thông báo mới").to_string(), String::new()));
        assert_eq!(texts(vec![" a\nb ".into(), "".into(), "c".into(), "d".into()]), ("a b".to_string(), "c d".to_string()));
    }

    #[test]
    fn times_are_converted_and_texts_put_on_one_line() {
        assert_eq!(unix(116_444_736_000_000_000), 0);
        assert_eq!(one_line("a\r\n  b\tc "), "a b c");
    }

    /// By hand, after toast.ps1 sent five of its own: all of them are listed, and one that is
    /// removed does not come back. Prints no contents.
    #[test]
    #[ignore]
    fn own_ones() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let l = UserNotificationListener::Current().unwrap();
        println!("Windows has {}, listed {}", l.GetNotificationsAsync(NotificationKinds::Toast).unwrap().join().unwrap().Size().unwrap(), read().unwrap().len());
        let w = Watcher::start(HWND::default(), 0);
        let own = || w.list().flatten().unwrap_or_default().into_iter().filter(|n| n.title.starts_with("Glasspier test")).map(|n| (n.id, n.title, n.body.len(), n.app)).collect::<Vec<_>>();
        let t = std::time::Instant::now();
        while w.list().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("first list after {} ms; own: {:?}", t.elapsed().as_millis(), own());
        let mut back = 0;
        for (id, ..) in own() {
            // (at any moment of the watcher's round)
            std::thread::sleep(Duration::from_millis(370));
            w.remove(vec![id]);
            let t = std::time::Instant::now();
            while t.elapsed() < Duration::from_millis(900) {
                back += own().iter().any(|n| n.0 == id) as usize;
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        println!("came back for {back} ms; own left {}", own().len());
    }

    /// By hand: whether they can be read here. Prints no contents.
    #[test]
    #[ignore]
    fn probe_notices() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let t = std::time::Instant::now();
        let l = read();
        println!("read in {} ms: {:?}", t.elapsed().as_millis(), l.as_ref().map(|l| (l.len(), by_app(l).len())));
        for n in l.iter().flatten() {
            assert!(!n.title.is_empty() && n.when > 1_600_000_000);
        }
        println!("without an app name {}", l.iter().flatten().filter(|n| n.app.is_empty()).count());
    }
}
