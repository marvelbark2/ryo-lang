# Soak test (roadmap #48)

A long-duration soak test runs a Ryo server under sustained
moderate load and checks that RSS and open-FD count stay bounded.

## How to run

```bash
cargo build --release
DURATION=86400 ./scripts/soak.sh
```

Shorter dry-runs are encouraged before shipping the 24 h run:

```bash
DURATION=600 ./scripts/soak.sh          # 10 min smoke
DURATION=3600 ./scripts/soak.sh         # 1 hour
DURATION=86400 ./scripts/soak.sh        # 24 hour release gate
```

## Pass criteria

* RSS growth between first and last sample ≤ `$MAX_RSS_GROWTH_PCT`
  (default 25 %)
* Open-FD count growth ≤ `$MAX_FD_GROWTH` (default 50)
* Server still responds on `/ping` at the end of the run

## Not in CI

24 h soak is intentionally excluded from the default CI workflow —
it's a release gate. A nightly GitHub Actions job with a 6 h timeout
is the recommended middle ground once we ship an image.

See `scripts/soak.sh` for the implementation.
