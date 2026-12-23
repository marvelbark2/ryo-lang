//! The rules of codec programs.

use super::{Checked, Checker, named, rule, there};
use crate::codec::{Check, CodecPlan, Field, Presence, Shape};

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
                Shape::Enum(cases) => cases.iter().try_for_each(|c| {
                    named(&c.name)?;
                    fields(&c.fields)
                })?,
                Shape::Error {
                    name,
                    status: _,
                    fields: f,
                } => {
                    named(name)?;
                    fields(f)?;
                }
                Shape::Program(p) => self.codec(*p)?,
            }
            node.checks.iter().try_for_each(|c| match c {
                Check::Limit(_) => Ok(()),
                Check::Pattern(p) => self.pattern(*p),
                Check::Require { test, message: _ } => self.function(*test),
            })?;
        }
        Ok(())
    }
}
