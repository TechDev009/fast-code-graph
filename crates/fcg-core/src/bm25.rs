use std::collections::HashMap;
use std::path::Path;

use crate::cas::{
    fnv1a_64_lower, map_readonly, read_u16_le, read_u32_le, read_u64_le, IndexBacking,
};
use crate::ids::SymbolId;
use crate::FcgError;

const BM25_MAGIC: &[u8; 8] = b"FCGBM251";
const HEADER_LEN: usize = 20;
const DIR_ENTRY_LEN: usize = 16;
const POSTING_LEN: usize = 6;
const MAX_TERMS_PER_DOC: usize = 96;
const MAX_QUERY_TERMS: usize = 32;
const MAX_SYNONYM_TERMS: usize = 48;

fn split_identifier_parts_raw(input: &str) -> Vec<String> {
    let bytes = input.as_bytes();
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();

    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if cur.len() >= 2 {
            out.push(std::mem::take(cur));
        } else {
            cur.clear();
        }
    };

    for i in 0..bytes.len() {
        let b = bytes[i];
        if !b.is_ascii_alphanumeric() {
            flush(&mut cur, &mut tokens);
            continue;
        }
        let is_upper = b.is_ascii_uppercase();
        if is_upper && !cur.is_empty() {
            let prev = bytes[i - 1];
            let next_is_lower = bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase);
            if prev.is_ascii_lowercase()
                || prev.is_ascii_digit()
                || (prev.is_ascii_uppercase() && next_is_lower)
            {
                flush(&mut cur, &mut tokens);
            }
        }
        cur.push(b.to_ascii_lowercase() as char);
    }
    flush(&mut cur, &mut tokens);
    tokens
}

/// Splits file paths, camelCase/PascalCase identifiers, snake_case, and signatures into
/// lowercase ASCII conceptual search tokens (`len >= 2`, stopwords filtered).
pub fn split_identifiers(input: &str) -> Vec<String> {
    split_identifier_parts_raw(input)
        .into_iter()
        .filter(|tok| !is_stopword(tok))
        .collect()
}

fn is_stopword(tok: &str) -> bool {
    matches!(
        tok,
        "fn" | "pub"
            | "const"
            | "let"
            | "var"
            | "mut"
            | "ref"
            | "return"
            | "import"
            | "export"
            | "from"
            | "self"
            | "this"
            | "true"
            | "false"
            | "null"
            | "none"
            | "void"
            | "async"
            | "await"
            | "struct"
            | "enum"
            | "class"
            | "interface"
            | "type"
            | "impl"
            | "trait"
            | "def"
            | "func"
            | "function"
            | "src"
            | "lib"
            | "mod"
            | "ts"
            | "tsx"
            | "js"
            | "jsx"
            | "rs"
            | "py"
            | "go"
            | "md"
            | "json"
            | "toml"
            | "yaml"
            | "yml"
    )
}

/// Natural-language question/filler words stripped at BM25 query time so conceptual queries
/// like "how does authentication work" focus on domain terms without breaking index compat.
pub fn is_query_stopword(tok: &str) -> bool {
    matches!(
        tok,
        "how"
            | "does"
            | "do"
            | "did"
            | "what"
            | "where"
            | "when"
            | "why"
            | "which"
            | "who"
            | "is"
            | "are"
            | "was"
            | "were"
            | "be"
            | "been"
            | "being"
            | "the"
            | "an"
            | "and"
            | "or"
            | "of"
            | "to"
            | "in"
            | "on"
            | "at"
            | "for"
            | "with"
            | "by"
            | "into"
            | "about"
            | "that"
            | "it"
            | "its"
            | "as"
            | "if"
            | "can"
            | "could"
            | "should"
            | "would"
            | "work"
            | "works"
            | "happen"
            | "happens"
            | "used"
            | "use"
            | "using"
            | "find"
            | "show"
            | "explain"
            | "code"
            | "file"
            | "files"
    )
}

