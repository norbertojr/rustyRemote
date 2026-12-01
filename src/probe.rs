//! Online status of the saved hosts: a background thread tries a TCP connect to each host's
//! RDP/SSH port every 30 s (sooner when the host list changes) and keeps the last result.
use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(30);
const TIMEOUT: Duration = Duration::from_secs(2);

pub type Target = (u64, String, u16);

#[derive(Default)]
struct Shared {
    targets: Mutex<Vec<Target>>,
    results: Mutex<HashMap<u64, bool>>,
    dirty: AtomicBool,
}

pub struct Prober(Arc<Shared>);

impl Prober {
    pub fn start(ctx: eframe::egui::Context) -> Self {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        std::thread::spawn(move || {
            let mut last: Option<Instant> = None;
            loop {
                let due = last.is_none_or(|t| t.elapsed() >= EVERY);
                if s.dirty.swap(false, Ordering::Relaxed) || due {
                    last = Some(Instant::now());
                    let targets = s.targets.lock().unwrap().clone();
                    // shortcut: one thread per host per round, fine for tens of hosts; use a pool past that.
                    let found: HashMap<u64, bool> = std::thread::scope(|sc| {
                        let jobs: Vec<_> = targets
                            .iter()
                            .map(|(id, host, port)| sc.spawn(move || (*id, reachable(host, *port))))
                            .collect();
                        jobs.into_iter().filter_map(|j| j.join().ok()).collect()
                    });
                    *s.results.lock().unwrap() = found;
                    ctx.request_repaint();
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
        Self(shared)
    }

    /// Replaces the host list; a change triggers a probe round within a second.
    pub fn set_targets(&self, t: Vec<Target>) {
        let mut cur = self.0.targets.lock().unwrap();
        if *cur != t {
            *cur = t;
            self.0.dirty.store(true, Ordering::Relaxed);
        }
    }

    /// `None` until the host was probed at least once.
    pub fn get(&self, id: u64) -> Option<bool> {
        self.0.results.lock().unwrap().get(&id).copied()
    }
}

fn reachable(host: &str, port: u16) -> bool {
    (host, port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .is_some_and(|a| TcpStream::connect_timeout(&a, TIMEOUT).is_ok())
}

#[cfg(test)]
mod tests {
    use super::reachable;

    #[test]
    fn open_and_closed_ports() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(reachable("127.0.0.1", port));
        drop(l);
        assert!(!reachable("127.0.0.1", port));
        assert!(!reachable("host.invalid", 3389));
    }
}
