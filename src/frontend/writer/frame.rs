//! A live frame as the terminal shows it: ratatui's cells, and beside them
//! the link of each, which a cell has no place for.

use ratatui::buffer::{Buffer, CellDiffOption};

use super::diff::{self, DrawCommand};
use crate::terminal::frontend::link::Link;

pub(super) struct LiveFrame {
    pub(super) cells: Buffer,
    /// One for each cell of `cells`, in the same order.
    links: Vec<Option<Link>>,
}

impl LiveFrame {
    pub(super) fn new(cells: Buffer) -> LiveFrame {
        let links = vec![None; cells.content.len()];
        LiveFrame { cells, links }
    }

    pub(super) fn set_link(&mut self, x: u16, y: u16, link: Option<&Link>) {
        let index = self.cells.index_of(x, y);
        self.links[index] = link.cloned();
    }

    pub(super) fn link(&self, x: u16, y: u16) -> Option<&Link> {
        self.links[self.cells.index_of(x, y)].as_ref()
    }

    /// What has to be written to turn `previous`, of the same area, into this
    /// frame.
    pub(super) fn diff_from(&mut self, previous: &LiveFrame) -> Vec<DrawCommand> {
        // A cell whose link alone changed looks the same to the cell diff.
        let relinked: Vec<(usize, CellDiffOption)> = (previous.links.iter())
            .zip(&self.links)
            .enumerate()
            .filter(|(_, (old, new))| old != new)
            .map(|(index, _)| (index, self.cells.content[index].diff_option))
            .collect();
        for &(index, _) in &relinked {
            self.cells.content[index].set_diff_option(CellDiffOption::AlwaysUpdate);
        }
        let commands = diff::diff_buffers(&previous.cells, &self.cells);
        for (index, option) in relinked {
            self.cells.content[index].set_diff_option(option);
        }
        commands
    }
}
