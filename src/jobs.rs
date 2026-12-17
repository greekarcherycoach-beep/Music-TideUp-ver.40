//! Job centre: every progress bar shown by any tab (`widgets::progress`) and the library scan is registered here,
//! so that all running and recently finished tasks can be seen in one window.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static PAUSED: AtomicBool = AtomicBool::new(false);

/// Progress labels whose workers call `wait()` between files (only these get a pause button).
const PAUSABLE: &[&str] = &["Ανάλυση", "Εγγραφή tags", "Έλεγχος εγγραφής", "Μετατροπή", "Αναζήτηση & ενσωμάτωση", "Διάγνωση", "Επισκευή", "Εγγραφή", "Αναζήτηση", "Μετονομασία", "Έλεγχος", "Εγγραφή genres"];

pub fn pausable(label: &str) -> bool {
    PAUSABLE.contains(&label)
}
pub fn paused() -> bool {
    PAUSED.load(Ordering::Relaxed)
}
pub fn toggle_pause() {
    PAUSED.fetch_xor(true, Ordering::Relaxed);
}
pub fn resume() {
    PAUSED.store(false, Ordering::Relaxed);
}

/// Workers call this before each file: blocks while the user has paused the running job.
pub fn wait() {
    while PAUSED.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(150));
    }
}

#[cfg(windows)]
extern "system" {
    fn SetThreadExecutionState(flags: u32) -> u32;
}

static AWAKE: AtomicBool = AtomicBool::new(false);

/// While long jobs run the computer must not go to sleep (Windows: ES_CONTINUOUS | ES_SYSTEM_REQUIRED).
/// Must be called from the same (UI) thread every time; only acts when the state changes.
pub fn keep_awake(on: bool) {
    if AWAKE.swap(on, Ordering::Relaxed) == on {
        return;
    }
    #[cfg(windows)]
    unsafe {
        const ES_CONTINUOUS: u32 = 0x8000_0000;
        const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
        SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS });
    }
}

pub fn fmt_eta(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{} ω {:02} λ", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{} λ {:02} δ", s / 60, s % 60)
    } else {
        format!("{s} δ")
    }
}

/// Estimated remaining time of a running job (None while unknown).
pub fn eta_for(label: &str) -> Option<Duration> {
    let g = JOBS.lock().unwrap();
    g.iter().rev().find(|e| e.v.ended.is_none() && e.v.label == label).and_then(|e| e.v.eta())
}

#[derive(Clone)]
pub struct JobView {
    pub label: String,
    pub done: usize,
    pub total: usize,
    pub started: Instant,
    pub ended: Option<Instant>,
    /// items per second over the last minute or so (None until enough has happened)
    pub rate: Option<f64>,
}

impl JobView {
    pub fn running(&self) -> bool {
        self.ended.is_none()
    }
    pub fn eta(&self) -> Option<Duration> {
        if self.done == 0 || self.total <= self.done || !self.running() {
            return None;
        }
        let per_sec = match self.rate {
            Some(r) if r > 0.0 => r,
            _ => self.done as f64 / self.started.elapsed().as_secs_f64().max(0.001),
        };
        Some(Duration::from_secs_f64((self.total - self.done) as f64 / per_sec))
    }
}

struct Entry {
    v: JobView,
    last_seen: Instant,
    samples: VecDeque<(Instant, usize)>,
}

static JOBS: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

/// Called every frame while a job is shown.
pub fn seen(label: &str, done: usize, total: usize) {
    let mut g = JOBS.lock().unwrap();
    let now = Instant::now();
    let paused = paused();
    match g.iter_mut().find(|e| e.v.ended.is_none() && e.v.label == label) {
        Some(e) => {
            if paused {
                // time spent paused does not count towards the estimate
                let gap = now.saturating_duration_since(e.last_seen);
                e.v.started += gap;
                for s in e.samples.iter_mut() {
                    s.0 += gap;
                }
            } else if e.samples.back().map(|s| now.duration_since(s.0) >= Duration::from_secs(1)).unwrap_or(true) {
                e.samples.push_back((now, done));
                while e.samples.front().map(|s| now.duration_since(s.0) > Duration::from_secs(90)).unwrap_or(false) {
                    e.samples.pop_front();
                }
            }
            if let (Some(old), Some(new)) = (e.samples.front(), e.samples.back()) {
                let span = new.0.duration_since(old.0).as_secs_f64();
                e.v.rate = if span >= 8.0 && new.1 > old.1 { Some((new.1 - old.1) as f64 / span) } else { None };
            }
            e.v.done = done;
            e.v.total = total;
            e.last_seen = now;
            if total > 0 && done >= total {
                e.v.ended = Some(now);
            }
        }
        None => {
            // a newly started job never begins in a stale pause
            resume();
            g.push(Entry { v: JobView { label: label.to_string(), done, total, started: now, ended: None, rate: None }, last_seen: now, samples: VecDeque::from([(now, done)]) });
        }
    }
}

/// A job that is no longer drawn has finished (or was stopped).
fn sweep(g: &mut Vec<Entry>) {
    let now = Instant::now();
    for e in g.iter_mut() {
        if e.v.ended.is_none() && e.last_seen.elapsed() > Duration::from_millis(1800) {
            e.v.ended = Some(e.last_seen);
        }
    }
    if g.len() > 40 {
        let cut = g.len() - 40;
        g.drain(..cut);
    }
    let _ = now;
}

pub fn snapshot() -> Vec<JobView> {
    let mut g = JOBS.lock().unwrap();
    sweep(&mut g);
    g.iter().map(|e| e.v.clone()).collect()
}

pub fn active() -> usize {
    let mut g = JOBS.lock().unwrap();
    sweep(&mut g);
    g.iter().filter(|e| e.v.ended.is_none()).count()
}

pub fn clear_finished() {
    JOBS.lock().unwrap().retain(|e| e.v.ended.is_none());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_blocks_until_resumed() {
        resume();
        wait(); // returns at once
        toggle_pause();
        assert!(paused());
        let h = std::thread::spawn(|| {
            wait();
            true
        });
        std::thread::sleep(Duration::from_millis(400));
        assert!(!h.is_finished(), "worker must wait while paused");
        resume();
        assert!(h.join().unwrap());
    }

    #[test]
    fn eta_from_rate() {
        let v = JobView { label: "x".into(), done: 100, total: 300, started: Instant::now(), ended: None, rate: Some(10.0) };
        assert_eq!(v.eta().unwrap().as_secs(), 20);
        assert_eq!(fmt_eta(Duration::from_secs(3725)), "1 ω 02 λ");
        assert_eq!(fmt_eta(Duration::from_secs(95)), "1 λ 35 δ");
    }
}
