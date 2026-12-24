//! Which route serves a request: step 2 of §12.5, by the rules of §12.2.
//!
//! A [`Table`] is made of the route plans when the program has started, since
//! only then is every host known. The pipeline asks [`Table::find`] about a
//! [`Target`] and acts on the [`Found`]: this module makes no response, calls
//! no handler and says nothing to a log. [`Table::error_page`] is for what
//! fails before there is a route (§13.6(4)).
//!
//! # The order of the tests
//!
//! | | Test | Answer |
//! |---|---|---|
//! | 1 | the path does not begin with `/`, as that of `OPTIONS *` | [`NotFound`](Found::NotFound) (*interim*) |
//! | 2 | a segment has no text (§12.2(4)) | [`BadRequest`](Found::BadRequest); after that, for an encoded separator, [`NotFound`](Found::NotFound) |
//! | 3 | without one slash at its end, the path has a segment that is empty, `.` or `..` (§27, row 15) | [`NotFound`](Found::NotFound) |
//! | 4 | there is a slash too many at the end | [`Redirect`](Found::Redirect) if there is a route for the request without it (§12.2(5)), or else [`NotFound`](Found::NotFound) |
//! | 5 | a route for the request matches | [`Route`](Found::Route), [`Socket`](Found::Socket) |
//! | 6 | the method is `OPTIONS`, and any route matches (§12.13(2)) | [`Options`](Found::Options) |
//! | 7 | a route of another verb matches (§12.2(9)) | [`MethodNotAllowed`](Found::MethodNotAllowed) |
//! | 8 | a socket route matches (§16.4(1)) | [`UpgradeRequired`](Found::UpgradeRequired) |
//! | 9 | | [`NotFound`](Found::NotFound) |
//!
//! Of the routes that match, the verb is looked at first, then the host, then
//! the pattern (§12.2(7)). So a route that names the host of the request goes
//! before one that names none, however general its pattern is.
//!
//! # Interim readings
//!
//! Where the rules are silent or can be read in two ways, this holds until
//! they are settled:
//!
//! - A path with both faults of the second test is a 400, whichever comes
//!   first. What a `%` without two digits and a lone CR are is said in
//!   [`ryo_codec::text::segment`], which decodes each segment.
//! - A literal of a pattern is the text that was written: a `%` in it is a
//!   `%`, and no escape.
//! - A rest parameter takes one segment at least, and none that is empty. So
//!   `/{path...}` does not match `/`, and a redirect never leads to a
//!   location that begins with two slashes, which would be another host.
//! - A redirect gives the path and the query back as they came, but for a
//!   control character without an escape: it gets one, since clients leave a tab
//!   and the end of a line out of an address. `ryo-http` lets none through.
//! - Dots are refused before anybody looks at the last slash, so there is no
//!   redirect for them. A client takes them out of a `Location` before it asks
//!   again, and would come to another path (RFC 3986, 5.2.4).
//! - A request that offers an upgrade is one for the socket routes first, and
//!   for those of its method if none of them matches. A handshake of HTTP/2 is
//!   a `CONNECT`, for which no route can be declared, so it finds none then.
//! - A path with nothing but a socket route gives 426 for every method but
//!   `OPTIONS`, which gets its 204. With a route of another verb it is a 405.
//! - A final dot of a host is a part of its name.
//! - A route whose pattern matches the address of an asset is no exception.
//! - A `host` of which nothing is left without its port is refused, as is one
//!   that has no value.
//!
//! # What it costs
//!
//! A path is read once from the left. Then the search goes through a trie in
//! which a name is found by its hash, so with most programs its time depends
//! on the length of the path alone, and not on the number of routes. Patterns
//! that overlap can make it go back. It then follows links that were made with
//! the trie: it does not recurse and keeps no list. There is a search for each
//! kind of route that a request asks for, and if none matches, one for all other
//! kinds. None of them comes to a node twice, and each passes by a tree that has
//! no such route. However many nodes have a child with one name, a segment is
//! compared with that name once for each time that it is read.
//!
//! [`Table::find`] allocates for a path that has an escape and for a redirect,
//! and for nothing else. What it knows of the segments is on the stack, for
//! 1,024 of them at most. If a pattern has a literal after that many segments,
//! and a path is as long, a part of the path is read again when a search leaves
//! those 1,024: no more often than once for each search, and once for each 256
//! nodes that it comes to.
//!
//! # Alternatives rejected
//!
//! - **The list of all routes, gone through for each request**: what §12.2 says,
//!   word for word, and the model that the tests compare the trie with. Its time
//!   grows with the program.
//! - **One hash table of whole patterns**, asked with each segment replaced or
//!   not: 2ⁿ questions for a path of n segments, whatever the routes are.
//! - **A trie by bytes**, which shares the beginnings of names: more steps for
//!   each segment, and a `/` that is data in one place and structure in
//!   another. A segment is the unit in which §12.2 compares.
//! - **An automaton** in which each literal's tree has that of the parameter
//!   beside it merged in: no going back, but it can double with every level.
//! - **Sorted names under each node**: smaller, and slower the more names there
//!   are. In the tables of most programs nearly all names are at one node.
//! - **A trie for each method**: the paths are mostly the same, and the list of
//!   `Allow` would need all of them. Sets of kinds at the nodes do the same.
//! - **The routes in a compiled `match`**: a host may be known at startup only,
//!   and in development the program changes while the server runs.
//! - **Decoding the path first, and always**: it would copy each path, for the
//!   few that have an escape.
//! - **Texts of the captures in the answer**: a list for each match. They are
//!   made when somebody goes over them.

