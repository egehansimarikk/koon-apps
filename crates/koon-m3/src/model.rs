//! Slint list models that change in place, so rows keep their state and only
//! what differs is drawn again.

use std::rc::Rc;

use koon_sys::{LogBuffer, LogStream};
use slint::{Model, ModelRc, VecModel};

use crate::Kind;

/// Makes `model` equal to `rows`, touching only the rows that differ.
pub fn sync_model<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    while model.row_count() > rows.len() {
        model.remove(model.row_count() - 1);
    }
    for (index, row) in rows.into_iter().enumerate() {
        match model.row_data(index) {
            Some(current) if current == row => {}
            Some(_) => model.set_row_data(index, row),
            None => model.push(row),
        }
    }
}

/// The visible tail of a [`LogBuffer`] as a model of `T` rows.
pub struct LogModel<T: 'static> {
    rows: Rc<VecModel<T>>,
    /// Number of the first shown line and one past the last, counted since
    /// the buffer was last cleared.
    shown: std::cell::Cell<(usize, usize)>,
}

impl<T: Clone + 'static> Default for LogModel<T> {
    fn default() -> Self {
        Self { rows: Rc::new(VecModel::default()), shown: std::cell::Cell::new((0, 0)) }
    }
}

impl<T: Clone + 'static> LogModel<T> {
    pub fn model(&self) -> ModelRc<T> {
        self.rows.clone().into()
    }

    /// Adds the new lines of `log` and removes those that scrolled out. A
    /// closed drawer shows nothing, so it costs nothing.
    pub fn sync(&self, log: &LogBuffer, open: bool, row: impl Fn(&str, Kind) -> T) {
        let end = if open { log.dropped() + log.len() } else { 0 };
        let start = if open { log.hidden() } else { 0 };
        let (old_start, old_end) = self.shown.get();
        if (start, end) == (old_start, old_end) {
            return;
        }
        let continues = start >= old_start && start <= old_end && end >= old_end;
        let from = if continues {
            for _ in old_start..start {
                self.rows.remove(0);
            }
            old_end
        } else {
            self.rows.set_vec(Vec::new());
            start
        };
        for line in log.lines().skip(from - log.dropped().min(from)).take(end - from) {
            let kind = match line.stream {
                LogStream::Stdout => Kind::Idle,
                LogStream::Stderr => Kind::Err,
                LogStream::Info => Kind::Info,
            };
            self.rows.push(row(&line.text, kind));
        }
        self.shown.set((start, end));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows<T: Clone + 'static>(model: &VecModel<T>) -> Vec<T> {
        model.iter().collect()
    }

    #[test]
    fn sync_grows_shrinks_and_replaces() {
        let model = VecModel::from(vec![1, 2, 3]);
        sync_model(&model, vec![1, 9]);
        assert_eq!(rows(&model), [1, 9]);
        sync_model(&model, vec![1, 9, 4, 5]);
        assert_eq!(rows(&model), [1, 9, 4, 5]);
    }

    #[test]
    fn log_follows_the_visible_tail() {
        let mut log = LogBuffer::default();
        let model = LogModel::<String>::default();
        let sync = |log: &LogBuffer, open| model.sync(log, open, |text, _| text.to_owned());
        log.info("first");
        sync(&log, false);
        assert!(rows(&model.rows).is_empty());
        sync(&log, true);
        assert_eq!(rows(&model.rows), ["first"]);

        // Beyond both the visible part and the buffer's capacity.
        for i in 0..LogBuffer::DEFAULT_CAPACITY + 50 {
            log.info(format!("{i}"));
            if i % 7 == 0 {
                sync(&log, true);
            }
        }
        sync(&log, true);
        let shown = rows(&model.rows);
        assert_eq!(shown.len(), LogBuffer::VISIBLE_LINES);
        assert_eq!(shown.last(), Some(&(LogBuffer::DEFAULT_CAPACITY + 49).to_string()));
        assert_eq!(shown[0], (LogBuffer::DEFAULT_CAPACITY + 50 - LogBuffer::VISIBLE_LINES).to_string());

        log.clear();
        log.info("again");
        sync(&log, true);
        assert_eq!(rows(&model.rows), ["again"]);
    }
}
