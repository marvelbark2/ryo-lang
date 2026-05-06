pub fn format_duration(mut nanos: i64) -> String {
    if nanos == 0 {
        return "0s".to_string();
    }
    let sign = if nanos < 0 {
        nanos = -nanos;
        "-"
    } else {
        ""
    };
    let d = nanos / 86_400_000_000_000;
    nanos %= 86_400_000_000_000;
    let h = nanos / 3_600_000_000_000;
    nanos %= 3_600_000_000_000;
    let m = nanos / 60_000_000_000;
    nanos %= 60_000_000_000;
    let s = nanos / 1_000_000_000;
    nanos %= 1_000_000_000;
    let ms = nanos / 1_000_000;
    nanos %= 1_000_000;
    let us = nanos / 1_000;
    let ns = nanos % 1_000;

    let mut out = String::from(sign);
    if d > 0 {
        out.push_str(&format!("{d}d"));
    }
    if h > 0 {
        out.push_str(&format!("{h}h"));
    }
    if m > 0 {
        out.push_str(&format!("{m}m"));
    }
    if s > 0 {
        out.push_str(&format!("{s}s"));
    }
    if ms > 0 {
        out.push_str(&format!("{ms}ms"));
    }
    if us > 0 {
        out.push_str(&format!("{us}us"));
    }
    if ns > 0 {
        out.push_str(&format!("{ns}ns"));
    }
    out
}
