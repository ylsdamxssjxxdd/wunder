#[cfg(target_os = "linux")]
use std::fs;
use std::thread;
use std::time::Duration;

use super::blocking;

pub const SERVER_WORKER_THREADS_ENV: &str = "WUNDER_SERVER_WORKER_THREADS";
pub const SERVER_MAX_BLOCKING_THREADS_ENV: &str = "WUNDER_SERVER_MAX_BLOCKING_THREADS";
pub const POSTGRES_RUNTIME_THREADS_ENV: &str = "WUNDER_POSTGRES_RUNTIME_THREADS";
pub const SESSION_RUN_WORKER_THREADS_ENV: &str = "WUNDER_SESSION_RUN_WORKER_THREADS";
pub const SESSION_RUN_MAX_BLOCKING_THREADS_ENV: &str = "WUNDER_SESSION_RUN_MAX_BLOCKING_THREADS";

const MAX_SERVER_WORKER_THREADS: usize = 128;
const MAX_SERVER_BLOCKING_THREADS: usize = 512;
const BLOCKING_POOL_HEADROOM_THREADS: usize = 16;
const MAX_POSTGRES_RUNTIME_THREADS: usize = 32;
const MAX_SESSION_RUN_WORKER_THREADS: usize = 64;
const MAX_SESSION_RUN_BLOCKING_THREADS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerRuntimeThreads {
    pub worker_threads: usize,
    pub max_blocking_threads: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionRunRuntimeThreads {
    pub worker_threads: usize,
    pub max_blocking_threads: usize,
}

/// 常驻进程会反复处理多 MB 级的请求体与图片像素缓冲。glibc 默认让每个线程
/// 拥有独立 arena，并把超过动态阈值的块留在 arena 里不还给系统，峰值过后 RSS
/// 就停在高水位。这里收窄 arena 数量、把大块固定走 mmap，失败也不影响功能。
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn tune_allocator_for_large_buffers() {
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 8);
        libc::mallopt(libc::M_MMAP_THRESHOLD, 1024 * 1024);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn tune_allocator_for_large_buffers() {}

/// 把 arena 顶部的空闲页交还系统。调用点在每轮大块工作结束后，开销是一次
/// 遍历空闲链，远小于它换回的常驻内存。
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn release_free_memory() {
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn release_free_memory() {}

pub fn available_parallelism() -> usize {
    let host_parallelism = thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(2)
        .max(1);
    cgroup_cpu_parallelism().map_or(host_parallelism, |quota| host_parallelism.min(quota))
}

/// Periodic observations and heartbeats need the latest state, not every tick
/// that elapsed while the process was asleep or the executor was stalled.
pub fn coalescing_interval(period: Duration) -> tokio::time::Interval {
    let mut interval = tokio::time::interval(period);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval
}

pub fn coalescing_interval_at(
    start: tokio::time::Instant,
    period: Duration,
) -> tokio::time::Interval {
    let mut interval = tokio::time::interval_at(start, period);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    interval
}

#[cfg(target_os = "linux")]
fn cgroup_cpu_parallelism() -> Option<usize> {
    fs::read_to_string("/sys/fs/cgroup/cpu.max")
        .ok()
        .as_deref()
        .and_then(parse_cgroup_v2_cpu_max)
        .or_else(|| {
            let quota = fs::read_to_string("/sys/fs/cgroup/cpu/cpu.cfs_quota_us").ok()?;
            let period = fs::read_to_string("/sys/fs/cgroup/cpu/cpu.cfs_period_us").ok()?;
            parse_cpu_quota(quota.trim(), period.trim())
        })
}

#[cfg(not(target_os = "linux"))]
fn cgroup_cpu_parallelism() -> Option<usize> {
    None
}

fn parse_cgroup_v2_cpu_max(raw: &str) -> Option<usize> {
    let mut parts = raw.split_whitespace();
    let quota = parts.next()?;
    let period = parts.next()?;
    parse_cpu_quota(quota, period)
}

fn parse_cpu_quota(quota: &str, period: &str) -> Option<usize> {
    if quota == "max" {
        return None;
    }
    let quota = quota.parse::<u64>().ok()?;
    let period = period.parse::<u64>().ok()?;
    if quota == 0 || period == 0 {
        return None;
    }
    Some(quota.div_ceil(period).max(1) as usize)
}

pub fn server_runtime_threads() -> ServerRuntimeThreads {
    let parallelism = available_parallelism();
    let worker_threads = env_thread_count(
        SERVER_WORKER_THREADS_ENV,
        parallelism.min(8),
        MAX_SERVER_WORKER_THREADS,
    );
    let max_blocking_threads = env_thread_count(
        SERVER_MAX_BLOCKING_THREADS_ENV,
        default_server_blocking_threads(worker_threads),
        MAX_SERVER_BLOCKING_THREADS,
    );
    ServerRuntimeThreads {
        worker_threads,
        max_blocking_threads,
    }
}

/// The blocking classes reserve their permits process-wide, so a pool smaller
/// than that reserve would make tokio's shared blocking pool - and not the class
/// semaphore - decide how many blocking operations actually run.
fn default_server_blocking_threads(worker_threads: usize) -> usize {
    let by_class_reserves = blocking::total_concurrency() + BLOCKING_POOL_HEADROOM_THREADS;
    let by_worker_threads = worker_threads.saturating_mul(4);
    by_class_reserves
        .max(by_worker_threads)
        .clamp(16, MAX_SERVER_BLOCKING_THREADS)
}

pub fn postgres_runtime_threads() -> usize {
    env_thread_count(
        POSTGRES_RUNTIME_THREADS_ENV,
        available_parallelism().min(2),
        MAX_POSTGRES_RUNTIME_THREADS,
    )
}

pub fn session_run_runtime_threads() -> SessionRunRuntimeThreads {
    let worker_threads = env_thread_count(
        SESSION_RUN_WORKER_THREADS_ENV,
        available_parallelism().min(4),
        MAX_SESSION_RUN_WORKER_THREADS,
    );
    let max_blocking_threads = env_thread_count(
        SESSION_RUN_MAX_BLOCKING_THREADS_ENV,
        worker_threads.saturating_mul(8).clamp(16, 32),
        MAX_SESSION_RUN_BLOCKING_THREADS,
    );
    SessionRunRuntimeThreads {
        worker_threads,
        max_blocking_threads,
    }
}

fn env_thread_count(name: &str, default_value: usize, max_value: usize) -> usize {
    let raw = std::env::var(name).ok();
    normalize_thread_count(raw.as_deref(), default_value, max_value)
}

fn normalize_thread_count(raw: Option<&str>, default_value: usize, max_value: usize) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default_value)
        .clamp(1, max_value.max(1))
}

