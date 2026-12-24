//! Updates at the end of a path of three levels: a program for each kind of
//! step and each fault at each level, with every set of the objects on the
//! way held by somebody else too.
//!
//! What is compared is the objects themselves: after an update that fails
//! each is where it was, with the counts that it had. After one that is done
//! an object that nobody else could reach is still where it was, and what the
//! others hold has not changed.

use std::cell::RefCell;
use std::rc::Rc;

use ryo_ir::lir::id::{FuncId, TypeId};
use ryo_ir::lir::ty::{FieldDecl, Kind, TyRef};
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{Failure, FaultKind, Item, NativeCx, NewObj, Owned, Value};
use ryo_rt::desc::DescId;
use ryo_rt::layout::{Scalar, Word};
use ryo_rt::region::Region;
use ryo_rt::text::value::new_str;
use ryo_vm::interp::testing::{Ended, GiveUp, ScriptedRuntime, run_chain};
use ryo_vm::interp::{Program, Spot, Trace, Watch};

use crate::harness::{PLENTY, load, shown};
use crate::interp_cases::{Case, Kit};

/// How a path goes from one object to that of the next level.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum By {
    /// Over an element of a list.
    Element,
    /// Over one whose place is said to be proved.
    Proved,
    /// Over a field that can be absent.
    Optional,
    /// Over a field of one case of an enum.
    OfCase,
}

use By::{Element, OfCase, Optional, Proved};

const PATHS: [[By; 3]; 8] = [
    [Element; 3],
    [Proved; 3],
    [Optional; 3],
    [OfCase; 3],
    [Element, Optional, OfCase],
    [OfCase, Element, Optional],
    [Optional, OfCase, Element],
    [Element, OfCase, Proved],
];

/// What stands at the end of the path, in the object of the last level.
const CHANGES: [&str; 4] = ["store", "entry", "set_absent", "exchange"];

/// What is wrong on the way.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wrong {
    /// The place in the list is this one.
    Place(i64),
    /// The element is `null`, the field is absent, or it is the case without
    /// fields.
    NotThere,
    /// It is another case, which has such a field too, with what would be the
    /// next level.
    OtherCase,
}

fn wrongs(by: By) -> &'static [Wrong] {
    match by {
        Element | Proved => &[Wrong::Place(-1), Wrong::Place(2), Wrong::NotThere],
        Optional => &[Wrong::NotThere],
        OfCase => &[Wrong::NotThere, Wrong::OtherCase],
    }
}

fn fault(by: By, wrong: Wrong) -> FaultKind {
    match (by, wrong) {
        (Element, Wrong::Place(_)) => FaultKind::Index,
        _ => FaultKind::Internal,
    }
}

