//! The memory governor: one policy for every cache in the engine.
//!
//! Every cache — glyphs, decoded images, and later rasterized tiles — reports how much memory it
//! holds, how often its entries are hit and what a hit saves (the cost of rebuilding an entry,
//! from cheap re-rasterization up to a network fetch). When memory pressure rises, the governor
//! hands each cache a budget weighted by hit rate times rebuild cost: entries that are both used
//! often and expensive to replace are the last to go.
//!
//! Two damping rules keep the control loop from oscillating, the classic failure of weighted
//! eviction: budgets only change when they would move by more than a hysteresis fraction, and a
//! cache is never shrunk below a floor while its hit rate is high — evicting entries that are
//! being hit every frame is how a governor makes things worse than a fixed-size cache.

/// One cache governed by the memory governor. Implemented by the cache owner, never stored:
/// callers pass the references in for each rebalance, so no lifetimes are entangled.
pub trait Cache {
    /// Bytes of memory the cache currently holds, approximately.
    fn size(&self) -> usize;
    /// Hits per thousand lookups, roughly — the cache keeps a small counter pair.
    fn hit_rate(&self) -> u32;
    /// What one hit saves, in relative units: 1 for a glyph re-raster, 10 for an image decode,
    /// 100 for anything that would go back to the network.
    fn rebuild_cost(&self) -> u32;
    /// Evict entries until at most `bytes` remain. Best effort: a cache may keep a little more
    /// rather than evict entries in use right now.
    fn shrink_to(&mut self, bytes: usize);
}

/// The smallest budget a high-hit-rate cache keeps under pressure, in bytes.
const HIT_FLOOR: usize = 64 * 1024;
/// Budgets only move when the change exceeds this fraction of the current budget.
const HYSTERESIS_PERMIL: u32 = 150;

pub struct Governor {
    /// Total bytes the caches may hold at zero pressure. The embedder picks this from real RAM.
    total: usize,
}

impl Governor {
    pub fn new(total: usize) -> Governor {
        Governor { total }
    }

    /// Reallocates budgets across the given caches for memory `pressure` from 0.0 (nothing
    /// wrong) to 1.0 (the machine is out of memory). Returns the budget each cache got, in the
    /// same order — the caller applies them with `shrink_to` (or not, this round, thanks to
    /// hysteresis).
    pub fn rebalance(&self, caches: &mut [&mut dyn Cache], pressure: f32) -> Vec<usize> {
        use alloc::vec::Vec;
        let pressure = pressure.clamp(0.0, 1.0);
        // The pool shrinks with pressure: at 1.0 only an eighth of the normal total remains.
        let pool = (self.total as f32 * (1.0 - pressure * 0.875)) as usize;
        // Weight = hit rate x rebuild cost, floored so a cache never starves entirely.
        let weights: Vec<u64> = caches
            .iter()
            .map(|c| (u64::from(c.hit_rate()) + 1) * u64::from(c.rebuild_cost()))
            .collect();
        let weight_total: u64 = weights.iter().sum::<u64>().max(1);
        let mut budgets = Vec::with_capacity(caches.len());
        for (i, cache) in caches.iter().enumerate() {
            let share = pool as u64 * weights[i] / weight_total;
            let mut budget = share as usize;
            // Damping: a hot cache never drops below the floor — evicting what every frame needs
            // is thrash by definition.
            if cache.hit_rate() > 100 {
                budget = budget.max(HIT_FLOOR.min(cache.size()));
            }
            // Hysteresis: ignore small moves, they cost eviction work for no benefit.
            let current = cache.size();
            let delta = budget.abs_diff(current);
            if delta < current / 1000 * HYSTERESIS_PERMIL as usize + 1024 {
                budget = current;
            }
            budgets.push(budget);
        }
        budgets
    }

    /// Rebalance and apply in one step.
    pub fn govern(&self, caches: &mut [&mut dyn Cache], pressure: f32) {
        let budgets = self.rebalance(caches, pressure);
        for (cache, budget) in caches.iter_mut().zip(budgets) {
            if cache.size() > budget {
                cache.shrink_to(budget);
            }
        }
    }
}

use alloc::vec::Vec;

#[cfg(test)]
mod tests {
    use super::*;

    struct TestCache {
        size: usize,
        hits: u32,
        cost: u32,
    }

    impl Cache for TestCache {
        fn size(&self) -> usize {
            self.size
        }
        fn hit_rate(&self) -> u32 {
            self.hits
        }
        fn rebuild_cost(&self) -> u32 {
            self.cost
        }
        fn shrink_to(&mut self, bytes: usize) {
            self.size = self.size.min(bytes);
        }
    }

    #[test]
    fn expensive_hot_cache_survives_pressure() {
        let governor = Governor::new(1024 * 1024);
        // Glyphs: small, hit constantly, cheap to rebuild. Images: big, hit rarely, costly.
        let mut glyphs = TestCache { size: 200 * 1024, hits: 900, cost: 1 };
        let mut images = TestCache { size: 600 * 1024, hits: 50, cost: 10 };
        let mut caches: Vec<&mut dyn Cache> = Vec::new();
        caches.push(&mut glyphs);
        caches.push(&mut images);
        let budgets = governor.rebalance(&mut caches, 0.8);
        // The hot glyph cache keeps its floor; the cold image cache bears the squeeze.
        assert!(budgets[0] >= HIT_FLOOR.min(200 * 1024), "glyph budget {} too small", budgets[0]);
        assert!(budgets[1] < 600 * 1024, "image cache should shrink under pressure");
    }

    #[test]
    fn zero_pressure_leaves_caches_alone() {
        let governor = Governor::new(1024 * 1024);
        let mut a = TestCache { size: 100 * 1024, hits: 500, cost: 1 };
        let mut caches: Vec<&mut dyn Cache> = Vec::new();
        caches.push(&mut a);
        governor.govern(&mut caches, 0.0);
        assert_eq!(caches[0].size(), 100 * 1024, "no pressure, no shrink");
    }
}
