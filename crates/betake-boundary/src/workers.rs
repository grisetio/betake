use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

pub const WORKERS_VARIABLE: &str = "BETAKE_BOUNDARY_WORKERS";
const UNKNOWN_CPUS: usize = 4;

pub fn count(named: Option<usize>, cap: usize) -> usize {
    if let Some(named) = named {
        return named.max(1);
    }
    let configured = std::env::var(WORKERS_VARIABLE).ok();
    if let Some(configured) =
        configured.filter(|text| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return configured.parse::<usize>().unwrap_or(usize::MAX).max(1);
    }
    std::thread::available_parallelism()
        .map_or(UNKNOWN_CPUS, std::num::NonZero::get)
        .min(cap)
}

pub fn map<T: Sync, R: Send>(items: &[T], workers: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new(items.iter().map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..workers.clamp(1, items.len().max(1)) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else {
                        return;
                    };
                    let result = work(item);
                    if let Ok(mut results) = results.lock()
                        && let Some(slot) = results.get_mut(index)
                    {
                        *slot = Some(result);
                    }
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::map;

    #[test]
    fn results_keep_the_order_of_their_items() {
        let items: Vec<u32> = (0..50).collect();
        assert_eq!(
            map(&items, 7, |item| item * 2),
            items.iter().map(|item| item * 2).collect::<Vec<_>>()
        );
        assert!(map(&Vec::<u32>::new(), 3, |item| *item).is_empty());
    }
}
