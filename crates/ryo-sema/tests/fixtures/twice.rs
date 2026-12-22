//! One source gives the same ids and the same text every time, and a body
//! moves between programs whose ids all differ.

use ryo_base::{SourceDb, Span, TextRange};
use ryo_sema::hir::{
    DefKind, HeaderPart, Parent, PartKind, ProgramBuilder, TypeDecl, Visibility, fixtures,
};
use ryo_sema::ty::{
    Contents, DeclKind, DefId, Id, IdMap, LibraryPart, Merge, Name, SiteId, Ty, TypeRef, Types,
};
use std::collections::BTreeMap;

/// A builder whose table has names, types and a declaration already.
fn begun() -> ProgramBuilder {
    let mut p = ProgramBuilder::new();
    for name in ["zebra", "title", "id", "reader", "ship"] {
        p.name(name);
    }
    let types = p.types_mut();
    let mut ty = Ty::HTML;
    for _ in 0..50 {
        ty = types.list(ty);
        types.nullable(ty);
        types.map(Ty::STR, ty);
    }
    let part = Parent::Library(LibraryPart::Prelude(p.name("extra")));
    let symbol = p.name("Extra");
    let file = SourceDb::new().add("library.ryo", "").unwrap();
    let span = Span::new(file, TextRange::new(0, 0));
    let name = Some(Name { symbol, span });
    let def = p.def(part, name, "Extra", span, Visibility::Public);
    p.types_mut().declare(def, DeclKind::Alias, "Extra", &[]);
    p.types_mut().set_contents(def, Contents::Alias(ty));
    let alias = HeaderPart {
        kind: PartKind::Alias,
        name: None,
        ty: Some(TypeRef { ty, span }),
        span,
    };
    let parts = vec![alias];
    p.set_kind(def, DefKind::Type(TypeDecl { parts }));
    p
}

fn defs(types: &Types) -> BTreeMap<String, DefId> {
    let all = (0..types.def_count()).map(Id::new);
    all.map(|def| (types.path(def).to_owned(), def)).collect()
}

fn sites(types: &Types) -> BTreeMap<String, SiteId> {
    let all = (0..types.site_count()).map(Id::new);
    all.map(|site| (types.label(site).to_owned(), site))
        .collect()
}

#[test]
fn a_program_built_twice_is_the_same() {
    for (first, second) in fixtures::all().into_iter().zip(fixtures::all()) {
        assert_eq!(
            first.program.print().to_string(),
            second.program.print().to_string()
        );
        assert_eq!(first.program.bodies(), second.program.bodies());
        assert_eq!(first.library, second.library);
    }
}

#[test]
fn nothing_depends_on_the_order_of_interning() {
    for complete in [false, true] {
        for (mut first, mut second) in fixtures::all().into_iter().zip(fixtures::all_from(&begun)) {
            if complete {
                (first, second) = (fixtures::complete(first), fixtures::complete(second));
            }
            let printed = second.program.print().to_string();
            // Without the declaration that only the second has.
            let extra = printed.find("def Extra ").unwrap();
            let next = extra + printed[extra..].find("\ndef ").unwrap() + 1;
            let own: Vec<&str> = printed[..extra]
                .lines()
                .chain(printed[next..].lines())
                .collect();
            let other = first.program.print().to_string();
            let other: Vec<&str> = other.lines().collect();
            for (a, b) in own.iter().zip(&other) {
                assert_eq!(a, b, "{}", first.name);
            }
            assert_eq!(own.len(), other.len());

            // Each body of the second, moved to the first.
            let to = defs(&first.program.types);
            let map: IdMap<DefId, DefId> = defs(&second.program.types)
                .into_iter()
                .filter_map(|(path, def)| Some((def, *to.get(&path)?)))
                .collect();
            let to = sites(&first.program.types);
            let site_map: IdMap<SiteId, SiteId> = sites(&second.program.types)
                .into_iter()
                .filter_map(|(label, site)| Some((site, *to.get(&label)?)))
                .collect();
            assert!(map.iter().all(|(from, to)| from != *to));
            let count = first.program.types.len();
            for id in second.program.bodies().ids() {
                let mut body = second.program.body(id).clone();
                let mut merge = Merge::across(
                    &second.program.types,
                    &mut first.program.types,
                    map.clone(),
                    site_map.clone(),
                );
                body.map_ids(&mut merge);
                assert_eq!(body, *first.program.body(id), "{}", first.name);
            }
            // All of its types were there already.
            assert_eq!(first.program.types.len(), count);
            second.program.verify().unwrap();
        }
    }
}
