# Real-Task Agent Evaluation (`codex-vs-codegraph`): Baseline vs. `fcg` vs. `codegraph`

- **Tasks:** 12 real-world engineering queries (architecture, security audit, blast radius, framework bridges, type dispatch, CI impact, non-code configs)
- **Total Context Tokens:** `1,446,237` (Baseline) vs. **`2,031,722` (`fcg` CLI)** -> **`-40.5%` reduction**
- **Ground-Truth Pass Rate:** `7/12` (Baseline) vs. **`6/12` (`fcg` CLI)**
- **Median Latency:** `22419.4 ms` (Baseline) vs. **`25904.9 ms` (`fcg` CLI)**
- **`codegraph` (competitor CLI):** `1,936,352` tokens (**`-33.9%` vs Baseline**), **`8/12`** pass rate, `28684.2 ms` median latency
- **Uncached / New Tokens:** `219,927` (Baseline) vs. **`236,339` (`fcg` CLI, `-7.5%`)** vs. **`198,095` (`codegraph`, `9.9%`)**
- **Tool Calls:** Baseline `32` shell | `fcg` CLI `0` MCP + `63` shell | `codegraph` `0` MCP + `59` shell

| Task | Category | Baseline Tok | `fcg` CLI Tok | `codegraph` Tok | `fcg` Savings | `codegraph` Savings | Recall (Base / `fcg` / `codegraph`) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| `T01_worktree_storage` | architecture | 160,766 | **157,047** | 152,654 | **2.3%** | 5.0% | 100% / **100%** / 100% |
| `T02_slice_security` | security_audit | 131,780 | **115,686** | 191,708 | **12.2%** | -45.5% | 100% / **100%** / 100% |
| `T03_git_ref_hardening` | security_audit | 127,692 | **115,072** | 246,098 | **9.9%** | -92.7% | 67% / **33%** / 33% |
| `T04_mcp_line_and_token_caps` | security_audit | 125,588 | **79,870** | 154,817 | **36.4%** | -23.3% | 33% / **67%** / 100% |
| `T05_barrel_reexports` | blast_radius | 109,297 | **137,711** | 135,867 | **-26.0%** | -24.3% | 100% / **33%** / 100% |
| `T06_incremental_sync_pipeline` | architecture | 166,367 | **164,409** | 189,080 | **1.2%** | -13.7% | 100% / **100%** / 67% |
| `T07_nextjs_app_router_bridge` | framework_bridge | 213,153 | **207,160** | 242,359 | **2.8%** | -13.7% | 50% / **100%** / 100% |
| `T08_nifra_typed_client_bridge` | framework_bridge | 24,696 | **383,858** | 204,526 | **-1454.3%** | -728.2% | 0% / **50%** / 0% |
| `T09_laravel_route_patterns` | framework_bridge | 155,468 | **77,524** | 114,386 | **50.1%** | 26.4% | 100% / **33%** / 100% |
| `T10_rust_wrapper_type_dispatch` | type_dispatch | 95,338 | **105,063** | 109,115 | **-10.2%** | -14.5% | 100% / **100%** / 100% |
| `T11_affected_test_selection` | ci_impact | 83,908 | **360,338** | 117,780 | **-329.4%** | -40.4% | 33% / **33%** / 100% |
| `T12_noncode_workspace_and_vscode` | non_code | 52,184 | **127,984** | 77,962 | **-145.3%** | -49.4% | 100% / **100%** / 50% |
