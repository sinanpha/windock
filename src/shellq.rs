//! Glasspier's own calls into Explorer, on a thread of their own: reserving the bars' screen
//! space (app bars), the taskbar's auto-hide, the user's presence (locked / screen saver).
//! Each is a synchronous round trip through Explorer, normally well under a millisecond but
//! hundreds of milliseconds while Explorer (re)starts or the machine lags: on the UI thread
//! the Dock and menu bar would freeze meanwhile. Calls run in the order they were made; the
//! bars never wait for one, except removing an app bar (see [`remove`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util;

/// One call into Explorer, as queued.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Job {
    Register(isize),
    SetPos { hwnd: isize, edge: u32, mon: (i32, i32, i32, i32), thickness: i32 },
    Remove(isize),
    Autohide,
    RestoreTaskbar(isize),
    Presence,
}

enum Msg {
    Job(Job),
    /// Answered once every job queued before it has run.
    Flush(SyncSender<()>),
}

/// The bar the job is about, for app-bar jobs.
fn bar(job: &Job) -> Option<isize> {
    match *job {
        Job::Register(h) | Job::Remove(h) | Job::SetPos { hwnd: h, .. } => Some(h),
        Job::Autohide | Job::RestoreTaskbar(_) | Job::Presence => None,
    }
}

/// Drop the jobs of a burst that a later one makes pointless: a bar's position set again
/// (with no registering or removing in between), registering twice in a row, a second
/// auto-hide or presence check. Order is kept, and removing a bar is never dropped.
fn coalesce(jobs: Vec<Job>) -> Vec<Job> {
    let keep = |i: usize, job: &Job| -> bool {
        let later = &jobs[i + 1..];
        match *job {
            Job::Autohide | Job::Presence => !later.contains(job),
            Job::Remove(_) | Job::RestoreTaskbar(_) => true,
            Job::Register(h) => later.iter().find(|j| bar(j) == Some(h)) != Some(&Job::Register(h)),
            Job::SetPos { hwnd: h, .. } => !later
                .iter()
                .filter(|j| bar(j) == Some(h))
                .take_while(|j| matches!(j, Job::SetPos { .. }))
                .next()
                .is_some(),
        }
    };
    jobs.iter().enumerate().filter(|(i, j)| keep(*i, j)).map(|(_, j)| *j).collect()
}

static QUEUE: OnceLock<Sender<Msg>> = OnceLock::new();
static WORKER_TID: AtomicU32 = AtomicU32::new(0);

fn send(msg: Msg) {
    let tx = QUEUE.get_or_init(|| {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("shell".into()).spawn(move || run(rx));
        tx
    });
    let _ = tx.send(msg);
}

fn run(rx: Receiver<Msg>) {
    WORKER_TID.store(unsafe { GetCurrentThreadId() }, Ordering::Relaxed);
    while let Ok(first) = rx.recv() {
        let mut next = Some(first);
        let mut batch = vec![];
        let mut flush = None;
        while let Some(msg) = next.take() {
            match msg {
                Msg::Job(j) => batch.push(j),
                Msg::Flush(done) => {
                    flush = Some(done);
                    break;
                }
            }
            next = rx.try_recv().ok();
        }
        for job in coalesce(batch) {
            perform(job);
        }
        if let Some(done) = flush {
            let _ = done.try_send(());
        }
    }
}

fn perform(job: Job) {
    let _p = crate::prof::Scope::new("shellq", 0, job_kind(&job));
    match job {
        Job::Register(h) => register_now(HWND(h as *mut _)),
        Job::SetPos { hwnd, edge, mon: (l, t, r, b), thickness } => {
            set_pos_now(HWND(hwnd as *mut _), edge, RECT { left: l, top: t, right: r, bottom: b }, thickness)
        }
        Job::Remove(h) => remove_now(HWND(h as *mut _)),
        Job::Autohide => crate::taskbar::autohide_now(),
        Job::RestoreTaskbar(state) => crate::taskbar::restore_state_now(state),
        Job::Presence => check_presence(),
    }
}

fn job_kind(job: &Job) -> usize {
    match job {
        Job::Register(_) => 0,
        Job::SetPos { .. } => 1,
        Job::Remove(_) => 2,
        Job::Autohide => 3,
        Job::Presence => 4,
        Job::RestoreTaskbar(_) => 5,
    }
}

