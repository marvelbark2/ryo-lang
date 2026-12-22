//! The builder of images.

use std::collections::HashMap;

use super::constant::Constant;
use super::error::{ImageErrorKind, PartError};
use super::section::Section;
use super::{ContextEntry, Image, LetEntry, Parts, PlanEntry};
use crate::lir::abi::{NativeDecl, PlanSig};
use crate::lir::func::{Function, Signature};
use crate::lir::id::{
    ConstId, ContextId, FuncId, LetId, NativeId, PatternId, PlanId, SourceId, TypeId,
};
use crate::lir::rules::Env;
use crate::lir::ty::{Codecs, Direction, Format, Kind, TyRef, TypeEntry, TypeTable};

/// Collects the parts of an image. Ids are given in the order in which
/// things are added, and nothing depends on the order of a hash table: the
/// same calls make the same bytes.
///
/// Types may name later types, and functions later functions: reserve the
/// type or declare the function, and define it when its parts are known.
/// Constants name earlier ones only.
///
/// ```
/// use ryo_ir::image::{ConstValue, Constant, ImageBuilder};
/// use ryo_ir::lir::builder::FuncBuilder;
/// use ryo_ir::lir::func::{FuncKind, Pos, Signature};
/// use ryo_ir::lir::inst::Inst;
/// use ryo_ir::lir::ty::TyRef;
/// use ryo_ir::lir::wire::List;
/// use ryo_ir::lir::id::TypeId;
///
/// let mut b = ImageBuilder::new([0; 32]);
/// let file = b.add_file("src/main.ryo");
/// let answer = b.add_constant(Constant::new(TypeId::INT, ConstValue::Int(42)));
/// let sig = Signature::direct([], [TyRef::of(TypeId::INT)]);
/// let id = b.declare(sig.clone());
///
/// let mut f = FuncBuilder::new(&b, "answer", FuncKind::Function, Pos::new(file, 0, 0), sig);
/// let r = f.plain(TypeId::INT);
/// f.push(Inst::Const { dst: r, value: answer });
/// f.push(Inst::Return { values: List::of(&[r]) });
/// b.define(id, f.finish(&b).unwrap());
///
/// let image = b.finish().unwrap();
/// let bytes = image.to_bytes();
/// assert_eq!(ryo_ir::image::Image::read(&bytes).unwrap(), image);
/// ```
#[derive(Clone, Debug)]
pub struct ImageBuilder {
    parts: Parts,
    /// The types that are reserved and not defined.
    undefined: Vec<TypeId>,
    signatures: Vec<Signature>,
    functions: Vec<Option<Function>>,
    consts: HashMap<Constant, ConstId>,
}

impl ImageBuilder {
    /// An empty program for the standard library with this identity.
    pub fn new(library: [u8; 32]) -> ImageBuilder {
        ImageBuilder {
            parts: Parts {
                library,
                types: TypeTable::new(),
                ..Parts::default()
            },
            undefined: Vec::new(),
            signatures: Vec::new(),
            functions: Vec::new(),
            consts: HashMap::new(),
        }
    }

    pub(super) fn of(mut parts: Parts) -> ImageBuilder {
        let functions = std::mem::take(&mut parts.functions);
        let mut consts = HashMap::with_capacity(parts.consts.len());
        for (i, k) in parts.consts.iter().enumerate() {
            consts.entry(k.clone()).or_insert(ConstId(i as u32));
        }
        ImageBuilder {
            parts,
            undefined: Vec::new(),
            signatures: functions.iter().map(|f| f.signature().clone()).collect(),
            functions: functions.into_iter().map(Some).collect(),
            consts,
        }
    }

    /// Adds a source file, by its name relative to its package.
    pub fn add_file(&mut self, name: impl Into<Box<str>>) -> SourceId {
        self.parts.files.push(name.into());
        SourceId(self.parts.files.len() as u32 - 1)
    }

    /// Adds a type.
    pub fn add_type(&mut self, name: impl Into<Box<str>>, kind: Kind) -> TypeId {
        self.parts.types.push(TypeEntry {
            name: name.into(),
            kind,
            codecs: Codecs::default(),
        })
    }

    /// Takes an id for a type that is defined later.
    pub fn reserve_type(&mut self) -> TypeId {
        // What it is until then is seen by nobody: `finish` refuses it.
        let t = self.add_type("", Kind::AnyError);
        self.undefined.push(t);
        t
    }

    /// Says what a reserved type is. A type that is defined keeps its
    /// definition.
    pub fn define_type(&mut self, t: TypeId, name: impl Into<Box<str>>, kind: Kind) {
        let Some(i) = self.undefined.iter().position(|u| *u == t) else {
            debug_assert!(false, "{t} is not reserved");
            return;
        };
        self.undefined.swap_remove(i);
        if let Some(e) = self.parts.types.entry_mut(t) {
            (e.name, e.kind) = (name.into(), kind);
        }
    }

    /// Gives a type, a built-in one too, a codec plan.
    pub fn set_codec(&mut self, t: TypeId, format: Format, direction: Direction, plan: PlanId) {
        if let Some(e) = self.parts.types.entry_mut(t) {
            e.codecs.set(format, direction, plan);
        }
    }

    /// Adds a constant, or finds the equal one that is there.
    pub fn add_constant(&mut self, k: Constant) -> ConstId {
        let next = ConstId(self.parts.consts.len() as u32);
        *self.consts.entry(k).or_insert_with_key(|k| {
            self.parts.consts.push(k.clone());
            next
        })
    }

