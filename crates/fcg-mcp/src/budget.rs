use fcg_core::budget::{max_bytes_for_tokens, truncate_utf8_to_bytes};
use fcg_core::{ExploreResult, SliceEntry};
use serde::Serialize;
use serde_json::{json, Value};

use crate::freshness::FreshnessSnapshot;

fn freshness_value_for_budget(fresh: &FreshnessSnapshot, max_bytes: usize) -> Value {
    let mut snap = fresh.clone();
    if serde_json::to_string(&snap).map_or(0, |s| s.len()) > max_bytes / 3 {
        snap.pending_files.clear();
        if let Some(ref err) = snap.last_sync_error {
            if err.len() > 48 {
                snap.last_sync_error = Some(format!("{}...", truncate_utf8_to_bytes(err, 44)));
            }
        }
    }
    let full = serde_json::to_value(&snap).unwrap_or(Value::Null);
    if serde_json::to_string(&full).map_or(usize::MAX, |s| s.len()) <= max_bytes / 3 {
        return full;
    }
    // Ultra-compact freshness object for small budgets (e.g., maxTokens = 64).
    let mut compact = serde_json::Map::new();
    compact.insert("state".to_owned(), json!(snap.state));
    compact.insert("pending_count".to_owned(), json!(snap.pending_count));
    compact.insert("generation".to_owned(), json!(snap.generation));
    if let Some(err) = snap.last_sync_error {
        let short_err = if err.len() > 24 {
            format!("{}...", truncate_utf8_to_bytes(&err, 20))
        } else {
            err
        };
        compact.insert("last_sync_error".to_owned(), json!(short_err));
    }
    Value::Object(compact)
}

