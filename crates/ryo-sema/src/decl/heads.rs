//! What stands at the root of an alias, as the trees tell it.
//!
//! Two questions about an alias come before its contents. A column of a table
//! asks whether its type is another table, and must not wait for contents
//! that need the table. And a type parameter that an alias of a nullable type
//! is put into gives one `?`, not two: the type table sees that once it is
//! settled, and what is written out of a declaration before then has to say
//! the same.

use super::look::DefSet;
use super::read::{Meaning, Meanings, last_name};
use super::source::{Place, Sources};
use super::tree::{At, Tree, is_type};
use crate::ty::{DeclKind, DefId, IdMap, Types};
use ryo_syntax::kinds::SyntaxKind;

/// The root of a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Root {
    /// A row of this table.
    Table(DefId),
    /// A type parameter of the alias, by its place.
    Param(u32),
    /// Anything else, or something that is refused.
    Other,
}

/// What a type is at its root, and whether `null` is one of its values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Head {
    pub(super) root: Root,
    pub(super) is_nullable: bool,
}

impl Head {
    const OTHER: Head = Head {
        root: Root::Other,
        is_nullable: false,
    };
}

/// The heads of all aliases.
#[derive(Debug, Clone, Default)]
pub(super) struct Heads(IdMap<DefId, Head>);

/// A place in a type that is read, and what is known of the type so far.
#[derive(Clone, Copy)]
struct Frame {
    alias: Option<DefId>,
    place: Place,
    is_nullable: bool,
}

impl Heads {
    /// Reads the heads of all aliases. `broken` are those that reach
    /// themselves in another way, and stand for the error type.
    pub(super) fn read(types: &Types, sources: &Sources<'_>, broken: &DefSet) -> Heads {
        let mut heads = Heads::default();
        let mut open = DefSet::default();
        for &(def, _) in &sources.declarations {
            if sources.kind_of(def) == Some(DeclKind::Alias)
                && heads.0.get(def).is_none()
                && let Some(frame) = heads.frame(sources, def, broken)
            {
                open.insert(def);
                heads.run(types, sources, broken, frame, &mut open);
            }
        }
        heads
    }

    /// The head of an alias.
    pub(super) fn of(&self, alias: DefId) -> Head {
        self.0.get(alias).copied().unwrap_or(Head::OTHER)
    }

    /// The head of a type that is written in a tree.
    pub(super) fn at(
        &mut self,
        types: &Types,
        sources: &Sources<'_>,
        broken: &DefSet,
        place: Place,
        at: At,
    ) -> Head {
        let frame = Frame {
            alias: None,
            place: Place { at, ..place },
            is_nullable: false,
        };
        self.run(types, sources, broken, frame, &mut DefSet::default())
    }

    fn frame(&mut self, sources: &Sources<'_>, def: DefId, broken: &DefSet) -> Option<Frame> {
        let place = sources.place(def).filter(|_| !broken.contains(def));
        let target = place.and_then(|place| {
            let at = sources.source(place).tree.after(place.at, SyntaxKind::EQ)?;
            Some(Place { at, ..place })
        });
        if target.is_none() {
            self.0.insert(def, Head::OTHER);
        }
        target.map(|place| Frame {
            alias: Some(def),
            place,
            is_nullable: false,
        })
    }

    /// Reads down to the root of a type, and of the aliases on the way, each
    /// once.
    fn run(
        &mut self,
        types: &Types,
        sources: &Sources<'_>,
        broken: &DefSet,
        first: Frame,
        open: &mut DefSet,
    ) -> Head {
        let mut stack = vec![first];
        let mut found = Head::OTHER;
        while let Some(frame) = stack.last_mut() {
            let head = match step(types, sources, frame) {
                Step::Further => continue,
                Step::Root(root) => Head {
                    root,
                    is_nullable: frame.is_nullable,
                },
                Step::Alias(def) => match self.0.get(def).copied() {
                    Some(Head {
                        root: Root::Param(n),
                        is_nullable,
                    }) => {
                        frame.is_nullable |= is_nullable;
                        let tree = &sources.source(frame.place).tree;
                        if let Some(at) = arg(tree, frame.place.at, n) {
                            frame.place.at = at;
                            continue;
                        }
                        Head::OTHER
                    }
                    Some(head) => Head {
                        root: head.root,
                        is_nullable: frame.is_nullable | head.is_nullable,
                    },
                    // It leads to itself, and stands for the error type.
                    None if open.contains(def) => Head::OTHER,
                    None => {
                        if let Some(next) = self.frame(sources, def, broken) {
                            open.insert(def);
                            stack.push(next);
                        }
                        continue;
                    }
                },
            };
            match frame.alias {
                Some(def) => {
                    self.0.insert(def, head);
                }
                None => found = head,
            }
            stack.pop();
        }
        found
    }
}

enum Step {
    /// The frame has moved on.
    Further,
    Root(Root),
    /// The name of an alias, with as many arguments as it takes.
    Alias(DefId),
}

/// Looks at one node of a type.
fn step(types: &Types, sources: &Sources<'_>, frame: &mut Frame) -> Step {
    use SyntaxKind as K;
    let source = sources.source(frame.place);
    let (tree, at) = (&source.tree, frame.place.at);
    match tree.kind(at) {
        K::TYPE | K::TYPE_ATOM => {
            frame.is_nullable |= tree.kind(at) == K::TYPE;
            let mut inside = tree.children(at);
            match inside.find(|&one| is_type(tree.kind(one))) {
                Some(inner) => {
                    frame.place.at = inner;
                    Step::Further
                }
                None => Step::Root(Root::Other),
            }
        }
        // Conditions fit neither a row nor a type parameter, and leave the
        // type as it is.
        K::UPPER | K::QUAL_UPPER | K::NAMED_TYPE if tree.child(at, K::TYPE_PROJ).is_none() => {
            let name = last_name(tree, at);
            let args = tree.child(at, K::TYPE_ARGS);
            let args = args.map_or(0, |list| args_in(tree, list).count());
            match source.names.meaning(tree.start(name), tree.word(name)) {
                Meaning::Param { index, .. } if args == 0 => Step::Root(Root::Param(index)),
                Meaning::Declared(def) if args == types.decl_params(def).len() => {
                    match types.decl_kind(def) {
                        Some(DeclKind::Table) => Step::Root(Root::Table(def)),
                        Some(DeclKind::Alias) => Step::Alias(def),
                        _ => Step::Root(Root::Other),
                    }
                }
                _ => Step::Root(Root::Other),
            }
        }
        _ => Step::Root(Root::Other),
    }
}

/// The type arguments in a list.
pub(super) fn args_in<'t>(tree: &'t Tree<'_>, list: At) -> impl Iterator<Item = At> + 't {
    use SyntaxKind::{COMMA, GT, LT};
    let all = tree.children(list);
    all.filter(|&one| !matches!(tree.kind(one), COMMA | GT | LT))
}

fn arg(tree: &Tree<'_>, at: At, n: u32) -> Option<At> {
    let list = tree.child(at, SyntaxKind::TYPE_ARGS)?;
    args_in(tree, list).nth(n as usize)
}
