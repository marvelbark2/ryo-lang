//! Reads the plan that `EXPLAIN (FORMAT JSON)` gives.

use std::collections::BTreeSet;
use std::fmt;

use serde_json::{Map, Value};

/// A table, a materialized view or a foreign table, by the names that the
/// plan has for it.
///
/// They are plain names, not quoted for SQL. The schema of a temporary table
/// is `pg_temp`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Relation {
    schema: Box<str>,
    name: Box<str>,
}

impl Relation {
    /// The schema.
    pub fn schema(&self) -> &str {
        &self.schema
    }

    /// The name in the schema.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// `schema.name`, for people: without quotes.
impl fmt::Display for Relation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.schema, self.name)
    }
}

/// What a statement does to a table that it writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Operation {
    /// `INSERT`, with `ON CONFLICT DO UPDATE` too, which may change rows that
    /// are there.
    Insert,
    /// `UPDATE`.
    Update,
    /// `DELETE`.
    Delete,
    /// `MERGE`, which may do each of the others.
    Merge,
}

/// One table that a statement writes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Write {
    relation: Relation,
    operation: Operation,
}

impl Write {
    /// The table.
    pub fn relation(&self) -> &Relation {
        &self.relation
    }

    /// What is done to it.
    pub fn operation(&self) -> Operation {
        self.operation
    }
}

/// What the server's plan says about the tables of a statement: which it reads
/// and which it writes (§20.3(4)).
///
/// [What no plan shows](super::Checker#what-no-plan-shows) is not here
/// either. The tables are sorted and each stands once, because the order of a
/// plan changes with the statistics of the tables.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueryPlan {
    plans: usize,
    reads: Box<[Relation]>,
    writes: Box<[Write]>,
    locks_rows: bool,
    commands: Box<[Box<str>]>,
}

impl QueryPlan {
    /// The number of plans. It is one for a common statement. Rules
    /// (`CREATE RULE`) can add more or leave none; and none belongs to the
    /// empty statement and to a command.
    pub fn plans(&self) -> usize {
        self.plans
    }

    /// The tables that are read. A table that is written is among them only if
    /// it is read as well: by an `UPDATE` or a `DELETE`, which look for its
    /// rows, but not by an `INSERT`.
    pub fn reads(&self) -> &[Relation] {
        &self.reads
    }

    /// The tables that are written. For a partitioned table, or one with
    /// children, these are the table that the statement names and those of its
    /// parts that an `UPDATE` or a `DELETE` goes through.
    pub fn writes(&self) -> &[Write] {
        &self.writes
    }

    /// Whether rows are locked (`FOR UPDATE`, `FOR SHARE` and the two between).
    /// That changes no data, but a transaction that may only read refuses it.
    pub fn locks_rows(&self) -> bool {
        self.locks_rows
    }

    /// What the server has no plan for, as it calls it: `Notify` for a
    /// `NOTIFY`, also one that a rule adds, and `Utility Statement` for every
    /// other command (`CREATE TABLE`, `TRUNCATE`, `SET`, `SHOW`, …). Nothing is
    /// known of its tables.
    pub fn commands(&self) -> &[Box<str>] {
        &self.commands
    }

    /// Whether every part is a plan that writes no table.
    pub(super) fn only_reads(&self) -> bool {
        self.plans > 0 && self.writes.is_empty() && self.commands.is_empty()
    }

    /// Reads the server's answer: a list, since rules can make several
    /// statements of the one, or none. The error says what is wrong with it. An
    /// answer is refused rather than read in part, since the caller takes a
    /// table that is not named for one that is not touched.
    pub(super) fn read(json: &[u8]) -> Result<QueryPlan, String> {
        // `serde_json` refuses what is nested deeper than 128 levels, two for
        // each level of the plan, so this and the drop of the value need no
        // more of the stack than that.
        let document: Value = serde_json::from_slice(json).map_err(|error| error.to_string())?;
        let items = document.as_array().ok_or("it is no list")?;
        let mut commands = Vec::new();
        let mut nodes = Vec::new();
        for item in items {
            match item {
                Value::String(command) => commands.push(command.as_str().into()),
                item => nodes.push(item.get("Plan").ok_or("an item has no plan")?),
            }
        }
        let plans = nodes.len();
        let (mut reads, mut writes) = (BTreeSet::new(), BTreeSet::new());
        let mut locks_rows = false;
        while let Some(node) = nodes.pop() {
            let node = node.as_object().ok_or("a node is no object")?;
            match text(node, "Node Type").ok_or("a node has no type")? {
                "ModifyTable" => {
                    let operation = operation(node)?;
                    let targets = list(node, "Target Tables")?;
                    for target in std::iter::once(Some(node))
                        .chain(targets.iter().map(|target| target.as_object()))
                    {
                        let relation = target.and_then(relation).ok_or("a target has no name")?;
                        writes.insert(Write {
                            relation,
                            operation,
                        });
                    }
                }
                kind => {
                    locks_rows |= kind == "LockRows";
                    if node.contains_key("Relation Name") {
                        reads.insert(relation(node).ok_or("a table has no schema")?);
                    }
                }
            }
            nodes.extend(list(node, "Plans")?);
        }
        Ok(QueryPlan {
            plans,
            reads: reads.into_iter().collect(),
            writes: writes.into_iter().collect(),
            locks_rows,
            commands: commands.into(),
        })
    }
}

