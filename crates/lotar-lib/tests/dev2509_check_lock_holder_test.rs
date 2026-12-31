//! DEV-2509: `GET /api/jobs` names the check lock's holder without asking it
//! for each request: on a loaded Mac a holder answers late, on each of the
//! cores it holds, and the page waited for all of them.

use crate::common;
use crate::common::env_mutex::EnvVarGuard;
use lotar::api_server::{ApiServer, HttpRequest};
use serde_json::Value;
use std::collections::HashMap;
use std::io::Write;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const CORES: usize = 4;

/// The lock's base port, free, and a listener on each core's port after it.
fn ports() -> (u16, Vec<TcpListener>) {
    loop {
        let base = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let cores: Vec<_> = (1..=CORES as u16).filter_map(|core| TcpListener::bind(("127.0.0.1", base.checked_add(core)?)).ok()).collect();
        if cores.len() == CORES {
            return (base, cores);
        }
    }
}

fn held_by(api: &ApiServer) -> Value {
    let req = HttpRequest { method: "GET".into(), path: "/api/jobs".into(), query: HashMap::new(), headers: HashMap::new(), body: Vec::new() };
    let resp = api.handle_request(&req);
    assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
    serde_json::from_slice::<Value>(&resp.body).unwrap()["data"]["queue"]["check_lock"]["held_by"].clone()
}

#[test]
fn requests_share_one_answer_of_the_check_locks_holder() {
    let fixtures = common::TestFixtures::new();
    let (port, listeners) = ports();
    let _tasks = EnvVarGuard::set("LOTAR_TASKS_DIR", &fixtures.tasks_root.canonicalize().unwrap().to_string_lossy());
    let _queue = EnvVarGuard::set("LOTAR_AGENT_QUEUE_DIR", &fixtures.get_temp_path().join("queue").to_string_lossy());
    let _port = EnvVarGuard::set("LOTAR_CHECK_LOCK_PORT", &port.to_string());
    let _cores = EnvVarGuard::set("LOTAR_CHECK_LOCK_CORES", &CORES.to_string());

    // One run holds every core and answers on each of them.
    let (line, asked) = (Arc::new(Mutex::new("the merge of TEST-1")), Arc::new(AtomicUsize::new(0)));
    for listener in listeners {
        let (line, asked) = (Arc::clone(&line), Arc::clone(&asked));
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                asked.fetch_add(1, Ordering::SeqCst);
                let line = *line.lock().unwrap();
                let _ = writeln!(stream, "{line}");
            }
        });
    }

    let mut api = ApiServer::new();
    lotar::routes::initialize(&mut api);
    let named = |name: &str| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while held_by(&api) != name {
            assert!(Instant::now() < deadline, "the page never named {name}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    named("the merge of TEST-1");

    let (before, started) = (asked.load(Ordering::SeqCst), Instant::now());
    for _ in 0..20 {
        assert_eq!(held_by(&api), "the merge of TEST-1");
    }
    // One answer serves 2 s of requests, however long these took under load.
    let looks = started.elapsed().as_secs() as usize / 2 + 1;
    let connections = asked.load(Ordering::SeqCst) - before;
    assert!(connections <= looks * CORES, "20 requests asked the holder {connections} times");

    *line.lock().unwrap() = "the merge of TEST-2";
    named("the merge of TEST-2");
}