fn clip_json_text_field(s: &str, max_raw_bytes: usize) -> (String, bool) {
    if max_raw_bytes == 0 {
        return (String::new(), !s.is_empty());
    }
    let escaped_len = serde_json::to_string(s).map_or(s.len() + 2, |j| j.len());
    if escaped_len <= max_raw_bytes {
        return (s.to_owned(), false);
    }
    // Binary search largest UTF-8 prefix whose JSON-encoded form + "..." fits in max_raw_bytes.
    let mut lo = 0usize;
    let mut hi = s.len().min(max_raw_bytes);
    let mut best = String::new();
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let cand = format!("{}...", truncate_utf8_to_bytes(s, mid));
        let len = serde_json::to_string(&cand).map_or(usize::MAX, |j| j.len());
        if len <= max_raw_bytes {
            best = cand;
            lo = mid.saturating_add(1);
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    (best, true)
}

/// Hard invariant guard for JSON MCP responses: guarantees valid JSON strictly within `max_tokens`.
fn finalize_budgeted_json(mut obj: serde_json::Map<String, Value>, max_tokens: usize) -> String {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    let out = serde_json::to_string(&Value::Object(obj.clone())).unwrap_or_default();
    if out.len() <= max_bytes {
        return out;
    }
    // Progressively shrink echoed query/target fields if metadata alone exceeded max_bytes.
    for key in ["query", "target"] {
        if let Some(Value::String(val)) = obj.get(key).cloned() {
            let cur_len = serde_json::to_string(&Value::Object(obj.clone())).map_or(0, |s| s.len());
            if cur_len > max_bytes {
                let excess = cur_len - max_bytes;
                let cur_field_len = serde_json::to_string(&val).map_or(val.len() + 2, |s| s.len());
                let target_field_len = cur_field_len.saturating_sub(excess + 4);
                let (clipped, _) = clip_json_text_field(&val, target_field_len);
                obj.insert(key.to_owned(), Value::String(clipped));
                obj.insert("truncated".to_owned(), Value::Bool(true));
            }
        }
    }
    let out2 = serde_json::to_string(&Value::Object(obj.clone())).unwrap_or_default();
    if out2.len() <= max_bytes {
        return out2;
    }
    // Last-resort minimal valid JSON envelope preserving freshness state and truncation flag.
    let fresh_state = obj
        .get("freshness")
        .and_then(|f| f.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let fresh_pending = obj
        .get("freshness")
        .and_then(|f| f.get("pending_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    serde_json::to_string(&json!({
        "truncated": true,
        "freshness": { "state": fresh_state, "pending_count": fresh_pending }
    }))
    .unwrap_or_default()
}

fn truncate_slice_entry_for_json(slice: &SliceEntry, max_item_bytes: usize) -> Option<SliceEntry> {
    let full_len = serde_json::to_string(slice).map_or(usize::MAX, |s| s.len());
    if full_len <= max_item_bytes {
        return Some(slice.clone());
    }
    let mut probe = slice.clone();
    probe.content = String::new();
    let base_len = serde_json::to_string(&probe).map_or(usize::MAX, |s| s.len());
    if base_len.saturating_add(4) > max_item_bytes {
        return None;
    }
    // Binary search for the largest UTF-8 prefix of `slice.content` whose JSON serialization fits.
    let mut lo = 0usize;
    let mut hi = slice
        .content
        .len()
        .min(max_item_bytes.saturating_sub(base_len));
    let mut best = String::new();
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let prefix = truncate_utf8_to_bytes(&slice.content, mid);
        let cand_content = format!("{prefix}...");
        probe.content = cand_content;
        let len = serde_json::to_string(&probe).map_or(usize::MAX, |s| s.len());
        if len <= max_item_bytes {
            best = probe.content.clone();
            lo = mid.saturating_add(1);
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    probe.content = best;
    Some(probe)
}

fn budget_json_items<T: Serialize>(items: &[T], budget_bytes: usize) -> (Vec<Value>, usize) {
    let mut kept = Vec::new();
    let mut used = 0usize;
    for (idx, item) in items.iter().enumerate() {
        let Ok(val) = serde_json::to_value(item) else {
            continue;
        };
        let item_len = serde_json::to_string(&val).map_or(usize::MAX, |s| s.len());
        let sep = usize::from(!kept.is_empty());
        if used.saturating_add(sep).saturating_add(item_len) > budget_bytes {
            return (kept, items.len().saturating_sub(idx));
        }
        used = used.saturating_add(sep).saturating_add(item_len);
        kept.push(val);
    }
    (kept, 0)
}

fn budget_json_slices(
    slices: &[SliceEntry],
    budget_bytes: usize,
) -> (Vec<SliceEntry>, usize, bool) {
    let mut kept = Vec::new();
    let mut used = 0usize;
    let mut content_truncated = false;
    for (idx, slice) in slices.iter().enumerate() {
        let item_len = serde_json::to_string(slice).map_or(usize::MAX, |s| s.len());
        let sep = usize::from(!kept.is_empty());
        if used.saturating_add(sep).saturating_add(item_len) <= budget_bytes {
            used = used.saturating_add(sep).saturating_add(item_len);
            kept.push(slice.clone());
            continue;
        }
        if kept.is_empty() {
            if let Some(clipped) = truncate_slice_entry_for_json(slice, budget_bytes) {
                kept.push(clipped);
                content_truncated = true;
                return (
                    kept,
                    slices.len().saturating_sub(idx + 1),
                    content_truncated,
                );
            }
        }
        return (kept, slices.len().saturating_sub(idx), content_truncated);
    }
    (kept, 0, content_truncated)
}

pub(crate) fn format_list_json_budgeted<T: Serialize>(
    field: &str,
    items: &[T],
    extra_fields: Value,
    fresh: &FreshnessSnapshot,
    max_tokens: usize,
) -> String {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    let fresh_val = freshness_value_for_budget(fresh, max_bytes);
    let max_meta_str = (max_bytes / 4).min(160);

    let mut base = match extra_fields {
        Value::Object(map) => map,
        _ => serde_json::Map::new(),
    };
    let mut meta_clipped = false;
    for key in ["query", "target"] {
        if let Some(Value::String(s)) = base.get(key).cloned() {
            let (clipped, did_clip) = clip_json_text_field(&s, max_meta_str);
            if did_clip {
                base.insert(key.to_owned(), Value::String(clipped));
                meta_clipped = true;
            }
        }
    }
    base.insert(field.to_owned(), Value::Array(Vec::new()));
    base.insert("truncated".to_owned(), Value::Bool(true));
    base.insert("omitted".to_owned(), json!(items.len()));
    base.insert("freshness".to_owned(), fresh_val);
    let overhead = serde_json::to_string(&Value::Object(base.clone())).map_or(0, |s| s.len());
    let item_budget = max_bytes.saturating_sub(overhead);
    let (kept, omitted) = budget_json_items(items, item_budget);

    base.insert(field.to_owned(), Value::Array(kept));
    base.insert(
        "truncated".to_owned(),
        Value::Bool(meta_clipped || omitted > 0),
    );
    base.insert("omitted".to_owned(), json!(omitted));
    finalize_budgeted_json(base, max_tokens)
}

pub(crate) fn format_slices_json_budgeted(
    slices: &[SliceEntry],
    fresh: &FreshnessSnapshot,
    max_tokens: usize,
) -> String {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    let fresh_val = freshness_value_for_budget(fresh, max_bytes);
    let mut base = serde_json::Map::new();
    base.insert("slices".to_owned(), Value::Array(Vec::new()));
    base.insert("total".to_owned(), json!(slices.len()));
    base.insert("truncated".to_owned(), Value::Bool(true));
    base.insert("omitted".to_owned(), json!(slices.len()));
    base.insert("freshness".to_owned(), fresh_val);
    let overhead = serde_json::to_string(&Value::Object(base.clone())).map_or(0, |s| s.len());
    let slice_budget = max_bytes.saturating_sub(overhead);
    let (kept, omitted, content_truncated) = budget_json_slices(slices, slice_budget);

    base.insert(
        "slices".to_owned(),
        serde_json::to_value(kept).unwrap_or(Value::Array(Vec::new())),
    );
    base.insert(
        "truncated".to_owned(),
        Value::Bool(content_truncated || omitted > 0),
    );
    base.insert("omitted".to_owned(), json!(omitted));
    finalize_budgeted_json(base, max_tokens)
}

fn init_budgeted_envelope(
    extra: &[(&str, Value)],
    hidden_tests: usize,
    total_items: usize,
    fresh_val: Value,
    max_bytes: usize,
) -> (serde_json::Map<String, Value>, usize) {
    let mut base = serde_json::Map::new();
    for (k, v) in extra {
        base.insert((*k).to_owned(), v.clone());
    }
    base.insert("hidden_tests".to_owned(), json!(hidden_tests));
    base.insert("truncated".to_owned(), Value::Bool(true));
    base.insert("omitted".to_owned(), json!(total_items));
    base.insert("freshness".to_owned(), fresh_val);
    let overhead = serde_json::to_string(&Value::Object(base.clone())).map_or(0, |s| s.len());
    let avail = max_bytes.saturating_sub(overhead);
    (base, avail)
}

pub(crate) fn format_impact_bundle_json_budgeted(
    target: &str,
    slices: &[SliceEntry],
    hits: &[fcg_core::graph::ImpactHit],
    hidden_tests: usize,
    fresh: &FreshnessSnapshot,
    max_tokens: usize,
) -> String {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    let fresh_val = freshness_value_for_budget(fresh, max_bytes);
    let (target_fit, target_clipped) = clip_json_text_field(target, (max_bytes / 4).min(160));
    let total_items = slices.len().saturating_add(hits.len());

    let (mut base, avail) = init_budgeted_envelope(
        &[
            ("target", Value::String(target_fit)),
            ("slices", Value::Array(Vec::new())),
            ("hits", Value::Array(Vec::new())),
            ("total", json!(hits.len())),
        ],
        hidden_tests,
        total_items,
        fresh_val,
        max_bytes,
    );
    let slice_budget = avail * 55 / 100;
    let (kept_slices, omitted_slices, slice_clipped) = budget_json_slices(slices, slice_budget);
    let slices_used = serde_json::to_string(&kept_slices).map_or(2, |s| s.len().saturating_sub(2));
    let hits_budget = avail.saturating_sub(slices_used);
    let (kept_hits, omitted_hits) = budget_json_items(hits, hits_budget);
    let omitted = omitted_slices.saturating_add(omitted_hits);

    base.insert(
        "slices".to_owned(),
        serde_json::to_value(kept_slices).unwrap_or(Value::Array(Vec::new())),
    );
    base.insert("hits".to_owned(), Value::Array(kept_hits));
    base.insert(
        "truncated".to_owned(),
        Value::Bool(target_clipped || slice_clipped || omitted > 0),
    );
    base.insert("omitted".to_owned(), json!(omitted));
    finalize_budgeted_json(base, max_tokens)
}

pub(crate) fn format_explore_json_budgeted(
    result: &ExploreResult,
    fresh: &FreshnessSnapshot,
    max_tokens: usize,
) -> String {
    let max_bytes = max_bytes_for_tokens(max_tokens);
    let fresh_val = freshness_value_for_budget(fresh, max_bytes);
    let (query_fit, query_clipped) = clip_json_text_field(&result.query, (max_bytes / 4).min(160));
    let total_items = result
        .entries
        .len()
        .saturating_add(result.slices.len())
        .saturating_add(result.related.len())
        .saturating_add(result.callees.len());

    let (mut base, avail) = init_budgeted_envelope(
        &[
            ("query", Value::String(query_fit)),
            ("entries", Value::Array(Vec::new())),
            ("slices", Value::Array(Vec::new())),
            ("related", Value::Array(Vec::new())),
            ("callees", Value::Array(Vec::new())),
        ],
        result.hidden_tests,
        total_items,
        fresh_val,
        max_bytes,
    );

    let entry_budget = avail * 30 / 100;
    let (kept_entries, omitted_entries) = budget_json_items(&result.entries, entry_budget);
    let entries_used =
        serde_json::to_string(&kept_entries).map_or(2, |s| s.len().saturating_sub(2));

    let rem_after_entries = avail.saturating_sub(entries_used);
    let slice_budget = if result.related.is_empty() && result.callees.is_empty() {
        rem_after_entries
    } else {
        rem_after_entries * 65 / 100
    };
    let (kept_slices, omitted_slices, slice_clipped) =
        budget_json_slices(&result.slices, slice_budget);
    let slices_used = serde_json::to_string(&kept_slices).map_or(2, |s| s.len().saturating_sub(2));

    let rel_budget = rem_after_entries.saturating_sub(slices_used);
    let (kept_related, omitted_related) = budget_json_items(&result.related, rel_budget);
    let related_used =
        serde_json::to_string(&kept_related).map_or(2, |s| s.len().saturating_sub(2));
    let (kept_callees, omitted_callees) =
        budget_json_items(&result.callees, rel_budget.saturating_sub(related_used));

    let omitted = omitted_entries
        .saturating_add(omitted_slices)
        .saturating_add(omitted_related)
        .saturating_add(omitted_callees);

    base.insert("entries".to_owned(), Value::Array(kept_entries));
    base.insert(
        "slices".to_owned(),
        serde_json::to_value(kept_slices).unwrap_or(Value::Array(Vec::new())),
    );
    base.insert("related".to_owned(), Value::Array(kept_related));
    base.insert("callees".to_owned(), Value::Array(kept_callees));
    base.insert(
        "truncated".to_owned(),
        Value::Bool(query_clipped || slice_clipped || omitted > 0),
    );
    base.insert("omitted".to_owned(), json!(omitted));
    finalize_budgeted_json(base, max_tokens)
}