/// Built-in zero-dependency software-engineering concept groups for query-time BM25 expansion.
/// Matching any term in a group adds its sibling terms at a lower secondary weight so exact
/// matches always outrank conceptual matches while conceptual queries still find idiomatic code.
const CONCEPT_GROUPS: &[&[&str]] = &[
    &[
        "auth",
        "authentication",
        "authorize",
        "authorization",
        "login",
        "signin",
        "jwt",
        "oauth",
        "token",
        "session",
        "credential",
        "password",
        "rbac",
        "permission",
    ],
    &[
        "ratelimit",
        "ratelimiting",
        "limiting",
        "throttle",
        "throttling",
        "quota",
        "limiter",
        "bucket",
        "backoff",
    ],
    &[
        "cache",
        "caching",
        "lru",
        "ttl",
        "memoize",
        "redis",
        "memcached",
        "invalidate",
    ],
    &[
        "database",
        "db",
        "sql",
        "postgres",
        "sqlite",
        "mysql",
        "orm",
        "prisma",
        "repository",
        "migration",
    ],
    &[
        "queue", "worker", "job", "broker", "kafka", "sqs", "rabbitmq", "pubsub", "consumer",
        "producer", "webhook",
    ],
    &[
        "billing",
        "payment",
        "invoice",
        "stripe",
        "checkout",
        "subscription",
        "charge",
        "refund",
        "ledger",
    ],
    &[
        "search",
        "bm25",
        "fulltext",
        "embedding",
        "vector",
        "ranking",
    ],
    &[
        "logging",
        "logger",
        "telemetry",
        "metrics",
        "tracing",
        "span",
        "audit",
        "observability",
    ],
    &["config", "configuration", "settings", "env", "featureflag"],
    &[
        "retry",
        "circuit",
        "breaker",
        "timeout",
        "resilience",
        "fallback",
    ],
    &[
        "route",
        "router",
        "endpoint",
        "handler",
        "controller",
        "middleware",
        "grpc",
        "graphql",
    ],
    &[
        "encrypt",
        "encryption",
        "decrypt",
        "cipher",
        "crypto",
        "hmac",
        "tls",
        "certificate",
    ],
    &["upload", "download", "storage", "s3", "blob", "stream"],
    &[
        "email",
        "mail",
        "smtp",
        "notification",
        "notify",
        "sms",
        "alert",
    ],
    &[
        "graph",
        "cycle",
        "dependency",
        "impact",
        "caller",
        "callee",
        "blast",
    ],
];

/// Expands query terms into secondary synonym term hashes, excluding any hash already present
/// in `primary_hashes`.
pub fn expand_query_synonyms(
    terms: &[&str],
    primary_hashes: &[u64],
    enable_builtin: bool,
    extra_synonyms: &HashMap<String, Vec<String>>,
) -> Vec<u64> {
    if !enable_builtin && extra_synonyms.is_empty() {
        return Vec::new();
    }

    let mut candidates: Vec<String> = Vec::with_capacity(terms.len() + 2);
    for t in terms {
        candidates.push(t.to_ascii_lowercase());
    }
    for pair in terms.windows(2) {
        if pair[0].len() + pair[1].len() <= 24 {
            candidates.push(format!(
                "{}{}",
                pair[0].to_ascii_lowercase(),
                pair[1].to_ascii_lowercase()
            ));
        }
    }

    let mut expanded: Vec<u64> = Vec::new();
    let mut push_term = |tok: &str| {
        if tok.len() < 2 || is_stopword(tok) || is_query_stopword(tok) {
            return;
        }
        let h = fnv1a_64_lower(tok);
        if primary_hashes.binary_search(&h).is_err() {
            expanded.push(h);
        }
    };

    if enable_builtin {
        for group in CONCEPT_GROUPS {
            let matched = candidates.iter().any(|c| group.contains(&c.as_str()));
            if matched {
                for &syn in *group {
                    push_term(syn);
                }
            }
        }
    }

    let norm_key = |s: &str| -> String {
        s.bytes()
            .filter(u8::is_ascii_alphanumeric)
            .map(|b| b.to_ascii_lowercase() as char)
            .collect()
    };

    if !extra_synonyms.is_empty() {
        for (k, vals) in extra_synonyms {
            let k_norm = norm_key(k);
            let key_hit = !k_norm.is_empty() && candidates.contains(&k_norm);
            let val_hit = !key_hit
                && vals.iter().any(|v| {
                    let vn = norm_key(v);
                    !vn.is_empty() && candidates.contains(&vn)
                });
            let k_low = k.to_ascii_lowercase();
            if key_hit || val_hit {
                for tok in split_identifiers(&k_low) {
                    push_term(&tok);
                }
                for v in vals {
                    for tok in split_identifiers(v) {
                        push_term(&tok);
                    }
                }
            }
        }
    }

    expanded.sort_unstable();
    expanded.dedup();
    expanded.truncate(MAX_SYNONYM_TERMS);
    expanded
}

