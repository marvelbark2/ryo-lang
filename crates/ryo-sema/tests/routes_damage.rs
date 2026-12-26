//! Headers that no source could give: whatever the verifier accepts is
//! checked without a panic, and the same way each time.

#![forbid(unsafe_code)]

#[path = "routes_support.rs"]
mod support;

use ryo_base::{Span, TextRange};
use ryo_sema::hir::{
    DefKind, GroupMember, HeaderRef, Program, ProgramBuilder, RouteDecl, Segment, Target, Verb,
};
use ryo_sema::ty::{DefId, Id, Name, SiteId, Ty, TyKind, TypeRef};
use ryo_sema::web::routes::{Piece, check, fill_origins, site_type};
use std::time::{Duration, Instant};

/// How long the test may take.
const LIMIT: Duration = Duration::from_secs(40);
const ROUNDS: u64 = 6000;

const TEXT: &str = "\
let closed = true
let site = \"a.example\"
table Shelf { room: str unique, floor: int, books: [Book] }
table Book { isbn: str key, shelf: Shelf }
type Wish { title: str, copies: int = 1, more: [Wish] }
type Nest<T> { below: Nest<[T]>?, own: T }
type Pair<A, B> { a: A, b: B }
type Code = str(1..8)
type Files { all: [Upload] }
enum Shape { round(width: int), held(by: Shelf), flat }
enum Size { small, large }
error Lost(what: str) -> 404
fn page(wish: str) -> str { wish }
fn show(shelf: Shelf, wish: Wish) -> str { \"\" }
fn near(code: str) -> query<Book> { Book }
type Held { a: Pair<Shape, stream<bytes>>, b: () -> str, c: Socket<str, str>?, d: LinkToken, e: html }
group \"/a\" with { public: true, transaction: false, host: \"a.example\", use: [] } {
  require closed
  get \"/{x}\" (x: str, y: int?) with { public: closed, cache: [], safe: false } { x }
  group \"/b\" with { host: site, cache: [], error_page: page } {
    require closed
    post \"/{shelf.room}\" (shelf: Shelf, wish: Wish) with { invalid: page, isolation: [] } { \"\" }
    ws \"/live\" (c: Socket<str, str>, code: str) with { timeout: 5s } { }
    put \"/{rest...}\" (rest: str, data: stream<bytes>) with { idempotent: true } { rest }
  }
}
get \"/b/{code}/{book}\" (code: str, book: Book in near(code), size: Size = .small) { \"\" }
get \"/{shelf}\" (shelf: Shelf? in near(\"a\"), token: LinkToken) with { host: \":80\" } { \"\" }
patch \"/assets/{id}\" (id: id<Shelf>, data: json, n: Nest<int>) with { hosts: 1, transaction: true } { \"\" }
delete \"/{x}/{y}\" => show
";

/// SplitMix64.
struct Dice(u64);

impl Dice {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((x ^ (x >> 31)) % end as u64) as usize
    }

    fn often(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// Puts one of the list, or its last, in another place, or twice, or away.
fn disturb<T: Clone>(dice: &mut Dice, list: &mut Vec<T>) {
    if list.is_empty() {
        return;
    }
    let (a, b) = (dice.below(list.len()), dice.below(list.len()));
    match dice.below(3) {
        0 => list.swap(a, b),
        1 => list.insert(b, list[a].clone()),
        _ => drop(list.remove(a)),
    }
}

struct Damage<'d> {
    dice: &'d mut Dice,
    builder: &'d mut ProgramBuilder,
    /// Every name that a header has, with places that belong to others.
    names: Vec<Name>,
}

