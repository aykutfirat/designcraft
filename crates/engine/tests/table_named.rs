//! A table command that documents `{story?, table}` runs on the table a call names, with nothing
//! selected in a table (as `ids` does for object commands); with neither, it stays disabled.
use designcraft_engine::Session;
use serde_json::json;

#[test]
fn set_column_width_on_a_named_table_with_no_table_selected() {
    let mut s = Session::new();
    s.execute("file.new", &json!({})).unwrap();
    let t = s.execute("frame.create", &json!({"rect": [72, 72, 500, 400], "content": "text", "text": "", "caret": false})).unwrap();
    s.execute("text.select", &json!({"story": t["story"], "anchor": 0, "focus": 0})).unwrap();
    let table = s.execute("table.insert", &json!({"rows": 2, "cols": 3})).unwrap()["table"].clone();
    s.execute("selection.set", &json!({"ids": []})).unwrap();
    assert!(s.execute("table.setColumnWidth", &json!({"col": 1, "width": 90})).is_err(), "no table named or selected");
    s.execute("table.setColumnWidth", &json!({"story": t["story"], "table": table, "col": 1, "width": 90})).unwrap();
    s.execute("table.setColumnWidth", &json!({"table": table, "cols": [2, 2], "width": 120})).unwrap();
    s.execute("table.setRowHeight", &json!({"table": table, "row": 0, "height": 40, "mode": "exactly"})).unwrap();
    let got = s.execute("table.get", &json!({"story": t["story"], "table": table})).unwrap();
    let widths: Vec<f64> = got["columns"].as_array().unwrap().iter().map(|c| c["width"].as_f64().unwrap()).collect();
    assert_eq!(&widths[1..], &[90.0, 120.0], "{got}");
    assert!(s.execute("table.setColumnWidth", &json!({"table": 999_999, "col": 0, "width": 90})).is_err(), "a table that isn't there");
}
