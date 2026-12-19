use std::sync::OnceLock;

pub(crate) const PARSE_STACK_BYTES: usize = 8 * 1024 * 1024;

static WORKER_THREAD_LIMIT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Caps parallel walk and parse worker threads for background server processes (e.g., `fcg mcp`).
/// Must be called before the first `Engine::sync` to take effect on the parse pool.
pub fn limit_worker_threads(max_threads: usize) {
    let clamped = max_threads.max(1);
    let _ = WORKER_THREAD_LIMIT.compare_exchange(
        0,
        clamped,
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
    );
    let _ = rayon::ThreadPoolBuilder::new()
        .num_threads(clamped)
        .build_global();
}

pub(crate) fn worker_thread_limit() -> Option<usize> {
    match WORKER_THREAD_LIMIT.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        n => Some(n),
    }
}

/// Runs `job` where the recursive extractors have room: walking a tree of the maximum depth
/// outgrows rayon's default 2 MiB worker stacks.
pub(crate) fn on_parse_threads<T: Send>(job: impl FnOnce() -> T + Send) -> T {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        let mut builder = rayon::ThreadPoolBuilder::new().stack_size(PARSE_STACK_BYTES);
        if let Some(limit) = worker_thread_limit() {
            builder = builder.num_threads(limit);
        }
        builder.build().ok()
    });
    match pool {
        Some(pool) => pool.install(job),
        None => job(),
    }
}
