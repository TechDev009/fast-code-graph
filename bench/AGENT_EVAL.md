# Real-Task Agent Evaluation (`dry-run`): Baseline vs. `fcg`

- **Tasks:** 12 real engineering queries (exact symbol, security audit, blast radius, framework bridges, type dispatch, non-code configs)
- **Total Context Tokens:** `147,067` (Baseline) vs. **`5,736` (`fcg`)** -> **`96.1%` reduction**
- **Ground-Truth Pass Rate:** `12/12` (Baseline) vs. **`12/12` (`fcg`)**
- **Median Latency:** `23.9 ms` (Baseline) vs. **`19.3 ms` (`fcg`)**

| Task | Category | Baseline Tok | `fcg` Tok | Savings | Baseline ms | `fcg` ms | Recall (Base / `fcg`) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | :---: |
| `T01_root_detection` | exact_symbol | 20,182 | **961** | **95.2%** | 22.7 | 19.8 | 100% / **100%** |
| `T02_confined_read` | security_impact | 13,238 | **420** | **96.8%** | 23.6 | 18.9 | 100% / **100%** |
| `T03_git_ref_validation` | security_audit | 13,238 | **192** | **98.5%** | 25.0 | 23.4 | 100% / **100%** |
| `T04_rpc_line_cap` | security_audit | 7,186 | **474** | **93.4%** | 26.0 | 24.5 | 100% / **100%** |
| `T05_reexport_resolution` | blast_radius | 14,107 | **394** | **97.2%** | 25.4 | 23.7 | 100% / **100%** |
| `T06_budget_writer` | blast_radius | 15,855 | **464** | **97.1%** | 24.3 | 22.4 | 100% / **100%** |
| `T07_nextjs_bridge` | framework_bridge | 16,269 | **123** | **99.2%** | 24.1 | 21.1 | 100% / **100%** |
| `T08_nifra_bridge` | framework_bridge | 15,937 | **1,296** | **91.9%** | 22.3 | 10.6 | 100% / **100%** |
| `T09_laravel_bridge` | framework_bridge | 14,657 | **651** | **95.6%** | 22.5 | 10.2 | 100% / **100%** |
| `T10_type_dispatch` | type_dispatch | 7,756 | **425** | **94.5%** | 21.3 | 10.7 | 100% / **100%** |
| `T11_noncode_cargo` | non_code | 4,147 | **198** | **95.2%** | 26.1 | 11.8 | 100% / **100%** |
| `T12_noncode_vscode` | non_code | 4,495 | **138** | **96.9%** | 23.2 | 10.2 | 100% / **100%** |
