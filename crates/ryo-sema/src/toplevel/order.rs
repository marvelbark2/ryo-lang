//! One order for what a program has in many files (§4.1(5)): its top-level
//! `let`s (§11.2(1)), the options of its declarations, and the contexts that
//! guard a route (§12.6(3)). All three ask here, so no two of them can differ
//! (D-235).
//!
//! The numbers of definitions and sites are another order. They count all of
//! one package before the next, and here a package matters only between two
//! files whose module path and name are the same.
//!
//! - *Paths and names* are compared as UTF-8, which orders them by code point.
//!   A `.` is less than whatever a name in a path can have, so the modules
//!   below `a` stand between `a` and `a_b`. The name of a file has its `.ryo`.
//! - *Packages* (interim, SFI-665). The application is the first package of the
//!   [`Program`]: whoever puts the packages together gives it first. The
//!   others go by their names, and not by their numbers.
//! - *Sites* have the place of their own expression. A `require` that is
//!   written in a group below a route comes after the options of that route,
//!   though its number is lower, for sites are numbered by their declarations.
//!   Where groups are nested, such lines may be evaluated in another order than
//!   this one ([`sort_sites`]).
//! - *The library.* Its declarations are in no module of the program, so
//!   [`Program::module_of`] gives `None` for them. They come before everything
//!   else, by their numbers. The number decides, too, if two have one place, so
//!   the result never depends on how the list was sorted before.

#[cfg(doc)]
use crate::web::routes::Route;

use crate::hir::{Program, Site};
use crate::ty::{DefId, Id, SiteId};
use ryo_base::Span;

/// Sorts declarations as §4.1(5) orders them: module path, file, package (the
/// application first), position.
///
/// # Panics
///
/// If one of them is of another program.
pub fn sort_declared(program: &Program, defs: &mut [DefId]) {
    defs.sort_by_cached_key(|&def| (Place::of(program, def, program.def(def).span), def));
}

/// The same for places in declarations, such as options: each goes by where it
/// stands itself.
///
/// It is not for the `require` lines of a route: [`Route::guards`] has them as
/// §12.6(3) wants them. There a line of an outer group goes before those of
/// the groups inside, even if it is written behind them.
///
/// # Panics
///
/// If one of them is of another program.
pub fn sort_sites(program: &Program, sites: &mut [SiteId]) {
    sites.sort_by_cached_key(|&site| {
        let Site { owner, span, .. } = program.sites()[site];
        (Place::of(program, owner, span), site)
    });
}

/// What the order compares: the first field in which two places differ.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Place<'a> {
    module: &'a str,
    /// `None` if the span is in no file of the module, which is so in no
    /// program that a check makes.
    file: Option<&'a str>,
    is_dependency: bool,
    package: &'a str,
    start: u32,
}