/// Returns true if `query_str` triggers at least one built-in or user-configured synonym.
pub fn has_synonym_expansion(
    query_str: &str,
    enable_builtin: bool,
    extra_synonyms: &HashMap<String, Vec<String>>,
) -> bool {
    if !enable_builtin && extra_synonyms.is_empty() {
        return false;
    }
    let all_terms = split_identifiers(query_str);
    let filtered: Vec<&str> = all_terms
        .iter()
        .map(String::as_str)
        .filter(|t| !is_query_stopword(t))
        .collect();
    let mut active: Vec<&str> = if filtered.is_empty() {
        all_terms.iter().map(String::as_str).collect()
    } else {
        filtered
    };
    active.truncate(MAX_QUERY_TERMS);
    let mut q_hashes: Vec<u64> = active.iter().map(|t| fnv1a_64_lower(t)).collect();
    q_hashes.sort_unstable();
    q_hashes.dedup();
    if q_hashes.is_empty() {
        return false;
    }
    !expand_query_synonyms(&active, &q_hashes, enable_builtin, extra_synonyms).is_empty()
}

/// Zero-copy `mmap`-backed identifier-split BM25 index (`FCGBM251`) over symbols and paths.
/// Opening validates only header and section bounds (<0.1 ms); queries binary-search only the
/// 2-6 terms present in the search string.
#[derive(Debug)]
pub struct Bm25Index {
    backing: IndexBacking,
    num_docs: u32,
    avg_doc_len: f32,
    term_count: u32,
}

impl Default for Bm25Index {
    fn default() -> Self {
        Self::build(0, &[])
    }
}

