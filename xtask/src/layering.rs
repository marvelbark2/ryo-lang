//! The layering check of plan ch. 4.2.
//!
//! The table in [`PERMITTED`] is the complete list of permitted direct edges
//! between workspace crates. A crate may also depend directly on any crate
//! reachable through permitted edges (the transitive closure), so that, for
//! example, `ryo-sema` may name `ryo-base` types without re-exports through
//! `ryo-syntax`. `ryo-http` and `ryo-pg` may depend on no workspace crate at
//! all: they know no Ryo type, which is what lets them be built and tested
//! from the first day. A workspace crate missing from the table is an error.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::{Package, workspace_packages};

/// Permitted direct edges: crate -> crates it may depend on (plan ch. 4.2).
pub(crate) const PERMITTED: &[(&str, &[&str])] = &[
    ("ryo-base", &[]),
    ("ryo-syntax", &["ryo-base"]),
    ("ryo-sig", &["ryo-base"]),
    ("ryo-plan", &["ryo-base"]),
    ("ryo-sema", &["ryo-syntax", "ryo-sig", "ryo-plan"]),
    ("ryo-sql", &["ryo-sema"]),
    ("ryo-ir", &["ryo-sema", "ryo-sql", "ryo-plan"]),
    ("ryo-rt", &["ryo-base"]),
    ("ryo-vm", &["ryo-ir", "ryo-rt"]),
    ("ryo-jit", &["ryo-ir", "ryo-rt"]),
    // `ryo-sig` for its tests only. The check does not see the kind of a
    // dependency, so review keeps this one a dev-dependency (D-44).
    ("ryo-std", &["ryo-rt", "ryo-sig"]),
    ("ryo-codec", &["ryo-rt", "ryo-plan"]),
    ("ryo-http", &[]),
    ("ryo-pg", &[]),
    (
        "ryo-web",
        &["ryo-rt", "ryo-codec", "ryo-http", "ryo-data", "ryo-plan"],
    ),
    ("ryo-data", &["ryo-rt", "ryo-codec", "ryo-pg", "ryo-plan"]),
    ("ryo-jobs", &["ryo-data"]),
    ("ryo-out", &["ryo-rt", "ryo-codec"]),
    (
        "ryo-driver",
        &[
            "ryo-base",
            "ryo-syntax",
            "ryo-sig",
            "ryo-plan",
            "ryo-sema",
            "ryo-sql",
            "ryo-ir",
            "ryo-rt",
            "ryo-vm",
            "ryo-jit",
            "ryo-std",
            "ryo-codec",
            "ryo-http",
            "ryo-pg",
            "ryo-web",
            "ryo-data",
            "ryo-jobs",
            "ryo-out",
            "ryo-metrics",
            "ryo-supervisor",
        ],
    ),
    // `ryo lsp` is a command of the tool (D-207).
    ("ryo-cli", &["ryo-driver", "ryo-lsp"]),
    ("ryo-lsp", &["ryo-driver"]),
    ("ryo-conform", &["ryo-driver"]),
    ("ryo-metrics", &[]),
    ("ryo-supervisor", &[]),
    ("ryo-deps", &[]),
    ("xtask", &[]),
];

/// Crates that must not depend on any crate knowing a Ryo type (plan ch. 4.2, rule 2).
const LANGUAGE_FREE: &[&str] = &["ryo-http", "ryo-pg"];

/// One illegal edge or unknown crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Violation {
    UnknownCrate(String),
    IllegalEdge { from: String, to: String },
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Violation::UnknownCrate(c) => write!(
                f,
                "crate `{c}` is not in the layering table of plan ch. 4.2 (add it there first)"
            ),
            Violation::IllegalEdge { from, to } => {
                write!(f, "`{from}` may not depend on `{to}` (plan ch. 4.2)")
            }
        }
    }
}

/// The permitted closure: for each crate, every crate it may depend on directly.
pub(crate) fn permitted_closure() -> BTreeMap<&'static str, BTreeSet<&'static str>> {
    let direct: BTreeMap<&str, &[&str]> = PERMITTED.iter().copied().collect();
    let mut out = BTreeMap::new();
    for (&krate, &deps) in &direct {
        let mut seen = BTreeSet::new();
        let mut stack: Vec<&str> = deps.to_vec();
        while let Some(c) = stack.pop() {
            if seen.insert(c)
                && let Some(next) = direct.get(c)
            {
                stack.extend(next.iter().copied());
            }
        }
        out.insert(krate, seen);
    }
    out
}

/// Checks a dependency graph (crate -> workspace crates it depends on).
pub(crate) fn check(graph: &BTreeMap<String, BTreeSet<String>>) -> Vec<Violation> {
    let closure = permitted_closure();
    let mut v = Vec::new();
    for (from, deps) in graph {
        let Some(allowed) = closure.get(from.as_str()) else {
            v.push(Violation::UnknownCrate(from.clone()));
            continue;
        };
        for to in deps {
            let language_free_violation = LANGUAGE_FREE.contains(&from.as_str());
            if language_free_violation || !allowed.contains(to.as_str()) {
                v.push(Violation::IllegalEdge {
                    from: from.clone(),
                    to: to.clone(),
                });
            }
        }
    }
    v
}

