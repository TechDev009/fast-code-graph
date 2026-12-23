use std::collections::{HashMap, HashSet};

use crate::cas::FLAG_BINARY;
use crate::error::FcgError;
use crate::graph::resolve::is_builtin_receiver;
use crate::graph::{
    EdgeKind, EnrichSiteKind, EnrichSiteOptions, HeuristicCallSite, CONF_HEURISTIC, CONF_RESOLVED,
    EDGE_FLAG_LSP_VERIFIED,
};
use crate::ids::FileId;
use crate::ir::SymbolKind;

use super::Engine;

impl Engine {
    /// Returns `true` if `rel_path:line` refers to a trait/interface or a method declared on one.
    pub fn is_abstract_symbol_at(&self, rel_path: &str, line: u32) -> bool {
        let Ok(graph) = self.load_graph_no_fresh_check() else {
            return false;
        };
        let Some(fid) = graph.file_id_by_path(rel_path) else {
            return false;
        };
        let syms: Vec<_> = graph
            .file_symbol_ids(fid)
            .into_iter()
            .filter_map(|id| graph.symbol(id))
            .collect();
        let hit = syms
            .iter()
            .filter(|s| s.line_start <= line && line <= s.line_end)
            .min_by_key(|s| s.line_end.saturating_sub(s.line_start));
        let Some(sym) = hit else {
            return false;
        };
        if matches!(sym.kind, SymbolKind::Trait | SymbolKind::Interface) {
            return true;
        }
        sym.parent.is_some_and(|parent| {
            syms.iter().any(|s| {
                s.name == parent && matches!(s.kind, SymbolKind::Trait | SymbolKind::Interface)
            })
        })
    }

    /// Lists top heuristic call sites (`CONF_HEURISTIC`) ranked by candidate fan-out for `fcg enrich`.
    pub fn heuristic_call_sites(
        &self,
        target_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<HeuristicCallSite>, FcgError> {
        let limit = limit.clamp(1, 1024);
        self.enrich_call_sites(target_filter, limit, EnrichSiteOptions::default())
    }

    /// Lists candidate call sites for `fcg enrich`, optionally including zero-edge unresolved
    /// calls (`include_unresolved`) and unverified `CONF_RESOLVED` calls (`verify_resolved`).
    pub fn enrich_call_sites(
        &self,
        target_filter: Option<&str>,
        limit: usize,
        opts: EnrichSiteOptions,
    ) -> Result<Vec<HeuristicCallSite>, FcgError> {
        let graph = self.load_graph()?;
        let manifest = self.manifest.load()?;
        let hash_by_path: HashMap<&str, [u8; 32]> = manifest
            .entries
            .iter()
            .filter(|(_, e)| (e.flags & FLAG_BINARY) == 0)
            .map(|(p, e)| (p.as_str(), e.hash))
            .collect();

        struct CallSiteAgg {
            caller_symbol: String,
            file_hash: [u8; 32],
            candidate_count: usize,
            kind: EnrichSiteKind,
        }

        let mut grouped: HashMap<(String, u32, String), CallSiteAgg> = HashMap::new();
        let mut resolved_keys: HashSet<(FileId, u32, String)> = HashSet::new();

        for sym in graph.symbols_iter() {
            let Some(file_path) = graph.file_path(sym.file_id) else {
                continue;
            };
            let matches_filter = target_filter.is_none_or(|filter| {
                file_path.contains(filter) || sym.name.eq_ignore_ascii_case(filter)
            });
            let file_hash = hash_by_path.get(file_path).copied();

            for edge in graph.outgoing_edges(sym.id) {
                if !matches!(edge.kind, EdgeKind::Calls | EdgeKind::TestedBy) {
                    continue;
                }
                let Some(callee_sym) = graph.symbol(edge.target) else {
                    continue;
                };
                if opts.include_unresolved {
                    resolved_keys.insert((sym.file_id, edge.line, callee_sym.name.to_owned()));
                }
                if !matches_filter {
                    continue;
                }
                let Some(file_hash) = file_hash else {
                    continue;
                };
                let site_kind = if edge.confidence == CONF_HEURISTIC {
                    Some(EnrichSiteKind::Heuristic)
                } else if opts.verify_resolved
                    && edge.confidence == CONF_RESOLVED
                    && (edge.flags & EDGE_FLAG_LSP_VERIFIED) == 0
                {
                    Some(EnrichSiteKind::Resolved)
                } else {
                    None
                };
                let Some(kind) = site_kind else {
                    continue;
                };
                let key = (file_path.to_owned(), edge.line, callee_sym.name.to_owned());
                grouped
                    .entry(key)
                    .and_modify(|entry| {
                        if kind == EnrichSiteKind::Heuristic
                            && entry.kind != EnrichSiteKind::Heuristic
                        {
                            entry.kind = EnrichSiteKind::Heuristic;
                            entry.candidate_count = 1;
                        } else if entry.kind == kind {
                            entry.candidate_count += 1;
                        }
                    })
                    .or_insert_with(|| CallSiteAgg {
                        caller_symbol: sym.name.to_owned(),
                        file_hash,
                        candidate_count: 1,
                        kind,
                    });
            }
        }

        if opts.include_unresolved {
            // A server can only answer with a repository symbol, so `print(..)` is not worth asking.
            let defined: HashSet<&str> = graph
                .symbols_iter()
                .filter(|s| s.kind != SymbolKind::File)
                .map(|s| s.name)
                .collect();
            let matching_entries: Vec<(&str, FileId, [u8; 32])> = manifest
                .entries
                .iter()
                .filter(|(p, e)| {
                    (e.flags & FLAG_BINARY) == 0 && target_filter.is_none_or(|f| p.contains(f))
                })
                .filter_map(|(p, e)| {
                    let fid = graph.file_id_by_path(p)?;
                    Some((p.as_str(), fid, e.hash))
                })
                .collect();
            let hashes: Vec<[u8; 32]> = matching_entries.iter().map(|(_, _, h)| *h).collect();
            if let Ok(blobs) = self.cas.load_blobs(&hashes) {
                for (rel_path, fid, file_hash) in matching_entries {
                    let Some((pf, _)) = blobs.get(&file_hash) else {
                        continue;
                    };
                    for call in &pf.calls {
                        if !defined.contains(call.callee.as_str())
                            || call.callee.starts_with('/')
                            || call.receiver.as_deref().is_some_and(is_builtin_receiver)
                            || resolved_keys.contains(&(fid, call.line, call.callee.clone()))
                        {
                            continue;
                        }
                        let caller_symbol = call
                            .caller_sym_idx
                            .and_then(|idx| pf.symbols.get(idx as usize))
                            .map_or_else(|| rel_path.to_owned(), |s| s.name.clone());
                        if let Some(filter) = target_filter {
                            if !rel_path.contains(filter)
                                && !caller_symbol.eq_ignore_ascii_case(filter)
                            {
                                continue;
                            }
                        }
                        let key = (rel_path.to_owned(), call.line, call.callee.clone());
                        grouped.entry(key).or_insert_with(|| CallSiteAgg {
                            caller_symbol,
                            file_hash,
                            candidate_count: 0,
                            kind: EnrichSiteKind::Unresolved,
                        });
                    }
                }
            }
        }

        let mut sites: Vec<HeuristicCallSite> = grouped
            .into_iter()
            .map(|((file_path, line, callee_name), agg)| HeuristicCallSite {
                file_path,
                file_hash: agg.file_hash,
                caller_symbol: agg.caller_symbol,
                callee_name,
                line,
                candidate_count: agg.candidate_count,
                kind: agg.kind,
            })
            .collect();
        let rank = |k: EnrichSiteKind| match k {
            EnrichSiteKind::Heuristic => 0u8,
            EnrichSiteKind::Unresolved => 1u8,
            EnrichSiteKind::Resolved => 2u8,
        };
        sites.sort_by(|a, b| {
            rank(a.kind)
                .cmp(&rank(b.kind))
                .then_with(|| b.candidate_count.cmp(&a.candidate_count))
                .then_with(|| a.file_path.cmp(&b.file_path))
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.callee_name.cmp(&b.callee_name))
        });
        sites.truncate(limit.max(1));
        Ok(sites)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrich_call_sites_queues_unresolved_and_unverified_resolved_when_opted_in() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("svc.rs"),
            "pub struct Svc;\nimpl Svc { pub fn ping(&self) {} }\n",
        )
        .expect("write svc");
        std::fs::write(
            dir.path().join("app.rs"),
            "use crate::svc::Svc;\npub fn run(s: Svc) {\n    s.ping();\n    mystery_obj.ghost_call();\n    mystery_obj.nowhere();\n}\n",
        )
        .expect("write app");

