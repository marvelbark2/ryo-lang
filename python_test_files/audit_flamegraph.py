#!/usr/bin/env python3
"""
Parse a flamegraph SVG (inferno/cargo-flamegraph format) and show
per-worker function breakdowns with percentages.

Usage:
    python3 flamegraph_breakdown.py flamegraph.svg [--min-pct 0.5] [--depth 2]
"""

import re
import sys
import argparse


def parse_flamegraph(svg_path):
    with open(svg_path) as f:
        content = f.read()

    groups = content.split("</g>")
    frames = []

    for g in groups:
        title_m = re.search(r"<title>([^<]+)</title>", g)
        rect_m = re.search(r'fg:x="(\d+)" fg:w="(\d+)"', g)
        y_m = re.search(r'y="(\d+)".*?width', g)

        if title_m and rect_m and y_m:
            name_raw = title_m.group(1)
            m = re.match(r"(.+) \(([\d,]+) samples, ([\d.]+)%\)", name_raw)
            if m:
                frames.append({
                    "name": m.group(1),
                    "samples": int(m.group(2).replace(",", "")),
                    "pct": float(m.group(3)),
                    "x": int(rect_m.group(1)),
                    "w": int(rect_m.group(2)),
                    "y": int(y_m.group(1)),
                })

    return frames


def find_workers(frames):
    """Find worker threads (or top-level thread frames)."""
    # Look for ryo-worker-N, tokio-runtime-w, or similar thread names
    workers = [f for f in frames if re.match(
        r"^(ryo-worker-\d+|tokio-runtime-w)", f["name"])]

    if not workers:
        # Fallback: find the highest-y frames that aren't 'all'
        max_y = max(f["y"] for f in frames)
        workers = [f for f in frames if f["y"] == max_y and f["name"] != "all"]

    workers.sort(key=lambda w: w["x"])
    return workers


SKIP_PREFIXES = (
    "[libc.so",
    "std::sys::thread",
    "std::sys::backtrace",
    "std::rt::lang_start",
    "core::ops::function::FnOnce::call_once",
    "__libc_start_main",
    "_start",
    "main",
    "tokio::task::local::LocalSet",
    "tokio::runtime::task::raw::poll",
    "tokio::runtime::task::harness",
    "tokio::runtime::scheduler",
    "<futures_util::future",
    "tokio::runtime::coop",
)


def get_direct_children(frames, parent):
    """Find frames one y-level below parent, within its x range."""
    px, pw, py = parent["x"], parent["w"], parent["y"]

    child_ys = sorted(set(
        f["y"] for f in frames
        if f["y"] < py and f["x"] >= px and f["x"] + f["w"] <= px + pw + 1
    ), reverse=True)

    if not child_ys:
        return []

    target_y = child_ys[0]
    return [
        f for f in frames
        if f["y"] == target_y and f["x"] >= px and f["x"] + f["w"] <= px + pw + 1
    ]


def is_boring(name):
    return any(name.startswith(p) for p in SKIP_PREFIXES)


def collect_interesting(frames, node):
    """
    Recursively drill through boilerplate frames.
    Returns a list of the first interesting (non-boilerplate) frames reachable.
    """
    if not is_boring(node["name"]):
        return [node]

    children = get_direct_children(frames, node)
    if not children:
        # Leaf boilerplate (e.g. epoll_wait under scheduler) — show it
        return [node]

    result = []
    for child in children:
        result.extend(collect_interesting(frames, child))
    return result


def get_children(frames, parent, depth=1):
    """
    Find children of a parent frame, skipping boilerplate wrappers.
    """
    raw_children = get_direct_children(frames, parent)

    interesting = []
    for child in raw_children:
        interesting.extend(collect_interesting(frames, child))

    # Deduplicate
    seen = set()
    deduped = []
    for c in interesting:
        key = (c["x"], c["y"])
        if key not in seen:
            seen.add(key)
            deduped.append(c)

    deduped.sort(key=lambda c: -c["samples"])

    if depth > 1:
        for child in deduped:
            child["children"] = get_children(frames, child, depth - 1)

    return deduped


def print_tree(children, parent_samples, min_pct, indent=0):
    prefix = "  " * indent
    for c in children:
        pct_of_parent = (c["samples"] / parent_samples *
                         100) if parent_samples else 0
        if pct_of_parent < min_pct:
            continue
        print(
            f"{prefix}├─ {pct_of_parent:5.1f}%  {c['samples']:>14,}  {c['name']}")
        if "children" in c:
            print_tree(c["children"], c["samples"], min_pct, indent + 1)


def main():
    parser = argparse.ArgumentParser(
        description="Flamegraph per-worker breakdown")
    parser.add_argument("svg", help="Path to flamegraph SVG file")
    parser.add_argument("--min-pct", type=float, default=0.5,
                        help="Minimum %% of parent to show (default: 0.5)")
    parser.add_argument("--depth", type=int, default=2,
                        help="How many levels deep to recurse (default: 2)")
    args = parser.parse_args()

    frames = parse_flamegraph(args.svg)
    if not frames:
        print("No frames found in SVG. Is this an inferno/cargo-flamegraph SVG?")
        sys.exit(1)

    total = next((f for f in frames if f["name"] == "all"), None)
    total_samples = total["samples"] if total else sum(
        f["samples"] for f in frames)

    workers = find_workers(frames)
    if not workers:
        print("No worker threads found.")
        sys.exit(1)

    print(f"Total samples: {total_samples:,}")
    print(f"Workers found: {len(workers)}")
    print(f"Min display:   {args.min_pct}% of parent")
    print(f"Depth:         {args.depth}")
    print("=" * 90)

    for w in workers:
        pct_total = w["samples"] / total_samples * 100
        print(f"\n{'─' * 90}")
        print(
            f"  {w['name']}   {w['samples']:,} samples   ({pct_total:.1f}% of total)")
        print(f"{'─' * 90}")

        children = get_children(frames, w, depth=args.depth)
        print_tree(children, w["samples"], args.min_pct)


if __name__ == "__main__":
    main()