pub(crate) fn run(root: &Path) -> Result<(), String> {
    let pkgs: BTreeMap<String, Package> = workspace_packages(root)?;
    let graph: BTreeMap<String, BTreeSet<String>> = pkgs
        .values()
        .map(|p| (p.name.clone(), p.workspace_deps.clone()))
        .collect();
    let violations = check(&graph);
    if violations.is_empty() {
        println!(
            "layering: ok ({} crates, {} workspace edges)",
            graph.len(),
            graph.values().map(BTreeSet::len).sum::<usize>()
        );
        Ok(())
    } else {
        for x in &violations {
            eprintln!("layering: {x}");
        }
        Err(format!("{} layering violation(s)", violations.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(edges: &[(&str, &[&str])]) -> BTreeMap<String, BTreeSet<String>> {
        edges
            .iter()
            .map(|(a, bs)| (a.to_string(), bs.iter().map(|b| b.to_string()).collect()))
            .collect()
    }

    #[test]
    fn the_plan_graph_itself_is_legal() {
        assert!(check(&g(PERMITTED)).is_empty());
    }

    #[test]
    fn transitive_edges_are_permitted() {
        assert!(check(&g(&[("ryo-sema", &["ryo-base", "ryo-syntax"])])).is_empty());
        assert!(check(&g(&[("ryo-vm", &["ryo-base", "ryo-sema", "ryo-rt"])])).is_empty());
    }

    #[test]
    fn planted_illegal_edge_fails() {
        let v = check(&g(&[("ryo-syntax", &["ryo-sema"])]));
        assert_eq!(
            v,
            vec![Violation::IllegalEdge {
                from: "ryo-syntax".into(),
                to: "ryo-sema".into()
            }]
        );
    }

    #[test]
    fn runtime_may_not_reach_the_front_end() {
        assert!(!check(&g(&[("ryo-rt", &["ryo-syntax"])])).is_empty());
        assert!(!check(&g(&[("ryo-std", &["ryo-sema"])])).is_empty());
    }

    #[test]
    fn transport_and_pg_know_no_workspace_crate() {
        assert!(!check(&g(&[("ryo-http", &["ryo-base"])])).is_empty());
        assert!(!check(&g(&[("ryo-pg", &["ryo-rt"])])).is_empty());
        assert!(!check(&g(&[("ryo-pg", &["ryo-metrics"])])).is_empty());
    }

    #[test]
    fn the_signature_manifest_is_a_leaf_on_ryo_base() {
        assert!(check(&g(&[("ryo-sig", &["ryo-base"])])).is_empty());
        assert_eq!(
            check(&g(&[("ryo-sig", &["ryo-syntax"])])),
            vec![Violation::IllegalEdge {
                from: "ryo-sig".into(),
                to: "ryo-syntax".into()
            }]
        );
    }

    #[test]
    fn the_checker_and_the_driver_read_the_manifest_and_the_runtime_does_not() {
        for reader in ["ryo-sema", "ryo-std", "ryo-driver"] {
            assert!(check(&g(&[(reader, &["ryo-sig"])])).is_empty(), "{reader}");
        }
        assert_eq!(
            check(&g(&[("ryo-rt", &["ryo-sig"])])),
            vec![Violation::IllegalEdge {
                from: "ryo-rt".into(),
                to: "ryo-sig".into()
            }]
        );
    }

    #[test]
    fn the_plans_are_a_leaf_on_ryo_base() {
        assert!(check(&g(&[("ryo-plan", &["ryo-base"])])).is_empty());
        for above in ["ryo-sema", "ryo-ir", "ryo-rt"] {
            assert_eq!(
                check(&g(&[("ryo-plan", &[above])])),
                vec![Violation::IllegalEdge {
                    from: "ryo-plan".into(),
                    to: above.into()
                }]
            );
        }
    }

    #[test]
    fn who_makes_and_who_runs_a_plan_reads_it_without_the_image() {
        for reader in [
            "ryo-sema",
            "ryo-ir",
            "ryo-codec",
            "ryo-data",
            "ryo-web",
            "ryo-jobs",
            "ryo-out",
            "ryo-driver",
        ] {
            assert!(check(&g(&[(reader, &["ryo-plan"])])).is_empty(), "{reader}");
        }
        for stranger in ["ryo-rt", "ryo-std", "ryo-http", "ryo-pg", "ryo-syntax"] {
            assert!(
                !check(&g(&[(stranger, &["ryo-plan"])])).is_empty(),
                "{stranger}"
            );
        }
        for runtime in ["ryo-codec", "ryo-data", "ryo-web", "ryo-jobs", "ryo-out"] {
            assert!(
                !check(&g(&[(runtime, &["ryo-ir"])])).is_empty(),
                "{runtime}"
            );
        }
    }

    #[test]
    fn unknown_crate_fails() {
        assert_eq!(
            check(&g(&[("ryo-new", &[])])),
            vec![Violation::UnknownCrate("ryo-new".into())]
        );
    }
}
