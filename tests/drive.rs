//! Drive detection must never hold up a run: a dead network or FUSE mount
//! can block a filesystem call forever.

use dirsync::drive::{DriveProfile, probe, with_timeout};
use std::time::{Duration, Instant};

#[test]
fn a_quick_probe_returns_its_result() {
    assert_eq!(with_timeout(Duration::from_secs(5), || 42), Some(42));
}

#[test]
fn a_probe_that_hangs_is_given_up_on_time() {
    let started = Instant::now();
    let got = with_timeout(Duration::from_millis(50), || {
        std::thread::sleep(Duration::from_secs(5));
        1
    });
    assert_eq!(got, None);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn probing_a_local_folder_answers() {
    let dir = tempfile::TempDir::new().unwrap();
    let (profile, msg) = probe(dir.path(), dir.path());
    assert!(msg.starts_with("Drive detection:"), "{msg}");
    assert!(!msg.contains("no answer"), "{msg}");
    // Same folder on both sides: same verdict on both sides.
    assert_eq!(profile.src_hdd, profile.dst_hdd);
    let _ = DriveProfile::all_hdd(false);
}