fn text<'a>(node: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    node.get(key)?.as_str()
}

fn list<'a>(node: &'a Map<String, Value>, key: &str) -> Result<&'a [Value], String> {
    match node.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(_) => Err(format!("`{key}` is no list")),
    }
}

fn relation(node: &Map<String, Value>) -> Option<Relation> {
    Some(Relation {
        schema: text(node, "Schema")?.into(),
        name: text(node, "Relation Name")?.into(),
    })
}

fn operation(node: &Map<String, Value>) -> Result<Operation, String> {
    match text(node, "Operation") {
        Some("Insert") => Ok(Operation::Insert),
        Some("Update") => Ok(Operation::Update),
        Some("Delete") => Ok(Operation::Delete),
        Some("Merge") => Ok(Operation::Merge),
        other => Err(format!(
            "a table is written by an unknown operation: {other:?}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(json: &str) -> Result<QueryPlan, String> {
        QueryPlan::read(json.as_bytes())
    }

    fn names(relations: &[Relation]) -> Vec<String> {
        relations.iter().map(Relation::to_string).collect()
    }

    /// `depth` nodes, each below the one before.
    fn nested(depth: usize) -> String {
        let open = r#"{"Node Type":"Limit","Plans":["#.repeat(depth - 1);
        let leaf = r#"{"Node Type":"Seq Scan","Relation Name":"t","Schema":"public"}"#;
        format!(r#"[{{"Plan":{open}{leaf}{}}}]"#, "]}".repeat(depth - 1))
    }

    #[test]
    fn a_plan_is_read_at_every_depth() {
        let plan = read(&nested(60)).unwrap();
        assert_eq!(
            (plan.plans(), names(plan.reads())),
            (1, vec!["public.t".into()])
        );
        assert!(plan.only_reads());
    }

    /// A stack has an end, and a plan can be of any depth. Neither the reader
    /// nor the drop of what it read may come to that end.
    #[test]
    fn a_plan_too_deep_is_an_error() {
        for depth in [64, 1_000, 1_000_000] {
            let error = read(&nested(depth)).unwrap_err();
            assert!(error.contains("recursion"), "{error}");
        }
    }

    #[test]
    fn what_is_no_plan_is_an_error() {
        for json in [
            "",
            "{}",
            "[1]",
            "[{}]",
            r#"[{"Plan":[]}]"#,
            r#"[{"Plan":{}}]"#,
            r#"[{"Plan":{"Node Type":"Seq Scan","Relation Name":"t"}}]"#,
            r#"[{"Plan":{"Node Type":"Limit","Plans":{}}}]"#,
            r#"[{"Plan":{"Node Type":"ModifyTable","Operation":"Insert"}}]"#,
            r#"[{"Plan":{"Node Type":"ModifyTable","Relation Name":"t","Schema":"s"}}]"#,
            r#"[{"Plan":{"Node Type":"ModifyTable","Operation":"Truncate","Relation Name":"t","Schema":"s"}}]"#,
            r#"[{"Plan":{"Node Type":"ModifyTable","Operation":"Update","Relation Name":"t","Schema":"s","Target Tables":[7]}}]"#,
        ] {
            assert!(read(json).is_err(), "{json}");
        }
    }

    #[test]
    fn nothing_and_commands_are_no_plans() {
        assert_eq!(read("[]").unwrap(), QueryPlan::default());
        let plan = read(r#"["Utility Statement", "Notify"]"#).unwrap();
        assert_eq!(
            plan.commands(),
            ["Utility Statement".into(), "Notify".into()]
        );
        assert_eq!(plan.plans(), 0);
        assert!(!plan.only_reads());
        // One that a rule adds to a plan which only reads.
        let scan = r#"{"Plan":{"Node Type":"Seq Scan","Relation Name":"t","Schema":"s"}}"#;
        assert!(read(&format!("[{scan}]")).unwrap().only_reads());
        let plan = read(&format!(r#"[{scan},"Notify"]"#)).unwrap();
        assert_eq!((plan.plans(), plan.commands().len()), (1, 1));
        assert!(!plan.only_reads());
    }
}
