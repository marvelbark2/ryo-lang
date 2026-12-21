//! HPACK (RFC 7541) for the HTTP/2 driver: a decoder with its dynamic
//! table, and an encoder that never indexes.
//!
//! The decoder's table keeps its entries' bytes in one buffer, oldest
//! first, so that a table holds what its entries hold and little more; an
//! empty table holds no buffer. Strings are handed to the caller as slices
//! of the field block, of the table or of the static table; only a
//! Huffman-coded string is decoded into a buffer of the call's own.
//!
//! The encoder keeps no table: every response field is a literal without
//! indexing (never indexed for `set-cookie`), its name taken from the
//! static table when it is there, and `:status` indexed when the static
//! table has it. Its only state is whether a table size update of zero is
//! owed at the start of the next block (RFC 7541 §4.2), which it sends at
//! the start of its first block and after every change of the client's
//! `SETTINGS_HEADER_TABLE_SIZE`, so that the client's decoder never expects
//! entries the encoder did not make.
//!
//! Rejected: one allocation per table entry (each name and value its own
//! buffer, as the h2 crate keeps them). It spends a header per entry and
//! frees on every eviction; a single buffer evicts by moving its start.

/// The static table (RFC 7541 Appendix A); index 1 is the first entry.
pub(crate) const STATIC: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

/// The overhead counted for each entry of a dynamic table (RFC 7541 §4.1).
pub(crate) const ENTRY_OVERHEAD: usize = 32;

/// The table size the driver allows the client's encoder: the protocol's
/// default `SETTINGS_HEADER_TABLE_SIZE`, which the driver does not change.
pub(crate) const TABLE_SIZE: usize = 4096;

/// A field block that cannot be decoded: a connection error of type
/// `COMPRESSION_ERROR` (RFC 9113 §4.3).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DecodeError;

/// One entry of the dynamic table: where its bytes start in the table's
/// buffer, and the lengths of its name and value.
#[derive(Clone, Copy, Debug)]
struct Entry {
    start: u32,
    name: u32,
    value: u32,
}

/// The decoder, with the dynamic table the client's encoder fills.
#[derive(Debug)]
pub(crate) struct Decoder {
    /// The table's maximum size, as the last size update set it.
    max: usize,
    /// The table's size, counted as RFC 7541 §4.1 counts it.
    size: usize,
    /// The entries' bytes, oldest first.
    data: Vec<u8>,
    /// The entries, oldest first.
    entries: Vec<Entry>,
}

impl Default for Decoder {
    fn default() -> Decoder {
        Decoder {
            max: TABLE_SIZE,
            size: 0,
            data: Vec::new(),
            entries: Vec::new(),
        }
    }
}

/// Where a string of a representation is.
#[derive(Clone, Copy)]
enum Str {
    /// In the field block, at this range.
    Block(usize, usize),
    /// In the call's Huffman buffer, at this range.
    Decoded(usize, usize),
    /// In the static table.
    Static(&'static str),
    /// The name of a dynamic table entry (its range in the table's buffer).
    Table(usize, usize),
}

impl Decoder {
    /// Decodes one complete field block, calling `field` with each field's
    /// name and value in order.
    pub(crate) fn decode(
        &mut self,
        block: &[u8],
        field: &mut dyn FnMut(&[u8], &[u8]),
    ) -> Result<(), DecodeError> {
        let mut pos = 0;
        let mut huff = Vec::new();
        let mut fields = false;
        while pos < block.len() {
            let b = block[pos];
            if b & 0x80 != 0 {
                // Indexed field (RFC 7541 §6.1).
                let idx = integer(block, &mut pos, 7)?;
                fields = true;
                match idx {
                    0 => return Err(DecodeError),
                    1..=61 => {
                        let (n, v) = STATIC[idx - 1];
                        field(n.as_bytes(), v.as_bytes());
                    }
                    _ => {
                        let e = self.dynamic(idx)?;
                        let (n, v) = self.entry_bytes(e);
                        field(n, v);
                    }
                }
                continue;
            }
            if b & 0xe0 == 0x20 {
                // Dynamic table size update (RFC 7541 §6.3): only at the
                // start of a block, and within the setting.
                if fields {
                    return Err(DecodeError);
                }
                let max = integer(block, &mut pos, 5)?;
                if max > TABLE_SIZE {
                    return Err(DecodeError);
                }
                self.max = max;
                self.evict(0);
                continue;
            }
            // A literal: with incremental indexing (01), without indexing
            // (0000) or never indexed (0001).
            let (prefix, index) = if b & 0x40 != 0 { (6, true) } else { (4, false) };
            let idx = integer(block, &mut pos, prefix)?;
            fields = true;
            huff.clear();
            let name = match idx {
                0 => string(block, &mut pos, &mut huff)?,
                1..=61 => Str::Static(STATIC[idx - 1].0),
                _ => {
                    let e = self.dynamic(idx)?;
                    let start = e.start as usize;
                    Str::Table(start, start + e.name as usize)
                }
            };
            let value = string(block, &mut pos, &mut huff)?;
            let v = resolve(value, block, &huff, &self.data);
            field(resolve(name, block, &huff, &self.data), v);
            if index {
                self.insert(name, value, block, &huff);
            }
        }
        Ok(())
    }

