//! A test of the read fence (`pass_host/read_fence.rs`), in debug builds, where the fence is
//! built: a formula that reads a cell its graph node doesn't list trips it.

use gridcraft_core::{CellRef, RangeRef, Value};
use gridcraft_model::{Cell, Formula, Workbook};

use super::{Area, Calc, Node};

/// B1's graph node is replaced by one listing C1 only, so B1 reads A1 outside its precedents
/// when an edit of C1 recalculates it.
#[test]
#[should_panic(expected = "read fence")]
fn a_read_outside_the_graphs_precedents_trips_the_fence() {
    let at = |s: &str| CellRef::parse(s).unwrap();
    let mut wb = Workbook::new();
    let sh = wb.sheet_mut(0).unwrap();
    sh.cells.set(at("A1"), Cell::value(Value::Number(1.0)));
    sh.cells.set(at("C1"), Cell::value(Value::Number(5.0)));
    sh.cells.set(at("B1"), Cell::formula(Formula::new("=A1+1")));
    let mut calc = Calc::new();
    calc.recalc_all(&mut wb);
    calc.graph.insert((0, at("B1")), Node::new(vec![Area { sheet: 0, range: RangeRef::cell(at("C1")) }], false, None));
    wb.sheet_mut(0).unwrap().cells.set(at("C1"), Cell::value(Value::Number(6.0)));
    calc.cells_changed(&mut wb, &[(0, at("C1"))]);
}

// End of File //
