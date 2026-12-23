//! The rules of codec programs.

use super::{Checked, Checker, distinct, named, rule, scale, there};
use crate::codec::{Check, CodecPlan, Field, Limit, OF_EVERY_ERROR, Presence, Shape};

impl Checker<'_> {
    pub(super) fn codec_plan(&self, p: &CodecPlan) -> Checked {
        rule(!p.nodes.is_empty(), "a codec program without a node")?;
        let count = p.nodes.len();
        for (own, node) in p.nodes.iter().enumerate() {
            let earlier = |n: u32| {
                there("node", n, count)?;
                rule(
                    (n as usize) < own,
                    "a node that names itself or a later one",
                )
            };
            let fields = |fields: &[Field]| {
                let names = fields.iter().map(|f| &f.name);
                distinct(names, "two fields of one name")?;
                fields.iter().try_for_each(|f| {
                    named(&f.name)?;
                    earlier(f.node)?;
                    match f.presence {
                        Presence::Required | Presence::Optional => Ok(()),
                        Presence::Default(d) => self.default(d),
                    }
                })
            };
            self.ty(node.ty)?;
            match &node.shape {
                Shape::Leaf => {}
                Shape::Id(t) => self.table(*t)?,
                Shape::List(n) => earlier(*n)?,
                Shape::Map { key, value } => {
                    earlier(*key)?;
                    earlier(*value)?;
                }
                Shape::Record(f) => fields(f)?,
                Shape::Enum(cases) => {
                    distinct(cases.iter().map(|c| &c.name), "two cases of one name")?;
                    cases.iter().try_for_each(|c| {
                        named(&c.name)?;
                        // The case itself is written under that name.
                        rule(
                            c.fields.iter().all(|f| *f.name != *"type"),
                            "a field of a case that is called `type`",
                        )?;
                        fields(&c.fields)
                    })?;
                }
                Shape::Error {
                    name,
                    status,
                    fields: f,
                } => {
                    named(name)?;
                    rule(
                        (400..=599).contains(status),
                        "an error whose status is that of no failure",
                    )?;
                    rule(
                        f.iter().all(|f| !OF_EVERY_ERROR.contains(&&*f.name)),
                        "a field of an error with a name that every error has",
                    )?;
                    fields(f)?;
                }
                Shape::Program(p) => self.codec(*p)?,
            }
            node.checks.iter().try_for_each(|c| match c {
                Check::Limit(Limit::Scale(n)) => scale(Some(*n)),
                Check::Limit(Limit::Range { .. } | Limit::Count { .. }) => Ok(()),
                Check::Pattern(p) => self.pattern(*p),
                Check::Require { test, message: _ } => self.function(*test),
            })?;
        }
        Ok(())
    }
}
