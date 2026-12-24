//! The instructions on values that take more than a line: text, times,
//! objects, lists, maps and failures. Each is a function of its own that the
//! loop calls. What they compute is done by `ryo-rt`; here its operands are
//! read and its results written.
//!
//! The result says whether the instruction is done. An operand that is moved
//! is taken into a value first, so what fails after that gives it back by
//! dropping it.
//!
//! ## Alternatives rejected
//!
//! - **Everything in the loop**: the variables of all arms would be in one
//!   stack frame and compete for registers with the few that every op needs.

use core::cmp::Ordering;
use core::mem::ManuallyDrop;

use ryo_ir::lir::abi as code;
use ryo_rt::abi::{
    Fault, FaultKind, Item, NativeCx, NewObj, Output, Owned, Val, Value, WriteError, WriteStep,
};
use ryo_rt::coll::{self, CollError, ListMut, MapBuilder, MapRef, RangeEnd};
use ryo_rt::desc::{DescId, Format, Kind, OwnerBodies, TypeDesc};
use ryo_rt::layout::{Date, Duration, MAX_LEN, Scalar, Time, Word};
use ryo_rt::text::literal::Patterns;
use ryo_rt::time::TimeFault;
use ryo_rt::{bytes, cmp, num, text};

use super::exec::{Exec, internal};
use super::form::{Field, Join, List, Measure, Part, R, Step, TextForm};
use super::forms;
use super::regs::{self, op};
use super::update::{self, At, Change, Put};
use super::watch::Watch;

type Done = Result<(), Fault>;

/// A refusal of `ryo-rt` to build or change an object of a type.
#[cold]
fn refused(e: WriteError) -> Fault {
    CollError::from(e).fault()
}

/// The text of an object whose static type is `str`.
#[inline]
fn str_of(v: Val<'_>) -> &str {
    v.str().expect("a `str`")
}

/// The same fault, as the runtime names it.
fn fault_kind(k: code::FaultKind) -> FaultKind {
    match k {
        code::FaultKind::Overflow => FaultKind::Overflow,
        code::FaultKind::DivisionByZero => FaultKind::DivisionByZero,
        code::FaultKind::Index => FaultKind::Index,
        code::FaultKind::Refinement => FaultKind::Refinement,
        code::FaultKind::Conversion => FaultKind::Conversion,
        code::FaultKind::Encoding => FaultKind::Encoding,
        code::FaultKind::StoredData => FaultKind::StoredData,
        code::FaultKind::NotUnique => FaultKind::NotUnique,
        code::FaultKind::StackOverflow => FaultKind::StackOverflow,
        code::FaultKind::Expectation => FaultKind::Expectation,
        code::FaultKind::Internal => FaultKind::Internal,
    }
}