        // Defined but never imported, and too plain a name to guess at, so the call has no edge.
        std::fs::create_dir(dir.path().join("far")).expect("mkdir");
        std::fs::write(
            dir.path().join("far/ghost.rs"),
            "pub struct Ghost;\nimpl Ghost { pub fn ghost_call(&self) {} }\n",
        )
        .expect("write ghost");

        let engine = Engine::open(dir.path()).expect("open");
        engine.sync().expect("sync");

        // Default mode queues neither zero-edge unresolved nor statically resolved calls.
        let default_sites = engine
            .enrich_call_sites(None, 64, EnrichSiteOptions::default())
            .expect("default");
        assert!(
            !default_sites.iter().any(|s| s.callee_name == "ghost_call"),
            "default enrich must not queue unresolved calls"
        );
        assert!(
            !default_sites.iter().any(|s| s.callee_name == "ping"),
            "default enrich must not queue statically resolved calls"
        );

        // `--include-unresolved` surfaces zero-edge `ghost_call` with candidate_count == 0.
        let with_unresolved = engine
            .enrich_call_sites(
                None,
                64,
                EnrichSiteOptions {
                    include_unresolved: true,
                    verify_resolved: false,
                },
            )
            .expect("unresolved");
        let ghost = with_unresolved
            .iter()
            .find(|s| s.callee_name == "ghost_call")
            .expect("ghost_call should be queued");
        assert!(
            !with_unresolved.iter().any(|s| s.callee_name == "nowhere"),
            "a name the repository does not define cannot resolve into it"
        );
        assert_eq!(ghost.kind, EnrichSiteKind::Unresolved);
        assert_eq!(ghost.candidate_count, 0);

        // `--verify-resolved` surfaces statically resolved `ping`.
        let with_resolved = engine
            .enrich_call_sites(
                None,
                64,
                EnrichSiteOptions {
                    include_unresolved: false,
                    verify_resolved: true,
                },
            )
            .expect("verify_resolved");
        let ping = with_resolved
            .iter()
            .find(|s| s.callee_name == "ping")
            .expect("ping should be queued under verify_resolved");
        assert_eq!(ping.kind, EnrichSiteKind::Resolved);
        assert!(ping.candidate_count >= 1);
    }
}
