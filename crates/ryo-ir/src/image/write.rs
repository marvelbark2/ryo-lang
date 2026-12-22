//! Writing an image, and reading one.

use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use super::constant::Constant;
use super::error::{ImageError, ImageErrorKind};
use super::section::Section;
use super::{ContextEntry, Image, LetEntry, MAGIC, Parts, PlanEntry, VERSION};
use crate::lir::abi::{NativeDecl, NativeParam, PlanSig, ResultShape};
use crate::lir::func::{BadFunction, Function, MAX_RESULTS};
use crate::lir::id::{FuncId, TypeId};
use crate::lir::ty::{
    BUILTIN_TYPES, BUILTINS, Codecs, FieldDecl, IdKey, Kind, OpaqueClass, Ret, TyRef, TypeEntry,
    TypeTable,
};
use crate::lir::wire::{Bytes, Malformed, Wire, put_text, put_uint};

/// Where the hash is in the header.
const HASH_AT: usize = MAGIC.len() + 4 + 32;
/// The bytes before the table of sections.
const HEADER: usize = HASH_AT + 32;
/// The bytes of an entry of the table of sections: a number and a length.
const SECTION: usize = 4 + 8;

/// How long the parts of [`Image::read_timed`] took.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ReadTimes {
    /// The hash over the file.
    pub hash: Duration,
    /// Taking the tables out of the bytes.
    pub decode: Duration,
    /// Walking the code and comparing every index with what it points into.
    pub check: Duration,
}

/// The hash of everything but the hash.
fn hash(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(&bytes[..HASH_AT]);
    h.update(&bytes[HEADER..]);
    h.finalize().into()
}

/// A list: its length, then its elements.
fn put_all<T>(out: &mut Vec<u8>, items: &[T], mut put: impl FnMut(&T, &mut Vec<u8>)) {
    put_uint(out, items.len() as u64);
    items.iter().for_each(|x| put(x, out));
}

fn get_all<'a, T, E: From<Malformed>, C: FromIterator<T>>(
    b: &mut Bytes<'a>,
    mut get: impl FnMut(&mut Bytes<'a>) -> Result<T, E>,
) -> Result<C, E> {
    let n = b.count()?;
    (0..n).map(|_| get(b)).collect()
}

impl Parts {
    fn put(&self, section: Section, out: &mut Vec<u8>) {
        match section {
            Section::Files => put_all(out, &self.files, |s, out| put_text(out, s)),
            Section::Types => {
                put_uint(out, self.types.len() as u64);
                for (t, e) in self.types.iter() {
                    if t.0 >= BUILTIN_TYPES {
                        put_text(out, &e.name);
                        put_kind(out, &e.kind);
                    }
                    put_codecs(out, &e.codecs);
                }
            }
            Section::Functions => {
                let mut one = Vec::new();
                put_all(out, &self.functions, |f, out| {
                    one.clear();
                    f.put(&mut one);
                    put_uint(out, one.len() as u64);
                    out.extend_from_slice(&one);
                });
            }
            Section::Constants => put_all(out, &self.consts, |k, out| k.put(out)),
            Section::Lets => put_all(out, &self.lets, |l, out| {
                put_text(out, &l.name);
                l.ty.put(out);
                l.init.put(out);
            }),
            Section::Contexts => put_all(out, &self.contexts, |c, out| {
                put_text(out, &c.name);
                c.ty.put(out);
                c.body.put(out);
            }),
            Section::Natives => put_all(out, &self.natives, |n, out| {
                put_text(out, &n.symbol);
                put_all(out, &n.params, |p, out| p.put(out));
                n.result.put(out);
                n.waits.put(out);
            }),
            Section::Patterns => put_all(out, &self.patterns, |s, out| put_text(out, s)),
            Section::Plans => {
                put_all(out, &self.plans, |p, out| {
                    put_all(out, &p.sig.params, |t, out| t.put(out));
                    put_all(out, &p.sig.results, |t, out| t.put(out));
                    p.sig.waits.put(out);
                    p.kind.put(out);
                    put_uint(out, p.range.len() as u64);
                });
                out.extend_from_slice(&self.plan_bytes);
            }
            Section::Surface | Section::Tables | Section::Sql | Section::Assets => {
                out.extend_from_slice(self.bytes(section));
            }
        }
    }