impl<'r, W: Watch> Exec<'r, '_, W> {
    // ---- constants ----

    pub(super) fn constant(&self, dst: R, value: u32) -> Done {
        let value = self.program.constant(code_id(value)).expect("a constant");
        op!(self.frame.put_item(self.body.place(dst), value.item()));
        Ok(())
    }

    pub(super) fn let_get(&self, dst: R, id: u32) -> Done {
        let id = ryo_ir::lir::id::LetId(id);
        let value = self
            .program
            .let_value(id)
            .ok_or_else(|| internal("a top-level `let` is read before it is evaluated"))?;
        op!(self.frame.put_item(self.body.place(dst), value.item()));
        Ok(())
    }

    // ---- times ----

    fn set_duration(&self, dst: u32, d: Result<Duration, TimeFault>) -> Done {
        let d = d.map_err(TimeFault::into_fault)?;
        op!(self.frame.set(dst, Word::from_i64(d.0)));
        Ok(())
    }

    fn set_time(&self, dst: u32, t: Result<Time, TimeFault>) -> Done {
        let t = t.map_err(TimeFault::into_fault)?;
        op!(self.frame.set(dst, Word::from_i64(t.0)));
        Ok(())
    }

    fn duration(&self, at: u32) -> Duration {
        Duration(op!(self.frame.int(at)))
    }

    fn time(&self, at: u32) -> Time {
        Time(op!(self.frame.int(at)))
    }

    pub(super) fn duration_add(&self, dst: u32, a: u32, b: u32) -> Done {
        self.set_duration(dst, self.duration(a).checked_add(self.duration(b)))
    }

    pub(super) fn duration_sub(&self, dst: u32, a: u32, b: u32) -> Done {
        self.set_duration(dst, self.duration(a).checked_sub(self.duration(b)))
    }

    pub(super) fn duration_neg(&self, dst: u32, a: u32) -> Done {
        self.set_duration(dst, self.duration(a).checked_neg())
    }

    pub(super) fn duration_mul(&self, dst: u32, a: u32, n: u32) -> Done {
        let n = op!(self.frame.int(n));
        self.set_duration(dst, self.duration(a).checked_mul(n))
    }

    pub(super) fn duration_div(&self, dst: u32, a: u32, n: u32) -> Done {
        let n = op!(self.frame.int(n));
        self.set_duration(dst, self.duration(a).checked_div(n))
    }

    pub(super) fn duration_ratio(&self, dst: u32, a: u32, b: u32) -> Done {
        let ratio = self.duration(a).checked_ratio(self.duration(b));
        let ratio = ratio.map_err(TimeFault::into_fault)?;
        op!(self.frame.set_decimal(dst, ratio));
        Ok(())
    }

    pub(super) fn time_add(&self, dst: u32, t: u32, d: u32) -> Done {
        self.set_time(dst, self.time(t).checked_add(self.duration(d)))
    }

    pub(super) fn time_sub(&self, dst: u32, t: u32, d: u32) -> Done {
        self.set_time(dst, self.time(t).checked_sub(self.duration(d)))
    }

    pub(super) fn time_diff(&self, dst: u32, a: u32, b: u32) -> Done {
        self.set_duration(dst, self.time(a).duration_since(self.time(b)))
    }

    // ---- joining and comparing ----

    pub(super) fn concat(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        join: Join,
        dst: u32,
        (left, moved): (u32, bool),
        right: u32,
    ) -> Done {
        let f = self.frame;
        let left: Owned<'r> = match moved {
            true => op!(f.take(left)),
            // SAFETY: *Inside* and *Full*. What a register refers to is of
            // the region of the running task, or outlives it.
            false => unsafe { regs::count_of(f.val(left)) },
        };
        // SAFETY: as above. The register keeps the object alive.
        let right: ManuallyDrop<Owned<'r>> = unsafe { regs::as_owned(f.val(right)) };
        let joined = match join {
            Join::Text => {
                let (a, b) = (str_of(left.val()), str_of(right.val()));
                match (a.is_empty(), b.is_empty()) {
                    (_, true) => left,
                    (true, false) => Owned::clone(&right),
                    (false, false) => {
                        let both = text::concat(a, b).map_err(|e| e.fault())?;
                        text::value::new_str(cx, &both)?
                    }
                }
            }
            Join::Bytes => {
                let (a, b) = (
                    left.val().bytes().expect("`bytes`"),
                    right.val().bytes().expect("`bytes`"),
                );
                match (a.is_empty(), b.is_empty()) {
                    (_, true) => left,
                    (true, false) => Owned::clone(&right),
                    (false, false) => {
                        let both = bytes::concat(a, b).map_err(|e| e.fault())?;
                        bytes::value::new_bytes(cx, &both)?
                    }
                }
            }
            Join::List => {
                let mut both = left;
                ListMut::of(cx, &mut both)
                    .and_then(|mut list| list.extend(cx, &right))
                    .map_err(|e| e.fault())?;
                both
            }
        };
        op!(f.set(dst, joined.into_word()));
        Ok(())
    }

    fn set_bool(&self, dst: u32, b: bool) -> Done {
        op!(self.frame.set(dst, Word::from_bool(b)));
        Ok(())
    }

    /// The values of two registers.
    fn both(&self, a: R, b: R) -> (Item<'_>, Item<'_>) {
        let (f, body) = (self.frame, self.body);
        op!((f.item(body.place(a)), f.item(body.place(b))))
    }

    pub(super) fn eq(&self, dst: u32, a: R, b: R) -> Done {
        let (a, b) = self.both(a, b);
        self.set_bool(dst, cmp::eq(&OwnerBodies, a, b)?)
    }

    pub(super) fn lt(&self, dst: u32, a: R, b: R) -> Done {
        let (a, b) = self.both(a, b);
        self.set_bool(dst, cmp::cmp(&OwnerBodies, a, b)? == Ordering::Less)
    }

    /// The order of `ryo-rt` is total, also that of `float`, so this is "not
    /// greater".
    pub(super) fn le(&self, dst: u32, a: R, b: R) -> Done {
        let (a, b) = self.both(a, b);
        self.set_bool(dst, cmp::cmp(&OwnerBodies, a, b)? != Ordering::Greater)
    }

    pub(super) fn list_contains(&self, dst: u32, list: u32, value: R) -> Done {
        let (f, body) = (self.frame, self.body);
        let (list, value) = op!((f.val(list), f.item(body.place(value))));
        let there = coll::list_contains(list, value).map_err(|e| e.fault())?;
        self.set_bool(dst, there)
    }

    pub(super) fn map_has(&self, dst: u32, map: u32, key: R) -> Done {
        let (f, body) = (self.frame, self.body);
        let (map, key) = op!((f.val(map), f.item(body.place(key))));
        let there = MapRef::of(map).and_then(|m| m.has(key));
        self.set_bool(dst, there.map_err(|e| e.fault())?)
    }

    // ---- text ----

    pub(super) fn parse(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        dst: R,
        from: u32,
        form: TextForm,
    ) -> Done {
        let (f, body) = (self.frame, self.body);
        let from = op!(f.val(from));
        let s = str_of(from);
        let v = match form {
            // SAFETY: the object is one of a register, and so of the region
            // of the running task, or outlives it.
            TextForm::Str => Some(Value::Obj(unsafe { regs::count_of(from) })),
            TextForm::Bool => forms::read_bool(s).map(|b| Value::Scalar(Scalar::Bool(b))),
            TextForm::Int => forms::read_int(s).map(|n| Value::Scalar(Scalar::Int(n))),
            TextForm::Float => forms::read_float(s).map(|x| Value::Scalar(Scalar::Float(x))),
            TextForm::Decimal(_) => num::decimal::parse(s)
                .ok()
                .map(|d| Value::Scalar(Scalar::Decimal(d))),
            TextForm::Date => Date::parse_text(s)
                .ok()
                .map(|d| Value::Scalar(Scalar::Date(d))),
            TextForm::Time => Time::parse_text(s)
                .ok()
                .map(|t| Value::Scalar(Scalar::Time(t))),
            TextForm::Duration => Duration::parse_text(s)
                .ok()
                .map(|d| Value::Scalar(Scalar::Duration(d))),
            TextForm::Enum(ty) => {
                forms::read_case(cases(&cx.descs()[ty]), s).map(|n| Value::Scalar(Scalar::Enum(n)))
            }
            TextForm::Id(n) => forms::read_id(&body.prefixes[n as usize], s)
                .map(|id| Value::Scalar(Scalar::Uuid(id))),
            TextForm::Opaque => {
                return Err(internal("a type whose text form is not read is read"));
            }
        };
        op!(f.put(body.place(dst), v.unwrap_or(Value::Null)));
        Ok(())
    }

    pub(super) fn text_build(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        dst: u32,
        parts: List<Part>,
    ) -> Done {
        let (f, body) = (self.frame, self.body);
        self.text.clear();
        for part in parts.of(&body.parts) {
            match *part {
                Part::Const(k) => {
                    let s = self.program.constant(code_id(k)).and_then(|v| v.obj());
                    self.text.str(str_of(s.expect("a constant text")));
                }
                Part::Value { from, form } => {
                    let v = op!(f.item(body.place(from)));
                    self.write(cx, v, form)?;
                }
            }
        }
        let all = self.text.finish().map_err(|e| e.fault())?;
        let new = text::value::new_str(cx, all)?;
        op!(f.set(dst, new.into_word()));
        Ok(())
    }

    /// Appends the text form of `v` to the text that is being built.
    fn write(&mut self, cx: &mut NativeCx<'_, 'r>, v: Item<'_>, form: TextForm) -> Done {
        let out = &mut self.text;
        match (form, v) {
            (TextForm::Str, Item::Obj(v)) => out.str(str_of(v)),
            (TextForm::Bool, Item::Scalar(Scalar::Bool(b))) => out.bool(b),
            (TextForm::Int, Item::Scalar(Scalar::Int(n))) => out.int(n),
            (TextForm::Float, Item::Scalar(Scalar::Float(x))) => out.float(x),
            (TextForm::Decimal(None), Item::Scalar(Scalar::Decimal(d))) => out.decimal(d),
            (TextForm::Decimal(Some(places)), Item::Scalar(Scalar::Decimal(d))) => {
                out.decimal_scaled(d, u32::from(places))
            }
            (TextForm::Date, Item::Scalar(Scalar::Date(d))) => out.str(&d.to_string()),
            (TextForm::Time, Item::Scalar(Scalar::Time(t))) => out.str(&t.to_string()),
            (TextForm::Duration, Item::Scalar(Scalar::Duration(d))) => out.str(&d.to_string()),
            (TextForm::Enum(ty), Item::Scalar(Scalar::Enum(n))) => {
                let case = cases(&cx.descs()[ty]).get(n as usize);
                out.str(case.ok_or_else(|| internal("a value is no case of its type"))?)
            }
            (TextForm::Id(n), Item::Scalar(Scalar::Uuid(id))) => {
                let digits = forms::id_digits(id);
                out.str(&self.body.prefixes[n as usize])
                    .str(core::str::from_utf8(&digits).expect("digits"))
            }
            (TextForm::Opaque, Item::Obj(v)) => {
                // SAFETY: the object is one of a register, and so of the
                // region of the running task, or outlives it.
                let v = unsafe { regs::count_of(v) };
                let written = match cx.write_owned(v, Format::Text, Output::new()) {
                    WriteStep::Done(written) => written,
                    WriteStep::NoForm(_) => {
                        return Err(internal("a value of a type without a text form is written"));
                    }
                    WriteStep::Failed(ryo_rt::abi::Failure::Fault(f)) => return Err(f),
                    WriteStep::Failed(_) => {
                        return Err(internal("writing the text form of a value threw"));
                    }
                    WriteStep::Waiting(_) => {
                        return Err(internal("writing the text form of a value would wait"));
                    }
                };
                let s = core::str::from_utf8(written.as_bytes())
                    .map_err(|_| internal("the text form of a value is not UTF-8"))?;
                out.str(s)
            }
            _ => return Err(internal("a value has not the text form of its type")),
        };
        Ok(())
    }

    pub(super) fn len(&self, dst: u32, value: u32, of: Measure) -> Done {
        let v = op!(self.frame.val(value));
        let n = match of {
            Measure::Text => text::len(str_of(v)),
            Measure::Bytes => bytes::len(v.bytes().expect("`bytes`")),
            Measure::List => v.list_len().expect("a list") as i64,
            Measure::Map => MapRef::of(v).map_err(|e| e.fault())?.len() as i64,
        };
        op!(self.frame.set(dst, Word::from_i64(n)));
        Ok(())
    }

    pub(super) fn matches(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        dst: u32,
        from: u32,
        pattern: u32,
    ) -> Done {
        let from = op!(self.frame.val(from));
        let pattern = cx
            .service::<Patterns>()
            .and_then(|p| p.get(pattern))
            .ok_or_else(|| internal("the patterns of the program are not here"))?;
        self.set_bool(dst, pattern.matches(str_of(from)))
    }

    /// The fault of a `check` whose condition does not hold.
    #[cold]
    pub(super) fn refused(&self, message: u32) -> Fault {
        let message = self
            .program
            .constant(code_id(message))
            .and_then(|v| v.obj());
        let message = str_of(message.expect("a constant text")).to_owned();
        Fault::new(FaultKind::Refinement, message)
    }

    /// The fault of `fault`.
    #[cold]
    pub(super) fn raise(&self, kind: code::FaultKind, message: u32) -> Fault {
        let message = str_of(op!(self.frame.val(message))).to_owned();
        Fault::new(fault_kind(kind), message)
    }

    // ---- values and objects ----

    /// `to_nullable` and `from_nullable`: the same value, in the slot of the
    /// other register.
    pub(super) fn same_value(&self, dst: R, src: R, moved: bool) -> Done {
        let (f, body) = (self.frame, self.body);
        let (to, from) = (body.place(dst), body.place(src));
        let v = op!(f.item(from));
        if moved {
            op!(f.empty(from.at));
        }
        if v.is_null() && !to.value().is_some_and(|(slot, _)| slot.nullable) {
            // What was moved is null, so there is no count to give back.
            return Err(internal("a value that was tested is null"));
        }
        op!(f.put_item(to, v));
        Ok(())
    }

    pub(super) fn new_object(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        dst: u32,
        ty: DescId,
        fields: List<Field>,
    ) -> Done {
        let (f, body) = (self.frame, self.body);
        let descs = cx.descs();
        let mut new = NewObj::fields(cx, &descs[ty]).map_err(refused)?;
        for (i, field) in fields.of(&body.fields).iter().enumerate() {
            let v = match *field {
                Field::Value(r) => op!(f.take_value(body.place(r))),
                Field::Absent => {
                    new.set_absent(i).map_err(refused)?;
                    continue;
                }
                Field::Of { object, ty, field } => {
                    let v = op!(f.val(object));
                    let n = update::field_of(descs, v, ty, field)?;
                    match v.field(n) {
                        // SAFETY: the object is one of a register, and so of
                        // the region of the running task, or outlives it.
                        Some(item) if v.field_present(n) == Some(true) => unsafe {
                            regs::value_from(item)
                        },
                        _ => {
                            new.set_absent(i).map_err(refused)?;
                            continue;
                        }
                    }
                }
            };
            match v {
                Value::Scalar(s) => new.set_scalar(i, s),
                Value::Obj(o) => new.set(i, o),
                Value::Null | Value::Void => new.set_null(i),
            }
            .map_err(refused)?;
        }
        let new = new.finish().map_err(refused)?;
        op!(f.set(dst, new.into_word()));
        Ok(())
    }

    pub(super) fn new_list(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        dst: u32,
        ty: DescId,
        items: List<R>,
    ) -> Done {
        let (f, body) = (self.frame, self.body);
        let descs = cx.descs();
        let mut new = NewObj::list(cx, &descs[ty], items.len()).map_err(refused)?;
        for r in items.of(&body.regs) {
            match op!(f.take_value(body.place(*r))) {
                Value::Scalar(s) => new.push_scalar(s),
                Value::Obj(o) => new.push(o),
                Value::Null | Value::Void => new.push_null(),
            }
            .map_err(refused)?;
        }
        let new = new.finish().map_err(refused)?;
        op!(f.set(dst, new.into_word()));
        Ok(())
    }

    pub(super) fn new_map(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        dst: u32,
        ty: DescId,
        entries: List<R>,
    ) -> Done {
        let (f, body) = (self.frame, self.body);
        let descs = cx.descs();
        let new = MapBuilder::with_capacity(cx, &descs[ty], entries.len() / 2);
        let mut new = new.map_err(|e| e.fault())?;
        for entry in entries.of(&body.regs).as_chunks::<2>().0 {
            let (k, v) = op!((
                f.take_value(body.place(entry[0])),
                f.take_value(body.place(entry[1])),
            ));
            new.push(cx, k, v).map_err(|e| e.fault())?;
        }
        op!(f.set(dst, new.finish().into_word()));
        Ok(())
    }

    pub(super) fn field_get(&self, dst: R, object: u32, ty: DescId, field: u32) -> Done {
        let (f, body) = (self.frame, self.body);
        let v = op!(f.val(object));
        let item = v.field(update::field_of(self.program.descs(), v, ty, field)?);
        let item = item.ok_or_else(|| internal("an object has not a field of its type"))?;
        op!(f.put_item(body.place(dst), item));
        Ok(())
    }

    pub(super) fn field_present(&self, dst: u32, object: u32, ty: DescId, field: u32) -> Done {
        let v = op!(self.frame.val(object));
        let n = update::field_of(self.program.descs(), v, ty, field)?;
        self.set_bool(dst, v.field_present(n) == Some(true))
    }

    /// `store`, `set_absent` (without a value) and `exchange` (with a
    /// register for what was there).
    pub(super) fn update(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        root: u32,
        path: List<Step>,
        value: Option<R>,
        old: Option<R>,
    ) -> Done {
        let (f, body) = (self.frame, self.body);
        // What is moved is ours from here on, whatever comes of it.
        let value = value.map(|r| op!(f.take_value(body.place(r))));
        let path = path.of(&body.steps);
        let read = |step: &Step| match *step {
            Step::Field { ty, field } => At::Field { ty, field },
            Step::Index { at, proved } => At::Index {
                at: op!(f.int(at)),
                proved,
            },
            Step::Key(r) => At::Key(op!(f.item(body.place(r)))),
            Step::Case(ty) => At::Case(ty),
        };
        // Most paths are short, and these do not allocate.
        let mut few = [At::Case(DescId(0)); 4];
        let many: Vec<At<'_>>;
        let path = if path.len() <= few.len() {
            for (at, step) in few.iter_mut().zip(path) {
                *at = read(step);
            }
            &few[..path.len()]
        } else {
            many = path.iter().map(read).collect();
            &many[..]
        };
        let change = match value {
            Some(_) => Change::Put,
            None => Change::Remove,
        };
        let descs = self.program.descs();
        update::check(descs, op!(f.val(root)), path, change, MAX_LEN as usize)?;
        let put = match value {
            None => Put::Absent,
            Some(value) => Put::Value {
                key: match path.last() {
                    // SAFETY: the key is one of a register, and so of the
                    // region of the running task, or outlives it.
                    Some(At::Key(k)) => Some(unsafe { regs::value_from(*k) }),
                    _ => None,
                },
                value,
                take_old: old.is_some(),
            },
        };
        let (changed, done) = update::apply(cx, op!(f.take(root)), path, put);
        op!(f.set(root, changed.into_word()));
        let was = done?;
        if let Some(old) = old {
            op!(f.put(body.place(old), was));
        }
        Ok(())
    }

    // ---- lists and maps ----

    pub(super) fn list_get(&self, dst: R, list: u32, index: u32, proved: bool) -> Done {
        let (f, body) = (self.frame, self.body);
        let (list, index) = op!((f.val(list), f.int(index)));
        let item = update::element(list, index, proved)?;
        op!(f.put_item(body.place(dst), item));
        Ok(())
    }

    pub(super) fn list_slice(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        dst: u32,
        list: u32,
        (from, to): (u32, u32),
        inclusive: bool,
    ) -> Done {
        let f = self.frame;
        let (from, to) = op!((f.int(from), f.int(to)));
        let end = match inclusive {
            true => RangeEnd::Included,
            false => RangeEnd::Excluded,
        };
        // SAFETY: *Inside* and *Full*. What a register refers to is of the
        // region of the running task, or outlives it, and the register keeps
        // it alive.
        let list: ManuallyDrop<Owned<'r>> = unsafe { regs::as_owned(f.val(list)) };
        let part = coll::list_slice(cx, &list, from, to, end).map_err(|e| e.fault())?;
        op!(f.set(dst, part.into_word()));
        Ok(())
    }

    pub(super) fn list_append(&self, cx: &mut NativeCx<'_, 'r>, list: u32, value: R) -> Done {
        let (f, body) = (self.frame, self.body);
        let value = op!(f.take_value(body.place(value)));
        // One level: `push` looks for its fault before it changes anything.
        let mut items: Owned<'r> = op!(f.take(list));
        let done = ListMut::of(cx, &mut items).and_then(|mut list| list.push(cx, value));
        op!(f.set(list, items.into_word()));
        done.map_err(|e| e.fault())
    }

    pub(super) fn map_get(&self, dst: R, map: u32, key: R) -> Done {
        let (f, body) = (self.frame, self.body);
        let (map, key) = op!((f.val(map), f.item(body.place(key))));
        let there = MapRef::of(map).and_then(|m| m.get(key));
        let there = there.map_err(|e| e.fault())?;
        op!(f.put_item(body.place(dst), there.unwrap_or(Item::Null)));
        Ok(())
    }

    /// Whether there was another entry.
    pub(super) fn map_next(&self, key: R, value: R, map: u32, cursor: u32) -> Result<bool, Fault> {
        let (f, body) = (self.frame, self.body);
        let (map, mut at) = op!((f.val(map), f.cursor(cursor)));
        let map = MapRef::of(map).map_err(|e| e.fault())?;
        let Some((k, v)) = map.entry(&mut at) else {
            return Ok(false);
        };
        op!({
            f.set_cursor(cursor, at);
            f.put_item(body.place(key), k);
            f.put_item(body.place(value), v);
        });
        Ok(true)
    }

    pub(super) fn bytes_get(&self, dst: u32, from: u32, index: u32, proved: bool) -> Done {
        let f = self.frame;
        let (from, index) = op!((f.val(from), f.int(index)));
        let n = bytes::get(from.bytes().expect("`bytes`"), index).map_err(|e| match proved {
            true => internal("a place that was proved to be in the bytes is outside"),
            false => e.fault(),
        })?;
        op!(f.set(dst, Word::from_i64(n)));
        Ok(())
    }

    pub(super) fn bytes_slice(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        dst: u32,
        from: u32,
        (start, end): (u32, u32),
        inclusive: bool,
    ) -> Done {
        let f = self.frame;
        let (start, end) = op!((f.int(start), f.int(end)));
        // SAFETY: *Inside* and *Full*. What a register refers to is of the
        // region of the running task, or outlives it, and the register keeps
        // it alive.
        let whole: ManuallyDrop<Owned<'r>> = unsafe { regs::as_owned(f.val(from)) };
        let all = whole.val().bytes().expect("`bytes`");
        let part = match inclusive {
            true => bytes::range(all, start, end),
            false => bytes::range_before(all, start, end),
        };
        let part = part.map_err(|e| e.fault())?;
        let part = bytes::value::same_or_new(cx, &whole, part)?;
        op!(f.set(dst, part.into_word()));
        Ok(())
    }

    // ---- cases, types and errors ----

    pub(super) fn case_index(&self, dst: u32, value: R) -> Done {
        let (f, body) = (self.frame, self.body);
        let n = match op!(f.item(body.place(value))) {
            Item::Scalar(Scalar::Enum(n)) => n,
            Item::Obj(v) => match v.desc().kind() {
                Kind::Case { index, .. } => *index,
                _ => return Err(internal("a value is no case of its type")),
            },
            _ => return Err(internal("a value is no case of its type")),
        };
        op!(f.set(dst, Word::from_i64(i64::from(n))));
        Ok(())
    }

    /// Whether `v` is of the type `ty`: a case of its enum, or a declared
    /// error.
    #[inline]
    pub(super) fn is_of(&self, v: Val<'_>, ty: DescId) -> bool {
        v.desc().id() == ty || self.program.descs().same_type(v.desc().id(), ty)
    }

    pub(super) fn as_type(&self, dst: u32, value: u32, moved: bool, ty: DescId) -> Done {
        let f = self.frame;
        if !self.is_of(op!(f.val(value)), ty) {
            if moved {
                drop::<Owned<'r>>(op!(f.take(value)));
            }
            return Err(internal("a value is of another type than the code says"));
        }
        op!({
            let w = f.get(value);
            if moved {
                f.empty(value);
            }
            f.set(dst, w);
        });
        Ok(())
    }

    pub(super) fn error_status(&self, dst: u32, error: u32) -> Done {
        let status = error_of(op!(self.frame.val(error)))?.status;
        op!(self.frame.set(dst, Word::from_i64(i64::from(status))));
        Ok(())
    }

    pub(super) fn error_name(&self, cx: &mut NativeCx<'_, 'r>, dst: u32, error: u32) -> Done {
        let name = error_of(op!(self.frame.val(error)))?.name;
        self.set_text(cx, dst, name)
    }

    pub(super) fn error_message(&self, cx: &mut NativeCx<'_, 'r>, dst: u32, error: u32) -> Done {
        let e = op!(self.frame.val(error));
        let message = e
            .error_message()
            .ok_or_else(|| internal("a value that is no error is asked for its message"))?;
        self.set_text(cx, dst, message)
    }

    fn set_text(&self, cx: &mut NativeCx<'_, 'r>, dst: u32, s: &str) -> Done {
        let new = text::value::new_str(cx, s)?;
        op!(self.frame.set(dst, new.into_word()));
        Ok(())
    }

    // ---- failures ----

    pub(super) fn failure_error(&self, dst: u32, failure: u32, moved: bool) -> Done {
        use ryo_rt::abi::Failure;
        let f = self.frame;
        const NONE: &str = "a failure that is no error is asked for it";
        let w = if moved {
            match op!(f.take_failure::<'r>(failure)).map(|b| b.failure) {
                Some(Failure::Error(e)) => e.into_word(),
                _ => return Err(internal(NONE)),
            }
        } else {
            match op!(f.failure::<'_, 'r>(failure)).map(|b| &b.failure) {
                // The failure keeps its count.
                Some(Failure::Error(e)) => e.val().word(),
                _ => return Err(internal(NONE)),
            }
        };
        op!(f.set(dst, w));
        Ok(())
    }

    /// The fault of a failure register.
    fn fault_in(&self, failure: u32) -> Result<&Fault, Fault> {
        use ryo_rt::abi::Failure;
        match op!(self.frame.failure::<'_, 'r>(failure)).map(|b| &b.failure) {
            Some(Failure::Fault(f)) => Ok(f),
            _ => Err(internal("a failure that is no fault is asked for it")),
        }
    }

    pub(super) fn fault_name(&self, cx: &mut NativeCx<'_, 'r>, dst: u32, failure: u32) -> Done {
        self.set_text(cx, dst, self.fault_in(failure)?.kind.name())
    }

    pub(super) fn fault_message(&self, cx: &mut NativeCx<'_, 'r>, dst: u32, failure: u32) -> Done {
        self.set_text(cx, dst, &self.fault_in(failure)?.message)
    }

    /// Of two failures one goes on and the other is logged: the earlier one,
    /// unless only the later one is a signal.
    pub(super) fn join_failures(&self, dst: u32, earlier: u32, later: u32) {
        use code::FailureClass::Signal;
        let f = self.frame;
        let (earlier, later) = op!((f.take_failure::<'r>(earlier), f.take_failure::<'r>(later)));
        let on = match (earlier, later) {
            (Some(e), Some(l)) => {
                let (on, lost) = match (e.class(), l.class()) {
                    (Signal, _) | (_, code::FailureClass::Error | code::FailureClass::Fault) => {
                        (e, l)
                    }
                    _ => (l, e),
                };
                self.chain.runtime().log(&lost.failure, &lost.trace);
                Some(on)
            }
            (e, l) => e.or(l),
        };
        op!(f.set(dst, regs::failure_word(on)));
    }
}

/// The names of the cases of a plain enum.
fn cases(d: &TypeDesc) -> &[Box<str>] {
    match d.kind() {
        Kind::PlainEnum { cases } => cases,
        _ => &[],
    }
}

fn error_of(v: Val<'_>) -> Result<ryo_rt::desc::ErrorInfo<'_>, Fault> {
    v.desc()
        .error()
        .ok_or_else(|| internal("a value that is no error is asked for what errors have"))
}

fn code_id(n: u32) -> ryo_ir::lir::id::ConstId {
    ryo_ir::lir::id::ConstId(n)
}
