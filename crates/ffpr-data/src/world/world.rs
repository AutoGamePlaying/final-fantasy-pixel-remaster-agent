//! Pure world-map transportation connectivity (`docs/migration-plan.md` §6, M2a).
//!
//! Corresponds to `src/data/world/world.ts`. Each vehicle has connected components; components
//! join where two selected vehicles share or neighbour a cell (ship-to-shore transfer).

use std::collections::{HashSet, VecDeque};

pub use crate::export::types::WORLD_MODES;
use crate::export::types::{CellTuple, WorldMapData, WorldMode};

/// Default surface travel modes (walking and ship), matching `SURFACE_WORLD_MODES` in TypeScript.
pub const SURFACE_WORLD_MODES: [WorldMode; 2] = [WorldMode::Walk, WorldMode::Ship];

/// Union-find connected components over one or more world-map passability grids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldZones {
    pub width: i64,
    pub height: i64,
    pub labels: Vec<Vec<i32>>,
    pub parent: Vec<i32>,
}

fn row_is_one(rows: &[String], x: usize, y: usize) -> bool {
    let Some(row) = rows.get(y) else {
        return false;
    };
    if row.is_ascii() {
        row.as_bytes().get(x) == Some(&b'1')
    } else {
        row.encode_utf16().nth(x) == Some(u16::from(b'1'))
    }
}

fn world_labels(rows: &[String], width: usize, height: usize) -> Vec<i32> {
    let total = width.saturating_mul(height);
    let mut labels = vec![-1_i32; total];
    let mut next = 0_i32;
    for start in 0..total {
        if labels[start] >= 0 || !row_is_one(rows, start % width, start / width) {
            continue;
        }
        let mut queue = VecDeque::from([start]);
        labels[start] = next;
        while let Some(index) = queue.pop_front() {
            let x = index % width;
            let y = index / width;
            let neighbours = [
                (x + 1 < width).then(|| index + 1),
                (x > 0).then(|| index - 1),
                (y + 1 < height).then(|| index + width),
                (y > 0).then(|| index - width),
            ];
            for neighbour in neighbours.into_iter().flatten() {
                if labels[neighbour] >= 0 {
                    continue;
                }
                if !row_is_one(rows, neighbour % width, neighbour / width) {
                    continue;
                }
                labels[neighbour] = next;
                queue.push_back(neighbour);
            }
        }
        next += 1;
    }
    labels
}

fn world_root(parent: &mut [i32], value: i32) -> i32 {
    let mut root = value;
    while let Some(&next) = usize::try_from(root)
        .ok()
        .and_then(|index| parent.get(index))
    {
        if next == root {
            break;
        }
        root = next;
    }
    let mut current = value;
    while let Some(&next) = usize::try_from(current)
        .ok()
        .and_then(|index| parent.get(index))
    {
        if next == root {
            break;
        }
        if let Ok(index) = usize::try_from(current)
            && let Some(slot) = parent.get_mut(index)
        {
            *slot = root;
        }
        current = next;
    }
    root
}

fn world_root_readonly(parent: &[i32], value: i32) -> i32 {
    let mut root = value;
    while let Some(&next) = usize::try_from(root)
        .ok()
        .and_then(|index| parent.get(index))
    {
        if next == root {
            break;
        }
        root = next;
    }
    root
}

fn world_union(parent: &mut [i32], left: i32, right: i32) {
    let a = world_root(parent, left);
    let b = world_root(parent, right);
    if a != b
        && let Ok(index) = usize::try_from(b)
        && let Some(slot) = parent.get_mut(index)
    {
        *slot = a;
    }
}

/// Builds connected transportation zones across the requested world modes.
///
/// 11-11: every mode numbers components from zero, so shift each later grid before union-find;
/// otherwise unrelated walking and ship components accidentally share a root.
pub fn build_world_zones(world: &WorldMapData, modes: &[WorldMode]) -> Option<WorldZones> {
    let width = usize::try_from(world.width).ok()?;
    let height = usize::try_from(world.height).ok()?;
    width.checked_mul(height)?;

    let mut labels: Vec<Vec<i32>> = Vec::new();
    let mut count = 0_i32;
    let mut seen_modes = HashSet::new();
    for &mode in modes {
        if !seen_modes.insert(mode) {
            continue;
        }
        let Some(rows) = world.modes.get(&mode) else {
            continue;
        };
        let mut grid = world_labels(rows, width, height);
        let mut own = 0_i32;
        for &label in &grid {
            if label >= own {
                own = label + 1;
            }
        }
        for label in &mut grid {
            if *label >= 0 {
                *label += count;
            }
        }
        labels.push(grid);
        count += own;
    }
    if labels.is_empty() {
        return None;
    }
    let mut parent: Vec<i32> = (0..count).collect();
    for left in 0..labels.len() {
        for right in (left + 1)..labels.len() {
            let first = &labels[left];
            let second = &labels[right];
            for (index, &a) in first.iter().enumerate() {
                if a < 0 {
                    continue;
                }
                let x = index % width;
                let y = index / width;
                let neighbours = [
                    Some(index),
                    (x + 1 < width).then(|| index + 1),
                    (x > 0).then(|| index - 1),
                    (y + 1 < height).then(|| index + width),
                    (y > 0).then(|| index - width),
                ];
                for neighbour in neighbours.into_iter().flatten() {
                    if let Some(&b) = second.get(neighbour)
                        && b >= 0
                    {
                        world_union(&mut parent, a, b);
                    }
                }
            }
        }
    }
    Some(WorldZones {
        width: world.width,
        height: world.height,
        labels,
        parent,
    })
}

