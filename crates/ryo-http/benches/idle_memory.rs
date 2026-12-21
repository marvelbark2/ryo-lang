//! Prints what an idle keep-alive connection holds on the server, over
//! HTTP/1.1 and HTTP/2, split by the size of the blocks that hold it (plan
//! T-HT-03's bench line), and what an HTTP/1.1 refusal adds while its
//! client keeps sending. The method is in `tests/idle_memory/measure.rs`.
//! Run with `cargo bench -p ryo-http --bench idle_memory`.
//!
//! HTTP/1.1 is held to the plan's 8 KiB. HTTP/2 is not (D-37(2)): its
//! blocks of 16 KiB, 8 KiB and 4 KiB are the h2 crate's frame writer
//! buffer, tokio-util's frame reader buffer under it, and the h2 crate's
//! HPACK decoder buffer, all allocated at fixed sizes when the connection
//! is made, which no setting of the h2 crate reaches (see the module `h2`,
//! section Memory).

#[path = "../tests/idle_memory/measure.rs"]
mod measure;

#[global_allocator]
static ALLOCATOR: measure::Counting = measure::Counting;

fn main() {
    // `cargo test --benches` runs this binary too; it measures either way.
    for (proto, bound) in [
        (measure::Proto::H1, "the plan's bound: 8192"),
        (
            measure::Proto::H2,
            "no bound; 28,672 of it are fixed buffers of the h2 crate and tokio-util: 16, 8 and 4 KiB",
        ),
    ] {
        let idle = measure::idle(proto, 200);
        println!("idle keep-alive connection, {proto:?}: {idle} ({bound})");
    }
    let flood = measure::flooded_refusal(256 << 20);
    println!(
        "a suspended HTTP/1.1 refusal, its client sending {} bytes: {} more held at most (the read buffer is 8192)",
        flood.sent, flood.grown
    );
}
