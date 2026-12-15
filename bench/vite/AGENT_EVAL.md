# Real-Task Agent Evaluation (`codex-vs-codegraph`): Baseline vs. `fcg` vs. `codegraph`

- **Tasks:** 6 real-world engineering queries (architecture, security audit, blast radius, framework bridges, type dispatch, CI impact, non-code configs)
- **Total Context Tokens:** `703,424` (Baseline) vs. **`593,640` (`fcg` CLI)** -> **`15.6%` reduction**
- **Ground-Truth Pass Rate:** `3/6` (Baseline) vs. **`5/6` (`fcg` CLI)**
- **Median Latency:** `22004.0 ms` (Baseline) vs. **`13875.8 ms` (`fcg` CLI)**
- **`codegraph` (competitor CLI):** `624,226` tokens (**`11.3%` vs Baseline**), **`2/6`** pass rate, `15930.4 ms` median latency
- **Uncached / New Tokens:** `48,012` (Baseline) vs. **`50,512` (`fcg` CLI, `-5.2%`)** vs. **`50,164` (`codegraph`, `-4.5%`)**
- **Tool Calls:** Baseline `17` shell | `fcg` CLI `0` MCP + `16` shell | `codegraph` `0` MCP + `17` shell

| Task | Category | Baseline Tok | `fcg` CLI Tok | `codegraph` Tok | `fcg` Savings | `codegraph` Savings | Recall (Base / `fcg` / `codegraph`) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| `V01_ssr_transform_blast_radius` | blast_radius | 116,722 | **55,122** | 164,434 | **52.8%** | -40.9% | 40% / **0%** / 0% |
| `V02_static_affected_tests` | ci_impact | 194,457 | **80,676** | 78,700 | **58.5%** | 59.5% | 100% / **100%** / 0% |
| `V03_create_server_to_merge_config_trace` | call_trace | 109,924 | **77,405** | 201,687 | **29.6%** | -83.5% | 75% / **100%** / 100% |
| `V04_merge_config_impact` | blast_radius | 141,025 | **218,718** | 77,381 | **-55.1%** | 45.1% | 100% / **100%** / 0% |
| `V05_ssr_affected_tests` | ci_impact | 90,076 | **110,824** | 51,138 | **-23.0%** | 43.2% | 50% / **100%** / 0% |
| `V06_monorepo_engines_and_ci` | non_code | 51,220 | **50,895** | 50,886 | **0.6%** | 0.7% | 100% / **100%** / 100% |
