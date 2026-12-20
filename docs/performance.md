# Performance and memory usage

With English and Russian loaded, the native HTTP server used **80% less
resident memory** and handled **31% more checks per second** than the
original build on this single-client workload.

| Metric | Original `d4cf630` | Updated `9b0f4a3` | Change |
|---|---:|---:|---:|
| Peak process RSS | 463.8 MiB | 93.7 MiB | −80% |
| First English check | 555 ms | 226 ms | −59% |
| First Russian check | 265 ms | 75 ms | −72% |
| Warm latency, median | 1.00 ms | 0.74 ms | −26% |
| Warm latency, 95th percentile | 5.37 ms | 4.24 ms | −21% |
| Warm throughput | 521 checks/s | 684 checks/s | +31% |

## What changed

The engine shares repeated strings and token patterns, skips rules whose
required words or lemmas are absent, and loads optional Russian dictionaries
only when enabled. Native builds precompile English grammar patterns and
read English model records on demand. Bounded caches retain frequently
used rules and model records.

The trade-off is disk space. The release executable grew from 18.1 to
29.4 MiB, plus 13.2 MiB for the English model indexes. When moving `lt-cli`,
copy `token.model`, `pos.model` and `chunker.model` from the matching
`target/release/build/lt-*/out/` into `lt-models/` beside the executable.
Keep the original language data available. Missing or stale indexes cause
the engine to load the original models, which uses more memory.

## How we measured

Each value is the median of six fresh server runs per revision on Linux
(AMD Ryzen AI 7 350). We alternated build order and used the same vendored
data, release builds and `LT_MAX_ENGINES=2`. The updated build used the
model indexes. Peak RSS comes from Linux `VmHWM` and excludes the separate
filesystem cache.

One local client alternated `en-US` and `ru-RU` requests to `/v2/check`
using [English](parity/golden/en-full.txt) and [Russian](parity/golden/ru-full.txt)
examples. Line 1 measured each language’s first check after server readiness,
including engine loading. Lines 2–11 warmed each engine. Lines 12–511
provided 1,000 sequential checks over one persistent connection.