    /// Reads a section. For the functions, it also notes where each begins.
    fn get(
        &mut self,
        section: Section,
        b: &mut Bytes<'_>,
        starts: &mut Vec<usize>,
    ) -> Result<(), ImageErrorKind> {
        match section {
            Section::Files => self.files = get_all(b, |b| b.text().map(Into::into))?,
            Section::Types => {
                let n = b.count()?;
                if n < BUILTIN_TYPES as usize {
                    return Err(ImageErrorKind::Structure("fewer types than are built in"));
                }
                let mut entries = Vec::with_capacity(n.min(1 << 16));
                for (name, kind) in BUILTINS {
                    entries.push(TypeEntry {
                        name: name.into(),
                        kind,
                        codecs: get_codecs(b)?,
                    });
                }
                while entries.len() < n {
                    entries.push(TypeEntry {
                        name: b.text()?.into(),
                        kind: get_kind(b)?,
                        codecs: get_codecs(b)?,
                    });
                }
                self.types = TypeTable::from_entries(entries);
            }
            Section::Functions => {
                let n = b.count()?;
                self.functions.reserve(n.min(1 << 12));
                for _ in 0..n {
                    let len = b.count()?;
                    let mut one = Bytes::new(b.take(len)?);
                    starts.push(b.at() - len);
                    let f = Function::get(&mut one).map_err(bad_function)?;
                    if !one.is_end() {
                        return Err(ImageErrorKind::Trailing);
                    }
                    self.functions.push(f);
                }
            }
            Section::Constants => self.consts = get_all(b, Constant::get)?,
            Section::Lets => {
                self.lets = get_all(b, |b| {
                    Ok::<_, Malformed>(LetEntry {
                        name: b.text()?.into(),
                        ty: TyRef::get(b)?,
                        init: FuncId::get(b)?,
                    })
                })?;
            }
            Section::Contexts => {
                self.contexts = get_all(b, |b| {
                    Ok::<_, Malformed>(ContextEntry {
                        name: b.text()?.into(),
                        ty: TyRef::get(b)?,
                        body: Option::get(b)?,
                    })
                })?;
            }
            Section::Natives => {
                self.natives = get_all(b, |b| {
                    Ok::<_, Malformed>(NativeDecl {
                        symbol: b.text()?.into(),
                        params: get_all(b, NativeParam::get)?,
                        result: ResultShape::get(b)?,
                        waits: bool::get(b)?,
                    })
                })?;
            }
            Section::Patterns => self.patterns = get_all(b, |b| b.text().map(Into::into))?,
            Section::Plans => {
                let mut end = 0usize;
                self.plans = get_all(b, |b| {
                    let sig = PlanSig {
                        params: get_all(b, TyRef::get)?,
                        results: get_all(b, TyRef::get)?,
                        waits: bool::get(b)?,
                    };
                    let kind = b.u32()?;
                    let start = end;
                    end = usize::try_from(b.uint()?)
                        .ok()
                        .and_then(|n| start.checked_add(n))
                        .ok_or(Malformed::TooLarge)?;
                    Ok::<_, Malformed>(PlanEntry {
                        sig,
                        kind,
                        range: start..end,
                    })
                })?;
                self.plan_bytes = b.take(end)?.into();
            }
            Section::Surface | Section::Tables | Section::Sql | Section::Assets => {
                let all = b.take(b.left())?;
                if let Some(bytes) = self.bytes_mut(section) {
                    *bytes = all.into();
                }
            }
        }
        if b.is_end() {
            Ok(())
        } else {
            Err(ImageErrorKind::Trailing)
        }
    }
}

