use super::App;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct BrowseRow {
    pub workspace: usize,
    pub item: Option<usize>,
}

impl App {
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
