//! Prints what an idle keep-alive connection holds on the server, over
//! HTTP/1.1 and HTTP/2 (plan T-HT-03's bench line; the method is in
//! `tests/idle_memory/measure.rs`). Run with `cargo bench -p ryo-http --bench
//! idle_memory`.

#[path = "../tests/idle_memory/measure.rs"]
mod measure;

#[global_allocator]
static ALLOCATOR: measure::Counting = measure::Counting;

fn main() {
    // `cargo test --benches` runs this binary too; it measures either way.
    for proto in [measure::Proto::H1, measure::Proto::H2] {
        let bytes = measure::idle_bytes(proto, 200);
        println!("idle keep-alive connection, {proto:?}: {bytes} bytes (bound: 8192)");
    }
}