use std::borrow::Cow;
use std::error::Error;
use std::fmt;

use ryo_http::api::{Method, RequestHead};
use ryo_plan::common::Place;
use ryo_plan::id::{RouteId, SocketId};

mod host;
mod names;
mod path;
mod table;
#[cfg(test)]
mod tests;

pub use table::Table;

use table::Capture;

/// What a route is looked up by.
#[derive(Clone, Copy, Debug)]
pub struct Target<'r> {
    /// The method. It is not always that of the request line: a form can ask
    /// for another one (§15.6), and whoever reads the form puts it here.
    pub method: Method,
    /// Whether the request offers to become a WebSocket.
    pub upgrade: bool,
    /// The host as it was received: in any case, and maybe with a port.
    pub host: &'r str,
    /// The path as it was received, with its escapes.
    pub path: &'r str,
    /// What follows the `?`, if there is one.
    pub query: Option<&'r str>,
}

impl<'r> Target<'r> {
    /// The target of a request, for the host after the rules for proxies.
    pub fn of(head: &RequestHead<'r>) -> Target<'r> {
        Target {
            method: head.method(),
            upgrade: head.upgrade().is_some(),
            host: head.client().host,
            path: head.path(),
            query: head.query(),
        }
    }
}

/// The answer of a [`Table`]: what serves a request, or what is said instead.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Found<'t, 'r> {
    /// This route, and what its path parameters are.
    Route(RouteId, Captures<'t, 'r>),
    /// This socket route, and what its path parameters are.
    Socket(SocketId, Captures<'t, 'r>),
    /// 308: the request is for a route, but for the slash at its end. The text
    /// is that of the header `Location`, a path and maybe a query, both with
    /// their escapes as they were received. It begins with exactly one slash,
    /// so it never leads to another host. *Interim:* a control character that
    /// came without an escape, which `ryo-http` does not let through, has one.
    Redirect(String),
    /// 204: what the path accepts, for an `OPTIONS`.
    Options(Allow),
    /// 400: the path cannot be read.
    BadRequest,
    /// 404: there is no such path.
    NotFound,
    /// 405: the path is there, for other methods.
    MethodNotAllowed(Allow),
    /// 426: the path is that of a socket route, and the request offers no
    /// upgrade.
    UpgradeRequired,
}

