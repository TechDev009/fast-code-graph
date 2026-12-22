//! Opt-in local dense-vector semantic search (`--features neural`).
//!
//! Uses a zero-network, zero-dependency signed feature-hashing encoder over split
//! identifier subtokens, simple stems, and character 3/4-grams to produce
//! L2-normalized 128-dimensional embeddings. This adds conceptual/fuzzy recall
//! (e.g. `"where do we compute invoice tax?"` matching `calculate_tax_amount`)
//! without inflating the default binary or requiring model downloads.

use crate::graph::CodeGraph;
use crate::ids::SymbolId;
use crate::ir::SymbolKind;

/// Fixed embedding dimension (512 bytes per symbol vector).
pub const EMBED_DIM: usize = 128;

/// Hard cap on symbols scored per query to bound worst-case latency on huge repos.
const MAX_NEURAL_CANDIDATES: usize = 16_384;

/// Common query stop-words ignored during embedding so signal words dominate.
const STOP_WORDS: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "are", "was", "were", "have", "has",
    "had", "does", "did", "do", "we", "is", "to", "in", "on", "at", "of", "be", "an", "as", "it",
    "by", "how", "what", "where", "when", "why", "which", "who", "into", "over", "under", "about",
    "there", "their", "your", "our", "can", "will", "not", "all", "any", "use", "using", "used",
    "code", "file", "function", "method", "class",
];

/// Computes an L2-normalized 128-dim local semantic vector for `text`.
pub fn embed_text(text: &str) -> [f32; EMBED_DIM] {
    let mut vec = [0.0f32; EMBED_DIM];
    let mut saw_feature = false;

    for raw_tok in split_subtokens(text) {
        if raw_tok.len() < 2 || STOP_WORDS.contains(&raw_tok.as_str()) {
            continue;
        }
        saw_feature = true;
        // Exact subtoken gets highest weight.
        hash_add(&mut vec, raw_tok.as_bytes(), b"token", 2.0);
        // Simple suffix stem adds morphological recall (`validation` ~ `validate`).
        let stem = simple_stem(&raw_tok);
        if stem != raw_tok && stem.len() >= 3 {
            hash_add(&mut vec, stem.as_bytes(), b"stem", 1.5);
        }
        // Character 3-grams and 4-grams capture typos and abbreviations.
        let bytes = raw_tok.as_bytes();
        for n in [3usize, 4] {
            if bytes.len() >= n {
                for w in bytes.windows(n) {
                    let domain = match n {
                        3 => b"char-3gram".as_slice(),
                        _ => b"char-4gram".as_slice(),
                    };
                    hash_add(&mut vec, w, domain, 0.5);
                }
            }
        }
    }

    if !saw_feature {
        return vec;
    }
    let norm_sq: f32 = vec.iter().map(|v| v * v).sum();
    let norm = norm_sq.sqrt();
    if norm > f32::EPSILON {
        for v in &mut vec {
            *v /= norm;
        }
    }
    vec
}

