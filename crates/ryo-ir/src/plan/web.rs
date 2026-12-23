//! What the web executes: routes, results, socket routes, error pages, markup
//! and client functions.

use ryo_plan::client::{ClientAnswer, ClientPlan, EnvPlan, Sent, SentAs};
use ryo_plan::markup::{AttributeKind, Escape, HoleValue, MarkupPiece, MarkupPlan};
use ryo_plan::route::{
    Endpoint, ErrorPagePlan, Guard, Input, Invalid, Lookup, RateLimit, Resolve, ResultPlan,
    ResultRow, RoutePlan, Segment, SocketPlan, Source, Use,
};

use super::pack::{bodies, choices, records};

bodies! {
    RoutePlan {
        place, verb, endpoint, handler, results, safe, transaction, isolation, idempotent, cache,
        invalid, error_page, middleware
    }
    SocketPlan { place, endpoint, body, incoming, outgoing, message_ids }
    ResultPlan { place, row; signature }
    ErrorPagePlan { place, path, page }
    MarkupPlan { place, pieces, document; signature }
    EnvPlan { place, name, shape, codec, default, reader; signature }
    ClientPlan {
        place, client, function, verb, path, sent, base, auth, headers, timeout, retries,
        idempotent, answer; signature
    }
}

records! {
    Endpoint {
        path, host, guards, inputs, ids, statements, cors, timeout, max_body, rate_limit
    }
    Input { name, ty, source, default }
    Lookup { key, rows }
    Resolve { table, find, statement }
    Use { plan, many }
    RateLimit { scope, keyed, value }
    Invalid { page, inputs }
    Sent { name, to, codec }
}

choices! {
    Segment, "segment of a path" {
        0 Literal(text),
        1 Param(input),
        2 Rest(input),
    }
    Guard, "guard" {
        0 Require(test),
        1 Context(context),
    }
    Source, "origin of an input" {
        0 Path(codec),
        1 PathRest,
        2 PathRow(lookup),
        3 Query(codec),
        4 QueryRow(lookup),
        5 QueryRecord(codec),
        6 Body(codec),
        7 JsonBody,
        8 RawBody,
        9 LinkToken,
        10 Connection,
    }
    ResultRow, "result" {
        0 Empty,
        1 Html,
        2 Stream(content),
        3 Data(codec),
    }
    MarkupPiece, "piece of markup" {
        0 Constant(text),
        1 Content { operand, escape, scale },
        2 Attribute { name, kind, value, scale },
        3 Deferred { component, name, arguments, fallback },
    }
    Escape, "way to escape" {
        0 Text,
        1 Markup,
        2 Raw,
    }
    AttributeKind, "kind of attribute" {
        0 Address,
        1 Action(verb),
        2 Flag,
        3 Class,
        4 Plain,
        5 Raw,
    }
    HoleValue, "value of an attribute" {
        0 Operand(operand),
        1 Asset(file),
    }
    SentAs, "place of a value that is sent" {
        0 Path,
        1 Query,
        2 Fields,
        3 Body,
    }
    ClientAnswer, "answer of a client function" {
        0 Nothing,
        1 Value(content),
        2 Stream(content),
    }
}
