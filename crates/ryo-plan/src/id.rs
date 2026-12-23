//! The indices by which a plan refers to things. Each prints as its letters
//! and its number, as those of the image do (`t4`, `f0`).
//!
//! A plan names what it needs and holds none of it: the code is a
//! [`FuncId`], a type a [`TypeId`], another plan a [`PlanId`]. The first six
//! have the numbers and the letters of the indices of the same names in
//! `ryo_ir::lir::id`. They are types of their own because the runtimes that
//! execute plans know nothing of `ryo-ir`.
//!
//! # A plan has one number
//!
//! A [`PlanId`] counts all plans of an image, whatever their kinds. A
//! [`CodecId`], a [`JobId`] and the other ten and three are that same number,
//! under a name that says of which kind the plan is. [`Plans::check`] has
//! seen to it that the kind is right. They all print as `p` and the number,
//! which is how the plan itself is headed in the text form.
//!
//! *Interim:* the codec that a type of the image names is therefore a
//! [`CodecId`] too, and so is the runtime's `CodecPlanId`. All three are one
//! number.
//!
//! ## Alternatives rejected
//!
//! - **A count of its own for each kind**: an instruction that runs a plan,
//!   the codec of a type and a plan that names another would each need a
//!   second number, or a table from one count to the other.
//! - **One type for all plans**: whoever writes a plan would find out at the
//!   check, and not at the compiler, that a job is no codec.
//!
//! [`Plans::check`]: crate::Plans::check

use core::fmt;

use crate::plans::PlanKind;

macro_rules! index {
    ($($(#[$doc:meta])* $name:ident $prefix:literal;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        pub struct $name(pub u32);

        impl $name {
            /// The index as a `usize`.
            #[inline]
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, "{}"), self.0)
            }
        }
    )*};
}

index! {
    /// A type of the image, which is also the number of its descriptor and of
    /// its layout. The first [`BUILTIN_TYPES`] are the same in every image.
    TypeId "t";
    /// A function of the image.
    FuncId "f";
    /// A constant of the image.
    ConstId "k";
    /// A top-level `let`, one of the program or one that lowering added for
    /// an option whose value is known at startup only.
    LetId "let";
    /// A context.
    ContextId "ctx";
    /// The pattern of a `re` literal.
    PatternId "re";
    /// A plan of any kind: they are all in one list, and this is its place.
    PlanId "p";
    /// A table: its place among [`Plans::tables`](crate::Plans::tables).
    TableId "tb";
    /// An `sql` literal: its place among
    /// [`Plans::literals`](crate::Plans::literals).
    SqlId "sql";
}

/// The number of built-in types, at the ids below it.
pub const BUILTIN_TYPES: u32 = 13;

impl TypeId {
    /// `bool`.
    pub const BOOL: TypeId = TypeId(0);
    /// `int`.
    pub const INT: TypeId = TypeId(1);
    /// `decimal`.
    pub const DECIMAL: TypeId = TypeId(2);
    /// `float`.
    pub const FLOAT: TypeId = TypeId(3);
    /// `str`.
    pub const STR: TypeId = TypeId(4);
    /// `bytes`.
    pub const BYTES: TypeId = TypeId(5);
    /// `time`.
    pub const TIME: TypeId = TypeId(6);
    /// `date`.
    pub const DATE: TypeId = TypeId(7);
    /// `duration`.
    pub const DURATION: TypeId = TypeId(8);
    /// `json`.
    pub const JSON: TypeId = TypeId(9);
    /// `html`.
    pub const HTML: TypeId = TypeId(10);
    /// `secret`.
    pub const SECRET: TypeId = TypeId(11);
    /// The standard type `Error`.
    pub const ERROR: TypeId = TypeId(12);
}

macro_rules! plan_index {
    ($($(#[$doc:meta])* $name:ident $kind:ident;)*) => {
        index! { $($(#[$doc])* $name "p";)* }
        $(
            impl $name {
                /// The kind of the plan that it names.
                pub const KIND: PlanKind = PlanKind::$kind;
            }

            impl From<$name> for PlanId {
                #[inline]
                fn from(id: $name) -> PlanId {
                    PlanId(id.0)
                }
            }
        )*
    };
}

plan_index! {
    /// A codec program ([`crate::codec`]).
    CodecId Codec;
    /// A route.
    RouteId Route;
    /// A socket route.
    SocketId Socket;
    /// A place at which a handler gives its result.
    ResultId Result;
    /// A statement.
    StatementId Statement;
    /// A part of a query built at run time.
    PartId Part;
    /// Markup.
    MarkupId Markup;
    /// A call of `env`.
    EnvId Env;
    /// A client function.
    ClientId Client;
    /// A job.
    JobId Job;
    /// An `on` declaration. (A `HandlerId` is a handler of a function, in the
    /// code of the image.)
    HandlerPlanId Handler;
    /// A schedule.
    ScheduleId Schedule;
    /// A type that is emitted or handled.
    EventId Event;
    /// A topic.
    TopicId Topic;
    /// The error page of a group.
    ErrorPageId ErrorPage;
}