#[cfg(test)]
mod tests {
    use super::{
        blocking, coalescing_interval, default_server_blocking_threads, normalize_thread_count,
        parse_cgroup_v2_cpu_max, parse_cpu_quota,
    };

    #[tokio::test(start_paused = true)]
    async fn periodic_tick_skips_time_spent_asleep() {
        let mut ticker = coalescing_interval(std::time::Duration::from_secs(1));
        ticker.tick().await;
        tokio::time::advance(std::time::Duration::from_secs(30)).await;

        ticker.tick().await;
        assert!(
            tokio::time::timeout(std::time::Duration::ZERO, ticker.tick())
                .await
                .is_err(),
            "one resumed observation must not be followed by a missed-tick burst"
        );
    }

    #[test]
    fn blocking_pool_floor_covers_every_class_reserve() {
        let floor = default_server_blocking_threads(1);
        assert!(
            floor >= blocking::total_concurrency(),
            "blocking pool capacity {floor} must not be smaller than the class reserve {}",
            blocking::total_concurrency()
        );
    }

    #[test]
    fn cpu_quota_rounds_fractional_cpu_up_and_ignores_unlimited_values() {
        assert_eq!(parse_cgroup_v2_cpu_max("150000 100000"), Some(2));
        assert_eq!(parse_cgroup_v2_cpu_max("max 100000"), None);
        assert_eq!(parse_cpu_quota("-1", "100000"), None);
        assert_eq!(parse_cpu_quota("0", "100000"), None);
    }

    #[test]
    fn thread_count_uses_default_for_missing_or_invalid_values() {
        assert_eq!(normalize_thread_count(None, 8, 128), 8);
        assert_eq!(normalize_thread_count(Some(""), 8, 128), 8);
        assert_eq!(normalize_thread_count(Some("0"), 8, 128), 8);
        assert_eq!(normalize_thread_count(Some("invalid"), 8, 128), 8);
    }

    #[test]
    fn thread_count_accepts_positive_override_and_caps_it() {
        assert_eq!(normalize_thread_count(Some(" 12 "), 8, 128), 12);
        assert_eq!(normalize_thread_count(Some("1024"), 8, 128), 128);
    }
}