/// The texts at the parameters of the pattern that matched.
///
/// They are decoded, once, and nobody decodes them again: the segment `%2541`
/// is the text `%41` here, and stays that. Whether a text is one for the type
/// of its parameter has not been asked (§12.2(10)).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Captures<'t, 'r> {
    /// The parameters of the pattern, from the left.
    list: &'t [Capture],
    /// The path as it was received. It matched, so all of it decodes.
    path: &'r str,
}

impl<'t, 'r> Captures<'t, 'r> {
    /// For each parameter from the left, the number of the input whose value
    /// it is, and the text. That of a rest parameter is all that it takes,
    /// joined by `/`. A text without an escape is borrowed.
    pub fn iter(&self) -> impl Iterator<Item = (u32, Cow<'r, str>)> {
        let mut rest = self.path.strip_prefix('/').unwrap_or_default();
        let mut at = 0;
        self.list.iter().map(move |capture| {
            while at < capture.segment {
                rest = rest.split_once('/').map_or("", |(_, rest)| rest);
                at += 1;
            }
            let raw = if capture.is_rest {
                rest
            } else {
                rest.split('/').next().unwrap_or_default()
            };
            (capture.input, path::decode_all(raw).unwrap_or_default())
        })
    }
}

impl fmt::Debug for Captures<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

/// The methods that a path accepts, for the header `Allow` (§12.2(9)).
///
/// A path that has a `get` route takes a `HEAD` too, and each path that some
/// route matches takes an `OPTIONS`. A socket route adds nothing. The order
/// does not depend on the plans. `Display` gives the value of the header.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Allow(
    /// The verbs, as the bits of [`table`]'s kinds.
    u8,
);

impl Allow {
    /// The names of the methods, in upper case and in their order.
    pub fn methods(self) -> impl Iterator<Item = &'static str> {
        const OF_VERBS: [(u8, &str); 6] = [
            (0, "GET"),
            (0, "HEAD"),
            (1, "POST"),
            (2, "PUT"),
            (3, "PATCH"),
            (4, "DELETE"),
        ];
        let verbs = OF_VERBS
            .into_iter()
            .filter(move |(n, _)| self.0 >> n & 1 != 0);
        verbs.map(|(_, name)| name).chain(["OPTIONS"])
    }
}

impl fmt::Display for Allow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (n, method) in self.methods().enumerate() {
            f.write_str(if n == 0 { "" } else { ", " })?;
            f.write_str(method)?;
        }
        Ok(())
    }
}

impl fmt::Debug for Allow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Allow({self})")
    }
}

/// Why there can be no [`Table`] of some plans. The compiler refuses each of
/// these programs too, as far as it can: that two hosts are equal may show at
/// startup only.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum BuildError {
    /// Two routes of one verb, or two socket routes, have the same host and
    /// the same pattern, whatever its parameters are called (§12.2(8)).
    Duplicate {
        /// The one that comes first among the plans.
        first: Place,
        /// The other one.
        second: Place,
    },
    /// Something follows a rest parameter.
    RestNotLast(Place),
    /// A literal is empty: in the path of a route, or in that of a group with
    /// an error page. A redirect could lead to another host if there were one.
    EmptyLiteral(Place),
    /// The host of a route has no value, or nothing is left of it without its
    /// port.
    Host(Place),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (place, what) = match self {
            Self::Duplicate { second, .. } => (second, "this route is already declared at "),
            Self::RestNotLast(place) => (place, "a rest parameter is not the end of its path"),
            Self::EmptyLiteral(place) => (place, "a segment of the path is empty"),
            Self::Host(place) => (place, "the host of the route is empty or has no value"),
        };
        write_place(f, place)?;
        write!(f, ": {what}")?;
        match self {
            Self::Duplicate { first, .. } => write_place(f, first),
            _ => Ok(()),
        }
    }
}

/// People count lines and columns from 1.
fn write_place(f: &mut fmt::Formatter<'_>, place: &Place) -> fmt::Result {
    let (line, column) = (u64::from(place.at.line) + 1, u64::from(place.at.column) + 1);
    write!(f, "{}:{line}:{column}", place.file)
}

impl Error for BuildError {}
