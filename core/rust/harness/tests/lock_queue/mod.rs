//! Wait until child processes are queued behind a file lock that the test holds.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

/// The longest wait for the children to reach the lock.
const LIMIT: Duration = Duration::from_secs(60);

/// The ids of the processes that wait for a `flock` on the file with this inode. A waiter's line in `/proc/locks` is
/// `<n>: -> FLOCK ADVISORY <READ|WRITE> <pid> <major>:<minor>:<inode> <start> <end>`.
fn queued(inode: u64) -> Vec<u32> {
    let inode = inode.to_string();
    fs::read_to_string("/proc/locks")
        .expect("/proc/locks")
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let waits = f.get(1) == Some(&"->") && f.get(2) == Some(&"FLOCK");
            (waits && f.get(6)?.rsplit(':').next() == Some(inode.as_str())).then(|| f.get(5)?.parse().ok())?
        })
        .collect()
}

/// Returns once every child is queued for the lock on `file`. A child that exits first did not wait for the lock: that
/// fails at once, and so does a child that is not queued within `LIMIT`. Only Linux lists the waiters; elsewhere this
/// sleeps for `elsewhere` and then asks that no child has exited.
pub fn wait_until_queued(kids: &mut [Child], file: &Path, elsewhere: Duration, what: &str) {
    let inode = fs::metadata(file).unwrap().ino();
    let start = Instant::now();
    if !cfg!(target_os = "linux") {
        std::thread::sleep(elsewhere);
    }
    loop {
        let waiting = if cfg!(target_os = "linux") { queued(inode) } else { Vec::new() };
        for (i, k) in kids.iter_mut().enumerate() {
            let done = k.try_wait().unwrap();
            assert!(done.is_none(), "{what}: child {i} exited with {done:?} while another process held the exclusive lock");
        }
        if !cfg!(target_os = "linux") {
            return;
        }
        let missing = kids.iter().filter(|k| !waiting.contains(&k.id())).count();
        if missing == 0 {
            return;
        }
        assert!(start.elapsed() < LIMIT, "{what}: {missing} of {} children never queued for the lock", kids.len());
        std::thread::sleep(Duration::from_millis(10));
    }
}
