use std::rc::Rc;
use tinyweb::tile::{TileId, TileStore};

fn pixels(width: i32, height: i32) -> Rc<[u32]> {
    Rc::from(vec![0xff00_0000; (width * height) as usize])
}

#[test]
fn a_changed_hash_is_a_miss() {
    let mut store = TileStore::new(1 << 20);
    let id = TileId::new(0, 0);
    store.insert(id, 1, 4, 4, pixels(4, 4));
    assert!(store.get(id, 1).is_some());
    assert!(store.get(id, 2).is_none(), "content changed, so the tile is stale");
}

#[test]
fn the_least_recently_used_tile_is_evicted_first() {
    let mut store = TileStore::new(2 * 4 * 4 * 4);
    let ids = [TileId::new(0, 0), TileId::new(1, 0), TileId::new(2, 0)];
    for id in ids {
        store.insert(id, 1, 4, 4, pixels(4, 4));
    }
    assert_eq!(store.len(), 2, "the budget holds two tiles");
    assert!(store.get(ids[0], 1).is_none(), "the oldest tile was evicted");
    assert!(store.get(ids[2], 1).is_some(), "the newest tile is still there");
}
