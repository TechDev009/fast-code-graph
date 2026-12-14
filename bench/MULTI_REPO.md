# Multi-Repo Scale & Latency Benchmark (`fcg`)

| Repository | Files | Symbols | Edges | Cold Index | Warm Sync | 1-File Edit | Disk | MCP Init | Find p50/p95 | Impact p50/p95 | Slice p50 | Avg Token Savings |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `fast code graph` | 62 | 891 | 1,666 | 73.5 ms | 7.6 ms | 6.8 ms | 1.62 MB | 5.64 ms | 0.05 / 1.48 ms | 0.05 / 0.07 ms | 0.11 ms | **97.5%** |
| `nifra` | 4,690 | 50,068 | 233,871 | 2485.0 ms | 218.9 ms | 171.5 ms | 60.64 MB | 5.59 ms | 0.08 / 74.42 ms | 0.18 / 0.47 ms | 0.68 ms | **76.9%** |
