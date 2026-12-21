//! The bench line of plan T-HT-03 as a test: an idle keep-alive HTTP/1.1
//! connection holds at most 8 KiB. The HTTP/2 figure is printed beside it
//! (see `measure` for the method).

mod measure;

#[global_allocator]
static ALLOCATOR: measure::Counting = measure::Counting;

#[test]
fn an_idle_keep_alive_connection_holds_at_most_8_kib() {
    let h1 = measure::idle_bytes(measure::Proto::H1, 100);
    let h2 = measure::idle_bytes(measure::Proto::H2, 100);
    println!("idle keep-alive connection: HTTP/1.1 {h1} bytes, HTTP/2 {h2} bytes");
    assert!(h1 > 0, "nothing measured");
    assert!(h1 <= 8 * 1024, "HTTP/1.1 holds {h1} bytes");
}
