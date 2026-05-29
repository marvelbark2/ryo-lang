# Two-box load-testing harness

A correct apples-to-apples HTTP benchmark for Ryo (vs Bun, etc.). The point is to
measure the **server**, not the load generator, the network, or thermal throttling.
Three rules this harness enforces:

1. **Client and server never share cores** — run them on different machines.
2. **Find the throughput ceiling open-loop first**, then measure latency at a
   *fixed rate below* it. Driving wrk2 above the ceiling reports the generator's
   backlog as fake multi-second "latency."
3. **Read p99, ignore single-sample max** on a VPS (hypervisor CPU steal produces
   one-off spikes that aren't your code).

## Machine roles

Both boxes are 2 vCPU / 4 GiB. The NIC difference (5 vs 10 Gbps) is irrelevant for
`/json` — CPU caps you ~30× below the slower NIC — so assign for cleanliness:

| Role | Machine | Why |
| --- | --- | --- |
| **Server under test** | **Machine 2 (10 Gbps)** | Give the thing being measured the fatter pipe so egress is never in question. |
| **Load generator** | **Machine 1 (5 Gbps)** | Runs `bombardier` + `wrk2`. 5 Gbps is ~30× the bandwidth `/json` needs. |

> **Critical risk:** the boxes are CPU-equal, so the generator could become the
> bottleneck and *under*-report the server. Mitigations: use `bombardier`/`wrk2`
> (C/Go, very light), not `k6` (heavy JS-per-VU). **Verify** by watching the
> *server's* CPU during Phase 1 — it should hit ~100% on both cores. If it doesn't
> and throughput has plateaued, the client/network is the limit and your ceiling is
> a lower bound (run a second generator or accept it).

Put both machines on the provider's **private network** if they're in the same
DC — sub-millisecond RTT and it doesn't burn public-bandwidth quota. Confirm:

```sh
ping -c 5 <SERVER_PRIVATE_IP>     # want < 1 ms RTT
```

## Steps

### 0. Tune both machines (once per boot)

```sh
# on BOTH machine 1 and machine 2
./tune.sh
```

### 1. Start the server on Machine 2

**Ryo — must be a `--release` build** (a debug build is ~10× slower and would be a
nonsense comparison):

```sh
cargo build --release --bin ryo
./target/release/ryo run app.ryo
```

- Ensure the server listens on `0.0.0.0:8080` (or the private IP), **not**
  `127.0.0.1` — otherwise Machine 1 can't reach it. Open the port in the firewall /
  security group on the private network.
- For a 2-core box, start with `server { config { worker_multiplier: 1 } }` (workers
  = cores = 2) as the clean baseline; you can sweep the multiplier later.

**Bun** (production mode, no hot reload):

```sh
NODE_ENV=production bun run server.js
```

### 2. Run the harness from Machine 1

```sh
chmod +x bench.sh
./bench.sh <SERVER_PRIVATE_IP> 8080 ryo /json
./bench.sh <SERVER_PRIVATE_IP> 8080 bun /json
```

Each run prints a ceiling sweep + latency at 70% and 85% of the ceiling, and saves
full tool output under `results_<label>_<timestamp>/`.

Tunables via env: `SWEEP_DUR`, `LAT_DUR`, `LAT_CONNS`. Defaults: 15s sweep, 30s
latency runs, 128 connections for the latency phase.

## Reading the results

- **Phase 1 table** → the **ceiling** (where req/s stops climbing as connections
  rise). This is your throughput headline. Compare Ryo vs Bun here.
- **Phase 2** → `p50 / p99 / p99.9` at a defined load. These are your latency
  headline. A `WARN: delivered << target` line means the server can't sustain that
  rate — treat that run's latency as overload, not service time.
- Run each target **3×** and check the numbers are stable (VPS noise is real).

## Validity checklist

- [ ] Server CPU ~100% on all cores at the ceiling (else client/network-bound).
- [ ] Client CPU **not** pegged during Phase 2 (else generator is the limit).
- [ ] RTT between boxes < 1 ms.
- [ ] Ryo built with `--release`.
- [ ] Same flags / route / connection counts for both frameworks.
- [ ] Ignore the single-sample `max`; trust p99 / p99.9.
