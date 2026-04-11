mod common;
use common::*;

use std::fs;

// ── File I/O tests ────────────────────────────────────────────────────────────

#[test]
fn std_file_supports_round_trip_metadata_and_cleanup() {
    let project = TestDir::new("stdlib-file");
    let main_path = project.abs("main.ryo");
    let dir = project.rel("workspace");
    let file = format!("{dir}/note.txt");
    let copy = format!("{dir}/copy.txt");
    let renamed = format!("{dir}/renamed.txt");

    fs::write(
        &main_path,
        format!(
            r#"
            import {{ append, copy, exists, list, mkdir, read, remove, rename, rmdir, stat, write }} from "std/file"

            server {{
                get "/fs" {{
                    mkdir("{dir}")
                    write("{file}", "hello")
                    append("{file}", "\nworld")
                    copy("{file}", "{copy}")
                    rename("{copy}", "{renamed}")

                    let info = stat("{file}")
                    let entries = list("{dir}")
                    let content = read("{file}")
                    let file_exists = exists("{file}")
                    let renamed_exists = exists("{renamed}")

                    remove("{file}")
                    remove("{renamed}")
                    rmdir("{dir}")

                    return json({{
                        file_exists: file_exists,
                        renamed_exists: renamed_exists,
                        content: content,
                        entry_count: entries.len(),
                        name: info.name,
                        extension: info.extension,
                        size: info.size,
                        is_file: info.is_file,
                        dir_removed: !exists("{dir}")
                    }})
                }}
            }}
        "#
        ),
    )
    .expect("write main");

    let body = response_json(
        exec_route_from_file(&main_path, "GET", "/fs", None, false).expect("execute file route"),
    );

    assert_eq!(body["content"], "hello\nworld");
    assert_eq!(body["name"], "note.txt");
    assert_eq!(body["extension"], ".txt");
    assert_eq!(body["file_exists"], true);
    assert_eq!(body["renamed_exists"], true);
    assert_eq!(body["entry_count"], 2);
    assert_eq!(body["is_file"], true);
    assert_eq!(body["dir_removed"], true);
    assert!(json_f64(&body, "size") > 0.0);
}

#[test]
fn std_file_lines_stream_yields_each_line() {
    let project = TestDir::new("stdlib-file-lines");
    let main_path = project.abs("main.ryo");
    let dir = project.rel("workspace");
    let file = format!("{dir}/lines.txt");

    fs::write(
        &main_path,
        format!(
            r#"
            import {{ mkdir, open, remove, rmdir, write }} from "std/file"

            server {{
                get "/lines" {{
                    mkdir("{dir}")
                    write("{file}", "alpha\nbeta\ngamma")

                    let f = open("{file}", "r")
                    let lines = f.lines() |> take(5)
                    f.close()

                    remove("{file}")
                    rmdir("{dir}")

                    return json({{
                        count: lines.len(),
                        first: lines[0],
                        second: lines[1],
                        third: lines[2]
                    }})
                }}
            }}
        "#
        ),
    )
    .expect("write main");

    let body = response_json(
        exec_route_from_file(&main_path, "GET", "/lines", None, false)
            .expect("execute file lines route"),
    );

    assert_eq!(body["count"], 3);
    assert_eq!(body["first"], "alpha");
    assert_eq!(body["second"], "beta");
    assert_eq!(body["third"], "gamma");
}

// ── Time tests ────────────────────────────────────────────────────────────────

#[test]
fn std_time_supports_formatting_and_comparisons() {
    let project = TestDir::new("stdlib-time");

    fs::write(
        project.abs("main.ryo"),
        r#"
        import time from "std/time"

        server {
            get "/time" {
                let base = time.date(2024, 3, 5, 12, 34, 56)
                let later = base.add(2000000000)

                return json({
                    formatted: base.format("%Y-%m-%d %H:%M:%S"),
                    iso: base.to_iso(),
                    weekday: base.weekday(),
                    year_day: base.year_day(),
                    diff_ns: later.sub(base),
                    before: base.before(later),
                    after: later.after(base),
                    equal: base.equal(base)
                })
            }
        }
    "#,
    )
    .expect("write main");

    let body = response_json(
        exec_route_from_file(&project.abs("main.ryo"), "GET", "/time", None, false)
            .expect("execute time route"),
    );

    assert_eq!(body["formatted"], "2024-03-05 12:34:56");
    assert!(
        body["iso"]
            .as_str()
            .expect("iso string")
            .contains("2024-03-05T12:34:56")
    );
    assert_eq!(json_f64(&body, "weekday"), 2.0);
    assert_eq!(json_f64(&body, "year_day"), 65.0);
    assert_eq!(json_f64(&body, "diff_ns"), 2_000_000_000.0);
    assert_eq!(body["before"], true);
    assert_eq!(body["after"], true);
    assert_eq!(body["equal"], true);
}

#[test]
fn std_time_parse_and_epoch_round_trip() {
    let project = TestDir::new("stdlib-time-roundtrip");

    fs::write(
        project.abs("main.ryo"),
        r#"
        import time from "std/time"

        server {
            get "/roundtrip" {
                let parsed = time.parse("2024-03-05 12:34:56", "%Y-%m-%d %H:%M:%S")
                let restored = time.from_epoch(parsed.unix_milli())

                return json({
                    restored: restored.format("%Y-%m-%d %H:%M:%S"),
                    unix_positive: parsed.unix() > 0,
                    unix_milli_positive: parsed.unix_milli() > 0,
                    unix_nano_positive: parsed.unix_nano() > 0
                })
            }
        }
    "#,
    )
    .expect("write main");

    let body = response_json(
        exec_route_from_file(&project.abs("main.ryo"), "GET", "/roundtrip", None, false)
            .expect("execute time roundtrip route"),
    );

    assert_eq!(body["restored"], "2024-03-05 12:34:56");
    assert_eq!(body["unix_positive"], true);
    assert_eq!(body["unix_milli_positive"], true);
    assert_eq!(body["unix_nano_positive"], true);
}
