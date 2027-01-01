//! Opt-in profiler: `GLASSPIER_PROF=<file>` counts and times window messages and WinEvent
//! callbacks (wall time and CPU cycles) and rewrites `<file>` every 10 s. Off (one atomic load) otherwise.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

static STATE: AtomicU8 = AtomicU8::new(0); // 0 = unknown, 1 = off, 2 = on

#[derive(Default)]
struct Stats {
    started: Option<Instant>,
    last_dump: Option<Instant>,
    rows: HashMap<(&'static str, u32, usize), (u64, Duration, u64, Duration)>,
}

thread_local! {
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
}

pub fn enabled() -> bool {
    match STATE.load(Ordering::Relaxed) {
        2 => true,
        1 => false,
        _ => {
            let on = std::env::var_os("GLASSPIER_PROF").is_some();
            STATE.store(if on { 2 } else { 1 }, Ordering::Relaxed);
            on
        }
    }
}

/// Times one handler call; `sub` separates WM_TIMER ids or WinEvent ids.
pub struct Scope {
    on: Option<((&'static str, u32, usize), Instant, u64)>,
}

impl Scope {
    pub fn new(tag: &'static str, msg: u32, sub: usize) -> Self {
        Scope { on: enabled().then(|| ((tag, msg, sub), Instant::now(), cycles())) }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let Some((key, t, c)) = self.on else { return };
        let dt = t.elapsed();
        let dc = cycles().saturating_sub(c);
        let _ = STATS.try_with(|s| {
            let Ok(mut s) = s.try_borrow_mut() else { return };
            let now = Instant::now();
            s.started.get_or_insert(now);
            let e = s.rows.entry(key).or_default();
            e.0 += 1;
            e.1 += dt;
            e.2 += dc;
            e.3 = e.3.max(dt);
            if s.last_dump.map(|t| now - t >= Duration::from_secs(10)).unwrap_or(true) {
                s.last_dump = Some(now);
                dump(&s);
            }
        });
    }
}

/// CPU cycles this thread has used: wall time minus time spent waiting on other processes.
fn cycles() -> u64 {
    #[link(name = "kernel32")]
    extern "system" {
        fn QueryThreadCycleTime(thread: isize, cycles: *mut u64) -> i32;
    }
    let mut c = 0u64;
    // -2 is the current-thread pseudo handle.
    unsafe { QueryThreadCycleTime(-2, &mut c) };
    c
}

fn dump(s: &Stats) {
    let Some(mut path) = std::env::var_os("GLASSPIER_PROF") else { return };
    // Each thread keeps its own counts: threads other than the UI thread write to `<file>.<name>`.
    if let Some(name) = std::thread::current().name().filter(|n| *n != "main") {
        path.push(format!(".{name}"));
    }
    let secs = s.started.map(|t| t.elapsed().as_secs_f64()).unwrap_or(0.0).max(0.001);
    let mut rows: Vec<_> = s.rows.iter().collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.1 .1));
    let mut out = format!("{secs:.0} s\n{:<10} {:>6} {:>8} {:>10} {:>9} {:>9} {:>9} {:>8}\n", "where", "msg", "sub", "count", "ms total", "ms/s", "Mcycles", "ms max");
    for ((tag, msg, sub), (n, d, c, mx)) in rows {
        let ms = d.as_secs_f64() * 1000.0;
        out += &format!("{tag:<10} {msg:>6x} {sub:>8x} {n:>10} {ms:>9.1} {:>9.3} {:>9.1} {:>8.1}\n", ms / secs, *c as f64 / 1e6, mx.as_secs_f64() * 1000.0);
    }
    let _ = std::fs::write(path, out);
}
