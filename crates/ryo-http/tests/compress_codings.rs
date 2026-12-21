//! Helpers of the compression tests: decoders that show what a client has
//! read so far, and bodies to compress. No tests of its own.

#![allow(dead_code)]

use std::fmt;
use std::io::Write;

use bytes::Bytes;
use ryo_http::api::{HeaderList, HeaderName, HeaderValue, Response, ResponseBody, Status};
use ryo_http::compress::Coding;

/// A decoder fed as bytes arrive.
pub enum Decoder {
    Gzip(Box<flate2::write::GzDecoder<Vec<u8>>>),
    Brotli(Box<brotli::DecompressorWriter<Vec<u8>>>),
    Zstd(zstd::stream::write::Decoder<'static, Vec<u8>>),
    Plain(Vec<u8>),
}

impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Decoder({} bytes decoded)", self.decoded().len())
    }
}

impl Decoder {
    pub fn new(coding: Option<Coding>) -> Decoder {
        match coding {
            Some(Coding::Gzip) => {
                Decoder::Gzip(Box::new(flate2::write::GzDecoder::new(Vec::new())))
            }
            Some(Coding::Brotli) => {
                Decoder::Brotli(Box::new(brotli::DecompressorWriter::new(
                    Vec::new(),
                    // This decoder writes one buffer for each call and keeps
                    // the rest back, so the buffer is larger than any chunk.
                    1 << 18,
                )))
            }
            Some(Coding::Zstd) => {
                Decoder::Zstd(zstd::stream::write::Decoder::new(Vec::new()).unwrap())
            }
            None => Decoder::Plain(Vec::new()),
        }
    }

    /// By the `Content-Encoding` of a response.
    pub fn named(coding: Option<&str>) -> Decoder {
        Decoder::new(coding.map(|name| {
            Coding::ALL
                .into_iter()
                .find(|c| c.token() == name)
                .unwrap_or_else(|| panic!("unknown coding {name}"))
        }))
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        match self {
            Decoder::Gzip(d) => {
                d.write_all(bytes).unwrap();
                d.flush().unwrap();
            }
            Decoder::Brotli(d) => {
                d.write_all(bytes).unwrap();
                d.flush().unwrap();
            }
            Decoder::Zstd(d) => {
                d.write_all(bytes).unwrap();
                d.flush().unwrap();
            }
            Decoder::Plain(d) => d.extend_from_slice(bytes),
        }
    }

    /// Everything that can be read from what has been fed.
    pub fn decoded(&self) -> &[u8] {
        match self {
            Decoder::Gzip(d) => d.get_ref(),
            Decoder::Brotli(d) => d.get_ref(),
            Decoder::Zstd(d) => d.get_ref(),
            Decoder::Plain(d) => d,
        }
    }
}

/// Decodes a whole body, `None` if it is broken, has no end mark, or goes on
/// after it.
pub fn decode(coding: Coding, bytes: &[u8]) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    let mut rest = bytes;
    match coding {
        Coding::Gzip => {
            flate2::bufread::GzDecoder::new(&mut rest)
                .read_to_end(&mut out)
                .ok()?;
            rest.is_empty().then_some(out)
        }
        Coding::Brotli => {
            brotli::BrotliDecompress(&mut rest, &mut out).ok()?;
            Some(out)
        }
        Coding::Zstd => {
            let mut decoder = zstd::stream::read::Decoder::with_buffer(&mut rest)
                .unwrap()
                .single_frame();
            decoder.read_to_end(&mut out).ok()?;
            rest.is_empty().then_some(out)
        }
    }
}

/// `len` bytes of JSON lines that differ from each other.
pub fn json(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 100);
    let mut n = 0u64;
    while out.len() < len {
        let x = n.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40;
        writeln!(
            out,
            "{{\"id\":{n},\"title\":\"item {x}\",\"done\":{},\"price\":{}.{:02}}}",
            x.is_multiple_of(3),
            x % 1000,
            x % 97
        )
        .unwrap();
        n += 1;
    }
    out.truncate(len);
    out
}

/// `len` bytes that no coding makes shorter.
pub fn noise(len: usize) -> Vec<u8> {
    Noise::default().take(len)
}

/// Bytes that no coding makes shorter, and that never repeat.
#[derive(Clone, Debug)]
pub struct Noise(u64);

impl Default for Noise {
    fn default() -> Noise {
        Noise(0x2545_F491_4F6C_DD1D)
    }
}

impl Noise {
    pub fn take(&mut self, len: usize) -> Vec<u8> {
        (0..len)
            .map(|_| {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                (self.0 >> 32) as u8
            })
            .collect()
    }
}

pub fn headers(fields: &[(&str, &str)]) -> HeaderList {
    let mut list = HeaderList::new();
    for (name, value) in fields {
        list.append(
            HeaderName::new(name).unwrap(),
            HeaderValue::new(value.to_string()).unwrap(),
        )
        .unwrap();
    }
    list
}

pub fn response(status: u16, fields: &[(&str, &str)], body: ResponseBody) -> Response {
    Response::new(Status::new(status).unwrap(), headers(fields), body).unwrap()
}

/// A 200 with a JSON body of `len` bytes.
pub fn page(len: usize) -> Response {
    response(
        200,
        &[("content-type", "application/json")],
        ResponseBody::Full(Bytes::from(json(len))),
    )
}

/// The value of a response field, which must be there at most once.
pub fn field(response: &Response, name: &str) -> Option<String> {
    let mut all = response.headers().get_all(name);
    let value = all.next()?;
    assert!(all.next().is_none(), "{name} is there more than once");
    Some(String::from_utf8(value.as_bytes().to_vec()).unwrap())
}

/// Every response field, in order.
pub fn fields(response: &Response) -> Vec<(String, String)> {
    response
        .headers()
        .iter()
        .map(|(n, v)| {
            let v = String::from_utf8(v.as_bytes().to_vec()).unwrap();
            (n.as_str().to_owned(), v)
        })
        .collect()
}
