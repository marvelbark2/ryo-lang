//! Which pair fills which field: the first half of [`super::read()`].
//!
//! The program is a graph, since types can contain themselves, and what a form
//! fills is a tree that its keys unroll. Each record that a known key leads
//! into has a run of slots here, one for each field, and each list of records
//! a number, under which its elements stand in one tree of their own, ordered
//! by list and index.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::ops::Range;

use super::pairs::{BadRequest, Pairs};
use crate::text::{FieldsId, MAX_FIELDS, NodeId, Program, Shape, index_order};

/// How many records and lists a value may have inside one another
/// (*interim*), the whole being the first.
pub const MAX_DEPTH: usize = 64;

/// What a form can carry of the values of a node.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Carried {
    /// Nothing (§15.4(7)).
    Nothing,
    /// One value under the key itself.
    One,
    /// A list of such values, under the same key.
    Many(NodeId),
    /// A record, with a key for each field.
    Record(FieldsId),
    /// A list of records, with an index before the key of each field.
    Records(NodeId, FieldsId),
}

pub(super) fn carried(program: &Program, node: NodeId) -> Carried {
    let one = |shape: &Shape| {
        matches!(
            shape,
            Shape::Text | Shape::Id(_) | Shape::Location(_) | Shape::File
        )
    };
    match &program[node].shape {
        shape if one(shape) => Carried::One,
        Shape::Record(fields) => Carried::Record(*fields),
        Shape::List(elem) => match &program[*elem].shape {
            shape if one(shape) => Carried::Many(*elem),
            Shape::Record(fields) => Carried::Records(*elem, *fields),
            _ => Carried::Nothing,
        },
        _ => Carried::Nothing,
    }
}

/// What the keys give for a place.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Slot {
    /// No known key leads there.
    Empty,
    /// These pairs, the first and the last of them ([`Tree::after`]). Only the
    /// last counts for a place that is no list.
    Pairs { first: u32, last: u32 },
    /// A record, by where its slots begin.
    Record(usize),
    /// A list of records, by its number.
    List(u32),
}

/// An index as it was submitted, ordered as a number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Index<'a>(&'a str);

impl PartialOrd for Index<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Index<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        index_order(self.0, other.0)
    }
}

/// An element of a list of records.
#[derive(Clone, Copy, Debug)]
pub(super) struct Element<'a> {
    /// Its index, as it was submitted.
    pub(super) index: &'a str,
    /// Where the slots of the record begin.
    pub(super) slots: usize,
}

/// What the pairs of a form fill.
#[derive(Debug)]
pub(super) struct Tree<'a> {
    /// What stands at the whole value.
    pub(super) top: Slot,
    /// The slots of all records that a known key leads into, each with a run
    /// of them, one for each field.
    slots: Vec<Slot>,
    /// The elements of all lists of records, each list with a run of them, in
    /// the order of their indices.
    elements: Vec<Element<'a>>,
    /// Where the run of each list begins, and at last where they end. Empty if
    /// there are no lists.
    lists: Vec<usize>,
    /// For each pair the next one under the same key. Empty as long as no list
    /// has a second value.
    following: Vec<u32>,
}

/// While a tree is made: the elements of all lists, by the number of the list
/// and the index.
type Elements<'a> = BTreeMap<(u32, Index<'a>), usize>;

/// A step from a record into one of its fields, from the element with this
/// index if a list of records is there.
#[derive(Clone, Copy, Debug)]
struct Step<'a> {
    index: Option<&'a str>,
    /// How many fields the record has.
    fields: usize,
    field: usize,
}

impl<'a> Tree<'a> {
    /// Finds the place of every pair in the value of `program`, whose keys
    /// begin with `name`, or with its fields if there is none.
    pub(super) fn of(
        program: &Program,
        name: Option<&str>,
        pairs: &'a Pairs<'_>,
    ) -> Result<Tree<'a>, BadRequest> {
        let mut tree = Tree {
            top: Slot::Empty,
            slots: Vec::new(),
            elements: Vec::new(),
            lists: Vec::new(),
            following: Vec::new(),
        };
        let mut elements = Elements::new();
        let mut lists = 0;
        let mut way = Vec::new();
        let mut guess = 0;
        for (pair, (key, _)) in (0..).zip(pairs.iter()) {
            way.clear();
            if known(program, name, key, &mut guess, &mut way)?.is_some() {
                let place = tree.place(&way, &mut elements, &mut lists)?;
                tree.give(place, pair, pairs.len());
            }
        }
        // The lists have their numbers in the order in which they got their
        // first element, so none is left out here.
        tree.elements.reserve_exact(elements.len());
        for ((list, Index(index)), slots) in elements {
            if tree.lists.len() == list as usize {
                tree.lists.push(tree.elements.len());
            }
            tree.elements.push(Element { index, slots });
        }
        if !tree.lists.is_empty() {
            tree.lists.push(tree.elements.len());
        }
        Ok(tree)
    }

    /// The place at the end of `way`, with the records and elements that lead
    /// there. `None` is that of the whole value.
    fn place(
        &mut self,
        way: &[Step<'a>],
        elements: &mut Elements<'a>,
        lists: &mut u32,
    ) -> Result<Option<usize>, BadRequest> {
        let mut at = None;
        for step in way {
            let there = *self.slot(at);
            let record = match (step.index, there) {
                (None, Slot::Record(slots)) => slots,
                (None, _) => {
                    let slots = self.new_record(step.fields)?;
                    *self.slot(at) = Slot::Record(slots);
                    slots
                }
                (Some(index), _) => {
                    let list = match there {
                        Slot::List(list) => list,
                        _ => {
                            let list = *lists;
                            *lists += 1;
                            *self.slot(at) = Slot::List(list);
                            list
                        }
                    };
                    match elements.entry((list, Index(index))) {
                        Entry::Occupied(slots) => *slots.get(),
                        Entry::Vacant(new) => *new.insert(self.new_record(step.fields)?),
                    }
                }
            };
            at = Some(record + step.field);
        }
        Ok(at)
    }

    fn slot(&mut self, at: Option<usize>) -> &mut Slot {
        match at {
            None => &mut self.top,
            Some(at) => &mut self.slots[at],
        }
    }

    fn new_record(&mut self, fields: usize) -> Result<usize, BadRequest> {
        let slots = self.slots.len();
        if fields > MAX_FIELDS - slots {
            return Err(BadRequest::TooManyFields);
        }
        self.slots.resize(slots + fields, Slot::Empty);
        Ok(slots)
    }

    /// Adds a pair to what a place has.
    fn give(&mut self, place: Option<usize>, pair: u32, pairs: usize) {
        let slot = self.slot(place);
        match *slot {
            Slot::Pairs { first, last } => {
                *slot = Slot::Pairs { first, last: pair };
                if self.following.is_empty() {
                    self.following.resize(pairs, 0);
                }
                self.following[last as usize] = pair;
            }
            _ => {
                *slot = Slot::Pairs {
                    first: pair,
                    last: pair,
                };
            }
        }
    }

    /// What the keys give for the field number `field` of the record whose
    /// slots begin at `slots`.
    pub(super) fn field(&self, slots: usize, field: usize) -> Slot {
        self.slots[slots + field]
    }

    /// The elements of a list, as places for [`Tree::element`].
    pub(super) fn list(&self, list: u32) -> Range<usize> {
        self.lists[list as usize]..self.lists[list as usize + 1]
    }

    /// One of them.
    pub(super) fn element(&self, at: usize) -> Element<'a> {
        self.elements[at]
    }

    /// The pair after `pair` under the same key, whose last one is `last`.
    pub(super) fn after(&self, pair: u32, last: u32) -> Option<u32> {
        (pair != last).then(|| self.following[pair as usize])
    }
}