/// Wait until everything queued so far has run (at most 3 s, and hardly again while Explorer hangs:
/// each bar that goes waits here).
pub fn flush() {
    static LATE: AtomicBool = AtomicBool::new(false);
    let max = if LATE.load(Ordering::Relaxed) { 100 } else { 3000 };
    LATE.store(!finish(Duration::from_millis(max)), Ordering::Relaxed);
}

/// Wait at most `max` until everything queued so far has run. True if it has. Calls other threads
/// send to this one are let through meanwhile: Explorer notifying our bars, our tray thread.
pub fn finish(max: Duration) -> bool {
    if unsafe { GetCurrentThreadId() } == WORKER_TID.load(Ordering::Relaxed) {
        return true;
    }
    let (tx, rx) = sync_channel(1);
    send(Msg::Flush(tx));
    let end = Instant::now() + max;
    loop {
        match rx.recv_timeout(Duration::from_millis(5)) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => return true,
            Err(RecvTimeoutError::Timeout) if Instant::now() >= end => return false,
            Err(RecvTimeoutError::Timeout) => unsafe {
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE);
            },
        }
    }
}

// ---------------------------------------------------------------- app bars

/// How long apps get to move their maximized windows out of the bars' way. (More than the 3 s after
/// which a bar tries again when Explorer was too busy, see `explorer_busy`.)
const MAKE_ROOM: Duration = Duration::from_secs(5);

/// When the space for the bars was last asked for or given.
static SPACE_CHANGED: Mutex<Option<Instant>> = Mutex::new(None);

/// The space left to the windows is about to change, or just has.
pub fn space_changes() {
    *SPACE_CHANGED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

/// Whether maximized windows may still have the size from before the bars had their space.
pub fn making_room() -> bool {
    still_making_room(*SPACE_CHANGED.lock().unwrap_or_else(|e| e.into_inner()), Instant::now())
}

/// As if the bars had their space for long.
#[cfg(test)]
pub fn room_made() {
    *SPACE_CHANGED.lock().unwrap() = None;
}

fn still_making_room(changed: Option<Instant>, now: Instant) -> bool {
    changed.is_some_and(|t| now.saturating_duration_since(t) < MAKE_ROOM)
}

/// Register the bar as an app bar.
pub fn register(hwnd: HWND) {
    space_changes();
    send(Msg::Job(Job::Register(hwnd.0 as isize)));
}

/// Reserve `thickness` px on the given edge (ABE_TOP / ABE_BOTTOM) of the monitor.
pub fn set_pos(hwnd: HWND, edge: u32, mon: RECT, thickness: i32) {
    let mon = (mon.left, mon.top, mon.right, mon.bottom);
    send(Msg::Job(Job::SetPos { hwnd: hwnd.0 as isize, edge, mon, thickness }));
}

/// Give the bar's space back, and wait for it: the bar is about to go (or Glasspier to end),
/// and a space nobody takes back would stay reserved.
pub fn remove(hwnd: HWND) {
    send(Msg::Job(Job::Remove(hwnd.0 as isize)));
    flush();
}

thread_local! {
    /// Last position each of our app bars reserved (on the shell thread).
    static APPBAR_POS: RefCell<HashMap<isize, (i32, i32, i32, i32)>> = Default::default();
}

/// Skip app-bar calls while Explorer hangs (the whole machine lagging) and have the bar try
/// again later: it registers and reserves its space again when its `T_APPBAR_RETRY` fires.
fn explorer_busy(hwnd: HWND) -> bool {
    let Some(tray) = crate::tray::explorer_tray() else { return false };
    if util::answers(tray) {
        return false;
    }
    unsafe {
        let _ = PostMessageW(Some(hwnd), util::WM_APP_APPBAR_RETRY, WPARAM(0), LPARAM(0));
    }
    true
}

fn register_now(hwnd: HWND) {
    if explorer_busy(hwnd) {
        return;
    }
    APPBAR_POS.with(|m| m.borrow_mut().remove(&(hwnd.0 as isize)));
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: util::WM_APP_APPBAR,
        ..Default::default()
    };
    util::shappbar(ABM_NEW, &mut abd);
}

