# Real-Task Agent Evaluation (`codex-vs-codegraph`): Baseline vs. `fcg` vs. `codegraph`

- **Tasks:** 3 real-world engineering queries (architecture, security audit, blast radius, framework bridges, type dispatch, CI impact, non-code configs)
- **Total Context Tokens:** `611,518` (Baseline) vs. **`372,208` (`fcg` CLI)** -> **`39.1%` reduction**
- **Ground-Truth Pass Rate:** `2/3` (Baseline) vs. **`3/3` (`fcg` CLI)**
- **Median Latency:** `47046.4 ms` (Baseline) vs. **`30928.3 ms` (`fcg` CLI)**
- **`codegraph` (competitor CLI):** `491,582` tokens (**`19.6%` vs Baseline**), **`1/3`** pass rate, `38208.2 ms` median latency
- **Uncached / New Tokens:** `104,751` (Baseline) vs. **`98,377` (`fcg` CLI, `6.1%`)** vs. **`97,905` (`codegraph`, `6.5%`)**
- **Tool Calls:** Baseline `15` shell | `fcg` CLI `0` MCP + `10` shell | `codegraph` `0` MCP + `14` shell

| Task | Category | Baseline Tok | `fcg` CLI Tok | `codegraph` Tok | `fcg` Savings | `codegraph` Savings | Recall (Base / `fcg` / `codegraph`) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| `V01_ssr_transform_blast_radius` | blast_radius | 184,193 | **156,822** | 218,548 | **14.9%** | -18.7% | 60% / **100%** / 40% |
| `V02_static_affected_tests` | ci_impact | 206,062 | **52,017** | 105,211 | **74.8%** | 48.9% | 100% / **100%** / 0% |
| `V04_merge_config_impact` | blast_radius | 221,263 | **163,369** | 167,823 | **26.2%** | 24.2% | 100% / **100%** / 100% |