    /// The dynamic entry at `idx` (62 is the newest).
    fn dynamic(&self, idx: usize) -> Result<Entry, DecodeError> {
        let back = idx - 62;
        if back >= self.entries.len() {
            return Err(DecodeError);
        }
        Ok(self.entries[self.entries.len() - 1 - back])
    }

    fn entry_bytes(&self, e: Entry) -> (&[u8], &[u8]) {
        let start = e.start as usize;
        let mid = start + e.name as usize;
        (
            &self.data[start..mid],
            &self.data[mid..mid + e.value as usize],
        )
    }

    /// Adds an entry (RFC 7541 §4.4): one larger than the table empties it;
    /// otherwise the oldest entries are evicted until it fits. The name may
    /// be an entry's own, which is copied before any eviction.
    fn insert(&mut self, name: Str, value: Str, block: &[u8], huff: &[u8]) {
        let name_len = str_len(name);
        let value_len = str_len(value);
        let size = name_len + value_len + ENTRY_OVERHEAD;
        if size > self.max {
            self.clear();
            return;
        }
        let start = self.data.len();
        match name {
            Str::Table(a, b) => self.data.extend_from_within(a..b),
            other => {
                let bytes = resolve(other, block, huff, &[]);
                self.data.extend_from_slice(bytes);
            }
        }
        self.data
            .extend_from_slice(resolve(value, block, huff, &[]));
        self.entries.push(Entry {
            start: start as u32,
            name: name_len as u32,
            value: value_len as u32,
        });
        self.size += size;
        // Evict the oldest entries, never the new one.
        self.evict(1);
    }

    /// Evicts the oldest entries until the table is within its maximum,
    /// keeping at least the `keep` newest.
    fn evict(&mut self, keep: usize) {
        let mut n = 0;
        let mut bytes = 0;
        while self.size > self.max && self.entries.len() - n > keep {
            let e = self.entries[n];
            self.size -= e.name as usize + e.value as usize + ENTRY_OVERHEAD;
            bytes += e.name as usize + e.value as usize;
            n += 1;
        }
        if n == 0 {
            return;
        }
        self.entries.drain(..n);
        self.data.drain(..bytes);
        for e in &mut self.entries {
            e.start -= bytes as u32;
        }
        if self.entries.is_empty() {
            self.clear();
        }
    }

    fn clear(&mut self) {
        self.size = 0;
        self.data = Vec::new();
        self.entries = Vec::new();
    }

    /// The table's size as RFC 7541 counts it.
    #[cfg(test)]
    fn size(&self) -> usize {
        self.size
    }
}

fn str_len(s: Str) -> usize {
    match s {
        Str::Block(a, b) | Str::Decoded(a, b) | Str::Table(a, b) => b - a,
        Str::Static(s) => s.len(),
    }
}

fn resolve<'a>(s: Str, block: &'a [u8], huff: &'a [u8], table: &'a [u8]) -> &'a [u8] {
    match s {
        Str::Block(a, b) => &block[a..b],
        Str::Decoded(a, b) => &huff[a..b],
        Str::Static(s) => s.as_bytes(),
        Str::Table(a, b) => &table[a..b],
    }
}