/// `t0` has a number, a text that can be absent and a map. Each `t` after it
/// leads to the one before in three ways: a list, a field that can be absent
/// and an enum. A function for each path and change gives back the object that
/// it was given, changed or not.
fn case() -> Case {
    let mut kit = Kit::new("three levels");
    let counts = kit.ty_ref("$counts");
    let leaf = [
        FieldDecl::new("n", TypeId::INT),
        FieldDecl::optional("note", TypeId::STR),
        FieldDecl::new("counts", counts),
    ];
    let mut below = kit.record("t0", &leaf);
    for k in 1..=3 {
        let elem = TyRef::nullable(below);
        let list = kit.ty(&format!("l{k}"), Kind::List { elem });
        let some = [FieldDecl::new("v", below)];
        let cases = [("none", &[][..]), ("some", &some), ("other", &some)];
        let sum = kit.sum(&format!("s{k}"), &cases);
        let fields = [
            FieldDecl::new("list", list),
            FieldDecl::optional("opt", below),
            FieldDecl::new("sum", sum),
        ];
        below = kit.record(&format!("t{k}"), &fields);
    }
    for (p, path) in PATHS.iter().enumerate() {
        let mut to = String::new();
        for (i, by) in path.iter().enumerate() {
            let (r, k) = (i + 1, 3 - i);
            to.push_str(&match by {
                Element => format!(".0[r{r}]"),
                Proved => format!(".0[proved r{r}]"),
                Optional => ".1".to_string(),
                OfCase => format!(".2 as $s{k}.some.0"),
            });
        }
        for change in CHANGES {
            let line = match change {
                "store" => format!("store r0, {to}.0, r4"),
                "entry" => format!("store r0, {to}.2[key r5], r4"),
                "set_absent" => format!("set_absent r0, {to}.1"),
                _ => format!("r7 = exchange r0, {to}.1, r6"),
            };
            let (before, after) = match change {
                "exchange" => ("r6 = retain r5", "release r7"),
                _ => ("", ""),
            };
            kit.code(&format!(
                "fn $p{p}_{change} function @1:0 direct ($t3 move, $int borrow, $int borrow, $int borrow, $int borrow, $str borrow) -> ($t3)
                  r0: own $t3
                  r1: $int
                  r2: $int
                  r3: $int
                  r4: $int
                  r5: ref $str
                  r6: own $str
                  r7: own $str?
                  r8: own failure
                  h0: catch faults b1 r8
                b0:
                  {before}
                  {line} @2:3 h0
                  {after}
                  return (r0)
                b1:
                  release r8
                  return (r0)"
            ));
        }
    }
    kit.code(
        "fn $it function @1:0 direct () -> ()
        b0:
          return ()",
    );
    kit.finish()
}

/// What the leaf has after a change.
#[derive(Clone, Copy, Debug)]
struct Leaf {
    n: i64,
    note: Option<&'static str>,
    entry: Option<i64>,
}

const LEAF: Leaf = Leaf {
    n: 1,
    note: Some("old"),
    entry: Some(2),
};

/// Makes values of the types of [`case`].
struct Maker<'a, 'b, 'r> {
    cx: &'a mut NativeCx<'b, 'r>,
    case: &'a Case,
}

impl<'r> Maker<'_, '_, 'r> {
    fn ty(&self, name: &str) -> DescId {
        let mut types = self.case.image.types().iter();
        let found = types.find(|(_, e)| &*e.name == name);
        DescId(found.unwrap_or_else(|| panic!("no type {name}")).0.0)
    }

    fn fields(&mut self, ty: &str, all: Vec<Option<Value<'r>>>) -> Owned<'r> {
        let d = &self.cx.descs()[self.ty(ty)];
        let mut new = NewObj::fields(self.cx, d).expect("an object");
        for (i, v) in all.into_iter().enumerate() {
            match v {
                None => new.set_absent(i),
                Some(Value::Scalar(s)) => new.set_scalar(i, s),
                Some(Value::Obj(o)) => new.set(i, o),
                Some(v) => panic!("{v:?} in a field"),
            }
            .expect("a field");
        }
        new.finish().expect("an object")
    }

    fn list(&mut self, ty: &str, first: Option<Owned<'r>>) -> Owned<'r> {
        let d = &self.cx.descs()[self.ty(ty)];
        let mut new = NewObj::list(self.cx, d, 2).expect("a list");
        match first {
            Some(first) => new.push(first).expect("an element"),
            None => new.push_null().expect("an element"),
        }
        new.push_null().expect("an element");
        new.finish().expect("a list")
    }

    fn leaf(&mut self, leaf: Leaf) -> Owned<'r> {
        let mut text = |s| Value::Obj(new_str(self.cx, s).expect("a text"));
        let note = leaf.note.map(&mut text);
        let key = leaf.entry.map(|_| text("key"));
        let d = &self.cx.descs()[self.ty("counts")];
        let mut counts = ryo_rt::coll::MapBuilder::new(self.cx, d).expect("a map");
        if let (Some(key), Some(n)) = (key, leaf.entry) {
            let n = Value::Scalar(Scalar::Int(n));
            counts.push(self.cx, key, n).expect("an entry");
        }
        let counts = Value::Obj(counts.finish());
        let n = Value::Scalar(Scalar::Int(leaf.n));
        self.fields("t0", vec![Some(n), note, Some(counts)])
    }

    /// The whole object, with what is wrong at a level.
    fn tree(&mut self, path: [By; 3], leaf: Leaf, wrong: Option<(usize, Wrong)>) -> Owned<'r> {
        let mut below = Some(self.leaf(leaf));
        for k in 1..=3 {
            if wrong == Some((3 - k, Wrong::NotThere)) {
                below = None;
            }
            let some = match wrong {
                Some((level, Wrong::OtherCase)) if level == 3 - k => format!("s{k}.other"),
                _ => format!("s{k}.some"),
            };
            let mut next = |by: &[By]| match by.contains(&path[3 - k]) {
                true => below.take(),
                false => None,
            };
            let (list, opt, of_case) =
                (next(&[Element, Proved]), next(&[Optional]), next(&[OfCase]));
            let list = self.list(&format!("l{k}"), list);
            let sum = match of_case {
                Some(v) => self.fields(&some, vec![Some(Value::Obj(v))]),
                None => self.fields(&format!("s{k}.none"), vec![]),
            };
            let fields = vec![
                Some(Value::Obj(list)),
                opt.map(Value::Obj),
                Some(Value::Obj(sum)),
            ];
            below = Some(self.fields(&format!("t{k}"), fields));
        }
        below.expect("the outermost")
    }
}

