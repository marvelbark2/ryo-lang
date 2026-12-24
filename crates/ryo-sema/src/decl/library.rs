//! The opaque types of the library (§26.1). They have no syntax: what is
//! known of one is its name, its type parameters and what its values are.

use super::source::Sources;
use crate::hir::{HeaderPart, PartKind, ProgramBuilder};
use crate::ty::{Contents, DeclKind, DefId, Field, Kind, Name, OpaqueDecl, Presence, Ty, TypeRef};
use ryo_base::{SourceDb, Span, TextRange};
use ryo_sig::{Definition, Library, Type};

/// The fields that the compiler gives to a type of the library, besides those
/// that its manifest has. They are the only facts about a standard type that
/// are written here.
fn fields_of(name: &str) -> &'static [(&'static str, Ty)] {
    const ERROR: [(&str, Ty); 3] = [("status", Ty::INT), ("name", Ty::STR), ("message", Ty::STR)];
    match name {
        "Error" => &ERROR,
        "Fault" => ERROR.split_at(1).1,
        _ => &[],
    }
}

/// Declares the types of the library, and gives the opaque ones their
/// contents. Returns the headers of these.
pub(super) fn declare(
    program: &mut ProgramBuilder,
    sources: &SourceDb,
    library: &Library<'_>,
    trees: &Sources<'_>,
) -> Vec<(DefId, Vec<HeaderPart>)> {
    // Name resolution made the definitions in this order.
    let all = library.modules().iter().flat_map(|module| {
        let types = module.types();
        types.map(move |it| (module.file(), it))
    });
    let defs: Vec<DefId> = program
        .program()
        .defs()
        .iter()
        .map(|(def, _)| def)
        .collect();
    let mut opaque = Vec::new();
    for (def, (file, it)) in defs.into_iter().zip(all) {
        let kind = trees.kind_of(def).unwrap_or(DeclKind::Opaque);
        let params: Vec<&str> = it.params().iter().collect();
        let types = program.types_mut();
        types.declare(def, kind, it.name(), &params);
        if let Definition::Opaque(kind) = it.definition() {
            let file = sources.find(file).expect("a manifest is among the sources");
            opaque.push((def, contents(program, def, it, kind, file)));
        }
    }
    opaque
}

fn contents(
    program: &mut ProgramBuilder,
    def: DefId,
    it: &Type<'_>,
    kind: ryo_sig::Kind,
    file: ryo_base::FileId,
) -> Vec<HeaderPart> {
    let mut parts = Vec::new();
    let mut at = it.params_range().map_or(0, |range| range.start());
    let begins = it.declaration_range().start();
    for param in it.params().iter() {
        // The names stand one after another between the brackets.
        let rest = &it.declaration()[(at - begins) as usize..];
        at += rest.find(param).unwrap_or(0) as u32;
        let end = at + param.len() as u32;
        let span = Span::new(file, TextRange::new(at, end));
        let symbol = program.name(param);
        parts.push(HeaderPart {
            kind: PartKind::TypeParam,
            name: Some(Name { symbol, span }),
            ty: None,
            span,
        });
        at = end;
    }
    let line = Span::new(file, it.declaration_range());
    let mut fields = Vec::new();
    for &(name, ty) in fields_of(it.name()) {
        let symbol = program.name(name);
        fields.push(Field::new(symbol, ty, Presence::Required));
        parts.push(HeaderPart {
            kind: PartKind::Field(None),
            name: Some(Name { symbol, span: line }),
            ty: Some(TypeRef { ty, span: line }),
            span: line,
        });
    }
    let types = program.types_mut();
    let fields = (!fields.is_empty()).then(|| types.record(&fields));
    let (kind, encodable) = match kind {
        ryo_sig::Kind::Data { encodable } => (Kind::Data, encodable),
        ryo_sig::Kind::Handle => (Kind::Handle, false),
        ryo_sig::Kind::Function => (Kind::Function, false),
    };
    types.set_contents(
        def,
        Contents::Opaque(OpaqueDecl {
            kind,
            encodable,
            fields,
        }),
    );
    parts
}