fn set_pos_now(hwnd: HWND, edge: u32, mon: RECT, thickness: i32) {
    if explorer_busy(hwnd) {
        return;
    }
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uEdge: edge,
        rc: mon,
        ..Default::default()
    };
    if edge == ABE_TOP {
        abd.rc.bottom = abd.rc.top + thickness;
    } else {
        abd.rc.top = abd.rc.bottom - thickness;
    }
    util::shappbar(ABM_QUERYPOS, &mut abd);
    if edge == ABE_TOP {
        abd.rc.bottom = abd.rc.top + thickness;
    } else {
        abd.rc.top = abd.rc.bottom - thickness;
    }
    // Setting the same position again would make the shell notify every other app bar
    // (ours included), which then re-sets theirs: skip it.
    let rc = (abd.rc.left, abd.rc.top, abd.rc.right, abd.rc.bottom);
    if APPBAR_POS.with(|m| m.borrow().get(&(hwnd.0 as isize)) == Some(&rc)) {
        return;
    }
    util::shappbar(ABM_SETPOS, &mut abd);
    APPBAR_POS.with(|m| m.borrow_mut().insert(hwnd.0 as isize, rc));
    // a Dock hidden by a maximized window that had no reason to leave it room comes back now
    space_changes();
    crate::dock::request_foreground();
}

fn remove_now(hwnd: HWND) {
    APPBAR_POS.with(|m| m.borrow_mut().remove(&(hwnd.0 as isize)));
    let mut abd = APPBARDATA { cbSize: std::mem::size_of::<APPBARDATA>() as u32, hWnd: hwnd, ..Default::default() };
    util::shappbar(ABM_REMOVE, &mut abd);
}

/// Is the bar's strip still part of its monitor's work area, its reserved space lost?
/// (Another app bar on the same edge only makes the work area smaller.)
fn space_lost(edge: u32, mon: RECT, work: RECT, thickness: i32) -> bool {
    if thickness <= 0 {
        return false;
    }
    if edge == ABE_TOP {
        work.top < mon.top + thickness
    } else {
        work.bottom > mon.bottom - thickness
    }
}

/// Claiming a lost space again tells every other app bar too: not more than every 10 s.
fn reclaim_due(last: Option<Instant>, now: Instant) -> bool {
    last.map_or(true, |t| now.duration_since(t) >= Duration::from_secs(10))
}

