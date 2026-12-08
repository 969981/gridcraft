//! The read fence, in debug builds only: every cell or block a formula whose graph node is not
//! dynamic reads through the host (`cell_value`, `range_values`, the fast block reads, and the
//! anchor `spill_range` looks at) must lie inside the node's areas, the precedents the graph's
//! walk found for it. A planned round orders its formulas by those areas, so a read outside them
//! is an error that can make a planned round keep a wrong value: the formula may be
//! calculated before what it reads. The block an `A1#` reference resolves to is exempt for the
//! formula reading it: the walk names the anchor, and the planner puts the readers of a spill
//! area after its anchor.
//!
//! A read outside is recorded, not asserted where it happens: a panic on a worker thread would
//! turn into a worker fallback and hide it. The workers of a level record into the main thread's
//! host, and `Calc::calculate_round` reports at the end of each round what was recorded
//! ([`PassHost::report_fenced_reads`]): the calc crate's tests fail on it, and other debug builds
//! log it as an error and go on, the engine's and the XLSX reader's test runs included, which
//! build this crate without `cfg(test)`. Only the desktop app installs a logger, so the report
//! shows in its log; `gridcraft-cli` and those test runs show nothing. Recording is the same in
//! all of them.

use std::sync::Mutex;

use gridcraft_core::RangeRef;

use super::{Key, PassHost};

/// Trips the report shows, in the panic message or the log; the rest are counted.
const SHOWN: usize = 8;

/// What the fence keeps for a host (see the module's documentation).
#[derive(Default)]
pub(super) struct ReadFence {
    /// The formulas being evaluated, innermost last, each with the length of `allowed` when it
    /// was entered.
    stack: Vec<(Key, usize)>,
    /// The blocks `spill_range` gave a formula being evaluated, on a sheet: what its `A1#`
    /// references resolved to. Each once, so a formula reading `A1#` in a loop doesn't grow it.
    allowed: Vec<(Key, usize, RangeRef)>,
    /// On the main thread's host: the reads found outside (the workers' too), as the count and
    /// the first [`SHOWN`] messages.
    trips: Mutex<(usize, Vec<String>)>,
}

impl PassHost<'_> {
    /// `k` is evaluated from now on: the reads below are its own.
    pub(super) fn fence_enter(&mut self, k: Key) {
        self.fence.stack.push((k, self.fence.allowed.len()));
    }

    /// `k`'s evaluation ended: its `A1#` blocks go with it unless it is still evaluated further
    /// out. Only a leave with blocks added since its enter looks through them, so leaving costs
    /// nothing for the formulas that read no `A1#`.
    pub(super) fn fence_leave(&mut self, k: Key) {
        let added = self.fence.stack.pop().is_some_and(|(_, mark)| self.fence.allowed.len() > mark);
        if added && !self.fence.stack.iter().any(|&(f, _)| f == k) {
            self.fence.allowed.retain(|&(f, _, _)| f != k);
        }
    }

    /// `block`, given by `spill_range` for an `A1#` reference, may be read by the formula being
    /// evaluated.
    pub(super) fn fence_allow(&mut self, sheet: usize, block: Option<RangeRef>) {
        if let (Some(block), Some(&(k, _))) = (block, self.fence.stack.last())
            && !self.fence.allowed.contains(&(k, sheet, block))
        {
            self.fence.allowed.push((k, sheet, block));
        }
    }

    /// Records a read of `range` on `sheet` through the host entry `how` that lies outside the
    /// precedents of the formula being evaluated, unless it is dynamic (or there is no graph:
    /// a one-shot evaluation).
    pub(super) fn fence_read(&self, sheet: usize, range: RangeRef, how: &str) {
        let (Some(&(k, _)), Some(graph)) = (self.fence.stack.last(), self.graph) else { return };
        if graph.dynamic.contains(&k) {
            return;
        }
        let range = RangeRef::new(range.start, range.end);
        let node = graph.nodes.get(&k);
        if node.is_some_and(|n| n.dynamic) {
            return;
        }
        let areas = node.map_or(&[][..], |n| &n.areas[..]);
        let allowed = &self.fence.allowed;
        let inside = |r: &RangeRef| {
            areas.iter().any(|a| a.sheet == sheet && RangeRef::new(a.range.start, a.range.end).contains_range(r))
                || allowed.iter().any(|&(f, s, b)| f == k && s == sheet && b.contains_range(r))
        };
        // A read across two areas next to each other is inside them, cell by cell.
        if inside(&range) || (range.count() <= 4096 && range.iter().all(|c| inside(&RangeRef::cell(c)))) {
            return;
        }
        let place = |sheet: usize, r: RangeRef| match self.wb.sheet(sheet) {
            Some(sh) => format!("'{}'!{}", sh.name, r.a1()),
            None => format!("sheet {sheet}!{}", r.a1()),
        };
        let text = self.wb.sheet(k.0).and_then(|s| s.cell(k.1)).and_then(|c| c.formula.as_ref()).map(|f| f.text.to_string()).unwrap_or_default();
        let listed = match node {
            Some(_) => areas.iter().map(|a| place(a.sheet, a.range)).collect::<Vec<_>>().join(", "),
            None => "none: no graph node".to_string(),
        };
        let blocks: Vec<String> = allowed.iter().filter(|e| e.0 == k).map(|&(_, s, b)| place(s, b)).collect();
        let message = format!(
            "{} ('{text}') read {} through '{how}', outside its precedents [{listed}] and its A1# blocks [{}]",
            place(k.0, RangeRef::cell(k.1)),
            place(sheet, range),
            blocks.join(", ")
        );
        let trips = self.base.map_or(&self.fence.trips, |b| &b.fence.trips);
        let mut held = trips.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        held.0 = held.0.saturating_add(1);
        if held.1.len() < SHOWN {
            held.1.push(message);
        }
    }

    /// Reports the reads by formulas of the round outside their precedents (see the module's
    /// documentation) and clears them: the calc crate's tests panic naming them, other debug
    /// builds log each one shown as an error and the count of the rest, and go on.
    pub(in crate::recalc) fn report_fenced_reads(&mut self) {
        let (count, shown) = std::mem::take(self.fence.trips.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner));
        #[cfg(test)]
        assert!(
            count == 0,
            "read fence: {count} reads by formulas outside the precedents their graph nodes list, so a planned round may order them \
             before what they read; the first {}:\n{}",
            shown.len(),
            shown.join("\n")
        );
        #[cfg(not(test))]
        {
            for message in &shown {
                log::error!(
                    "read fence: a formula read outside the precedents its graph node lists, so a planned round may order it before what it reads: {message}"
                );
            }
            if count > shown.len() {
                log::error!("read fence: {} more reads outside their formulas' precedents in this round", count - shown.len());
            }
        }
    }
}

// End of File //
