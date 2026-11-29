//! Process-local response caches for web search and fetch tools.
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 64;
const MAX_BYTES: usize = 8 * 1024 * 1024;

struct Entry<T> {
    key: String,
    value: Arc<T>,
    bytes: usize,
    expires_at: Instant,
}

pub(super) struct WebResultCache<T>(Mutex<VecDeque<Entry<T>>>);

impl<T: Clone> WebResultCache<T> {
    pub(super) const fn new() -> Self {
        Self(Mutex::new(VecDeque::new()))
    }

    pub(super) fn get(&self, key: &str) -> Option<Arc<T>> {
        let mut entries = self.0.lock();
        let index = entries.iter().position(|entry| entry.key == key)?;
        if entries[index].expires_at <= Instant::now() {
            entries.remove(index);
            return None;
        }
        Some(entries[index].value.clone())
    }

    /// heap_bytes covers the heap allocations of the cloned payload. The key
    /// and inline payload are accounted here. Slots and Arc headers are also
    /// bounded independently by MAX_ENTRIES.
    pub(super) fn insert(&self, key: String, value: &T, heap_bytes: usize, ttl_secs: u64) {
        let bytes = key
            .capacity()
            .saturating_add(size_of::<T>())
            .saturating_add(heap_bytes);
        let now = Instant::now();
        let expires_at = now.checked_add(Duration::from_secs(ttl_secs));
        let cacheable = ttl_secs > 0 && bytes <= MAX_BYTES && expires_at.is_some();
        let value = cacheable.then(|| Arc::new(value.clone()));
        let mut entries = self.0.lock();
        entries.retain(|entry| entry.key != key && entry.expires_at > now);
        let (Some(value), Some(expires_at)) = (value, expires_at) else {
            return;
        };
        let mut total = bytes + entries.iter().map(|entry| entry.bytes).sum::<usize>();
        while entries.len() >= MAX_ENTRIES || total > MAX_BYTES {
            total -= entries
                .pop_front()
                .expect("cache contains an eviction candidate")
                .bytes;
        }
        entries.push_back(Entry {
            key,
            value,
            bytes,
            expires_at,
        });
    }

    fn usage(&self) -> (usize, usize) {
        let entries = self.0.lock();
        (entries.len(), entries.iter().map(|entry| entry.bytes).sum())
    }

    fn clear(&self) -> usize {
        let entries = std::mem::take(&mut *self.0.lock());
        entries.len()
    }
}

pub(crate) fn memory_stats() -> serde_json::Value {
    let caches = [
        super::web_search_tool::SEARCH_CACHE.usage(),
        #[cfg(feature = "web-fetch")]
        super::web_fetch_tool_impl::FETCH_CACHE.usage(),
        #[cfg(feature = "web-fetch")]
        super::web_fetch_provider_impl::PROVIDER_CACHE.usage(),
    ];
    serde_json::json!({
        "entries": caches.iter().map(|(entries, _)| entries).sum::<usize>(),
        "bytes_estimate": caches.iter().map(|(_, bytes)| bytes).sum::<usize>(),
        "max_entries": MAX_ENTRIES * caches.len(),
        "max_bytes": MAX_BYTES * caches.len(),
    })
}

pub(crate) fn clear() -> usize {
    [
        super::web_search_tool::SEARCH_CACHE.clear(),
        #[cfg(feature = "web-fetch")]
        super::web_fetch_tool_impl::FETCH_CACHE.clear(),
        #[cfg(feature = "web-fetch")]
        super::web_fetch_provider_impl::PROVIDER_CACHE.clear(),
    ]
    .into_iter()
    .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_keys_cannot_grow_past_either_budget() {
        let cache = WebResultCache::new();
        for id in 0..MAX_ENTRIES * 4 {
            cache.insert(id.to_string(), &id, 0, 60);
        }
        assert_eq!(cache.usage().0, MAX_ENTRIES);
        assert!(cache.get("0").is_none());

        let cache = WebResultCache::new();
        let body = "a".repeat(MAX_BYTES / 2);
        cache.insert("first".into(), &body, body.len(), 60);
        let held = cache.get("first").unwrap();
        cache.insert("second".into(), &body, body.len(), 60);
        assert!(cache.get("first").is_none());
        assert!(cache.usage().1 <= MAX_BYTES);
        cache.insert("second".into(), &body, MAX_BYTES, 60);
        assert_eq!(cache.usage(), (0, 0));
        assert_eq!(held.len(), body.len());
    }

    #[test]
    fn new_keys_reclaim_expired_entries_and_disabled_cache_skips_storage() {
        let cache = WebResultCache::new();
        cache.insert("old".into(), &1, 0, 60);
        cache.0.lock()[0].expires_at = Instant::now();
        cache.insert("fresh".into(), &2, 0, 60);
        assert_eq!(cache.usage().0, 1);
        assert_eq!(*cache.get("fresh").unwrap(), 2);
        cache.insert("fresh".into(), &3, 0, 0);
        assert_eq!(cache.usage(), (0, 0));
    }
}
