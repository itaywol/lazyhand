use super::{App, Focus, Screen};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct BrowseRow {
    pub workspace: usize,
    pub item: Option<usize>,
}

impl App {
    pub(in super::super) fn hides_sidebar(&self) -> bool {
        self.live.is_some()
            || self.view.replay
            || self.view.after_run
            || self.screen() == Screen::Launch
    }

    pub(in super::super) fn focus_pane(&mut self, focus: Focus) -> bool {
        let focused = self.view.active_focus(self.live.is_some()) == focus;
        if focus == Focus::Browse {
            self.view.browse();
        } else {
            self.view.focus = focus;
        }
        focused
    }

    pub(in super::super) fn toggle_group(&mut self, workspace: usize) {
        if let Some(collapsed) = self.collapsed.get_mut(workspace) {
            *collapsed = !*collapsed;
        }
    }

    pub(in super::super) fn browse_count(&self) -> usize {
        self.catalogs
            .iter()
            .map(|catalog| catalog.items.len().max(1))
            .sum()
    }

    pub(in super::super) fn browse_rows(&self) -> impl Iterator<Item = BrowseRow> + '_ {
        self.catalogs
            .iter()
            .enumerate()
            .flat_map(|(workspace, catalog)| {
                let len = catalog.items.len();
                let count = len.max(1);
                (0..count).map(move |index| BrowseRow {
                    workspace,
                    item: (len > 0).then_some(index),
                })
            })
    }

    pub(in super::super) fn flat_index(&self) -> usize {
        self.catalogs[..self.current]
            .iter()
            .map(|catalog| catalog.items.len().max(1))
            .sum::<usize>()
            + if self.catalog().items.is_empty() {
                0
            } else {
                self.catalog().index.min(self.catalog().items.len() - 1)
            }
    }

    pub(in super::super) fn select_flat(&mut self, index: usize) {
        let Some(row) = self.browse_rows().nth(index) else {
            return;
        };
        self.clear_remote_initial();
        self.current = row.workspace;
        self.expand_current();
        self.select(row.item.unwrap_or(0));
    }
}