/// Cosine similarity between two L2-normalized embedding vectors.
#[inline]
pub fn cosine_similarity(a: &[f32; EMBED_DIM], b: &[f32; EMBED_DIM]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

/// Ranks repository symbols by cosine similarity to `query` using local embeddings.
/// Returns up to `limit` `(SymbolId, score)` pairs with `score >= min_score`.
pub fn rank_symbols(
    graph: &CodeGraph,
    query: &str,
    path_prefix: Option<&str>,
    limit: usize,
    min_score: f32,
) -> Vec<(SymbolId, f32)> {
    let q_vec = embed_text(query);
    if q_vec.iter().all(|&v| v == 0.0) || limit == 0 {
        return Vec::new();
    }

    let mut scored: Vec<(SymbolId, f32)> = Vec::new();
    let mut candidates = 0usize;
    for idx in 0..graph.symbol_count() {
        let sid = SymbolId::from_index(idx);
        let Some(sym) = graph.symbol(sid) else {
            continue;
        };
        if matches!(sym.kind, SymbolKind::File) {
            continue;
        }
        let Some(path) = graph.file_path(sym.file_id) else {
            continue;
        };
        if let Some(pref) = path_prefix {
            if !path.starts_with(pref) {
                continue;
            }
        }
        candidates += 1;
        if candidates > MAX_NEURAL_CANDIDATES {
            break;
        }
        // Embed symbol name + signature + path stem for richer conceptual signal.
        let mut buf = String::with_capacity(sym.name.len() + sym.signature.len() + 32);
        buf.push_str(sym.name);
        buf.push(' ');
        buf.push_str(sym.signature);
        if let Some(file_name) = path.rsplit('/').next() {
            buf.push(' ');
            buf.push_str(file_name);
        }
        let s_vec = embed_text(&buf);
        let sim = cosine_similarity(&q_vec, &s_vec);
        if sim >= min_score {
            scored.push((sid, sim));
        }
    }

    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    scored.truncate(limit);
    scored
}

/// Splits camelCase, PascalCase, snake_case, kebab-case, and punctuation into lowercase tokens.
fn split_subtokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;

    for ch in text.chars() {
        if !ch.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_ascii_uppercase() && prev_lower && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        cur.push(ch.to_ascii_lowercase());
        prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn simple_stem(tok: &str) -> &str {
    for suffix in [
        "ation", "tion", "ment", "ness", "ing", "ers", "ies", "ed", "es", "s",
    ] {
        if let Some(stem) = tok.strip_suffix(suffix) {
            if stem.len() >= 3 {
                return stem;
            }
        }
    }
    tok
}

/// Signed FNV-1a feature hashing with a prefix separating token feature families.
fn hash_add(vec: &mut [f32; EMBED_DIM], bytes: &[u8], domain: &[u8], weight: f32) {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in domain.iter().chain(bytes.iter()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let idx = (h as usize) & (EMBED_DIM - 1);
    let sign = if ((h >> 63) & 1) == 0 { 1.0 } else { -1.0 };
    vec[idx] += sign * weight;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeddings_rank_conceptually_related_symbols_higher() {
        let q = embed_text("where do we compute invoice tax?");
        let tax_fn = embed_text("calculate_invoice_tax_amount invoice billing tax");
        let auth_fn = embed_text("verify_oauth_bearer_token session cookie");
        let sim_tax = cosine_similarity(&q, &tax_fn);
        let sim_auth = cosine_similarity(&q, &auth_fn);
        assert!(
            sim_tax > sim_auth && sim_tax > 0.25,
            "expected tax ({sim_tax:.3}) > auth ({sim_auth:.3})"
        );
    }

    #[test]
    fn stop_words_only_yield_zero_vector_and_valid_text_is_unit_norm() {
        let z = embed_text("where do we the and for");
        assert!(z.iter().all(|&v| v == 0.0));

        let v = embed_text("parseAuthHeader");
        let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-4, "expected unit norm, got {norm}");
    }

    #[test]
    fn path_prefix_reaches_symbols_past_the_candidate_cap() {
        let filler: String = (0..=MAX_NEURAL_CANDIDATES)
            .map(|i| format!("function f{i}() {{}}\n"))
            .collect();
        let parsed: Vec<_> = [
            ("a/filler.js", filler.as_str()),
            ("z/tax.js", "function calculateInvoiceTax() {}\n"),
        ]
        .into_iter()
        .map(|(path, source)| {
            let file = crate::extract::extract_file(path, source.as_bytes(), true);
            (path.to_owned(), file)
        })
        .collect();
        let graph = CodeGraph::build(std::path::Path::new("."), &parsed);
        let hits = rank_symbols(&graph, "invoice tax", Some("z/"), 4, 0.1);
        assert_eq!(hits.len(), 1);
    }
}