/// Reads an integer with an `n`-bit prefix (RFC 7541 §5.1). Values that do
/// not fit 32 bits are refused.
fn integer(block: &[u8], pos: &mut usize, n: u32) -> Result<usize, DecodeError> {
    let mask = (1u32 << n) - 1;
    let first = u32::from(*block.get(*pos).ok_or(DecodeError)?) & mask;
    *pos += 1;
    if first < mask {
        return Ok(first as usize);
    }
    let mut value = u64::from(mask);
    let mut shift = 0;
    loop {
        let b = *block.get(*pos).ok_or(DecodeError)?;
        *pos += 1;
        value += u64::from(b & 0x7f) << shift;
        if value > u64::from(u32::MAX) {
            return Err(DecodeError);
        }
        if b & 0x80 == 0 {
            return Ok(value as usize);
        }
        shift += 7;
    }
}

/// Reads a string literal (RFC 7541 §5.2): a slice of the block, or its
/// Huffman decoding appended to `huff`.
fn string(block: &[u8], pos: &mut usize, huff: &mut Vec<u8>) -> Result<Str, DecodeError> {
    let coded = *block.get(*pos).ok_or(DecodeError)? & 0x80 != 0;
    let len = integer(block, pos, 7)?;
    let end = pos.checked_add(len).ok_or(DecodeError)?;
    let raw = block.get(*pos..end).ok_or(DecodeError)?;
    let start = *pos;
    *pos = end;
    if !coded {
        return Ok(Str::Block(start, end));
    }
    let from = huff.len();
    super::huffman::decode(raw, huff).map_err(|_| DecodeError)?;
    Ok(Str::Decoded(from, huff.len()))
}

/// Writes an integer with an `n`-bit prefix, the prefix's other bits being
/// `high`.
fn put_integer(out: &mut Vec<u8>, high: u8, n: u32, value: usize) {
    let mask = (1usize << n) - 1;
    if value < mask {
        out.push(high | value as u8);
        return;
    }
    out.push(high | mask as u8);
    let mut rest = value - mask;
    while rest >= 0x80 {
        out.push((rest as u8 & 0x7f) | 0x80);
        rest >>= 7;
    }
    out.push(rest as u8);
}

/// The encoder: no table, only a size update owed.
#[derive(Debug)]
pub(crate) struct Encoder {
    update: bool,
}

impl Default for Encoder {
    fn default() -> Encoder {
        Encoder { update: true }
    }
}

impl Encoder {
    /// The client changed `SETTINGS_HEADER_TABLE_SIZE`: the next block
    /// starts with a size update.
    pub(crate) fn table_size_changed(&mut self) {
        self.update = true;
    }

    /// Starts a block: the owed size update, if any.
    pub(crate) fn begin(&mut self, out: &mut Vec<u8>) {
        if std::mem::take(&mut self.update) {
            out.push(0x20);
        }
    }

    /// Writes `:status`.
    pub(crate) fn status(&self, out: &mut Vec<u8>, code: u16) {
        let idx = match code {
            200 => 8,
            204 => 9,
            206 => 10,
            304 => 11,
            400 => 12,
            404 => 13,
            500 => 14,
            _ => 0,
        };
        if idx != 0 {
            out.push(0x80 | idx);
            return;
        }
        // Literal without indexing, name `:status` (index 8).
        out.push(0x08);
        let digits = [
            b'0' + (code / 100 % 10) as u8,
            b'0' + (code / 10 % 10) as u8,
            b'0' + (code % 10) as u8,
        ];
        out.push(3);
        out.extend_from_slice(&digits);
    }

    /// Writes a field as a literal without indexing (never indexed for
    /// `set-cookie`). `name` is lowercase.
    pub(crate) fn field(&self, out: &mut Vec<u8>, name: &[u8], value: &[u8]) {
        let high = if name == b"set-cookie" { 0x10 } else { 0x00 };
        match static_name(name) {
            Some(idx) => put_integer(out, high, 4, idx),
            None => {
                out.push(high);
                put_integer(out, 0, 7, name.len());
                out.extend_from_slice(name);
            }
        }
        put_integer(out, 0, 7, value.len());
        out.extend_from_slice(value);
    }
}