impl Bm25Index {
    /// Builds a `FCGBM251` index from `(sym_id, rel_path, sym_name, signature)` tuples.
    pub fn build(num_docs: u32, docs: &[(SymbolId, &str, &str, &str)]) -> Self {
        let doc_count = num_docs as usize;
        let mut doc_lens: Vec<u16> = vec![0u16; doc_count];
        let mut postings_map: HashMap<u64, Vec<(u32, u16)>> = HashMap::new();
        let mut total_tokens: u64 = 0;
        let mut active_docs: u64 = 0;

        for &(SymbolId(sym_id), rel_path, sym_name, signature) in docs {
            let idx = sym_id as usize;
            if idx >= doc_count {
                continue;
            }
            let mut tf_map: HashMap<u64, u16> = HashMap::new();
            let mut count = 0usize;

            let raw_name_parts = split_identifier_parts_raw(sym_name);
            for tok in &raw_name_parts {
                if count >= MAX_TERMS_PER_DOC {
                    break;
                }
                if is_stopword(tok) {
                    continue;
                }
                let h = fnv1a_64_lower(tok);
                let e = tf_map.entry(h).or_insert(0);
                *e = e.saturating_add(2);
                count += 1;
            }
            for pair in raw_name_parts.windows(2) {
                if count >= MAX_TERMS_PER_DOC {
                    break;
                }
                if pair[0].len() + pair[1].len() <= 24 {
                    let glued = format!("{}{}", pair[0], pair[1]);
                    let h = fnv1a_64_lower(&glued);
                    let e = tf_map.entry(h).or_insert(0);
                    *e = e.saturating_add(1);
                    count += 1;
                }
            }
            for tok in split_identifiers(rel_path) {
                if count >= MAX_TERMS_PER_DOC {
                    break;
                }
                let h = fnv1a_64_lower(&tok);
                let e = tf_map.entry(h).or_insert(0);
                *e = e.saturating_add(1);
                count += 1;
            }
            for tok in split_identifiers(signature) {
                if count >= MAX_TERMS_PER_DOC {
                    break;
                }
                let h = fnv1a_64_lower(&tok);
                let e = tf_map.entry(h).or_insert(0);
                *e = e.saturating_add(1);
                count += 1;
            }

            if count == 0 {
                continue;
            }
            let doc_len = u16::try_from(count).unwrap_or(u16::MAX);
            doc_lens[idx] = doc_len;
            total_tokens = total_tokens.saturating_add(u64::from(doc_len));
            active_docs = active_docs.saturating_add(1);

            for (term_hash, tf) in tf_map {
                postings_map
                    .entry(term_hash)
                    .or_default()
                    .push((sym_id, tf));
            }
        }

        let avg_doc_len = if active_docs > 0 {
            (total_tokens as f64 / active_docs as f64) as f32
        } else {
            1.0
        };
        let avg_doc_len_x100 = (avg_doc_len * 100.0).round().clamp(1.0, u32::MAX as f32) as u32;

        let mut keys: Vec<u64> = postings_map.keys().copied().collect();
        keys.sort_unstable();

        let doc_lens_bytes = doc_count.saturating_mul(2);
        let dir_bytes = keys.len().saturating_mul(DIR_ENTRY_LEN);
        let postings_base = HEADER_LEN
            .saturating_add(doc_lens_bytes)
            .saturating_add(dir_bytes);

        let mut dir_entries: Vec<(u64, u32, u32)> = Vec::with_capacity(keys.len());
        let mut postings_buf: Vec<u8> = Vec::with_capacity(keys.len().saturating_mul(18));

        for h in keys {
            let Some(mut plist) = postings_map.remove(&h) else {
                continue;
            };
            plist.sort_unstable_by_key(|&(id, _)| id);
            let Ok(off) = u32::try_from(postings_base.saturating_add(postings_buf.len())) else {
                break;
            };
            let Ok(pcount) = u32::try_from(plist.len()) else {
                continue;
            };
            for (sym_id, tf) in plist {
                postings_buf.extend_from_slice(&sym_id.to_le_bytes());
                postings_buf.extend_from_slice(&tf.to_le_bytes());
            }
            dir_entries.push((h, off, pcount));
        }

        let term_count = u32::try_from(dir_entries.len()).unwrap_or(u32::MAX);
        let actual_postings_base = HEADER_LEN + doc_lens_bytes + dir_entries.len() * DIR_ENTRY_LEN;
        let offset_delta = postings_base.saturating_sub(actual_postings_base);

        let mut buf = Vec::with_capacity(actual_postings_base + postings_buf.len());
        buf.extend_from_slice(BM25_MAGIC);
        buf.extend_from_slice(&num_docs.to_le_bytes());
        buf.extend_from_slice(&avg_doc_len_x100.to_le_bytes());
        buf.extend_from_slice(&term_count.to_le_bytes());
        for dl in doc_lens {
            buf.extend_from_slice(&dl.to_le_bytes());
        }
        for (h, off, pcount) in dir_entries {
            let adj_off = off.saturating_sub(u32::try_from(offset_delta).unwrap_or(0));
            buf.extend_from_slice(&h.to_le_bytes());
            buf.extend_from_slice(&adj_off.to_le_bytes());
            buf.extend_from_slice(&pcount.to_le_bytes());
        }
        buf.extend_from_slice(&postings_buf);

        Self {
            backing: IndexBacking::Owned(buf),
            num_docs,
            avg_doc_len: (avg_doc_len_x100 as f32) / 100.0,
            term_count,
        }
    }