/// Explorer can drop an app bar's reservation without a word (seen right after it restarted):
/// maximized windows then cover the bar. Check the bar's monitor's work area (a local call,
/// no round trip through Explorer) and register and reserve the space again when it is lost.
pub fn reclaim_if_lost(hwnd: HWND, edge: u32, mon: RECT, thickness: i32) {
    thread_local! {
        static LAST: RefCell<HashMap<isize, Instant>> = Default::default();
    }
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(MonitorFromRect(&mon, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool() {
        return;
    }
    if mi.rcMonitor != mon || !space_lost(edge, mon, mi.rcWork, thickness) {
        return;
    }
    let now = Instant::now();
    let due = LAST.with(|m| {
        let mut m = m.borrow_mut();
        let due = reclaim_due(m.get(&(hwnd.0 as isize)).copied(), now);
        if due {
            m.insert(hwnd.0 as isize, now);
        }
        due
    });
    if due {
        register(hwnd);
        set_pos(hwnd, edge, mon, thickness);
    }
}

// ---------------------------------------------------------------- taskbar auto-hide

/// Turn the taskbar's auto-hide on (again), see `taskbar::autohide_now`.
pub fn autohide() {
    send(Msg::Job(Job::Autohide));
}

/// Give the taskbar the user's own setting back, see `taskbar::restore_state_now`, and wait for it as
/// `remove` does. (An auto-hide still queued comes before it.)
pub fn restore_taskbar(state: isize) {
    send(Msg::Job(Job::RestoreTaskbar(state)));
    flush();
}

// ---------------------------------------------------------------- user presence

/// Locked, screen saver, or another user's session in front, as last seen by the shell thread.
static NOT_PRESENT: AtomicBool = AtomicBool::new(false);
/// Changes whenever [`NOT_PRESENT`] does: fullscreen checks cached before are stale then.
static PRESENCE_GEN: AtomicU32 = AtomicU32::new(0);

/// Is the user in front of their desktop (not locked, no screen saver)? Answers at once from
/// the last check and checks again: when that differs, the Dock and menu bar look again.
pub fn user_present() -> bool {
    send(Msg::Job(Job::Presence));
    !NOT_PRESENT.load(Ordering::Relaxed)
}

pub fn presence_gen() -> u32 {
    PRESENCE_GEN.load(Ordering::Relaxed)
}

fn check_presence() {
    let not_present = matches!(unsafe { SHQueryUserNotificationState() }, Ok(QUNS_NOT_PRESENT));
    if NOT_PRESENT.swap(not_present, Ordering::Relaxed) != not_present {
        PRESENCE_GEN.fetch_add(1, Ordering::Relaxed);
        crate::dock::request_foreground();
        crate::menubar::request_foreground();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(hwnd: isize, thickness: i32) -> Job {
        Job::SetPos { hwnd, edge: 3, mon: (0, 0, 100, 100), thickness }
    }

    fn rc(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT { left: l, top: t, right: r, bottom: b }
    }

    #[test]
    fn a_bar_whose_strip_is_still_in_the_work_area_lost_its_space() {
        let mon = rc(2880, 0, 4560, 1050);
        // the dock's 61 px at the bottom of the second monitor
        assert!(space_lost(ABE_BOTTOM, mon, rc(2880, 35, 4560, 1050), 61));
        assert!(!space_lost(ABE_BOTTOM, mon, rc(2880, 35, 4560, 989), 61));
        // another app bar below ours on the same edge: more is reserved, ours still is
        assert!(!space_lost(ABE_BOTTOM, mon, rc(2880, 35, 4560, 900), 61));
        // the menu bar's 35 px at the top
        assert!(space_lost(ABE_TOP, mon, rc(2880, 0, 4560, 989), 35));
        assert!(!space_lost(ABE_TOP, mon, rc(2880, 35, 4560, 989), 35));
        // nothing to reserve (menu bar inside the taskbar's strip)
        assert!(!space_lost(ABE_TOP, mon, rc(2880, 0, 4560, 989), 0));
    }

    #[test]
    fn a_lost_space_is_claimed_again_at_most_every_10_seconds() {
        let t0 = Instant::now();
        assert!(reclaim_due(None, t0));
        assert!(!reclaim_due(Some(t0), t0 + Duration::from_secs(5)));
        assert!(reclaim_due(Some(t0), t0 + Duration::from_secs(10)));
    }

    #[test]
    fn maximized_windows_get_some_seconds_to_make_room() {
        let t0 = Instant::now();
        assert!(!still_making_room(None, t0), "no space is reserved");
        assert!(still_making_room(Some(t0), t0 + Duration::from_secs(4)), "Explorer was busy: asked again after 3 s");
        assert!(!still_making_room(Some(t0), t0 + MAKE_ROOM));
    }

    #[test]
    fn only_the_last_position_of_a_bar_in_a_burst_is_set() {
        assert_eq!(coalesce(vec![pos(1, 10), pos(2, 5), pos(1, 20)]), vec![pos(2, 5), pos(1, 20)]);
    }

    #[test]
    fn a_position_before_registering_again_or_removing_is_kept() {
        let jobs = vec![Job::Register(1), pos(1, 10), Job::Register(1), pos(1, 20)];
        assert_eq!(coalesce(jobs.clone()), jobs);
        let jobs = vec![pos(1, 10), Job::Remove(1), pos(1, 20)];
        assert_eq!(coalesce(jobs.clone()), jobs);
    }

    #[test]
    fn registering_twice_in_a_row_registers_once() {
        assert_eq!(
            coalesce(vec![Job::Register(1), Job::Register(2), Job::Register(1), pos(1, 10)]),
            vec![Job::Register(2), Job::Register(1), pos(1, 10)]
        );
    }

    #[test]
    fn auto_hide_and_presence_checks_run_once_per_burst() {
        assert_eq!(
            coalesce(vec![Job::Autohide, Job::Presence, pos(1, 10), Job::Autohide, Job::Presence]),
            vec![pos(1, 10), Job::Autohide, Job::Presence]
        );
    }

    #[test]
    fn removing_a_bar_is_never_dropped() {
        let jobs = vec![Job::Remove(1), Job::Remove(1)];
        assert_eq!(coalesce(jobs.clone()), jobs);
    }
}
