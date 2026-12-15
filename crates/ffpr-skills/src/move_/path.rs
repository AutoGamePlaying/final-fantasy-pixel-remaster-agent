//! Pure path conversions for walking execution (`docs/game-split.md` §3.1 `expandCorners`,
//! `walkPathCells` and `routeCells`). Planning stays in `ffpr-data` and `plan.rs`.
//!
//! Corresponds to TypeScript `src/skills/move/path.ts`.

use ffpr_data::Cell;
use ffpr_data::shared::js::js_round;
use ffpr_io::RouteResult;

use super::types::MoveStep;

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    matches!((left, right), (Some(l), Some(r)) if l == r)
}

fn adjacent(left: Cell, right: Cell) -> bool {
    (left[0] - right[0]).abs() + (left[1] - right[1]).abs() == 1
}

/// Fills straight segments between turns; a diagonal pair is not a walkable corner route.
pub fn expand_corners(route: &[Cell]) -> Option<Vec<Cell>> {
    let mut out = Vec::new();
    for &cell in route {
        let Some(&before) = out.last() else {
            out.push(cell);
            continue;
        };
        if before == cell {
            out.push(cell);
            continue;
        }
        let dx = cell[0] - before[0];
        let dy = cell[1] - before[1];
        if dx != 0 && dy != 0 {
            return None;
        }
        let step_x = dx.signum();
        let step_y = dy.signum();
        let count = dx.abs() + dy.abs();
        for index in 1..=count {
            out.push([before[0] + step_x * index, before[1] + step_y * index]);
        }
    }
    Some(out)
}

/// Stops before the first non-adjacent edge; a jump/carry is a separate execution primitive.
pub fn walk_path_cells(route: &[Cell]) -> Vec<Cell> {
    let mut out = Vec::new();
    for &cell in route {
        let Some(&before) = out.last() else {
            out.push(cell);
            continue;
        };
        if before == cell || adjacent(before, cell) {
            out.push(cell);
            continue;
        }
        break;
    }
    out
}

/// Extracts the cell sequence from a slice of planned [`MoveStep`]s.
pub fn move_steps_to_cells(route: &[MoveStep]) -> Vec<Cell> {
    route.iter().map(|step| step.cell).collect()
}

/// Converts every bridge route point relative to the first point.
///
/// 10-27: convert every bridge point relative to the first point, not by rounding each absolute
/// point independently; half-cell offsets otherwise collapse a valid route into duplicates.
pub fn route_cells(route: &RouteResult) -> Vec<Cell> {
    let (Some(start), Some(&first)) = (route.from, route.cells.first()) else {
        return Vec::new();
    };
    let mut cells = Vec::new();
    for &point in &route.cells {
        let next: Cell = [
            start[0] + js_round((point[0] - first[0]) / 16.0) as i64,
            start[1] - js_round((point[1] - first[1]) / 16.0) as i64,
        ];
        if !same_cell(cells.last().copied(), Some(next)) {
            cells.push(next);
        }
    }
    cells
}

#[cfg(test)]
mod tests {
    use ffpr_io::{RouteResult, RouteTries};

    use super::{expand_corners, move_steps_to_cells, route_cells, walk_path_cells};
    use crate::move_::types::{MoveStep, MoveStepKind};

    #[test]
    fn expand_corners_fills_a_straight_run_and_rejects_a_diagonal_pair() {
        assert_eq!(
            expand_corners(&[[0, 0], [3, 0], [3, 4]]),
            Some(vec![
                [0, 0],
                [1, 0],
                [2, 0],
                [3, 0],
                [3, 1],
                [3, 2],
                [3, 3],
                [3, 4],
            ]),
        );
        assert_eq!(expand_corners(&[[0, 0], [1, 1]]), None);
    }

    #[test]
    fn walk_path_cells_stops_before_a_jump_and_move_steps_to_cells_keeps_the_order() {
        assert_eq!(
            walk_path_cells(&[[0, 0], [1, 0], [2, 0], [4, 0], [5, 0]]),
            vec![[0, 0], [1, 0], [2, 0]],
        );
        assert_eq!(
            move_steps_to_cells(&[
                MoveStep {
                    cell: [0, 0],
                    layer: Some(1),
                    kind: MoveStepKind::Walk,
                },
                MoveStep {
                    cell: [0, 1],
                    layer: Some(1),
                    kind: MoveStepKind::Walk,
                },
            ]),
            vec![[0, 0], [0, 1]],
        );
    }

    #[test]
    fn route_cells_converts_every_bridge_point_relative_to_the_first_point() {
        let cells = route_cells(&RouteResult {
            from: Some([10, 20]),
            cells: vec![
                [100.0, 200.0],
                [116.0, 200.0],
                [132.0, 200.0],
                [132.0, 216.0],
            ],
            tries: RouteTries {
                used: Some("theirs".to_owned()),
            },
        });

        assert_eq!(cells, vec![[10, 20], [11, 20], [12, 20], [12, 19]]);
    }
}