    /// Returns top-`limit` `(sym_id, normalized_score)` pairs in `0.40..=0.68`.
    pub fn query(&self, query_str: &str, limit: usize) -> Vec<(SymbolId, f32)> {
        self.query_with_synonyms(query_str, false, &HashMap::new(), limit)
    }

    /// Returns top-`limit` `(sym_id, normalized_score)` pairs in `0.40..=0.68`, optionally
    /// expanding conceptual terms via built-in and user-configured synonyms at a secondary weight.
    pub fn query_with_synonyms(
        &self,
        query_str: &str,
        enable_builtin_synonyms: bool,
        extra_synonyms: &HashMap<String, Vec<String>>,
        limit: usize,
    ) -> Vec<(SymbolId, f32)> {
        if self.num_docs == 0 || self.term_count == 0 || limit == 0 {
            return Vec::new();
        }
        let all_terms = split_identifiers(query_str);
        let filtered_terms: Vec<&str> = all_terms
            .iter()
            .map(String::as_str)
            .filter(|t| !is_query_stopword(t))
            .collect();
        let mut active_terms: Vec<&str> = if filtered_terms.is_empty() {
            all_terms.iter().map(String::as_str).collect()
        } else {
            filtered_terms
        };
        active_terms.truncate(MAX_QUERY_TERMS);
        let mut q_hashes: Vec<u64> = active_terms.iter().map(|t| fnv1a_64_lower(t)).collect();
        q_hashes.sort_unstable();
        q_hashes.dedup();
        if q_hashes.is_empty() {
            return Vec::new();
        }

        let syn_hashes = expand_query_synonyms(
            &active_terms,
            &q_hashes,
            enable_builtin_synonyms,
            extra_synonyms,
        );

        let bytes: &[u8] = &self.backing;
        let doc_lens_end = HEADER_LEN + (self.num_docs as usize) * 2;
        let dir_end = doc_lens_end + (self.term_count as usize) * DIR_ENTRY_LEN;
        let n_docs = self.num_docs as f32;
        let k1 = 1.2f32;
        let b = 0.75f32;
        let avgdl = self.avg_doc_len.max(1.0);

        let mut scores: HashMap<u32, f32> = HashMap::new();
        let mut matched_primary: HashMap<u32, u32> = HashMap::new();
        let mut matched_synonym: HashMap<u32, u32> = HashMap::new();

        let mut score_term = |qh: u64, weight: f32, is_primary: bool| {
            let Some((off, pcount)) = self.lookup_term(qh, doc_lens_end, dir_end) else {
                return;
            };
            let df = pcount as f32;
            let idf = ((n_docs - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.05);
            let count = pcount as usize;
            for i in 0..count {
                let p_off = off + i * POSTING_LEN;
                let Some(sym_id) = read_u32_le(bytes, p_off) else {
                    break;
                };
                let Some(tf_u16) = read_u16_le(bytes, p_off + 4) else {
                    break;
                };
                if sym_id >= self.num_docs {
                    continue;
                }
                let dl = read_u16_le(bytes, HEADER_LEN + (sym_id as usize) * 2).unwrap_or(1) as f32;
                let tf = f32::from(tf_u16);
                let denom = tf + k1 * (1.0 - b + b * (dl / avgdl));
                let contrib = weight * idf * (tf * (k1 + 1.0)) / denom.max(0.001);
                *scores.entry(sym_id).or_insert(0.0) += contrib;
                if is_primary {
                    *matched_primary.entry(sym_id).or_insert(0) += 1;
                } else {
                    *matched_synonym.entry(sym_id).or_insert(0) += 1;
                }
            }
        };

        for &qh in &q_hashes {
            score_term(qh, 1.0, true);
        }
        for &sh in &syn_hashes {
            score_term(sh, 0.55, false);
        }

        if scores.is_empty() {
            return Vec::new();
        }

        let min_terms = if q_hashes.len() >= 2 { 2 } else { 1 };
        let q_len = q_hashes.len() as f32;
        let mut ranked: Vec<(u32, f32)> = scores
            .iter()
            .filter_map(|(&sym_id, &raw)| {
                let prim = matched_primary.get(&sym_id).copied().unwrap_or(0);
                if prim < min_terms {
                    return None;
                }
                let cov = prim as f32 / q_len;
                Some((sym_id, raw * (0.7 + 0.3 * cov)))
            })
            .collect();

        if ranked.is_empty() {
            ranked = scores
                .into_iter()
                .map(|(sym_id, raw)| {
                    let prim = matched_primary.get(&sym_id).copied().unwrap_or(0);
                    let syn = matched_synonym.get(&sym_id).copied().unwrap_or(0);
                    let eff = (prim as f32 + 0.5 * (syn.min(2) as f32)).min(q_len);
                    let cov = eff / q_len;
                    let prim_mult = if prim > 0 { 1.0 } else { 0.8 };
                    (sym_id, raw * prim_mult * (0.7 + 0.3 * cov))
                })
                .collect();
        }

        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(limit);

        let max_score = ranked.first().map_or(1.0, |x| x.1).max(0.001);
        for (_, score) in &mut ranked {
            *score = (0.40 + 0.28 * (*score / max_score)).clamp(0.40, 0.68);
        }
        ranked
            .into_iter()
            .map(|(sym_id, score)| (SymbolId(sym_id), score))
            .collect()
    }

    fn lookup_term(
        &self,
        target_hash: u64,
        dir_start: usize,
        dir_end: usize,
    ) -> Option<(usize, u32)> {
        let bytes: &[u8] = &self.backing;
        let count = self.term_count as usize;
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let entry_off = dir_start + mid * DIR_ENTRY_LEN;
            let h = read_u64_le(bytes, entry_off)?;
            match h.cmp(&target_hash) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let off = read_u32_le(bytes, entry_off + 8)? as usize;
                    let pcount = read_u32_le(bytes, entry_off + 12)?;
                    let byte_len = (pcount as usize).checked_mul(POSTING_LEN)?;
                    let end = off.checked_add(byte_len)?;
                    if off < dir_end || end > bytes.len() {
                        return None;
                    }
                    return Some((off, pcount));
                }
            }
        }
        None
    }

    pub fn term_count(&self) -> usize {
        self.term_count as usize
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), FcgError> {
        crate::cas::write_atomic_bytes(path, &self.backing)
    }

    pub fn load(path: &Path) -> Result<Self, FcgError> {
        let backing = map_readonly(path)?;
        let bytes = crate::cas::load_checked_header(&backing, HEADER_LEN, BM25_MAGIC, "bm25.idx")?;
        let num_docs = read_u32_le(bytes, 8)
            .ok_or_else(|| FcgError::CorruptIndex("truncated bm25 header".into()))?;
        let avg_doc_len_x100 = read_u32_le(bytes, 12)
            .ok_or_else(|| FcgError::CorruptIndex("truncated bm25 avgdl".into()))?;
        let term_count = read_u32_le(bytes, 16)
            .ok_or_else(|| FcgError::CorruptIndex("truncated bm25 term_count".into()))?;
        let doc_lens_bytes = (num_docs as usize)
            .checked_mul(2)
            .ok_or_else(|| FcgError::CorruptIndex("bm25 doc_lens overflow".into()))?;
        let dir_bytes = (term_count as usize)
            .checked_mul(DIR_ENTRY_LEN)
            .ok_or_else(|| FcgError::CorruptIndex("bm25 dir overflow".into()))?;
        let dir_end = HEADER_LEN
            .checked_add(doc_lens_bytes)
            .and_then(|n| n.checked_add(dir_bytes))
            .ok_or_else(|| FcgError::CorruptIndex("bm25 section overflow".into()))?;
        if dir_end > bytes.len() {
            return Err(FcgError::CorruptIndex(
                "bm25 directory exceeds file length".into(),
            ));
        }
        Ok(Self {
            backing,
            num_docs,
            avg_doc_len: (avg_doc_len_x100.max(1) as f32) / 100.0,
            term_count,
        })
    }
}
