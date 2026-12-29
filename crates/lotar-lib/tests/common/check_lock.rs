//! The machine's check lock (DEV-784) on ports of a test's own.

use super::env_mutex::EnvVarGuard;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// A free port for a check lock of one core (DEV-1078), which takes the
/// port after it too, so both are free. They come from below the OSes'
/// ephemeral ranges (Linux 32768+, macOS 49152+), where no outgoing
/// connection takes the second one while the test runs.
pub fn free_lock_port() -> u16 {
    static PICKS: AtomicU32 = AtomicU32::new(0);
    let free = |port: u16| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok();
    (0..200)
        .find_map(|_| {
            let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.subsec_nanos()).unwrap_or_default()
                ^ std::process::id().rotate_left(16)
                ^ PICKS.fetch_add(0x9E37_79B9, Ordering::Relaxed);
            let block = u16::try_from(seed.wrapping_mul(2_654_435_761) % 3_000).expect("a block");
            let port = 20_001 + block * 4;
            (free(port) && free(port + 1)).then_some(port)
        })
        .expect("a free port and the one after it")
}

/// The test's own check lock, set for lotar: [`free_lock_port`], one core,
/// and no lock held by the run that started the tests. With the machine's
/// core count the lock would need as many free ports in a row, and a merge
/// waits for good while another program has one of them (DEV-2275).
pub struct TestLock {
    pub port: u16,
    _env: (EnvVarGuard, EnvVarGuard, EnvVarGuard),
}

pub fn test_lock() -> TestLock {
    let port = free_lock_port();
    let env = (
        EnvVarGuard::set("LOTAR_CHECK_LOCK_PORT", &port.to_string()),
        EnvVarGuard::clear("LOTAR_CHECK_LOCK_HELD"),
        EnvVarGuard::set("LOTAR_CHECK_LOCK_CORES", "1"),
    );
    TestLock { port, _env: env }
}
