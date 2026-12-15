# Real-Task Agent Evaluation (`dry-run`): Baseline vs. `fcg`

- **Tasks:** 12 real engineering queries (exact symbol, security audit, blast radius, framework bridges, type dispatch, non-code configs)
- **Total Context Tokens:** `217,850` (Baseline) vs. **`5,896` (`fcg` full)** -> **`97.3%` reduction**
- **Ground-Truth Pass Rate:** `12/12` (Baseline) vs. **`12/12` (`fcg` full)**
- **Median Latency:** `42.2 ms` (Baseline) vs. **`30.1 ms` (`fcg` full)**
- **`fcg_explore` (1-call / 1-tool):** `6,223` tokens (**`97.1%` reduction**), **`12/12`** pass rate, `17.8 ms` median latency

| Task | Category | Baseline Tok | `fcg` Full Tok | `fcg_explore` Tok | Full Savings | Explore Savings | Recall (Base / Full / Explore) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| `T01_root_detection` | exact_symbol | 24,749 | **994** | **616** | **96.0%** | **97.5%** | 100% / **100%** / **100%** |
| `T02_confined_read` | security_impact | 24,663 | **420** | **605** | **98.3%** | **97.5%** | 100% / **100%** / **100%** |
| `T03_git_ref_validation` | security_audit | 16,914 | **192** | **581** | **98.9%** | **96.6%** | 100% / **100%** / **100%** |
| `T04_rpc_line_cap` | security_audit | 12,055 | **474** | **186** | **96.1%** | **98.5%** | 100% / **100%** / **100%** |
| `T05_reexport_resolution` | blast_radius | 14,228 | **394** | **611** | **97.2%** | **95.7%** | 100% / **100%** / **100%** |
| `T06_budget_writer` | blast_radius | 19,531 | **464** | **613** | **97.6%** | **96.9%** | 100% / **100%** / **100%** |
| `T07_nextjs_bridge` | framework_bridge | 24,212 | **123** | **607** | **99.5%** | **97.5%** | 100% / **100%** / **100%** |
| `T08_nifra_bridge` | framework_bridge | 21,572 | **1,199** | **614** | **94.4%** | **97.2%** | 100% / **100%** / **100%** |
| `T09_laravel_bridge` | framework_bridge | 17,411 | **665** | **571** | **96.2%** | **96.7%** | 100% / **100%** / **100%** |
| `T10_type_dispatch` | type_dispatch | 8,720 | **425** | **588** | **95.1%** | **93.3%** | 100% / **100%** / **100%** |
| `T11_noncode_cargo` | non_code | 20,598 | **317** | **235** | **98.5%** | **98.9%** | 100% / **100%** / **100%** |
| `T12_noncode_vscode` | non_code | 13,197 | **229** | **396** | **98.3%** | **97.0%** | 100% / **100%** / **100%** |
