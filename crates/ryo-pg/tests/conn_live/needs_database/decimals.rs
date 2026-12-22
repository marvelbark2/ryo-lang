//! Many decimals through a server and back.
//!
//! They go out and come back as arrays of `numeric`, and come back a second
//! time as the server's own text, which is compared with a text made here
//! without the codec: two mistakes that cancel each other out in the codec
//! would show there.

use std::time::Instant;

use ryo_pg::api::Params;
use ryo_pg::types::{Numeric, Text, push_array, read_array};

use crate::{open, query};

/// How many, when `RYO_TEST_DECIMALS` does not say.
const COUNT: usize = 200_000;
/// How many go in one array.
const BATCH: usize = 10_000;

/// The text PostgreSQL gives for a decimal in a `numeric(39, 18)`.
pub fn text_of(value: i128) -> String {
    const ONE: u128 = 1_000_000_000_000_000_000;
    let sign = if value < 0 { "-" } else { "" };
    let magnitude = value.unsigned_abs();
    format!("{sign}{}.{:018}", magnitude / ONE, magnitude % ONE)
}

/// SplitMix64: the same numbers on every run.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    /// Evenly over the whole range.
    fn anywhere(&mut self) -> i128 {
        (u128::from(self.next()) << 64 | u128::from(self.next())) as i128
    }

    /// The `index`th decimal of the test.
    fn decimal(&mut self, index: usize) -> i128 {
        match index % 5 {
            0 => self.anywhere(),
            // Of every size.
            1 => self.anywhere() >> self.below(128),
            // Of every count of trailing zeros, 0 to 38.
            2 | 3 => {
                let zeros = (index / 5 % 39) as u32;
                let unit = 10_i128.pow(zeros);
                let digits = self.anywhere() / unit;
                let digits = digits
                    >> self.below(u64::from(128 - digits.unsigned_abs().leading_zeros()).max(1));
                // Not a multiple of ten, so the count is what it says; near
                // the ends towards zero, to stay in the range.
                let digits = if digits % 10 == 0 {
                    digits + if digits < 1 { 1 } else { -1 }
                } else {
                    digits
                };
                digits * unit
            }
            // The ends, inwards.
            _ => {
                let step = (index / 10) as i128;
                if (index / 5).is_multiple_of(2) {
                    i128::MAX - step
                } else {
                    i128::MIN + step
                }
            }
        }
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn decimals_come_back_and_are_what_the_server_says() {
    let count = match std::env::var("RYO_TEST_DECIMALS") {
        Ok(count) => count
            .replace('_', "")
            .parse()
            .expect("RYO_TEST_DECIMALS is not a number"),
        Err(_) => COUNT,
    };
    let mut conn = open().await;
    let mut numbers = Numbers(17);
    // By trailing zeros, by sign and by digits before trailing zeros.
    let mut zeros_seen = [0_usize; 39];
    let (mut least, mut most, mut negative) = (0, 0, 0);
    let mut values = Vec::with_capacity(BATCH);
    let start = Instant::now();
    let mut done = 0;
    while done < count {
        let batch = BATCH.min(count - done);
        values.clear();
        values.extend((done..done + batch).map(|index| numbers.decimal(index)));
        for value in &values {
            if let Some(zeros) = (0..39).rev().find(|zeros| value % 10_i128.pow(*zeros) == 0)
                && *value != 0
            {
                zeros_seen[zeros as usize] += 1;
            }
            least = least.min(*value);
            most = most.max(*value);
            negative += usize::from(*value < 0);
        }
        let mut params = Params::new();
        push_array::<Numeric>(&mut params, values.iter().copied().map(Some)).unwrap();
        let sql = "SELECT array_agg(d ORDER BY n), array_agg(d::text ORDER BY n) FROM (SELECT x::numeric(39, 18) AS d, n FROM unnest($1) WITH ORDINALITY AS t(x, n)) AS s";
        let rows = query(&mut conn, sql, &params).await;
        let row = rows.row(0).unwrap();
        let back = read_array::<Numeric>(&row, 0).unwrap().unwrap();
        let texts = read_array::<Text>(&row, 1).unwrap().unwrap();
        assert_eq!((back.len(), texts.len()), (batch, batch));
        for ((value, back), text) in values.iter().zip(back).zip(texts) {
            assert_eq!(back, Ok(Some(*value)));
            assert_eq!(text, Ok(Some(&*text_of(*value))));
        }
        // The whole array, byte for byte, is what was sent.
        assert!(row.get(0) == params.get(0).unwrap().value);
        done += batch;
    }
    println!("{count} decimals in {:.1} s", start.elapsed().as_secs_f64());
    if count >= COUNT {
        assert_eq!((least, most), (i128::MIN, i128::MAX));
        assert!(
            zeros_seen.iter().all(|seen| *seen > count / 1_000),
            "{zeros_seen:?}"
        );
        assert!(
            negative > count / 3 && negative < count / 3 * 2,
            "{negative}"
        );
    }
}
