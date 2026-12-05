//! A tiny back-forward cache: the URL, HTML and encoded image bytes of the pages this window has
//! visited. Real browsers keep the decoded document; we keep the source and rebuild in a few
//! milliseconds, which is still far cheaper than a network round trip, and it avoids re-running a
//! page's loader scripts when the user goes Back.

pub struct Snapshot {
    pub address: String,
    pub html: String,
    pub images: Vec<(String, Vec<u8>)>,
    pub scroll: i32,
}

pub struct PageCache {
    entries: std::collections::BTreeMap<String, (u64, Snapshot)>,
    bytes: usize,
    limit: usize,
    max_entries: usize,
    clock: u64,
}

impl PageCache {
    pub fn new() -> PageCache {
        PageCache { entries: std::collections::BTreeMap::new(), bytes: 0, limit: 48 * 1024 * 1024, max_entries: 8, clock: 0 }
    }

    fn size_of(snapshot: &Snapshot) -> usize {
        snapshot.html.len() + snapshot.images.iter().map(|(_, b)| b.len()).sum::<usize>()
    }

    pub fn insert(&mut self, snapshot: Snapshot) {
        let size = Self::size_of(&snapshot);
        if size > self.limit / 2 {
            return;
        }
        if let Some((_, old)) = self.entries.remove(&snapshot.address) {
            self.bytes = self.bytes.saturating_sub(Self::size_of(&old));
        }
        while self.bytes + size > self.limit || self.entries.len() >= self.max_entries {
            // Evict the entry inserted longest ago, not the alphabetically first key.
            let Some(oldest) = self.entries.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone()) else { break };
            if let Some((_, old)) = self.entries.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(Self::size_of(&old));
            }
        }
        self.clock += 1;
        self.bytes += size;
        self.entries.insert(snapshot.address.clone(), (self.clock, snapshot));
    }

    /// Takes the snapshot back out; it is re-inserted when the page is left again.
    pub fn take(&mut self, address: &str) -> Option<Snapshot> {
        let (_, snapshot) = self.entries.remove(address)?;
        self.bytes = self.bytes.saturating_sub(Self::size_of(&snapshot));
        Some(snapshot)
    }

    pub fn contains(&self, address: &str) -> bool {
        self.entries.contains_key(address)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(address: &str, body: usize, image: usize) -> Snapshot {
        Snapshot { address: address.into(), html: "x".repeat(body), images: vec![("img".into(), vec![0; image])], scroll: 7 }
    }

    #[test]
    fn a_page_is_kept_once_and_can_be_taken_back_out() {
        let mut cache = PageCache::new();
        cache.insert(snap("http://a/", 100, 40));
        assert_eq!(cache.len(), 1);
        assert!(cache.bytes() >= 140);
        let back = cache.take("http://a/").expect("cached");
        assert_eq!((back.address.as_str(), back.scroll), ("http://a/", 7));
        assert!(cache.is_empty());
        assert!(cache.take("http://a/").is_none(), "taking removes it");
    }

    #[test]
    fn the_oldest_page_is_evicted_when_the_entry_cap_is_reached() {
        let mut cache = PageCache::new();
        // Reverse alphabetical order: eviction must follow insertion order, not key order.
        for n in (0..9).rev() {
            cache.insert(snap(&format!("http://{n}/"), 10, 1));
        }
        assert_eq!(cache.len(), 8);
        assert!(!cache.contains("http://8/"), "the first inserted page is evicted");
        assert!(cache.contains("http://0/"), "the newest page is kept");
    }

    #[test]
    fn reload_clears_the_cache() {
        let mut cache = PageCache::new();
        cache.insert(snap("http://a/", 10, 1));
        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.bytes(), 0);
    }

    #[test]
    fn a_page_too_big_for_half_the_budget_is_not_cached() {
        let mut cache = PageCache::new();
        cache.insert(snap("http://big/", 30 * 1024 * 1024, 0));
        assert!(cache.is_empty());
    }
}