pub(super) fn bad_function(b: BadFunction) -> ImageErrorKind {
    match b {
        BadFunction::Malformed(m) => ImageErrorKind::Malformed(m),
        BadFunction::Index(what, found) => ImageErrorKind::Index { what, found },
        BadFunction::Order(what) => ImageErrorKind::Structure(what),
    }
}

impl Image {
    /// The file. Two calls give the same bytes, and so does writing what was
    /// read.
    pub fn to_bytes(&self) -> Vec<u8> {
        let p = self.parts();
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&p.library);
        out.extend_from_slice(&[0; 32]);
        out.extend_from_slice(&(Section::ALL.len() as u32).to_le_bytes());
        let table = out.len();
        out.resize(table + SECTION * Section::ALL.len(), 0);
        for (i, s) in Section::ALL.into_iter().enumerate() {
            let start = out.len();
            p.put(s, &mut out);
            let len = (out.len() - start) as u64;
            let entry = &mut out[table + SECTION * i..][..SECTION];
            entry[..4].copy_from_slice(&(s as u32).to_le_bytes());
            entry[4..].copy_from_slice(&len.to_le_bytes());
        }
        let hash = hash(&out);
        out[HASH_AT..HEADER].copy_from_slice(&hash);
        out
    }

    /// Reads a file. What it returns can be walked without a check: every
    /// index is in range and every instruction is one. That the code keeps
    /// the rules of [`crate::lir`] is another question, which the verifier
    /// answers.
    pub fn read(bytes: &[u8]) -> Result<Image, ImageError> {
        Image::read_timed(bytes).map(|(image, _)| image)
    }

    /// [`Image::read`], and how long each part of it took.
    pub fn read_timed(bytes: &[u8]) -> Result<(Image, ReadTimes), ImageError> {
        let fail = |at: usize, kind| ImageError {
            at: at as u64,
            section: None,
            entry: None,
            kind,
        };
        let mut times = ReadTimes::default();
        let start = Instant::now();
        if !bytes.starts_with(&MAGIC) {
            return Err(fail(0, ImageErrorKind::NotAnImage));
        }
        let mut b = Bytes::new(bytes);
        let word = |b: &mut Bytes<'_>| -> Result<u32, ImageError> {
            let at = b.at();
            b.array()
                .map(u32::from_le_bytes)
                .map_err(|_| fail(at, ImageErrorKind::Ends))
        };
        let ends = |_| fail(bytes.len(), ImageErrorKind::Ends);
        b.take(MAGIC.len()).map_err(ends)?;
        // The version comes before the hash: another version may hash
        // otherwise.
        let version = word(&mut b)?;
        if version != VERSION {
            return Err(fail(
                MAGIC.len(),
                ImageErrorKind::Version { found: version },
            ));
        }
        let library: [u8; 32] = b.array().map_err(ends)?;
        let stated: [u8; 32] = b.array().map_err(ends)?;
        if hash(bytes) != stated {
            return Err(fail(HASH_AT, ImageErrorKind::Hash));
        }
        times.hash = start.elapsed();

        let start = Instant::now();
        let table = b.at();
        let count = word(&mut b)?;
        let mut found = Vec::new();
        for _ in 0..count {
            let at = b.at();
            let number = word(&mut b)?;
            let len = u64::from_le_bytes(b.array().map_err(ends)?);
            let s = Section::from_number(number)
                .ok_or_else(|| fail(at, ImageErrorKind::UnknownSection(number)))?;
            if found.iter().any(|(x, _, _)| *x == s) {
                return Err(fail(at, ImageErrorKind::RepeatedSection(s)));
            }
            found.push((s, len, at));
        }
        for s in Section::ALL {
            if !found.iter().any(|(x, _, _)| *x == s) {
                return Err(fail(table, ImageErrorKind::MissingSection(s)));
            }
        }
        if let Some(w) = found.windows(2).find(|w| w[0].0 > w[1].0) {
            return Err(fail(w[1].2, ImageErrorKind::SectionOrder(w[1].0)));
        }

        let mut parts = Parts {
            library,
            ..Parts::default()
        };
        let mut starts = Vec::new();
        let mut begins = [0; Section::ALL.len()];
        for (i, (s, len, at)) in found.into_iter().enumerate() {
            let from = b.at();
            begins[i] = from;
            let one = usize::try_from(len)
                .ok()
                .and_then(|n| b.take(n).ok())
                .ok_or_else(|| fail(at, ImageErrorKind::Ends))?;
            let mut one = Bytes::new(one);
            parts
                .get(s, &mut one, &mut starts)
                .map_err(|kind| ImageError {
                    section: Some(s),
                    ..fail(from + one.at(), kind)
                })?;
        }
        if !b.is_end() {
            return Err(fail(b.at(), ImageErrorKind::Trailing));
        }
        times.decode = start.elapsed();

        let start = Instant::now();
        parts.check().map_err(|e| {
            let begin = begins[e.section as usize - 1];
            let inside = match e.section {
                Section::Functions => starts.get(e.entry as usize).copied().unwrap_or(0),
                _ => 0,
            };
            ImageError {
                section: Some(e.section),
                entry: Some(e.entry),
                ..fail(begin + inside, e.kind)
            }
        })?;
        times.check = start.elapsed();
        Ok((Image::of(parts), times))
    }
}