/// The objects on the path from the outside in, as far as it goes: with a
/// list and an enum these are two for a level.
fn on_path<'r>(root: &Owned<'r>, path: [By; 3], change: &str) -> Vec<Owned<'r>> {
    let mut all = vec![root.clone()];
    for by in path {
        let v = &all[all.len() - 1];
        let next = match by {
            Element | Proved => {
                let list = v.own_field(0).expect("a list");
                let next = list.own_elem(0);
                all.push(list);
                next
            }
            Optional => v.own_field(1),
            OfCase => {
                let sum = v.own_field(2).expect("a case");
                let next = sum.own_field(0);
                all.push(sum);
                next
            }
        };
        match next {
            Some(next) => all.push(next),
            None => return all,
        }
    }
    if change == "entry" {
        all.extend(all[all.len() - 1].own_field(2));
    }
    all
}

/// Where each of them is, and its counts but for that of the list itself.
fn places(objects: &[Owned<'_>]) -> Vec<(Word, u32)> {
    let one = |v: &Owned<'_>| (v.val().word(), v.val().count() - 1);
    objects.iter().map(one).collect()
}

/// Writes down the faults.
struct Faults(Rc<RefCell<Vec<FaultKind>>>);

impl Watch for Faults {
    fn failed(&mut self, _: Spot, failure: &Failure<'_>, _: &Trace) {
        let Failure::Fault(f) = failure else {
            panic!("{failure:?}");
        };
        self.0.borrow_mut().push(f.kind);
    }
}

/// One function, with the level that is wrong.
struct One<'p, 'f> {
    program: &'p Program<'f>,
    case: &'p Case,
    func: FuncId,
    path: [By; 3],
    change: &'static str,
    wrong: Option<(usize, Wrong)>,
}

impl One<'_, '_> {
    /// Runs it with those objects on the path held by somebody else too that
    /// `shared` has a bit for, and gives the number of objects on the path.
    fn run(&self, shared: usize) -> usize {
        let what = format!(
            "{:?}, {}, {:?}, {shared:b}",
            self.path, self.change, self.wrong
        );
        let region = Region::new();
        let mut host = TestHost::over(&region, self.program.descs());
        let runtime = ScriptedRuntime::new(PLENTY);
        let mut cx = NativeCx::new(&mut host);
        let mut make = Maker {
            cx: &mut cx,
            case: self.case,
        };
        let root = make.tree(self.path, LEAF, self.wrong);
        let changed = Leaf {
            n: if self.change == "store" { 7 } else { LEAF.n },
            note: match self.change {
                "set_absent" => None,
                "exchange" => Some("key"),
                _ => LEAF.note,
            },
            entry: if self.change == "entry" {
                Some(7)
            } else {
                LEAF.entry
            },
        };
        let expected = match self.wrong {
            None => shown(Item::Obj(make.tree(self.path, changed, None).val())),
            Some(_) => shown(Item::Obj(root.val())),
        };
        let key = new_str(make.cx, "key").expect("a text");

        let mut objects = on_path(&root, self.path, self.change);
        let len = objects.len();
        let mut before = places(&objects);
        let mut i = 0;
        objects.retain(|_| {
            i += 1;
            let holds = shared & (1 << (i - 1)) != 0;
            before[i - 1].1 += u32::from(holds);
            holds
        });
        let held = objects;
        let held_as: Vec<_> = held.iter().map(|v| shown(Item::Obj(v.val()))).collect();

        let place = |level: usize| match self.wrong {
            Some((l, Wrong::Place(at))) if l == level => at,
            _ => 0,
        };
        let int = |n| Value::Scalar(Scalar::Int(n));
        let mut args = vec![Value::Obj(root)];
        args.extend((0..3).map(|level| int(place(level))));
        args.extend([int(7), Value::Obj(key)]);
        let faults = Rc::new(RefCell::new(Vec::new()));
        let ended = run_chain(
            &mut host,
            self.program,
            &runtime,
            Faults(faults.clone()),
            self.func,
            args,
            GiveUp::Never,
        );
        let Ended::Done(Value::Obj(root)) = &ended else {
            panic!("{what}: {ended:?}");
        };
        let fails = self.wrong.map(|(level, w)| fault(self.path[level], w));
        assert_eq!(faults.take(), Vec::from_iter(fails), "{what}");
        assert_eq!(shown(Item::Obj(root.val())), expected, "{what}");
        let after = places(&on_path(root, self.path, self.change));
        if self.wrong.is_some() {
            assert_eq!(after, before, "{what}");
        } else {
            // From the first that others hold on, all are copied.
            let own = (shared.trailing_zeros() as usize).min(len);
            assert_eq!(after[..own], before[..own], "{what}");
            for (new, old) in after[own..].iter().zip(&before[own..]) {
                assert_ne!(new.0, old.0, "{what}");
                assert_eq!(new.1, 1, "{what}");
            }
        }
        for (v, was) in held.iter().zip(&held_as) {
            assert_eq!(shown(Item::Obj(v.val())), *was, "{what}: held elsewhere");
        }
        drop((ended, held));
        runtime.clear();
        assert_eq!(region.stats().live(), 0, "{what}");
        len
    }

    /// With each set of the objects on the path.
    fn run_all(&self) {
        let len = self.run(0);
        if cfg!(miri) {
            self.run((1 << len) - 1);
            return;
        }
        for shared in 1..1 << len {
            self.run(shared);
        }
    }
}

#[test]
fn an_update_changes_all_or_nothing() {
    let case = case();
    load(&case, |l| {
        for (p, path) in PATHS.into_iter().enumerate() {
            for (c, change) in CHANGES.into_iter().enumerate() {
                if cfg!(miri) && p != c + 4 {
                    // Miri takes one path for each change: those with
                    // several kinds of steps.
                    continue;
                }
                let name = format!("p{p}_{change}");
                let functions = case.image.functions();
                let func = functions.iter().position(|f| f.name() == name);
                let one = |wrong| One {
                    program: l.program,
                    case: &case,
                    func: FuncId(func.expect("the function") as u32),
                    path,
                    change,
                    wrong,
                };
                one(None).run_all();
                for (level, by) in path.into_iter().enumerate() {
                    for wrong in wrongs(by) {
                        one(Some((level, *wrong))).run_all();
                    }
                }
            }
        }
    });
}