impl Damage<'_> {
    fn name(&mut self) -> Name {
        let mut name = self.names[self.dice.below(self.names.len())];
        if self.dice.often(20) {
            let start = self.dice.below(700) as u32;
            name.span = Span::new(name.span.file, TextRange::at(start, 3));
        }
        name
    }

    /// Any type of the table, the constants that no source can name too.
    fn ty(&mut self) -> Ty {
        let types = self.builder.types_mut();
        let ty = Ty::new(self.dice.below(types.len()));
        types.expand(ty);
        let inner = match self.dice.below(8) {
            0 => types.nullable(ty),
            1 => types.list(ty),
            2 => types.stream(ty),
            _ => ty,
        };
        types.expand(inner);
        inner
    }

    fn segment(&mut self) -> Segment {
        let name = self.name();
        match self.dice.below(5) {
            0 => Segment::Literal {
                text: ["assets", "a", "", "{x}", "/", "%2F"][self.dice.below(6)].into(),
                span: name.span,
            },
            1 => Segment::Rest(name),
            2 => {
                let field = Some(self.name());
                Segment::Param { name, field }
            }
            _ => Segment::Param { name, field: None },
        }
    }

    fn path(&mut self, segments: &mut Vec<Segment>) {
        match self.dice.below(3) {
            0 => disturb(self.dice, segments),
            1 => {
                let at = self.dice.below(segments.len() + 1);
                let segment = self.segment();
                segments.insert(at, segment);
            }
            _ => segments.push(self.segment()),
        }
    }

    fn route(&mut self, route: &mut RouteDecl) {
        let n = self.dice.below(route.params.len().max(1));
        match self.dice.below(9) {
            0 => {
                let all = [
                    Verb::Get,
                    Verb::Post,
                    Verb::Put,
                    Verb::Patch,
                    Verb::Delete,
                    Verb::Ws,
                ];
                route.verb = all[self.dice.below(6)];
            }
            1 | 2 => self.path(&mut route.path.segments),
            3 => disturb(self.dice, &mut route.options),
            4 => disturb(self.dice, &mut route.params),
            5 if !route.params.is_empty() => route.params[n].name = self.name(),
            6 | 7 if !route.params.is_empty() => {
                let ty = self.ty();
                route.params[n].ty = TypeRef {
                    ty,
                    ..route.params[n].ty
                };
            }
            _ => {
                let name = self.name();
                let target = Target::Error;
                route.handler = self.dice.often(50).then_some(HeaderRef { name, target });
            }
        }
    }

    fn any(&mut self, id: DefId) {
        let mut kind = self.builder.program().def(id).kind.clone();
        match &mut kind {
            DefKind::Route(route) => self.route(route),
            DefKind::Group(group) => match self.dice.below(4) {
                0 => disturb(self.dice, &mut group.options),
                1 => {
                    // Whoever is in it has to be there still.
                    let n = self.dice.below(group.members.len());
                    let member = group.members[n];
                    group.members.push(member);
                    if self.dice.often(50) {
                        group.members.push(GroupMember::Def(DefId::new(0)));
                    }
                }
                _ => {
                    if let Some(path) = &mut group.path {
                        self.path(&mut path.segments);
                    }
                }
            },
            _ => {}
        }
        self.builder.set_kind(id, kind);
    }
}

fn names(program: &Program) -> Vec<Name> {
    let mut names = Vec::new();
    for (_, def) in program.defs().iter() {
        names.extend(def.name);
        if let DefKind::Route(route) = &def.kind {
            names.extend(route.params.iter().map(|param| param.name));
        }
        names.extend(def.kind.options().iter().map(|option| option.name));
    }
    names
}

#[test]
fn whatever_the_verifier_accepts_is_checked() {
    let begin = Instant::now();
    let draft = support::draft(TEXT);
    let program = draft.builder.program();
    let is_header = |kind: &DefKind| matches!(kind, DefKind::Route(_) | DefKind::Group(_));
    let all = program.defs().iter();
    let headers: Vec<DefId> = all
        .filter(|(_, def)| is_header(&def.kind))
        .map(|(id, _)| id)
        .collect();
    assert_eq!(headers.len(), 10);
    assert!(
        draft.marks.is_empty() && draft.earlier.len() == 1,
        "only `Nest` is wrong"
    );
    let sites: Vec<SiteId> = draft.sites();
    let names = names(program);
    let (mut rounds, mut accepted, mut reports_seen) = (0, 0, 0);
    for seed in 0..ROUNDS {
        if begin.elapsed() > LIMIT {
            break;
        }
        rounds += 1;
        let run = || {
            let mut dice = Dice(seed);
            let mut builder = draft.builder.clone();
            for _ in 0..=dice.below(6) {
                let id = headers[dice.below(headers.len())];
                let mut damage = Damage {
                    dice: &mut dice,
                    builder: &mut builder,
                    names: names.clone(),
                };
                damage.any(id);
            }
            for &site in &sites {
                let ty = site_type(&mut builder, site);
                assert!(ty.is_none_or(|ty| !matches!(builder.types().kind(ty), TyKind::Null)));
            }
            let Ok(mut program) = draft.finish(builder) else {
                return None;
            };
            let (before, _) = check(&program);
            fill_origins(&mut program);
            let (routes, reports) = check(&program);
            assert_eq!(before.all(), routes.all(), "the origins are not needed");
            let again = check(&program);
            assert_eq!(format!("{reports:?}"), format!("{:?}", again.1));
            assert_eq!(routes.all(), again.0.all());
            for length in 0..5 {
                let texts = ["a", "b", "assets", "", "{x}"];
                let pieces: Vec<Piece<'_>> = (0..length)
                    .map(|_| match dice.often(40) {
                        true => Piece::Hole,
                        false => Piece::Literal(texts[dice.below(5)]),
                    })
                    .collect();
                if let Some(led) = routes.led(&pieces) {
                    let holes = pieces.iter().filter(|piece| **piece == Piece::Hole);
                    assert_eq!(led.holes.len(), holes.count());
                    assert!(routes.get(led.route).is_some());
                }
            }
            Some(reports.len())
        };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)) {
            Ok(found) => {
                accepted += usize::from(found.is_some());
                reports_seen += found.unwrap_or_default();
            }
            Err(panic) => {
                eprintln!("seed {seed}");
                std::panic::resume_unwind(panic);
            }
        }
    }
    eprintln!("{rounds} rounds, {accepted} accepted, {reports_seen} reports");
    assert!(
        accepted * 2 > rounds,
        "{accepted} of {rounds} programs were whole"
    );
    assert!(
        reports_seen > 5 * accepted,
        "the damage is seen: {reports_seen}"
    );
}