impl<'a> Place<'a> {
    /// The place of `span`, which is in the declaration `def`. `None`, which is
    /// less than every place, in the library.
    fn of(program: &'a Program, def: DefId, span: Span) -> Option<Place<'a>> {
        let module = &program.modules()[program.module_of(def)?];
        let file = module.files.iter().find(|one| one.file == span.file);
        Some(Place {
            module: &module.path,
            file: file.map(|one| &*one.name),
            is_dependency: module.package.index() != 0,
            package: program.types.text(program.packages()[module.package].name),
            start: span.start(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decl::declare;
    use crate::hir::fixtures;
    use crate::hir::{ModuleFile, Parent, ProgramBuilder, SiteKind, Visibility};
    use crate::names::{Input, resolve};
    use crate::package::{MemoryLayer, Package, PackageFiles, load};
    use crate::ty::{LibraryPart, Name};
    use ryo_base::{FileId, SourceDb, TextRange};

    /// The path of a module and its files, each with its name and its text. A
    /// word in a text is a declaration of that name.
    type Module<'a> = (&'a str, &'a [(&'a str, &'a str)]);

    fn word(file: FileId, text: &str, word: &str) -> Span {
        let start = text.find(word).expect("the text has the word");
        let [start, end] = [start, start + word.len()].map(|at| at.try_into().unwrap());
        Span::new(file, TextRange::new(start, end))
    }

    fn define(p: &mut ProgramBuilder, parent: Parent, name: &str, span: Span) -> DefId {
        let symbol = p.name(name);
        let own = Some(Name { symbol, span });
        p.def(parent, own, name, span, Visibility::Module)
    }

    /// A program of these packages, with a word of the library in front.
    fn program(packages: &[(&str, &[Module<'_>])]) -> Program {
        let mut sources = SourceDb::new();
        let mut p = ProgramBuilder::new();
        let file = sources.add("std.ryo", "std").expect("a source");
        let std = Parent::Library(LibraryPart::Prelude(p.name("prelude")));
        define(&mut p, std, "std", word(file, "std", "std"));
        for (nth, &(name, modules)) in packages.iter().enumerate() {
            let package = p.package(name, "1");
            for &(path, files) in modules {
                let mut own = Vec::new();
                let mut words = Vec::new();
                for &(name, text) in files {
                    let file = sources.add(format!("{nth}/{path}/{name}"), text);
                    let file = file.expect("a source");
                    let name = name.into();
                    own.push(ModuleFile { file, name });
                    words.extend(
                        text.split_whitespace()
                            .map(|one| (one, word(file, text, one))),
                    );
                }
                let module = Parent::Module(p.module(package, path, own));
                for (name, span) in words {
                    define(&mut p, module, name, span);
                }
            }
        }
        p.finish_unchecked()
    }

    /// A program as a check makes it of these packages, the application first,
    /// each with the paths and the texts of its files.
    fn checked(packages: &[(&str, &[(&str, &str)])]) -> (SourceDb, Program) {
        let mut sources = SourceDb::new();
        let mut read = |name: &str, files: &[(&str, &str)]| {
            let layer: MemoryLayer = files.iter().copied().collect();
            let read = load(&layer, &[], &format!("{name}/"), &mut sources);
            read.expect("files in memory can be read")
        };
        let prelude = read("std", &[]);
        let package = |&(name, files): &(&str, &[(&str, &str)])| {
            let package = Package {
                name: name.to_owned(),
                edition: "2026".to_owned(),
                without_modules: Vec::new(),
                dependencies: Vec::new(),
                dependencies_complete: true,
            };
            (package, read(name, files))
        };
        let packages: Vec<(Package, PackageFiles)> = packages.iter().map(package).collect();
        let input = Input {
            packages: &packages.iter().map(|(a, b)| (a, b)).collect::<Vec<_>>(),
            prelude: &prelude,
            library: ryo_sig::std_library().expect("the library is right"),
        };
        let resolved = resolve(&input, &mut sources);
        let declared = declare(&input, &sources, resolved.program, &resolved.names);
        let declared = declared.expect("the library is right");
        let mut reports: Vec<_> = packages
            .iter()
            .flat_map(|one| one.1.diagnostics())
            .collect();
        reports.extend(&resolved.diagnostics);
        reports.extend(&declared.diagnostics);
        assert!(reports.is_empty(), "{reports:#?}");
        (sources, declared.program.finish_unchecked())
    }

    /// The names of all declarations but that of the library in their order.
    fn sorted(program: &Program) -> String {
        let all = names_in_order(program, program.defs().ids().collect());
        let own = all.strip_prefix("std ");
        own.expect("the library is first").to_owned()
    }

    /// The names of `defs` in their order, which has to be the same from
    /// wherever the sorting starts.
    fn names_in_order(program: &Program, mut defs: Vec<DefId>) -> String {
        let names = |defs: &[DefId]| {
            let name = |&def: &DefId| program.types.text(program.def(def).name.unwrap().symbol);
            defs.iter().map(name).collect::<Vec<_>>().join(" ")
        };
        sort_declared(program, &mut defs);
        let first = defs.clone();
        for _ in 0..2 {
            defs.reverse();
            for _ in 0..defs.len() {
                defs.rotate_left(1);
                let mut again = defs.clone();
                sort_declared(program, &mut again);
                assert_eq!(again, first, "from {}", names(&defs));
            }
        }
        names(&first)
    }

    #[test]
    fn a_path_counts_before_a_file_and_a_file_before_a_package() {
        let app: &[Module<'_>] = &[
            ("", &[("m.ryo", "app_root")]),
            ("desk", &[("a.ryo", "app_desk_a"), ("b.ryo", "app_desk_b")]),
        ];
        let lib: &[Module<'_>] = &[
            ("", &[("a.ryo", "lib_root_a"), ("z.ryo", "lib_root_z")]),
            ("cellar", &[("z.ryo", "lib_cellar")]),
            ("desk", &[("a.ryo", "lib_desk_a")]),
        ];
        assert_eq!(
            sorted(&program(&[("app", app), ("lib", lib)])),
            "lib_root_a app_root lib_root_z lib_cellar app_desk_a lib_desk_a app_desk_b"
        );
    }

    #[test]
    fn where_paths_and_files_are_the_same_the_packages_decide() {
        // Neither the names alone nor the numbers of the packages give this.
        let app: &[Module<'_>] = &[("", &[("main.ryo", "              app1 app2")])];
        let zeta: &[Module<'_>] = &[("", &[("main.ryo", "zeta1 zeta2")])];
        let alpha: &[Module<'_>] = &[("", &[("main.ryo", "       alpha1")])];
        assert_eq!(
            sorted(&program(&[
                ("middle", app),
                ("zeta", zeta),
                ("alpha", alpha)
            ])),
            "app1 app2 alpha1 zeta1 zeta2"
        );
    }

    #[test]
    fn a_module_goes_before_those_below_it_and_the_root_before_all() {
        // Given in another order than theirs, as nothing here relies on it.
        let app: &[Module<'_>] = &[
            ("a_b", &[("x.ryo", "a_b")]),
            ("ab", &[("x.ryo", "ab")]),
            ("a.b", &[("x.ryo", "a.b")]),
            ("a", &[("x.ryo", "a")]),
            ("", &[("x.ryo", "root")]),
        ];
        assert_eq!(sorted(&program(&[("app", app)])), "root a a.b a_b ab");
    }

    #[test]
    fn names_of_files_are_compared_whole_and_by_code_point() {
        // U+FF5E is less than U+1F6AA, and greater in UTF-16.
        let files = [
            ("\u{1F6AA}.ryo", "door"),
            ("\u{FF5E}.ryo", "wave"),
            ("\u{E9}.ryo", "acute"),
            ("z.ryo", "z"),
            ("a.ryo", "small"),
            ("a-b.ryo", "dash"),
            ("B.ryo", "capital"),
        ];
        let app: &[Module<'_>] = &[("", &files)];
        assert_eq!(
            sorted(&program(&[("app", app)])),
            "capital dash small z acute wave door"
        );
    }

    #[test]
    fn declarations_in_one_line_go_by_their_places() {
        let app: &[Module<'_>] = &[("", &[("a.ryo", "     two three\nfour")])];
        let mut p = program(&[("app", app)]).reopen();
        let (_, last) = p.program().defs().iter().last().expect("a declaration");
        let (parent, file) = (last.parent, last.span.file);
        // The last number, and the first place.
        define(&mut p, parent, "one", Span::new(file, TextRange::new(0, 3)));
        assert_eq!(sorted(&p.finish_unchecked()), "one two three four");
    }

    #[test]
    fn two_at_one_place_go_by_their_numbers() {
        let app: &[Module<'_>] = &[("", &[("a.ryo", "one")])];
        let mut p = program(&[("app", app)]).reopen();
        let (one, def) = p.program().defs().iter().last().expect("a declaration");
        let (parent, span) = (def.parent, def.span);
        define(&mut p, parent, "other", span);
        for _ in 0..2 {
            p.site(one, SiteKind::Invariant, span);
        }
        let program = p.finish_unchecked();
        assert_eq!(sorted(&program), "one other");
        assert_eq!(sorted_sites(&program, &|_| "same"), ["same", "same"]);
    }

    #[test]
    fn within_a_package_the_order_is_that_of_the_numbers() {
        for fixture in fixtures::all() {
            let program = &fixture.program;
            let numbered: Vec<DefId> = program.defs().ids().collect();
            let mut defs = numbered.clone();
            defs.reverse();
            sort_declared(program, &mut defs);
            assert_eq!(defs, numbered, "{}", fixture.name);
        }
    }

    /// Sorts the sites of all modules from several beginnings, and gives the
    /// text of each.
    fn sorted_sites<'a>(program: &Program, text: &dyn Fn(Span) -> &'a str) -> Vec<&'a str> {
        let texts = |sites: &[SiteId]| {
            let text = |&site: &SiteId| text(program.sites()[site].span);
            sites.iter().map(text).collect::<Vec<_>>()
        };
        let own = |&site: &SiteId| program.module_of(program.sites()[site].owner).is_some();
        let mut sites: Vec<SiteId> = program.sites().ids().filter(own).collect();
        sort_sites(program, &mut sites);
        let first = sites.clone();
        for _ in 0..2 {
            sites.reverse();
            for _ in 0..sites.len() {
                sites.rotate_left(1);
                let mut again = sites.clone();
                sort_sites(program, &mut again);
                assert_eq!(again, first, "from {:?}", texts(&sites));
            }
        }
        texts(&first)
    }

    #[test]
    fn sites_go_by_their_own_places() {
        const TEXT: &str = "group G1 { get P1 O1 O2 { } require R1 }  let L1";
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", TEXT).expect("a source");
        let at = |text| word(file, TEXT, text);
        let mut p = ProgramBuilder::new();
        let package = p.package("app", "1");
        let name = "a.ryo".into();
        let module = p.module(package, "", vec![ModuleFile { file, name }]);
        let whole = at("group G1 { get P1 O1 O2 { } require R1 }");
        let group = p.def(
            Parent::Module(module),
            None,
            "group",
            whole,
            Visibility::Module,
        );
        let route = at("get P1 O1 O2 { }");
        let route = p.def(Parent::Def(group), None, "get", route, Visibility::Module);
        let binding = p.def(
            Parent::Module(module),
            None,
            "let",
            at("let L1"),
            Visibility::Module,
        );
        let option = SiteKind::Option(p.name("public"));
        // In the order of their numbers: by declaration, then by place.
        for (owner, kind, text) in [
            (group, option, "G1"),
            (group, SiteKind::Guard, "R1"),
            (route, SiteKind::ParamDefault(0), "P1"),
            (route, option, "O1"),
            (route, option, "O2"),
            (binding, option, "L1"),
        ] {
            p.site(owner, kind, at(text));
        }
        let program = p.finish_unchecked();
        let text = |span: Span| sources.file(file).slice(span.range).expect("a site");
        assert_eq!(
            sorted_sites(&program, &text),
            ["G1", "P1", "O1", "O2", "R1", "L1"]
        );
    }

    #[test]
    fn sites_of_several_packages_go_as_their_declarations() {
        let app: &[Module<'_>] = &[("", &[("b.ryo", "  app_b")]), ("m", &[("a.ryo", "app_m")])];
        let lib: &[Module<'_>] = &[
            ("", &[("a.ryo", "lib_a"), ("b.ryo", "lib_b")]),
            ("m", &[("a.ryo", "lib_m")]),
        ];
        let mut p = program(&[("app", app), ("lib", lib)]).reopen();
        let defs: Vec<_> = p
            .program()
            .defs()
            .iter()
            .map(|(id, def)| (id, def.span))
            .collect();
        for (def, span) in defs {
            p.site(def, SiteKind::Invariant, span);
        }
        let program = p.finish_unchecked();
        let mut sites: Vec<SiteId> = program.sites().ids().collect();
        sort_sites(&program, &mut sites);
        let owners = sites.iter().map(|&site| program.sites()[site].owner);
        let names: Vec<_> = owners.map(|def| program.types.path(def)).collect();
        assert_eq!(
            names,
            [
                "std",
                "lib.lib_a",
                "app.app_b",
                "lib.lib_b",
                "app.m.app_m",
                "lib.m.lib_m"
            ]
        );
    }

    #[test]
    fn declarations_of_real_sources_have_this_order_too() {
        let app = [
            (
                "main.ryo",
                "\n\n               let mill_main1 = 1\nlet mill_main2 = 2\n",
            ),
            (
                "b.ryo",
                "context mill_b1: int { 1 }\nlet mill_b2 = 1\nfn mill_b3() -> int { 1 }\nlet mill_b4 = 1\n",
            ),
            ("a.ryo", "let mill_plain = 1\n"),
            ("a-b.ryo", "let mill_dash = 1\n"),
            ("B.ryo", "let mill_capital = 1\n"),
            ("b/a.ryo", "let mill_apart = 1\n"),
            ("a_b/x.ryo", "let mill_beside = 1\n"),
            ("a/b/x.ryo", "let mill_further = 1\n"),
            ("a/x.ryo", "let mill_below = 1\n"),
        ];
        let zinc = [
            ("main.ryo", "let zinc_main = 1\n"),
            ("z.ryo", "let zinc_z = 1\n"),
        ];
        let alder = [
            ("main.ryo", "let alder_main = 1\n"),
            ("a.ryo", "let alder_a = 1\n"),
            ("a/x.ryo", "let alder_below = 1\n"),
        ];
        let (_, program) = checked(&[("mill", &app), ("zinc", &zinc), ("alder", &alder)]);
        let own = |&def: &DefId| program.module_of(def).is_some();
        let own = program.defs().ids().filter(own).collect();
        assert_eq!(
            names_in_order(&program, own),
            "mill_capital mill_dash mill_plain alder_a mill_b1 mill_b2 mill_b3 mill_b4 \
             mill_main1 mill_main2 alder_main zinc_main zinc_z \
             mill_below alder_below mill_further mill_beside mill_apart"
        );
    }

    #[test]
    fn sites_of_real_sources_have_this_order_too() {
        // The line of the inner group is evaluated last (§12.6(3)), and stands
        // before that of the outer one.
        const GROUPS: &str = r#"
            group "/g" with { timeout: 11s } {
              get "/r" with { timeout: 12s, max_body: 13 } { "" }
              group "/h" {
                require 14 == 14
                get "/s" with { timeout: 15s } { "" }
              }
              require 16 == 16
            }
        "#;
        let app = [
            ("b.ryo", GROUPS),
            ("m/x.ryo", "\n\n\n\nfn far(n: int = 31) -> int { n }\n"),
        ];
        let lib = [
            ("a.ryo", "fn near(n: int = 1) -> int { n }\n"),
            ("m/x.ryo", "fn next(n: int = 32) -> int { n }\n"),
        ];
        let (sources, program) = checked(&[("mill", &app), ("alder", &lib)]);
        let text = |span: Span| sources.file(span.file).slice(span.range).expect("a site");
        assert_eq!(
            sorted_sites(&program, &text),
            [
                "1",
                "11s",
                "12s",
                "13",
                "require 14 == 14",
                "15s",
                "require 16 == 16",
                "31",
                "32"
            ]
        );
    }
}
