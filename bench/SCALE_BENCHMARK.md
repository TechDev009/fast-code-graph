# Large-Repo Scaling Benchmark (`fcg`)

- **Version**: `fcg 0.3.0`
- **Hardware / OS**: Apple M3 Max (16 cores), Darwin 24.6.0 (arm64)
- **Measured**: 2026-12-15T06:19:29Z
- **Workload**: Synthetic polyglot monorepo (45% TypeScript/TSX, 20% Rust, 15% Python, 10% Go, 5% tests, 5% JSON config) with cross-file imports, classes, HTTP routes, and test chains.
- **Measurement**: Wall-clock time (`time.perf_counter`) and peak RSS (`/usr/bin/time -l` on macOS). Query timings are cold-process CLI medians over 5 runs (includes process startup + zero-copy `mmap` open).

## Indexing & Memory Scaling

| Repo Size | Indexed Files | Symbols | Edges | Cold Index | Throughput | Peak RSS | On-Disk `.fcg` | Warm No-Op | 1-File Edit | 100-File Edit |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10,000 | 10,000 | — | — | 4.49 s | 2,226 files/s | 125.5 MB | 17.63 MB | 447.4 ms | 1309.0 ms | 1383.9 ms |
| 50,000 | 50,000 | — | — | 25.16 s | 1,987 files/s | 491.8 MB | 80.82 MB | 1597.7 ms | 5555.7 ms | 5649.1 ms |

## CLI Query Latency Scaling (Median of 5 Runs, Process Spawn + `mmap`)

| Repo Size | `fcg find` | `fcg impact` | `fcg explore` | `fcg trace` | `fcg affected` |
|---:|---:|---:|---:|---:|---:|
| 10,000 | 208.68 ms (13.7 MB) | 217.32 ms (14.3 MB) | 220.44 ms (14.8 MB) | 182.74 ms (13.7 MB) | 174.39 ms (16.2 MB) |
| 50,000 | 781.96 ms (35.9 MB) | 806.87 ms (39.5 MB) | 997.65 ms (41.2 MB) | 982.33 ms (39.6 MB) | 975.43 ms (56.9 MB) |

## Reproducing

```bash
cargo build --release
python3 bench/scale_bench.py --sizes 10000,50000
```