/// Returns the connected zone id at `cell`, or `None` when out of bounds or impassable.
pub fn world_zone_at(zones: &WorldZones, cell: CellTuple) -> Option<i32> {
    if cell[0] < 0 || cell[1] < 0 || cell[0] >= zones.width || cell[1] >= zones.height {
        return None;
    }
    let index = cell[1]
        .checked_mul(zones.width)
        .and_then(|row_offset| row_offset.checked_add(cell[0]))
        .and_then(|offset| usize::try_from(offset).ok())?;
    let mut root = -1_i32;
    for labels in &zones.labels {
        let Some(&label) = labels.get(index) else {
            continue;
        };
        if label < 0 {
            continue;
        }
        let found = world_root_readonly(&zones.parent, label);
        if root < 0 || found < root {
            root = found;
        }
    }
    (root >= 0).then_some(root)
}

/// Looks up the cell of an exported world-map arrival point number.
pub fn world_point(world: &WorldMapData, point: i64) -> Option<CellTuple> {
    world
        .points
        .iter()
        .find(|entry| entry.point == point)
        .map(|entry| entry.cell)
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;

    use crate::export::types::{WorldArrival, WorldMapData, WorldMode};

    use super::{SURFACE_WORLD_MODES, WORLD_MODES, build_world_zones, world_point, world_zone_at};

    fn sample_world() -> WorldMapData {
        WorldMapData {
            width: 5,
            height: 2,
            terrain: vec!["3,3,16,3,3".to_owned(), "3,3,16,3,3".to_owned()],
            modes: IndexMap::from([
                (
                    WorldMode::Walk,
                    vec!["11011".to_owned(), "11011".to_owned()],
                ),
                (
                    WorldMode::Ship,
                    vec!["00100".to_owned(), "00100".to_owned()],
                ),
            ]),
            points: vec![WorldArrival {
                point: 4,
                cell: [3, 1],
                name: "测试点".to_owned(),
            }],
        }
    }

    #[test]
    fn duplicate_modes_and_adjacent_shore_transfers_join_cleanly() {
        let world = sample_world();
        let walking = build_world_zones(&world, &[WorldMode::Walk, WorldMode::Walk])
            .expect("walk mode exists");
        assert_eq!(walking.labels.len(), 1);
        assert_ne!(
            world_zone_at(&walking, [0, 0]),
            world_zone_at(&walking, [4, 0])
        );
        assert_eq!(world_zone_at(&walking, [2, 0]), None);

        let combined =
            build_world_zones(&world, &SURFACE_WORLD_MODES).expect("walk and ship exist");
        assert_eq!(
            world_zone_at(&combined, [0, 0]),
            world_zone_at(&combined, [4, 0])
        );
        assert_eq!(
            world_zone_at(&combined, [2, 0]),
            world_zone_at(&combined, [0, 0])
        );
        assert_eq!(world_zone_at(&combined, [5, 0]), None);
        assert_eq!(world_zone_at(&combined, [0, -1]), None);
        assert_eq!(world_point(&world, 4), Some([3, 1]));
        assert_eq!(world_point(&world, 9), None);
        assert_eq!(WORLD_MODES.len(), 7);
    }

    #[test]
    fn separate_islands_and_lakes_keep_distinct_roots_after_label_shift() {
        let world = WorldMapData {
            width: 5,
            height: 1,
            terrain: vec!["3,19,16,19,3".to_owned()],
            modes: IndexMap::from([
                (WorldMode::Walk, vec!["10001".to_owned()]),
                (WorldMode::Ship, vec!["00100".to_owned()]),
            ]),
            points: Vec::new(),
        };
        let zones = build_world_zones(&world, &[WorldMode::Walk, WorldMode::Ship])
            .expect("walk and ship exist");
        let west = world_zone_at(&zones, [0, 0]);
        let lake = world_zone_at(&zones, [2, 0]);
        let east = world_zone_at(&zones, [4, 0]);
        assert!(west.is_some());
        assert!(lake.is_some());
        assert!(east.is_some());
        assert_ne!(west, lake);
        assert_ne!(lake, east);
        assert_ne!(west, east);
    }
}
