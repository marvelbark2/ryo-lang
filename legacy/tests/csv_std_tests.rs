mod common;

use std::fs;

use common::*;

fn write_app(name: &str, source: &str) -> (TestDir, std::path::PathBuf) {
    let dir = TestDir::new(name);
    let path = dir.abs("app.ryo");
    fs::write(&path, source).expect("write test app");
    (dir, path)
}

#[test]
fn csv_std_headers_and_schema() {
    let (_dir, path) = write_app(
        "csv-std-schema",
        r#"
import csv from "std/csv"

server { get "/test" {
  let cfg = csv.semicolon()
  cfg.insert("workers", 1)
  cfg.insert("headers", true)
  cfg.insert("schema", csv.schema([csv.str_col("station"), csv.int_col("temp")]))
  let rows = csv.rows("station;temp\nalpha;12\nbeta;5\n", cfg)
  return rows[0].temp + rows[1].temp
} }
"#,
    );

    let val = exec_route_from_file(&path, "GET", "/test", None, false).unwrap();
    assert_eq!(val.as_number(), Some(17.0));
}

#[test]
fn csv_std_rows_stream_pipeline_group_by() {
    let (_dir, path) = write_app(
        "csv-std-stream",
        r#"
import csv from "std/csv"

server { get "/test" {
  let cfg = csv.semicolon()
  cfg.insert("workers", 1)
  cfg.insert("headers", true)
  cfg.insert("schema", csv.schema([csv.str_col("station"), csv.int_col("temp")]))

  let grouped = csv.rows("station;temp\nalpha;1\nbeta;2\nalpha;3\n", cfg).stream()
    |> filter(row => row.temp != 2)
    |> group_by(row => row.station)

  return grouped.get_key("alpha").len()
} }
"#,
    );

    let val = exec_route_from_file(&path, "GET", "/test", None, false).unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn csv_std_error_keep_rows() {
    let (_dir, path) = write_app(
        "csv-std-errors",
        r#"
import csv from "std/csv"

server { get "/test" {
  let cfg = csv.comma()
  cfg.insert("workers", 1)
  cfg.insert("headers", true)
  cfg.insert("schema", csv.schema([csv.str_col("name"), csv.int_col("count")]))
  cfg.insert("on_error", "keep")
  let rows = csv.rows("name,count\nalpha,1\nbeta,nope\n", cfg)
  return rows[1].error
} }
"#,
    );

    let val = exec_route_from_file(&path, "GET", "/test", None, false).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn csv_std_file_rows_and_initial_first_reduce() {
    let dir = TestDir::new("csv-std-file-api");
    fs::write(dir.abs("data.csv"), "alpha;1.2\nbeta;2\nalpha;3.4\n").expect("write csv data");
    let app_path = dir.abs("app.ryo");
    let data_path = dir.rel("data.csv");
    let source = r#"
import csv from "std/csv"

fn add_row(acc, row) {
  let state = acc.get_key(row.station)
  if state == null {
    acc.insert(row.station, { sum: row.temp })
  } else {
    state.sum = state.sum + row.temp
    acc.insert(row.station, state)
  }
  return acc
}

server { get "/test" {
  let rows = csv.file("__DATA_PATH__", {
    field_sep: 59,
    record_sep: 10,
    chunk_size: 8,
    partitioned: true,
    workers: 1
  })

  if rows[0].bytes(0).to_str() != rows[0].str(0) {
    return 0
  }
  if rows[0].has(2) {
    return 0
  }

  let totals = rows
    |> map(row => ({ station: row.str(0), temp: row.fixed_decimal(1, scale: 10) }))
    |> reduce({}, (acc, row) => add_row(acc, row))

  return totals.get_key("alpha").sum + rows[1].int(1) + rows[1].float(1)
} }
"#
    .replace("__DATA_PATH__", &data_path);
    fs::write(&app_path, source).expect("write test app");

    let val = exec_route_from_file(&app_path, "GET", "/test", None, false).unwrap();
    assert_eq!(val.as_number(), Some(50.0));
}

#[test]
fn csv_std_fixed_decimal_negative_with_math_import() {
    // Regression: importing std/math alongside std/csv caused "Cannot assign to 'sign'"
    // because std/math defines fn sign(n) and the fixed_decimal method used a local `sign` var.
    let (_dir, path) = write_app(
        "csv-std-neg-math",
        r#"
import math from "std/math"
import csv from "std/csv"

server { get "/test" {
  let rows = csv.row_objects("a;-1.5\nb;2.0\n", {
    field_sep: 59,
    record_sep: 10,
    workers: 1
  })

  let a = rows[0].fixed_decimal(1, scale: 10)
  let b = rows[1].fixed_decimal(1, scale: 10)
  return a + b
} }
"#,
    );

    let val = exec_route_from_file(&path, "GET", "/test", None, false).unwrap();
    // -15 + 20 = 5 (scaled by 10)
    assert_eq!(val.as_number(), Some(5.0));
}
