//! What the numbers in the plans of the example stand for: the types, the
//! functions, the constants and so on that an image of the program would have.
//!
//! Nothing here is an image. Whoever wants to run a plan of the example
//! brings something that does what is said here under the number that the
//! plan has.

use crate::check::Counts;
use crate::id::{
    BUILTIN_TYPES, ConstId, ContextId, FuncId, LetId, PatternId, SqlId, TableId, TypeId,
};

/// Numbers the things of a list, from `$from` on. `$end` is the number after
/// the last.
macro_rules! numbered {
    ($id:ident from $from:expr, $end:ident; $($(#[$doc:meta])* $name:ident;)*) => {
        // Each is the constant below of the same name.
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum Number { $($name,)* Count }

        $(
            $(#[$doc])*
            pub const $name: $id = $id($from + Number::$name as u32);
        )*

        /// The number after the last of these.
        pub const $end: u32 = $from + Number::Count as u32;
    };
}

/// The types of the program, after the built-in ones.
pub mod types {
    use super::*;

    numbered! {
        TypeId from BUILTIN_TYPES, END;
        /// `Stage`, a plain enum.
        STAGE;
        /// `id<Bed>`.
        BED_ID;
        /// `id<Grower>`.
        GROWER_ID;
        /// `id<Pruning>`.
        PRUNING_ID;
        /// `id<Purchase>`.
        PURCHASE_ID;
        /// `id<Species>`.
        SPECIES_ID;
        /// `id<Tree>`.
        TREE_ID;
        /// `[id<Species>]`.
        SPECIES_IDS;
        /// `[id<Tree>]`.
        TREE_IDS;
        /// `[id<Bed>]`.
        BED_IDS;
        /// `Bed`, a row: `id`, `name`, `shade`, `keeper`.
        BED;
        /// `Grower`, a row: `badge`, `name`, `chief`.
        GROWER;
        /// `Purchase`, a row: `id`, `email`, `postcode`, `note`, `placed`.
        PURCHASE;
        /// `Response`.
        RESPONSE;

        /// `Wanted`: `stage`, `species`, `size`, `after`.
        WANTED;
        /// `{ name: str, price: decimal }`, of a species.
        SPECIES_LINE;
        /// `{ id, label, stage, species: SPECIES_LINE, prunings: int }`.
        TREE_LINE;
        /// `[TREE_LINE]`.
        TREE_LINES;
        /// `Page<TREE_LINE>`: `items`, `next`.
        TREE_PAGE;
        /// `{ id, day, words }`, of a pruning.
        PRUNING_LINE;
        /// `[PRUNING_LINE]`.
        PRUNING_LINES;
        /// `Page<PRUNING_LINE>`: `items`, `next`.
        PRUNING_PAGE;
        /// `query<PRUNING_LINE>`.
        PRUNING_QUERY;
        /// `Branch`: `height`, `branches`.
        BRANCH;
        /// `[Branch]`.
        BRANCHES;
        /// `Say`, an enum with payloads.
        SAY;
        /// `Told`, an enum with payloads.
        TOLD;
        /// `Socket<Say, Told>`.
        SAY_TOLD;

        /// `TreeName`: `id`, `label`, `stage`.
        TREE_NAME;
        /// `[TreeName]`.
        TREE_NAMES;
        /// `[html]`.
        PAGES;
        /// `Path`.
        PATH;
        /// `Raw`.
        RAW;
        /// `{ badge, name }`, of a grower.
        KEEPER;
        /// `{ id, label }`, of a tree.
        TREE_LABEL;
        /// `[TREE_LABEL]`.
        TREE_LABELS;
        /// `{ id, name, keeper: KEEPER?, trees: [TREE_LABEL] }`, of a bed.
        BED_LINE;
        /// `[BED_LINE]`.
        BED_LINES;

        /// `Wish`: `email`, `postcode`, `lines`, `note`.
        WISH;
        /// `WishLine`: `species`, `count`.
        WISH_LINE;
        /// `[WishLine]`.
        WISH_LINES;
        /// `[Line]`, rows: `id`, `purchase`, `species`, `count`.
        LINES;
        /// `Naming`: `name`.
        NAMING;
        /// `{ reason: str }`.
        SORRY;
        /// `{ id, placed }`, of a purchase.
        RECEIPT;
        /// `Quote`: `price`, `days`.
        QUOTE;
        /// `Parcel`: `purchase`, `postcode`.
        PARCEL;
        /// `Search`: `postcode`, `late`.
        SEARCH;
        /// `Progress`: `purchase`, `at`.
        PROGRESS;
        /// `stream<Progress>`.
        PROGRESS_STREAM;
        /// `error SoldOut(species: id<Species>)`.
        SOLD_OUT;

        /// `Measured`: `tree`, `shape`.
        MEASURED;
        /// The parameters of `confirm`: `purchase`, `prices`.
        CONFIRM;
        /// `map<str, decimal>`.
        PRICES;
        /// The parameters of a job that has none.
        NOTHING;
        /// `Growth`: `stage`, `trees`, `mean`.
        GROWTH;
        /// `[Growth]`.
        GROWTHS;
        /// What `batches` gives of trees: one `[TREE_LABEL]` after the other.
        BATCHES;
        /// `Sql`.
        SQL;
        /// `Database`.
        DATABASE;
        /// `stream<str>`.
        TEXTS;
        /// `Url`.
        URL;
    }
}

/// The functions that the plans call.
pub mod functions {
    use super::*;

    numbered! {
        FuncId from 0, END;
        /// Whether the caller is the chief: `() -> bool`. The policies read it.
        IS_CHIEF;
        /// The badge of the caller: `() -> id<Grower>`. The policies read it.
        BADGE;
        /// Finds the bed of a path or a query: `(id<Bed>) -> Bed?`.
        FIND_BED;
        /// Those species that the caller can read:
        /// `([id<Species>]) -> [id<Species>]`.
        FIND_SPECIES;
        /// Those trees that the caller can read: `([id<Tree>]) -> [id<Tree>]`.
        FIND_TREES;
        /// The pages of the office show a failure so: `(Error) -> html`.
        OOPS;
        /// `(Request, () -> Response) -> Response`, for the option `use`.
        TIMED;

        /// `get "/api/beds/{bed}/trees"`: `(Bed, Wanted) -> Response`.
        TREES;
        /// `get "/api/prunings"`: `(Bed, date, date, str?) -> Response`.
        PRUNINGS;
        /// The default of `until` there: `(Bed, date) -> date`.
        UNTIL;
        /// `ws "/api/beds/{bed}/live"`: `(Bed, Socket<Say, Told>)`.
        LIVE;

        /// The `require` of the office: `()`. It throws.
        ONLY_THE_CHIEF;
        /// `get "/office/beds/{bed}"`: `(Bed) -> Response`.
        BED_PAGE;
        /// `post "/office/beds/{bed}"`: `(Bed, Naming) -> Response`.
        RENAME;
        /// The page that shows its form again: `(Bed, Form<Naming>) -> html`.
        NAME_FORM;
        /// The component `Growing`: `(id<Bed>) -> html`.
        GROWING;
        /// The component `Keeping`: `(id<Bed>) -> html`.
        KEEPING;

        /// `post "/orders"`: `(Wish) -> Response`.
        ORDER;
        /// The `require` of `Wish`: `(Wish) -> bool`.
        SAYS_WHERE;

        /// `job confirm`: `(id<Purchase>, map<str, decimal>)`.
        CONFIRM;
        /// `job tally`: `()`.
        TALLY;
        /// `job sweep`: `()`.
        SWEEP;
        /// `job water`: `()`.
        WATER;
        /// `on Measured (m)`: `(Measured)`.
        ON_MEASURED;
        /// `tallied`: `(Measured)`.
        TALLIED;
        /// `on orders.Measured (m)`: `(Measured)`.
        SEEN;

        /// `get "/echo/{said...}"`: `(str) -> Response`.
        ECHO;
    }
}

/// The constants: defaults, all of them.
pub mod constants {
    use super::*;

    numbered! {
        ConstId from 0, END;
        /// `25`.
        SIZE;
        /// `[]`, a `[Branch]`.
        NO_BRANCHES;
        /// `"https://carrier.test/v1"`, a `Url`.
        CARRIER;
        /// `6h`.
        SIX_HOURS;
    }
}

/// The top-level `let`s: first those of the program, then those that lowering
/// adds for options.
pub mod lets {
    use super::*;

    numbered! {
        LetId from 0, END;
        /// `news`, a `Topic<Told, id<Bed>>`.
        NEWS;
        /// `weather`, a `Broadcast<str>`.
        WEATHER;
        /// `pause`, a `duration`.
        PAUSE;
        /// `archive`, a `Database`.
        ARCHIVE;
        /// The option `rate_limit` of the group `/api`.
        API_RATE;
        /// The option `cors` of the socket route.
        LIVE_CORS;
        /// The option `cache` of `get "/api/prunings"`.
        PRUNINGS_CACHE;
        /// The option `rate_limit` of `post "/orders"`.
        ORDER_RATE;
        /// The option `base` of the client `carrier`, a `Url`.
        CARRIER_BASE;
        /// The option `auth` of the client `carrier`.
        CARRIER_AUTH;
        /// The option `headers` of the client `carrier`.
        CARRIER_HEADERS;
    }
}

/// The contexts.
pub mod contexts {
    use super::*;

    numbered! {
        ContextId from 0, END;
        /// `grower`, a `Grower`.
        GROWER;
    }
}

/// The patterns.
pub mod patterns {
    use super::*;

    numbered! {
        PatternId from 0, END;
        /// `[^@ ]+@[^@ ]+`, of an address.
        EMAIL;
    }
}

/// The tables. These and the literals are in the example itself.
pub mod tables {
    use super::*;

    numbered! {
        TableId from 0, END;
        /// `Bed`.
        BED;
        /// `Grower`.
        GROWER;
        /// `Line`.
        LINE;
        /// `Pruning`.
        PRUNING;
        /// `Purchase`.
        PURCHASE;
        /// `Species`.
        SPECIES;
        /// `Tree`.
        TREE;
    }
}

/// The `sql` literals.
pub mod literals {
    use super::*;

    numbered! {
        SqlId from 0, END;
        /// `since` of `growth`, if there is a day.
        SINCE;
        /// `since` of `growth`, if there is none.
        SINCE_EVER;
        /// The statement of `growth`.
        GROWTH;
        /// `recent`.
        RECENT;
        /// The statement of `recent_trees`.
        RECENT_TREES;
        /// The statement of `forget_all`.
        FORGET_ALL;
    }
}

/// How many of each an image of the example has.
pub const COUNTS: Counts = Counts {
    types: types::END,
    functions: functions::END,
    constants: constants::END,
    lets: lets::END,
    contexts: contexts::END,
    patterns: patterns::END,
};