fn put_codecs(out: &mut Vec<u8>, c: &Codecs) {
    let filled = Codecs::SLOTS
        .into_iter()
        .enumerate()
        .filter(|(_, (f, d))| c.get(*f, *d).is_some())
        .fold(0u8, |bits, (i, _)| bits | 1 << i);
    out.push(filled);
    c.iter().for_each(|(_, _, p)| p.put(out));
}

fn get_codecs(b: &mut Bytes<'_>) -> Result<Codecs, Malformed> {
    let filled = b.byte()?;
    if usize::from(filled) >= 1 << Codecs::SLOTS.len() {
        return Err(Malformed::BadCase {
            what: "set of codecs",
            found: u64::from(filled),
        });
    }
    let mut c = Codecs::default();
    for (i, (f, d)) in Codecs::SLOTS.into_iter().enumerate() {
        if filled >> i & 1 == 1 {
            c.set(f, d, Wire::get(b)?);
        }
    }
    Ok(c)
}

fn put_fields(out: &mut Vec<u8>, fields: &[FieldDecl]) {
    put_all(out, fields, |f, out| {
        put_text(out, &f.name);
        f.ty.put(out);
        f.optional.put(out);
    });
}

fn get_fields(b: &mut Bytes<'_>) -> Result<Box<[FieldDecl]>, Malformed> {
    get_all(b, |b| {
        Ok(FieldDecl {
            name: b.text()?.into(),
            ty: TyRef::get(b)?,
            optional: bool::get(b)?,
        })
    })
}

