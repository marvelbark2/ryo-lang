//! `Path` and `Url` (§13.5): which text they accept, and their objects.
//!
//! The binders register [`PATH_HOOKS`] and [`URL_HOOKS`] with the descriptors
//! of the two types, whose class is [`CLASS`]. By the address of these hooks
//! everyone knows the types again ([`Location::of`]), so they are given to no
//! other. The text lies in the bytes of the body.
//!
//! Text becomes an object in two steps, [`Location::check`] and
//! [`Checked::make`]: there is no way to an object whose text was not checked.
//!
//! # What is accepted
//!
//! *Interim*, beside what §13.5 says: every character is visible ASCII, and
//! none is `\`. Whoever has other characters escapes them first
//! ([`super::percent`]).
//!
//! - A `Path` begins with `/` and not with `//`, and holds no `#`.
//! - A `Url` begins with its scheme in lower case. After `http` and `https`
//!   come `://`, a host as RFC 3986 writes one, which is not empty, and
//!   perhaps a port, in digits and at most 65535; there is no `@` before the
//!   path. After `mailto:` and `tel:` comes something, which is not looked at
//!   further. Also a `:` that no port follows is refused.
//!
//! # Alternatives rejected
//!
//! - **Bringing text to one form**, as browsers do with `HTTP://A.example`:
//!   the value would not be the text that was given, and two texts that a
//!   program compares would become equal in silence.
//! - **One type of object for both**: whoever answers with a redirection asks
//!   for a `Path`, and a `Url` in its place, which leads to another host,
//!   must not go unnoticed.
//! - **The text as a `str` behind a slot**: a second object for each value,
//!   for a copy that is saved seldom.

use std::fmt;
use std::hash::Hasher;
use std::net::Ipv6Addr;

use ryo_rt::abi::{Fault, FaultKind, NativeCx, NewBody, Output, Owned, Val, WriteStep};
use ryo_rt::cmp::{CmpError, EqStep, HashStep, MapCursor};
use ryo_rt::desc::{Format, OpaqueClass, OwnerHooks, TypeDesc};

/// The class of the types `Path` and `Url`, for their registration records.
pub const CLASS: OpaqueClass = OpaqueClass::Data {
    encodable: true,
    constant_time: false,
};

/// The hooks of the type `Path`: give them to no other.
pub static PATH_HOOKS: OwnerHooks = OwnerHooks::slots()
    .with_equality(equal, hash)
    .with_write(write_text);

/// The hooks of the type `Url`: give them to no other.
pub static URL_HOOKS: OwnerHooks = OwnerHooks::slots()
    .with_equality(equal, hash)
    .with_write(write_text);

/// One of the two types.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Location {
    /// `Path`: a location inside the application.
    Path,
    /// `Url`: an absolute URL.
    Url,
}

/// Text that is not a `Path`, or not a `Url`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub struct NotALocation;

impl fmt::Display for NotALocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the text is not a location of the type")
    }
}

impl std::error::Error for NotALocation {}

impl Location {
    /// The type that `desc` is, or `None` for any other.
    pub fn of(desc: &TypeDesc) -> Option<Location> {
        let hooks = desc.hooks()?;
        [Location::Path, Location::Url]
            .into_iter()
            .find(|l| std::ptr::eq(hooks, l.hooks()))
    }

    /// The hooks by which the type is known.
    pub fn hooks(self) -> &'static OwnerHooks {
        match self {
            Location::Path => &PATH_HOOKS,
            Location::Url => &URL_HOOKS,
        }
    }

    /// Whether `text` is of the form that the type demands (this module's
    /// notes).
    pub fn check(self, text: &str) -> Result<Checked<'_>, NotALocation> {
        let visible = text.bytes().all(|b| b.is_ascii_graphic() && b != b'\\');
        let accepted = match self {
            Location::Path => {
                text.starts_with('/') && !text.starts_with("//") && !text.contains('#')
            }
            Location::Url => is_url(text),
        };
        if visible && accepted {
            Ok(Checked {
                location: self,
                text,
            })
        } else {
            Err(NotALocation)
        }
    }
}

/// Text that a [`Location`] accepts.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Checked<'t> {
    location: Location,
    text: &'t str,
}

/// Without the text: a link can hold what lets its reader in.
impl fmt::Debug for Checked<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Checked({:?}, {} bytes)", self.location, self.text.len())
    }
}

impl<'t> Checked<'t> {
    /// The type that accepts it.
    pub fn location(self) -> Location {
        self.location
    }

