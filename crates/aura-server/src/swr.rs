//! A value that is slow to read (it runs agent or tool processes) and is served from memory.
//!
//! - The first value is read once: callers that arrive while it is being read wait for that read
//!   instead of starting their own (the Start screen asks for agents, doctor and every agent's
//!   routes at once, and each of those needs the inventory).
//! - After `ttl` the value is still served at once, and ONE read in the background replaces it
//!   (stale-while-revalidate), so no request ever waits on an expired value.
//! - [`Swr::fill`] stores a first value read some other way (the inventory the last run saved,
//!   at start); [`Swr::reload`] reads now and stores it (Doctor's "Run the check again").
//! - Every read takes a ticket as it starts, and its answer is stored only if no read that
//!   started after it has stored one already: the background read runs beside the others (it
//!   does not wait on `flight`), so a slow one that started before a reload would otherwise land
//!   after it and put back what the reload replaced, as new.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub(crate) struct Swr<T> {
    slot: Mutex<Option<Stored<T>>>,
    /// Held while a read whose answer callers wait for is running.
    flight: Mutex<()>,
    /// A background read is running.
    refreshing: AtomicBool,
    /// Reads started so far: the last one's number is its ticket.
    started: AtomicU64,
    ttl: Duration,
}

struct Stored<T> {
    at: Instant,
    value: T,
    /// The ticket of the read that gave `value`.
    ticket: u64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Clears `refreshing` however the background read ends (a panic included).
struct Done<'a>(&'a AtomicBool);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl<T: Clone + Send + 'static> Swr<T> {
    pub fn new(ttl: Duration) -> Arc<Swr<T>> {
        Arc::new(Swr {
            slot: Mutex::new(None),
            flight: Mutex::new(()),
            refreshing: AtomicBool::new(false),
            started: AtomicU64::new(0),
            ttl,
        })
    }

    /// The stored value; an expired one starts a background read. With none stored, `read` runs
    /// now, once for every caller waiting.
    pub fn get(self: &Arc<Self>, read: impl FnOnce() -> T + Send + 'static) -> T {
        if let Some((expired, v)) = self.current() {
            if expired {
                self.refresh(read);
            }
            return v;
        }
        let _turn = lock(&self.flight);
        if let Some((_, v)) = self.current() {
            return v;
        }
        self.read_and_store(read)
    }

    /// The stored value (expired or not), or `read` run now when there is none (callers that
    /// arrive meanwhile wait for it).
    pub fn fill(&self, read: impl FnOnce() -> T) -> T {
        let _turn = lock(&self.flight);
        if let Some((_, v)) = self.current() {
            return v;
        }
        self.read_and_store(read)
    }

    /// Read now and store the answer (unless a read that started after this one has already
    /// stored its own), whatever is stored. Returns what this read found.
    pub fn reload(&self, read: impl FnOnce() -> T) -> T {
        let _turn = lock(&self.flight);
        self.read_and_store(read)
    }

    /// Run `read` in the background unless one is already running; store its answer unless a
    /// read that started after it has stored one already.
    pub fn refresh(self: &Arc<Self>, read: impl FnOnce() -> T + Send + 'static) {
        if self.refreshing.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        let ticket = me.ticket();
        std::thread::spawn(move || {
            let _done = Done(&me.refreshing);
            let v = read();
            me.store(ticket, v);
        });
    }

    fn read_and_store(&self, read: impl FnOnce() -> T) -> T {
        let ticket = self.ticket();
        let v = read();
        self.store(ticket, v.clone());
        v
    }

    fn ticket(&self) -> u64 {
        self.started.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn current(&self) -> Option<(bool, T)> {
        lock(&self.slot)
            .as_ref()
            .map(|s| (s.at.elapsed() >= self.ttl, s.value.clone()))
    }

    /// Store the answer of the read holding `ticket`, unless a later-started read's is there.
    fn store(&self, ticket: u64, value: T) {
        let mut slot = lock(&self.slot);
        if slot.as_ref().is_some_and(|s| s.ticket > ticket) {
            return;
        }
        *slot = Some(Stored {
            at: Instant::now(),
            value,
            ticket,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn concurrent_first_callers_share_one_read() {
        let s: Arc<Swr<u32>> = Swr::new(Duration::from_secs(60));
        let runs = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|sc| {
            for _ in 0..8 {
                let (s, runs) = (s.clone(), runs.clone());
                sc.spawn(move || {
                    let v = s.get(move || {
                        runs.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(150));
                        7
                    });
                    assert_eq!(v, 7);
                });
            }
        });
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn an_expired_value_is_served_at_once_and_read_again_behind() {
        let s: Arc<Swr<u32>> = Swr::new(Duration::from_millis(50));
        assert_eq!(s.get(|| 1), 1);
        std::thread::sleep(Duration::from_millis(80));
        let runs = Arc::new(AtomicUsize::new(0));
        let t = Instant::now();
        for _ in 0..5 {
            let runs = runs.clone();
            let v = s.get(move || {
                runs.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(300));
                2
            });
            assert_eq!(v, 1, "the stored value, not a wait for the new one");
        }
        assert!(
            t.elapsed() < Duration::from_millis(150),
            "{:?}",
            t.elapsed()
        );
        // one read behind the five callers, and its answer is stored
        let deadline = Instant::now() + Duration::from_secs(5);
        while s.get(|| 3) != 2 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(runs.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn fill_keeps_a_stored_value_and_reload_replaces_it() {
        let s: Arc<Swr<u32>> = Swr::new(Duration::from_secs(60));
        assert_eq!(s.fill(|| 5), 5);
        assert_eq!(s.fill(|| 6), 5);
        assert_eq!(s.get(|| 9), 5);
        assert_eq!(s.reload(|| 10), 10);
        assert_eq!(s.get(|| 11), 10);
    }

    #[test]
    fn a_slow_background_read_does_not_replace_a_newer_reload() {
        let s: Arc<Swr<u32>> = Swr::new(Duration::from_millis(30));
        s.fill(|| 1);
        std::thread::sleep(Duration::from_millis(50));
        // expired: served at once, and a slow read starts behind it (it reads the old state)
        let slow = s.get(|| {
            std::thread::sleep(Duration::from_millis(300));
            2
        });
        assert_eq!(slow, 1);
        // meanwhile "Run the check again" reads the new state
        assert_eq!(s.reload(|| 3), 3);
        let deadline = Instant::now() + Duration::from_secs(5);
        while s.refreshing.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        let (_, v) = s.current().unwrap();
        assert_eq!(
            v, 3,
            "the older background read replaced the reload's answer"
        );
    }

    #[test]
    fn a_background_read_started_after_a_reload_still_lands() {
        let s: Arc<Swr<u32>> = Swr::new(Duration::from_millis(30));
        s.fill(|| 1);
        let reloading = {
            let s = s.clone();
            std::thread::spawn(move || {
                s.reload(|| {
                    std::thread::sleep(Duration::from_millis(300));
                    2
                })
            })
        };
        std::thread::sleep(Duration::from_millis(60));
        // started after the reload, so it read a state at least as new: its answer stands
        assert_eq!(s.get(|| 3), 1);
        assert_eq!(reloading.join().unwrap(), 2);
        let deadline = Instant::now() + Duration::from_secs(5);
        while s.refreshing.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(s.current().unwrap().1, 3);
    }

    #[test]
    fn a_background_read_that_panics_does_not_stop_later_ones() {
        let s: Arc<Swr<u32>> = Swr::new(Duration::from_secs(60));
        s.fill(|| 1);
        s.refresh(|| panic!("a read failed"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while s.refreshing.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        s.refresh(|| 4);
        while s.get(|| 9) != 4 {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