/// The static table's index for a field name, if it has one.
fn static_name(name: &[u8]) -> Option<usize> {
    // Pseudo-header fields are not written through here; the regular names
    // start at index 15.
    STATIC[14..]
        .iter()
        .position(|(n, _)| n.as_bytes() == name)
        .map(|i| i + 15)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn decode(d: &mut Decoder, block: &[u8]) -> Result<Vec<(String, String)>, DecodeError> {
        let mut out = Vec::new();
        d.decode(block, &mut |n, v| {
            out.push((
                String::from_utf8(n.to_vec()).unwrap(),
                String::from_utf8(v.to_vec()).unwrap(),
            ));
        })?;
        Ok(out)
    }

    fn pairs(p: &[(&str, &str)]) -> Vec<(String, String)> {
        p.iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn decodes_the_requests_of_rfc_7541_appendix_c3_and_c4() {
        // C.3 without Huffman coding, C.4 with it: the same three requests,
        // the same tables.
        for blocks in [
            [
                "8286 8441 0f77 7777 2e65 7861 6d70 6c65 2e63 6f6d",
                "8286 84be 5808 6e6f 2d63 6163 6865",
                "8287 85bf 400a 6375 7374 6f6d 2d6b 6579 0c63 7573 746f 6d2d 7661 6c75 65",
            ],
            [
                "8286 8441 8cf1 e3c2 e5f2 3a6b a0ab 90f4 ff",
                "8286 84be 5886 a8eb 1064 9cbf",
                "8287 85bf 4088 25a8 49e9 5ba9 7d7f 8925 a849 e95b b8e8 b4bf",
            ],
        ] {
            let mut d = Decoder::default();
            assert_eq!(
                decode(&mut d, &hex(blocks[0])).unwrap(),
                pairs(&[
                    (":method", "GET"),
                    (":scheme", "http"),
                    (":path", "/"),
                    (":authority", "www.example.com"),
                ])
            );
            assert_eq!(d.size(), 57);
            assert_eq!(
                decode(&mut d, &hex(blocks[1])).unwrap(),
                pairs(&[
                    (":method", "GET"),
                    (":scheme", "http"),
                    (":path", "/"),
                    (":authority", "www.example.com"),
                    ("cache-control", "no-cache"),
                ])
            );
            assert_eq!(d.size(), 110);
            assert_eq!(
                decode(&mut d, &hex(blocks[2])).unwrap(),
                pairs(&[
                    (":method", "GET"),
                    (":scheme", "https"),
                    (":path", "/index.html"),
                    (":authority", "www.example.com"),
                    ("custom-key", "custom-value"),
                ])
            );
            assert_eq!(d.size(), 164);
        }
    }

    #[test]
    fn evicts_as_rfc_7541_appendix_c5_does() {
        // The responses of C.5, with a table of 256 bytes.
        let mut d = Decoder::default();
        assert!(decode(&mut d, &[0x3f, 0xe1, 0x01]).unwrap().is_empty());
        let first = hex(
            "4803 3330 3258 0770 7269 7661 7465 611d 4d6f 6e2c 2032 3120 4f63 7420 3230 3133 \
             2032 303a 3133 3a32 3120 474d 546e 1768 7474 7073 3a2f 2f77 7777 2e65 7861 6d70 \
             6c65 2e63 6f6d",
        );
        decode(&mut d, &first).unwrap();
        assert_eq!(d.size(), 222);
        let second = hex("4803 3330 37c1 c0bf");
        assert_eq!(
            decode(&mut d, &second).unwrap(),
            pairs(&[
                (":status", "307"),
                ("cache-control", "private"),
                ("date", "Mon, 21 Oct 2013 20:13:21 GMT"),
                ("location", "https://www.example.com"),
            ])
        );
        assert_eq!(d.size(), 222);
        let third = hex(
            "88c1 611d 4d6f 6e2c 2032 3120 4f63 7420 3230 3133 2032 303a 3133 3a32 3220 474d \
             54c0 5a04 677a 6970 7738 666f 6f3d 4153 444a 4b48 514b 425a 584f 5157 454f 5049 \
             5541 5851 5745 4f49 553b 206d 6178 2d61 6765 3d33 3630 303b 2076 6572 7369 6f6e \
             3d31",
        );
        assert_eq!(
            decode(&mut d, &third).unwrap(),
            pairs(&[
                (":status", "200"),
                ("cache-control", "private"),
                ("date", "Mon, 21 Oct 2013 20:13:22 GMT"),
                ("location", "https://www.example.com"),
                ("content-encoding", "gzip"),
                (
                    "set-cookie",
                    "foo=ASDJKHQKBZXOQWEOPIUAXQWEOIU; max-age=3600; version=1"
                ),
            ])
        );
        assert_eq!(d.size(), 215);
    }

    #[test]
    fn refuses_what_rfc_7541_forbids() {
        // Index 0, an index past the table, a size update after a field or
        // above the setting, a truncated string, an integer past 32 bits.
        for block in [
            &[0x80][..],
            &[0xbe],
            &[0x82, 0x20],
            &[0x3f, 0xe2, 0x1f],
            &[0x00, 0x05, b'a'],
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0x7f],
        ] {
            assert_eq!(
                decode(&mut Decoder::default(), block),
                Err(DecodeError),
                "{block:x?}"
            );
        }
    }

    #[test]
    fn an_entry_larger_than_the_table_empties_it() {
        let mut d = Decoder::default();
        decode(&mut d, &[0x3f, 0x11]).unwrap(); // size 48
        decode(&mut d, &hex("4001 6101 62")).unwrap(); // a: b, 34 bytes
        assert_eq!(d.size(), 34);
        // A literal name of 20 bytes and value of 0: 52 bytes > 48.
        let mut big = vec![0x40, 20];
        big.extend_from_slice(&[b'x'; 20]);
        big.push(0);
        decode(&mut d, &big).unwrap();
        assert_eq!(d.size(), 0);
        assert_eq!(d.data.capacity(), 0);
    }

    #[test]
    fn an_indexed_name_from_the_table_survives_its_own_eviction() {
        let mut d = Decoder::default();
        decode(&mut d, &[0x3f, 0x23]).unwrap(); // size 66: one entry of up to 34 bytes... twice
        decode(&mut d, &hex("4001 6101 62")).unwrap(); // "a: b", 34
        // Literal with indexing, name index 62 ("a"), value "c": evicts the
        // entry whose name it borrows.
        let fields = decode(&mut d, &hex("7e01 63")).unwrap();
        assert_eq!(fields, pairs(&[("a", "c")]));
        assert_eq!(decode(&mut d, &[0xbe]).unwrap(), pairs(&[("a", "c")]));
        assert_eq!(d.size(), 34);
    }

    #[test]
    fn encodes_what_the_decoder_reads_back() {
        let mut e = Encoder::default();
        let mut out = Vec::new();
        e.begin(&mut out);
        e.status(&mut out, 200);
        e.status(&mut out, 431);
        e.field(&mut out, b"content-type", b"text/plain");
        e.field(&mut out, b"x-long-name-of-a-field", &[b'v'; 200]);
        e.field(&mut out, b"set-cookie", b"a=b");
        assert_eq!(out[0], 0x20);
        let mut again = Vec::new();
        e.begin(&mut again);
        assert!(again.is_empty(), "the size update is sent once");
        let mut d = Decoder::default();
        let fields = decode(&mut d, &out).unwrap();
        assert_eq!(fields.len(), 5);
        assert_eq!(fields[0], (":status".into(), "200".into()));
        assert_eq!(fields[1], (":status".into(), "431".into()));
        assert_eq!(fields[2], ("content-type".into(), "text/plain".into()));
        assert_eq!(fields[3].1.len(), 200);
        assert_eq!(fields[4], ("set-cookie".into(), "a=b".into()));
        assert_eq!(d.size(), 0, "nothing indexed");
    }
}
