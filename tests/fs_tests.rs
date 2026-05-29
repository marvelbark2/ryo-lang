mod common;
use common::*;

use std::fs;
use std::sync::Arc;

use ryo::server::http::{execute_route_for_test, string_to_method};
use ryo::server::routes::Router;

fn exec_route_from_file_tokio(
    path: &std::path::Path,
    method: &str,
    route_path: &str,
    query: Option<&str>,
    use_jit: bool,
) -> Result<ryo::runtime::value::Value, String> {
    let (program, resolver) = compile_file(path);
    let program = Arc::new(program);
    let resolver = Arc::new(resolver);
    let router = Arc::new(Router::compile(&program));
    let method_h = string_to_method(method).expect("invalid method");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");

    rt.block_on(execute_route_for_test(
        program,
        router,
        resolver,
        route_path.to_string(),
        method_h,
        query.map(str::to_string),
        None,
        use_jit,
    ))
    .map(|(value, _chunks, _pending)| value)
}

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

#[test]
fn std_file_chunks_stream_yields_bytes_chunks() {
    let project = TestDir::new("stdlib-file-chunks");
    let main_path = project.abs("main.ryo");
    let dir = project.rel("workspace");
    let file = format!("{dir}/chunks.txt");

    fs::write(
        &main_path,
        format!(
            r#"
            import {{ mkdir, open, remove, rmdir, write }} from "std/file"

            server {{
                get "/chunks" {{
                    mkdir("{dir}")
                    write("{file}", "abcdefghijkl")

                    let f = open("{file}", "r")
                    let texts = []
                    let sizes = []
                    for chunk in f.chunks(5) {{
                        texts.push(chunk.to_str())
                        sizes.push(chunk.len())
                    }}
                    f.close()

                    remove("{file}")
                    rmdir("{dir}")

                    return json({{
                        count: texts.len(),
                        first: texts[0],
                        second: texts[1],
                        third: texts[2],
                        first_size: sizes[0],
                        last_size: sizes[2]
                    }})
                }}
            }}
        "#
        ),
    )
    .expect("write main");

    let body = response_json(
        exec_route_from_file(&main_path, "GET", "/chunks", None, false)
            .expect("execute file chunks route"),
    );

    assert_eq!(body["count"], 3);
    assert_eq!(body["first"], "abcde");
    assert_eq!(body["second"], "fghij");
    assert_eq!(body["third"], "kl");
    assert_eq!(json_f64(&body, "first_size"), 5.0);
    assert_eq!(json_f64(&body, "last_size"), 2.0);
}

#[test]
fn std_file_chunks_stream_can_align_to_stop_byte() {
    let project = TestDir::new("stdlib-file-chunks-stop-byte");
    let main_path = project.abs("main.ryo");
    let dir = project.rel("workspace");
    let file = format!("{dir}/chunks.txt");

    fs::write(
        &main_path,
        format!(
            r#"
            import {{ mkdir, open, remove, rmdir, write }} from "std/file"

            server {{
                get "/chunks" {{
                    mkdir("{dir}")
                    write("{file}", "alpha\nbeta\ngamma\nz\n")

                    let f = open("{file}", "r")
                    let texts = []
                    let sizes = []
                    for chunk in f.chunks(7, 10) {{
                        texts.push(chunk.to_str())
                        sizes.push(chunk.len())
                    }}
                    f.close()

                    remove("{file}")
                    rmdir("{dir}")

                    return json({{
                        count: texts.len(),
                        first: texts[0],
                        second: texts[1],
                        first_size: sizes[0],
                        second_size: sizes[1]
                    }})
                }}
            }}
        "#
        ),
    )
    .expect("write main");

    let body = response_json(
        exec_route_from_file(&main_path, "GET", "/chunks", None, false)
            .expect("execute file stop-byte chunks route"),
    );

    assert_eq!(body["count"], 2);
    assert_eq!(body["first"], "alpha\nbeta\n");
    assert_eq!(body["second"], "gamma\nz\n");
    assert_eq!(json_f64(&body, "first_size"), 11.0);
    assert_eq!(json_f64(&body, "second_size"), 8.0);
}

#[test]
fn std_file_partitions_support_parallel_random_access_chunks() {
    let project = TestDir::new("stdlib-file-partitions");
    let main_path = project.abs("main.ryo");
    let dir = project.rel("workspace");
    let file = format!("{dir}/chunks.txt");

    fs::write(
        &main_path,
        format!(
            r#"
            import {{ mkdir, open, remove, rmdir, write }} from "std/file"

            server {{
                get "/chunks" {{
                    mkdir("{dir}")
                    write("{file}", "alpha\nbeta\ngamma\nz\n")

                    let f = open("{file}", "r")
                    let parts = f.partitions(7)
                    let texts = parallel(parts, limit: 3) {{ part =>
                        let chunk = f.chunk_at(part.offset, part.size, 10)
                        emit {{ index: part.index, offset: part.offset, text: chunk.to_str() }}
                    }}
                    f.close()

                    remove("{file}")
                    rmdir("{dir}")

                    return json({{
                        count: texts.len(),
                        first_offset: texts[0].offset,
                        second_offset: texts[1].offset,
                        third_offset: texts[2].offset,
                        first: texts[0].text,
                        second: texts[1].text,
                        third: texts[2].text
                    }})
                }}
            }}
        "#
        ),
    )
    .expect("write main");

    let body = response_json(
        exec_route_from_file_tokio(&main_path, "GET", "/chunks", None, false)
            .expect("execute file partition chunks route"),
    );

    assert_eq!(body["count"], 3);
    assert_eq!(json_f64(&body, "first_offset"), 0.0);
    assert_eq!(json_f64(&body, "second_offset"), 7.0);
    assert_eq!(json_f64(&body, "third_offset"), 14.0);
    assert_eq!(body["first"], "alpha\nbeta\n");
    assert_eq!(body["second"], "gamma\n");
    assert_eq!(body["third"], "z\n");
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
