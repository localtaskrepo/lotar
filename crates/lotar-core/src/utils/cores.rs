//! Work shared out over the processor's cores.

/// `work` on each item, on every core once there are many: parsed one after
/// another, the first dependency check of a manual automation run took 0.4 s
/// of its 1.4 s on 1100 tickets (DEV-1119).
pub fn on_every_core<I: Sync, T: Send>(items: &[I], work: impl Fn(&I) -> T + Sync) -> Vec<T> {
    const PER_THREAD: usize = 64;
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get).min(items.len().div_ceil(PER_THREAD));
    if threads <= 1 {
        return items.iter().map(work).collect();
    }
    let work = &work;
    std::thread::scope(|scope| {
        let workers: Vec<_> =
            items.chunks(items.len().div_ceil(threads)).map(|chunk| scope.spawn(move || chunk.iter().map(work).collect::<Vec<_>>())).collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    })
}
