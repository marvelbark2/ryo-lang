//! Owned by T-WB-02 (Contexts, guards, public routes and safe routes).
//!
//! Who may call each route (§12.6, §12.10), for whoever plans or shows the
//! routes. The check that finds it out comes with T-WB-02, and until then nobody
//! has [`Guards`] (D-235). What is not known is never taken for "no guard":
//!
//! - nothing outside of this module can make [`Guards`], an empty one included,
//!   so a caller without them has to say so, and has an `Option` for that;
//! - where there are [`Guards`], a route without an entry is not served, and
//!   neither is one that is [`Standing::Unknown`].

#[cfg(doc)]
use crate::calls::Gaps;
#[cfg(doc)]
use crate::toplevel::order::sort_declared;
#[cfg(doc)]
use crate::web::routes::{Route, Routes};

use crate::ty::DefId;
use ryo_sig::Effects;

/// Whether the callers of a route are kept in check, as far as that is known.
///
/// If a route has one of the errors that [`Standing::Refused`] names, it is that
/// and nothing else, even if something guards it. [`Standing::Unknown`] comes
/// next: a route is one of the other two only if all that decides it is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// It does not say `public: true`, and something in front of it turns
    /// callers away: a guard context, a `require` around it, a function in
    /// `use`, or a `LinkToken`.
    Guarded,
    /// It says `public: true`, and has neither a guard context nor a
    /// `LinkToken`. A line or a middleware may still turn callers away.
    Public,
    /// It has an error that is reported. Either it is open and does not say so;
    /// or it says `public: true` in spite of a guard context or a `LinkToken`;
    /// or it is a `get` with `safe: false` that may not be one.
    Refused,
    /// Something that decides it is missing or was refused elsewhere, so nobody
    /// can say who gets in. There is no report of this at the route.
    Unknown,
}

/// Which guarantees the program gives up in what a route runs (§27.1): in its
/// own code and in all that this calls, but not in what the library does inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Escapes {
    /// `raw`: a text becomes markup as it is.
    pub raw: bool,
    /// `sudo`: tables are read and written without their policies.
    pub sudo: bool,
    /// `reveal`: a secret becomes a text.
    pub reveal: bool,
    /// `with_context` gives a value to a context that turns callers away, so
    /// what runs in it has a caller whom nobody has checked.
    pub with_context: bool,
}

/// What is known of the guards of one route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteGuards {
    /// The route.
    pub def: DefId,
    /// Who may call it.
    pub standing: Standing,
    /// Its guard contexts (§12.6(2)), in the order of [`sort_declared`], which
    /// is also the order between packages. At run time nobody is asked but the
    /// lines in [`Route::guards`] and this list, all of them ahead of the input.
    /// A context that turns callers away and is not in it never gets to do so.
    pub contexts: Vec<DefId>,
    /// The guarantees that it gives up.
    pub escapes: Escapes,
    /// What the blocks do that it leaves for later, those of `after_commit` and
    /// of `after_response` together.
    pub after: Effects,
}

/// The guards of all routes of a program.
///
/// ```
/// use ryo_sema::web::guards::Guards;
///
/// fn is_known(guards: Option<&Guards>) -> bool {
///     guards.is_some_and(Guards::is_known)
/// }
/// assert!(!is_known(None));
/// ```
///
/// An answer that is not there does not become an empty one:
///
/// ```compile_fail
/// use ryo_sema::web::guards::Guards;
///
/// fn guards(found: Option<Guards>) -> Guards {
///     found.unwrap_or_default()
/// }
/// ```
///
/// and nobody else puts one together:
///
/// ```compile_fail
/// use ryo_sema::web::guards::Guards;
///
/// let guards = Guards { routes: Vec::new(), is_whole: true };
/// ```
#[derive(Debug, Clone)]
pub struct Guards {
    /// By their definitions, as [`Routes::all`] has them.
    routes: Vec<RouteGuards>,
    /// Whether everything was there that the check had to read: every slot is
    /// filled, and neither the parts of the routes nor the `require` lines of
    /// their groups are among the [`Gaps`].
    is_whole: bool,
}

impl Guards {
    /// The routes that [`Routes::all`] has, in the same order.
    #[must_use]
    pub fn all(&self) -> &[RouteGuards] {
        &self.routes
    }

    /// The guards of the route with this definition. `None` says that nothing
    /// is known of it, and not that it has none.
    #[must_use]
    pub fn get(&self, def: DefId) -> Option<&RouteGuards> {
        let at = self.routes.binary_search_by_key(&def, |route| route.def);
        at.ok().map(|at| &self.routes[at])
    }

    /// Whether nothing was missing when they were found, and no route is
    /// [`Standing::Unknown`]. If not, no image may be made of the program. If
    /// so, it may have errors all the same: a route can be
    /// [`Standing::Refused`].
    #[must_use]
    pub fn is_known(&self) -> bool {
        let is_unknown = |route: &RouteGuards| route.standing == Standing::Unknown;
        self.is_whole && !self.routes.iter().any(is_unknown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ty::Id;

    /// Routes with these numbers.
    fn guards(is_whole: bool, routes: &[(usize, Standing)]) -> Guards {
        let route = |&(def, standing)| RouteGuards {
            def: DefId::new(def),
            standing,
            contexts: Vec::new(),
            escapes: Escapes {
                raw: false,
                sudo: false,
                reveal: false,
                with_context: false,
            },
            after: Effects::NONE,
        };
        Guards {
            routes: routes.iter().map(route).collect(),
            is_whole,
        }
    }

    const FOUND: [(usize, Standing); 3] = [
        (2, Standing::Guarded),
        (3, Standing::Public),
        (7, Standing::Refused),
    ];

    #[test]
    fn a_route_is_found_by_its_definition_and_no_other_has_an_answer() {
        let guards = guards(true, &FOUND);
        for def in (0..9).map(DefId::new) {
            let expected = guards.all().iter().find(|route| route.def == def);
            assert_eq!(guards.get(def), expected, "{def:?}");
            assert_eq!(expected.is_some(), [2, 3, 7].contains(&def.index()));
        }
    }

    #[test]
    fn they_are_known_only_if_nothing_was_missing_and_every_route_has_an_answer() {
        assert!(guards(true, &FOUND).is_known());
        assert!(!guards(false, &FOUND).is_known());
        for at in 0..FOUND.len() {
            let mut routes = FOUND;
            routes[at].1 = Standing::Unknown;
            assert!(!guards(true, &routes).is_known(), "{at}");
        }
        // A program without routes, and one that nobody has looked at.
        assert!(guards(true, &[]).is_known());
        assert!(!guards(false, &[]).is_known());
    }
}