    /// Takes an id for a function, which others can call from now on.
    pub fn declare(&mut self, signature: Signature) -> FuncId {
        self.signatures.push(signature);
        self.functions.push(None);
        FuncId(self.functions.len() as u32 - 1)
    }

    /// Gives a declared function its body, or another body than it had. The
    /// signature stays the one declared.
    pub fn define(&mut self, id: FuncId, f: Function) {
        match self.functions.get_mut(id.index()) {
            Some(place) => *place = Some(f),
            None => debug_assert!(false, "{id} is not declared"),
        }
    }

    /// A function that is defined.
    pub fn function(&self, id: FuncId) -> Option<&Function> {
        self.functions.get(id.index())?.as_ref()
    }

    /// Adds a top-level `let`, after those that are evaluated before it.
    pub fn add_let(&mut self, name: impl Into<Box<str>>, ty: TyRef, init: FuncId) -> LetId {
        self.parts.lets.push(LetEntry {
            name: name.into(),
            ty,
            init,
        });
        LetId(self.parts.lets.len() as u32 - 1)
    }

    /// Adds a context. `req` has no body.
    pub fn add_context(
        &mut self,
        name: impl Into<Box<str>>,
        ty: TyRef,
        body: Option<FuncId>,
    ) -> ContextId {
        self.parts.contexts.push(ContextEntry {
            name: name.into(),
            ty,
            body,
        });
        ContextId(self.parts.contexts.len() as u32 - 1)
    }

    /// Adds a native, or finds it if it is there.
    pub fn add_native(&mut self, n: NativeDecl) -> NativeId {
        // A program calls a few hundred at most.
        let known = self.parts.natives.iter().position(|x| *x == n);
        NativeId(known.unwrap_or_else(|| {
            self.parts.natives.push(n);
            self.parts.natives.len() - 1
        }) as u32)
    }

    /// Adds the pattern of a `re` literal.
    pub fn add_pattern(&mut self, text: impl Into<Box<str>>) -> PatternId {
        self.parts.patterns.push(text.into());
        PatternId(self.parts.patterns.len() as u32 - 1)
    }

    /// Adds a plan: what a site has to know of it, the number of its kind,
    /// and its bytes, which are not looked into.
    pub fn add_plan(&mut self, sig: PlanSig, kind: u32, bytes: &[u8]) -> PlanId {
        let start = self.parts.plan_bytes.len();
        self.parts.plan_bytes.extend_from_slice(bytes);
        self.parts.plans.push(PlanEntry {
            sig,
            kind,
            range: start..self.parts.plan_bytes.len(),
        });
        PlanId(self.parts.plans.len() as u32 - 1)
    }

    /// Fills one of the sections whose bytes are not looked into:
    /// [`Section::Surface`], [`Section::Tables`], [`Section::Sql`] and
    /// [`Section::Assets`]. The others are filled by the functions above,
    /// and are left as they are.
    pub fn set_bytes(&mut self, section: Section, bytes: impl Into<Vec<u8>>) {
        match self.parts.bytes_mut(section) {
            Some(b) => *b = bytes.into(),
            None => debug_assert!(false, "section `{section}` has entries"),
        }
    }

    /// The image, if its parts fit together.
    pub fn finish(mut self) -> Result<Image, PartError> {
        let bad = |section, entry: usize, what| PartError {
            section,
            entry: entry as u32,
            kind: ImageErrorKind::Structure(what),
        };
        if let Some(t) = self.undefined.iter().min() {
            return Err(bad(Section::Types, t.index(), "a type without definition"));
        }
        let mut functions = Vec::with_capacity(self.functions.len());
        for (i, (f, sig)) in self.functions.into_iter().zip(&self.signatures).enumerate() {
            let Some(f) = f else {
                return Err(bad(Section::Functions, i, "a function without body"));
            };
            if f.signature() != sig {
                return Err(bad(
                    Section::Functions,
                    i,
                    "a function with another signature than declared",
                ));
            }
            functions.push(f);
        }
        self.parts.functions = functions;
        self.parts.check()?;
        Ok(Image::of(self.parts))
    }
}

impl Env for ImageBuilder {
    fn types(&self) -> &TypeTable {
        &self.parts.types
    }

    fn signature(&self, f: FuncId) -> Option<&Signature> {
        self.signatures.get(f.index())
    }

    fn const_type(&self, k: ConstId) -> Option<TyRef> {
        self.parts.consts.get(k.index()).map(|k| k.ty)
    }

    fn let_type(&self, l: LetId) -> Option<TyRef> {
        self.parts.lets.get(l.index()).map(|l| l.ty)
    }

    fn context(&self, c: ContextId) -> Option<(TyRef, bool)> {
        self.parts.context(c, |f| {
            self.signatures.get(f.index()).is_some_and(|s| s.suspending)
        })
    }

    fn native(&self, n: NativeId) -> Option<&NativeDecl> {
        self.parts.natives.get(n.index())
    }

    fn plan_sig(&self, p: PlanId) -> Option<&PlanSig> {
        self.parts.plans.get(p.index()).map(|p| &p.sig)
    }

    fn has_pattern(&self, p: PatternId) -> bool {
        p.index() < self.parts.patterns.len()
    }
}