/// Writes what a type is, that is not built in. The built-in ones have their
/// ids in place of a definition, so nothing is written for them.
fn put_kind(out: &mut Vec<u8>, kind: &Kind) {
    match kind {
        Kind::Id { table, key } => {
            match key {
                IdKey::Generated => out.push(1),
                IdKey::Declared(k) => {
                    out.push(2);
                    k.put(out);
                }
            }
            put_text(out, table);
        }
        Kind::PlainEnum { cases } => {
            out.push(3);
            put_all(out, cases, |c, out| put_text(out, c));
        }
        Kind::List { elem } => {
            out.push(4);
            elem.put(out);
        }
        Kind::Map { key, value } => {
            out.push(5);
            key.put(out);
            value.put(out);
        }
        Kind::Record { fields, row_of } => {
            match row_of {
                None => out.push(6),
                Some(table) => {
                    out.push(7);
                    put_text(out, table);
                }
            }
            put_fields(out, fields);
        }
        Kind::Enum { cases } => {
            out.push(8);
            put_all(out, cases, |c, out| c.put(out));
        }
        Kind::Case {
            parent,
            index,
            fields,
        } => {
            out.push(9);
            parent.put(out);
            index.put(out);
            put_fields(out, fields);
        }
        Kind::Error {
            status,
            fields,
            default_message,
        } => {
            out.push(10);
            put_uint(out, u64::from(*status));
            put_fields(out, fields);
            put_text(out, default_message);
        }
        Kind::Function { params, result } => {
            out.push(11);
            put_all(out, params, |p, out| p.put(out));
            result.put(out);
        }
        Kind::Closure { function, captures } => {
            out.push(12);
            function.put(out);
            put_fields(out, captures);
        }
        Kind::Query { row } => {
            out.push(13);
            row.put(out);
        }
        Kind::Stream { item } => {
            out.push(14);
            item.put(out);
        }
        Kind::Opaque { class } => out.push(match class {
            OpaqueClass::Function => 15,
            OpaqueClass::Handle => 16,
            OpaqueClass::Data {
                encodable,
                constant_time,
            } => 17 + u8::from(*encodable) + 2 * u8::from(*constant_time),
        }),
        Kind::Bool
        | Kind::Int
        | Kind::Decimal
        | Kind::Float
        | Kind::Str
        | Kind::Bytes
        | Kind::Time
        | Kind::Date
        | Kind::Duration
        | Kind::Json
        | Kind::Html
        | Kind::Secret
        | Kind::AnyError => out.push(0),
    }
}

fn get_kind(b: &mut Bytes<'_>) -> Result<Kind, Malformed> {
    Ok(match b.byte()? {
        1 => Kind::Id {
            key: IdKey::Generated,
            table: b.text()?.into(),
        },
        2 => Kind::Id {
            key: IdKey::Declared(TypeId::get(b)?),
            table: b.text()?.into(),
        },
        3 => Kind::PlainEnum {
            cases: get_all(b, |b| b.text().map(Into::into))?,
        },
        4 => Kind::List {
            elem: TyRef::get(b)?,
        },
        5 => Kind::Map {
            key: TyRef::get(b)?,
            value: TyRef::get(b)?,
        },
        6 => Kind::Record {
            row_of: None,
            fields: get_fields(b)?,
        },
        7 => Kind::Record {
            row_of: Some(b.text()?.into()),
            fields: get_fields(b)?,
        },
        8 => Kind::Enum {
            cases: get_all(b, TypeId::get)?,
        },
        9 => Kind::Case {
            parent: TypeId::get(b)?,
            index: b.u32()?,
            fields: get_fields(b)?,
        },
        10 => Kind::Error {
            status: u16::try_from(b.uint()?).map_err(|_| Malformed::TooLarge)?,
            fields: get_fields(b)?,
            default_message: b.text()?.into(),
        },
        11 => Kind::Function {
            params: get_all(b, TyRef::get)?,
            result: Ret::get(b)?,
        },
        12 => Kind::Closure {
            function: TypeId::get(b)?,
            captures: get_fields(b)?,
        },
        13 => Kind::Query {
            row: TyRef::get(b)?,
        },
        14 => Kind::Stream {
            item: TyRef::get(b)?,
        },
        15 => Kind::Opaque {
            class: OpaqueClass::Function,
        },
        16 => Kind::Opaque {
            class: OpaqueClass::Handle,
        },
        n @ 17..=20 => Kind::Opaque {
            class: OpaqueClass::Data {
                encodable: (n - 17) & 1 == 1,
                constant_time: (n - 17) & 2 == 2,
            },
        },
        n => {
            return Err(Malformed::BadCase {
                what: "kind of a type",
                found: u64::from(n),
            });
        }
    })
}

/// How many results a plan can have is said here once, for the reader and
/// the builder.
pub(super) const MAX_PLAN_RESULTS: usize = MAX_RESULTS;