    /// The text.
    pub fn text(self) -> &'t str {
        self.text
    }

    /// The value of this text. `desc` is the type's descriptor in the
    /// context's table; one of another type is the fault `internal`.
    pub fn make<'r>(
        self,
        cx: &mut NativeCx<'_, 'r>,
        desc: &'r TypeDesc,
    ) -> Result<Owned<'r>, Fault> {
        let internal = |m: String| Fault::new(FaultKind::Internal, m);
        if Location::of(desc) != Some(self.location) || !cx.descs().contains(desc) {
            return Err(internal(format!("`{}` is no such location", desc.name())));
        }
        let mut body =
            NewBody::new(cx, desc, 0, self.text.len()).map_err(|e| internal(e.to_string()))?;
        body.bytes_mut().copy_from_slice(self.text.as_bytes());
        Ok(body.finish())
    }
}

/// The text of a `Path` or a `Url`, or `None` for a value of another type.
pub fn text_of(v: Val<'_>) -> Option<&str> {
    Location::of(v.desc())?;
    std::str::from_utf8(v.body_bytes()?).ok()
}

fn is_url(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once(':') else {
        return false;
    };
    match scheme {
        "http" | "https" => {
            let Some(rest) = rest.strip_prefix("//") else {
                return false;
            };
            let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
            is_authority(&rest[..end])
        }
        "mailto" | "tel" => !rest.is_empty(),
        _ => false,
    }
}

/// Whether `text` is a host, and a port after a `:` if there is one.
fn is_authority(text: &str) -> bool {
    // The colons of an address in brackets are its own.
    let (host, port) = match text.rfind([':', ']']) {
        Some(i) if text.as_bytes()[i] == b':' => (&text[..i], Some(&text[i + 1..])),
        _ => (text, None),
    };
    is_host(host) && port.is_none_or(is_port)
}

fn is_port(text: &str) -> bool {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let number = text.trim_start_matches('0');
    digits && (number.is_empty() || number.len() <= 5 && number.parse::<u16>().is_ok())
}

/// Whether `text` is a host of RFC 3986, section 3.2.2, and not empty.
fn is_host(text: &str) -> bool {
    if let Some(address) = text.strip_prefix('[') {
        return address.strip_suffix(']').is_some_and(|a| {
            a.parse::<Ipv6Addr>().is_ok() || a.strip_prefix(['v', 'V']).is_some_and(is_later)
        });
    }
    // An address of four numbers is a name by its characters too.
    let mut rest = text.as_bytes();
    while let [b, after @ ..] = rest {
        rest = match (b, after) {
            (b'%', [high, low, after @ ..])
                if high.is_ascii_hexdigit() && low.is_ascii_hexdigit() =>
            {
                after
            }
            (b, after) if in_name(*b) => after,
            _ => return false,
        };
    }
    !text.is_empty()
}

/// Whether `text` is what follows the `v` of an address of a later version.
fn is_later(text: &str) -> bool {
    text.split_once('.').is_some_and(|(version, address)| {
        !version.is_empty()
            && version.bytes().all(|b| b.is_ascii_hexdigit())
            && !address.is_empty()
            && address.bytes().all(|b| in_name(b) || b == b':')
    })
}

/// The characters of a name that need no escape.
fn in_name(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=".contains(&b)
}

fn equal<'v>(a: Val<'v>, b: Val<'v>, _: &mut MapCursor) -> Result<EqStep<'v>, CmpError> {
    Ok(if a.body_bytes() == b.body_bytes() {
        EqStep::Equal
    } else {
        EqStep::Differ
    })
}

fn hash<'v>(
    v: Val<'v>,
    _: &mut MapCursor,
    into: &mut dyn Hasher,
) -> Result<HashStep<'v>, CmpError> {
    let bytes = v.body_bytes().unwrap_or_default();
    into.write(bytes);
    into.write_usize(bytes.len());
    Ok(HashStep::Done)
}

/// The text form, and no other: how a location stands in JSON is the JSON
/// encoder's to say.
fn write_text<'r>(
    _: &mut NativeCx<'_, 'r>,
    v: Owned<'r>,
    format: Format,
    mut out: Output,
) -> WriteStep<'r> {
    match text_of(v.val()) {
        Some(text) if format == Format::Text => {
            out.push_str(text);
            WriteStep::Done(out)
        }
        _ => WriteStep::NoForm(out),
    }
}
