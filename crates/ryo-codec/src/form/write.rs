//! From a value back to the pairs that give it.

use ryo_rt::abi::{Fault, FaultKind, Item, Val};
use ryo_rt::desc::{DescId, DescTable};
use ryo_rt::text::{TextBuilder, form};

use super::pairs::Pairs;
use super::tree::{Carried, carried};
use crate::text::location;
use crate::text::{FieldsId, Node, NodeId, Program, Shape};

/// The pairs of `value`, a value of `program`: for the query string of a
/// client, or to fill in a form again. Its keys begin with `name`, or are the
/// fields of the record that it is.
///
/// What is absent or `null` is left out, as is a `secret`, a file and whatever
/// a form cannot carry. A list of scalars repeats its key, and the records of
/// a list are numbered from 0. [This module's parent](super) tells which
/// values do not come back from their pairs.
///
/// The fault `internal` if `value` is none of `program`, or if there is no
/// name for one that has no fields.
pub fn pairs_of(
    descs: &DescTable,
    program: &Program,
    name: Option<&str>,
    value: Item<'_>,
) -> Result<Pairs<'static>, Fault> {
    let mut writer = Writer {
        descs,
        program,
        pairs: Pairs::new(),
        key: name.unwrap_or_default().to_owned(),
        text: TextBuilder::new(),
        frames: Vec::new(),
    };
    if name.is_none() && !matches!(program[program.root()].shape, Shape::Record(_)) {
        return Err(internal("a value without fields needs a name"));
    }
    writer.value(program.root(), value)?;
    writer.walk()?;
    Ok(writer.pairs)
}

fn internal(message: &'static str) -> Fault {
    Fault::new(FaultKind::Internal, message)
}

/// A record or a list of records whose parts are being written.
struct Frame<'v> {
    value: Val<'v>,
    /// The fields of the record, or the node of the elements.
    of: Of,
    next: usize,
    /// The length of the key of the value itself.
    key: usize,
}

#[derive(Clone, Copy)]
enum Of {
    Record(FieldsId),
    List(NodeId),
}

struct Writer<'a, 'v> {
    descs: &'a DescTable,
    program: &'a Program,
    pairs: Pairs<'static>,
    /// The key of what is being written.
    key: String,
    text: TextBuilder,
    frames: Vec<Frame<'v>>,
}

impl<'v> Writer<'_, 'v> {
    fn walk(&mut self) -> Result<(), Fault> {
        while let Some(frame) = self.frames.last_mut() {
            self.key.truncate(frame.key);
            let i = frame.next;
            frame.next += 1;
            let (node, item) = match frame.of {
                Of::Record(fields) => {
                    let Some(field) = self.program[fields].list.get(i) else {
                        self.frames.pop();
                        continue;
                    };
                    let item = frame.value.field(field.slot as usize);
                    let item = item.ok_or_else(|| internal("a record lacks a field"))?;
                    if !self.key.is_empty() {
                        self.key.push('.');
                    }
                    self.key.push_str(&field.name);
                    (field.node, item)
                }
                Of::List(elem) => {
                    let Some(item) = frame.value.list_get(i) else {
                        self.frames.pop();
                        continue;
                    };
                    self.key.push('.');
                    self.key.push_str(&i.to_string());
                    (elem, item)
                }
            };
            self.value(node, item)?;
        }
        Ok(())
    }

    /// Writes a value under the present key, or enters it.
    fn value(&mut self, node: NodeId, item: Item<'v>) -> Result<(), Fault> {
        if item.is_null() {
            return Ok(());
        }
        let object = || item.as_obj().ok_or_else(|| internal("no object is there"));
        let of = match carried(self.program, node) {
            Carried::Nothing => return Ok(()),
            Carried::One => return self.one(&self.program[node], item),
            Carried::Many(elem) => {
                let list = object()?;
                let elem = &self.program[elem];
                let mut i = 0;
                while let Some(item) = list.list_get(i) {
                    self.one(elem, item)?;
                    i += 1;
                }
                return Ok(());
            }
            Carried::Record(fields) => Of::Record(fields),
            Carried::Records(elem, _) => Of::List(elem),
        };
        self.frames.push(Frame {
            value: object()?,
            of,
            next: 0,
            key: self.key.len(),
        });
        Ok(())
    }

    /// Writes a value without parts, if it has a text to write.
    fn one(&mut self, node: &Node, item: Item<'v>) -> Result<(), Fault> {
        if item.is_null() || node.shape == Shape::File || node.desc == DescId::SECRET {
            return Ok(());
        }
        let unfit = || internal("a value is not of its type");
        let text = if let Shape::Location(_) = node.shape {
            let text = item.as_obj().and_then(location::text_of);
            text.ok_or_else(unfit)?.to_owned()
        } else {
            self.text.clear();
            let desc = &self.descs[node.desc];
            if !form::write(desc, item, node.scale(), &mut self.text) {
                return Err(unfit());
            }
            let text = self.text.finish().map_err(Fault::from)?;
            text.to_owned()
        };
        self.pairs.push_any(self.key.clone(), text);
        Ok(())
    }
}
