//! Resolve pinned and flowing buttons into one-based grid cells in file order.
use crate::config::{Action, Button, PlayerLayout};
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Cell {
    pub row: u32,
    pub col: u32,
    pub w: u32,
    pub h: u32,
}

impl Cell {
    fn positions(self) -> impl Iterator<Item = (u32, u32)> {
        (self.row..self.row + self.h)
            .flat_map(move |row| (self.col..self.col + self.w).map(move |col| (row, col)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Cells(u32, u32),
    Full(u32),
}

impl Size {
    fn dimensions(self, columns: u32) -> (u32, u32) {
        match self {
            Self::Cells(w, h) => (w, h),
            Self::Full(h) => (columns, h),
        }
    }

    pub(crate) fn parse(value: &str, action: &Action) -> Result<Self, &'static str> {
        const ERROR: &str = "`size` must be `WxH`, `full` or `fullxH`";
        if value == "full" {
            return Ok(Self::Full(kind_default(action).dimensions(1).1));
        }
        let number = |part: &str| {
            if part.bytes().all(|c| c.is_ascii_digit()) {
                part.parse::<u32>().map_err(|_| ERROR)
            } else {
                Err(ERROR)
            }
        };
        let (width, height) = value.split_once('x').ok_or(ERROR)?;
        let h = number(height)?;
        if width == "full" {
            Ok(Self::Full(h))
        } else {
            Ok(Self::Cells(number(width)?, h))
        }
    }
}

pub fn kind_default(action: &Action) -> Size {
    match action {
        Action::Volume { .. } => Size::Full(1),
        Action::Player {
            layout: PlayerLayout::Compact,
        } => Size::Full(2),
        Action::Player {
            layout: PlayerLayout::Cover,
        } => Size::Full(4),
        _ => Size::Cells(1, 1),
    }
}

/// The smallest sizes of a kind on a page of `columns`: a size is allowed when it reaches one of them. Only shapes that
/// fit the width count; if none does, the narrowest at the page's width. Mirrors mins() in web/grid-core.js.
pub fn kind_mins(action: &Action, columns: u32) -> Vec<(u32, u32)> {
    let all: &[(u32, u32)] = match action {
        Action::Volume { .. } => &[(2, 1)],
        Action::Player {
            layout: PlayerLayout::Compact,
        } => &[(3, 2)],
        Action::Player {
            layout: PlayerLayout::Cover,
        } => &[(3, 2), (2, 3)],
        _ => &[(1, 1)],
    };
    let fit: Vec<_> = all.iter().copied().filter(|&(w, _)| w <= columns).collect();
    if !fit.is_empty() {
        return fit;
    }
    let least = all.iter().map(|&(w, _)| w).min().unwrap_or(1);
    all.iter()
        .filter(|&&(w, _)| w == least)
        .map(|&(_, h)| (columns, h))
        .collect()
}

pub fn place(columns: u32, buttons: &[Button]) -> Result<Vec<Cell>, (usize, String)> {
    let mut occupied = HashSet::new();
    let mut cells = Vec::with_capacity(buttons.len());

    for (index, button) in buttons.iter().enumerate() {
        let err = |message: String| (index, message);
        let size = button.size.unwrap_or_else(|| kind_default(&button.action));
        let (w, h) = size.dimensions(columns);
        if !(1..=columns).contains(&w) {
            return Err(err(format!("`size` width must be 1 to {columns} columns")));
        }
        if !(1..=6).contains(&h) {
            return Err(err("`size` height must be 1 to 6 rows".into()));
        }
        let mins = kind_mins(&button.action, columns);
        if !mins.iter().any(|&(min_w, min_h)| w >= min_w && h >= min_h) {
            let list: Vec<String> = mins
                .iter()
                .map(|&(min_w, min_h)| format!("{min_w}x{min_h}"))
                .collect();
            return Err(err(format!(
                "`size` is below the minimum of {}",
                list.join(" or ")
            )));
        }
        if matches!(button.action, Action::Volume { .. }) && h != 1 {
            return Err(err("volume `size` height must be 1 row".into()));
        }

        let (row, col) = button.pos.unwrap_or((1, 1));
        let cell = Cell { row, col, w, h };
        if button.pos.is_some() {
            if !(1..=100).contains(&row) {
                return Err(err("`row` must be 1 to 100".into()));
            }
            if !(1..=columns).contains(&col) {
                return Err(err(format!("`col` must be 1 to {columns}")));
            }
            if w > columns - col + 1 {
                return Err(err(format!(
                    "button sticks out of the page's {columns} columns"
                )));
            }
            if cell
                .positions()
                .any(|position| occupied.contains(&position))
            {
                return Err(err("button overlaps an earlier pinned button".into()));
            }
            occupied.extend(cell.positions());
        }
        cells.push(cell);
    }

    // Keep a single forward cursor, even when wrapping leaves holes in earlier rows.
    let (mut row, mut col) = (1, 1);
    for (button, cell) in buttons.iter().zip(&mut cells) {
        if button.pos.is_some() {
            continue;
        }
        loop {
            if col + cell.w - 1 > columns {
                row += 1;
                col = 1;
                continue;
            }
            cell.row = row;
            cell.col = col;
            if cell
                .positions()
                .all(|position| !occupied.contains(&position))
            {
                occupied.extend(cell.positions());
                col += cell.w;
                break;
            }
            col += 1;
        }
    }
    Ok(cells)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use std::fmt::Write;

    #[derive(Deserialize)]
    struct Fixture {
        name: String,
        columns: u32,
        buttons: Vec<FixtureButton>,
        cells: Vec<[u32; 4]>,
    }

    #[derive(Deserialize)]
    struct FixtureButton {
        kind: String,
        row: Option<u32>,
        col: Option<u32>,
        size: Option<String>,
    }

    #[test]
    fn layout_fixtures_match() {
        let fixtures: Vec<Fixture> =
            serde_json::from_str(include_str!("../web/layout-fixtures.json")).unwrap();
        for fixture in fixtures {
            let mut toml = format!("columns = {}\n", fixture.columns);
            for button in fixture.buttons {
                let action = match button.kind.as_str() {
                    "key" => "action = 'mute'",
                    "volume" => "action = 'volume'",
                    "player:compact" => "action = 'player'",
                    "player:cover" => "action = 'player'\nlayout = 'cover'",
                    kind => panic!("unknown fixture kind {kind}"),
                };
                writeln!(toml, "[[button]]\nlabel = 'Fixture'\n{action}").unwrap();
                if let Some(row) = button.row {
                    writeln!(toml, "row = {row}").unwrap();
                }
                if let Some(col) = button.col {
                    writeln!(toml, "col = {col}").unwrap();
                }
                if let Some(size) = button.size {
                    writeln!(toml, "size = {size:?}").unwrap();
                }
            }
            let deck =
                crate::config::parse(&toml).unwrap_or_else(|e| panic!("{}: {e}", fixture.name));
            let cells: Vec<_> = place(fixture.columns, &deck.pages[0].buttons)
                .unwrap()
                .into_iter()
                .map(|Cell { row, col, w, h }| [row, col, w, h])
                .collect();
            assert_eq!(cells, fixture.cells, "{}", fixture.name);
        }
    }

    /// A deck of `columns` with one Cover player of `size`; parse places it, so a refused size is a parse error.
    fn cover_on(columns: u32, size: &str) -> Result<Vec<Cell>, String> {
        let toml = format!(
            "columns = {columns}\n[[button]]\nlabel = 'P'\naction = 'player'\nlayout = 'cover'\nsize = '{size}'\n"
        );
        let deck = crate::config::parse(&toml)?;
        Ok(place(columns, &deck.pages[0].buttons).unwrap())
    }

    fn cover(size: &str) -> Result<Vec<Cell>, String> {
        cover_on(5, size)
    }

    #[test]
    fn narrow_pages_keep_the_cover_minimum_that_fits() {
        // 2 columns: 3x2 does not fit, so only 2x3 counts; full width at 4 rows (the default) stays.
        assert!(cover_on(2, "2x3").is_ok());
        assert!(cover_on(2, "fullx4").is_ok());
        for small in ["2x2", "fullx2"] {
            let e = cover_on(2, small).unwrap_err();
            assert!(e.contains("`size` is below the minimum of 2x3"), "{small}: {e}");
        }
        // 1 column: the narrowest shape at the page's width, 1x3.
        assert!(cover_on(1, "1x3").is_ok());
        assert!(cover_on(1, "1x2").unwrap_err().contains("minimum of 1x3"));
    }

    #[test]
    fn compact_may_shrink_to_3x2() {
        let toml = |size: &str| format!("columns = 5\n[[button]]\nlabel = 'P'\naction = 'player'\nsize = '{size}'\n");
        let deck = crate::config::parse(&toml("3x2")).unwrap();
        assert_eq!(place(5, &deck.pages[0].buttons).unwrap()[0], Cell { row: 1, col: 1, w: 3, h: 2 });
        for small in ["2x2", "3x1"] {
            let e = crate::config::parse(&toml(small)).unwrap_err();
            assert!(e.contains("`size` is below the minimum of 3x2"), "{small}: {e}");
        }
    }

    #[test]
    fn cover_may_shrink_to_3x2_or_2x3() {
        assert_eq!(cover("3x2").unwrap()[0], Cell { row: 1, col: 1, w: 3, h: 2 });
        assert_eq!(cover("2x3").unwrap()[0], Cell { row: 1, col: 1, w: 2, h: 3 });
        assert!(cover("fullx2").is_ok());
        assert!(cover("4x4").is_ok());
        for small in ["2x2", "1x6", "5x1"] {
            let e = cover(small).unwrap_err();
            assert!(e.contains("`size` is below the minimum of 3x2 or 2x3"), "{small}: {e}");
        }
    }
}