/// The node of the value that a form gives under `key` for an input of
/// `program`, whose keys begin with `name`, or are its fields if there is none.
/// It is found as [`read()`](super::read()) finds it, so whoever shows again what
/// was submitted sees here what it was submitted for: a `secret` or a file,
/// which must not be shown, or nothing.
///
/// For a key that is repeated for each value of a list this is the node of the
/// **list**, and what each value is says that of its elements
/// ([`Shape::List`]). `None` for a key that [`read()`](super::read()) passes over,
/// and for one that it refuses, which leads too deep: one of another input, the
/// name of a record or of a list of records alone, a field that is not there or
/// that a form cannot carry.
pub fn node_of(program: &Program, name: Option<&str>, key: &str) -> Option<NodeId> {
    known(program, name, key, &mut 0, &mut Vec::new())
        .ok()
        .flatten()
}

/// The node that `key` leads to, if it is known: if a form can carry the value.
/// The steps to it are put into `way`. `guess` is the field of the whole that
/// the key may name, which is the one after the last: forms are mostly sent as
/// they are declared.
///
/// A key that leads through too many records and lists is refused, but only if
/// it is known. So it is read to its end, whatever its depth.
fn known<'a>(
    program: &Program,
    name: Option<&str>,
    key: &'a str,
    guess: &mut usize,
    way: &mut Vec<Step<'a>>,
) -> Result<Option<NodeId>, BadRequest> {
    let mut parts = Parts(Some(key));
    if name.is_some() && parts.next() != name {
        return Ok(None);
    }
    let mut node = program.root();
    let mut depth = 0;
    loop {
        let (index, fields) = match carried(program, node) {
            Carried::Nothing => return Ok(None),
            Carried::One | Carried::Many(_) if parts.next().is_some() => return Ok(None),
            Carried::One => break,
            Carried::Many(_) => {
                depth += 1;
                break;
            }
            Carried::Record(fields) => {
                depth += 1;
                (None, fields)
            }
            Carried::Records(_, fields) => {
                depth += 2;
                let Some(index) = parts.next().filter(|i| is_index(i)) else {
                    return Ok(None);
                };
                (Some(index), fields)
            }
        };
        let Some(name) = parts.next() else {
            return Ok(None);
        };
        let fields = &program[fields];
        let field = match fields.list.get(*guess) {
            Some(f) if way.is_empty() && *f.name == *name => Some(*guess),
            _ => fields.find(name),
        };
        let Some(field) = field else {
            return Ok(None);
        };
        if way.is_empty() {
            *guess = field + 1;
        }
        // One that is too deep is refused, so its way is not needed.
        if depth <= MAX_DEPTH {
            way.push(Step {
                index,
                fields: fields.list.len(),
                field,
            });
        }
        node = fields.list[field].node;
    }
    if depth > MAX_DEPTH {
        return Err(BadRequest::TooDeep);
    }
    Ok(Some(node))
}

/// Whether `text` is an index: decimal digits, with no zero in front.
fn is_index(text: &str) -> bool {
    match text.as_bytes() {
        [b'0'] => true,
        [b'1'..=b'9', rest @ ..] => rest.iter().all(u8::is_ascii_digit),
        _ => false,
    }
}

/// The parts of a key, between its points.
struct Parts<'a>(Option<&'a str>);

impl<'a> Iterator for Parts<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        let key = self.0?;
        // Most keys are one short part.
        match key.bytes().position(|b| b == b'.') {
            None => self.0.take(),
            Some(at) => {
                self.0 = Some(&key[at + 1..]);
                Some(&key[..at])
            }
        }
    }
}
