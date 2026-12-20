//! Framework-aware cross-boundary wiring helpers:
//! - Canonical HTTP route normalization (`:id`, `{id}`, `<int:id>`, `[id]`, `${expr}` -> `:*`)
//!   so frontend calls (`fetch("/api/users/${id}")`) link directly to backend handlers
//!   (Express, FastAPI, Flask, Django, Axum, Actix, Spring, Gin, Rails).
//! - Polyglot event-bus / pub-sub wiring (`event:<topic>`) for Python, Go, and Rust.

use tree_sitter::Node;

use crate::extract::shared::{push_route_symbol, unquote};
use crate::extract::{call_positional_args, node_line_end, node_line_start, node_text};
use crate::ir::{ParsedFile, RawCall};

const MAX_ROUTE_BYTES: usize = 256;
const MAX_TOPIC_BYTES: usize = 128;

const NOISY_EVENTS: &[&str] = &[
    "error",
    "data",
    "end",
    "close",
    "open",
    "message",
    "click",
    "change",
    "input",
    "submit",
    "load",
    "resize",
    "scroll",
    "keydown",
    "keyup",
    "focus",
    "blur",
    "connect",
    "disconnect",
];

/// Normalizes an HTTP route path across framework syntaxes into a canonical key.
///
/// Examples:
/// - `/api/users/:id` -> `/api/users/:*`
/// - `/api/users/{user_id}` -> `/api/users/:*`
/// - `/api/users/<int:id>` -> `/api/users/:*`
/// - `/api/users/${id}?full=1` -> `/api/users/:*`
pub(crate) fn normalize_http_route(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_ROUTE_BYTES
        || !trimmed.starts_with('/')
        || trimmed.starts_with("//")
    {
        return None;
    }
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed).trim();
    if without_query.is_empty() {
        return None;
    }

    let mut segs: Vec<&str> = Vec::new();
    for seg in without_query.split('/') {
        if seg.is_empty() {
            continue;
        }
        if is_param_segment(seg) {
            segs.push(":*");
        } else {
            segs.push(seg);
        }
    }

    if segs.is_empty() {
        Some("/".to_owned())
    } else {
        Some(format!("/{}", segs.join("/")))
    }
}

fn is_param_segment(seg: &str) -> bool {
    seg == "*"
        || seg.starts_with(':')
        || seg.starts_with('*')
        || (seg.starts_with('{') && seg.ends_with('}') && seg.len() >= 3)
        || (seg.starts_with('<') && seg.ends_with('>') && seg.len() >= 3)
        || (seg.starts_with('[') && seg.ends_with(']') && seg.len() >= 3)
        || (seg.contains("${") && seg.contains('}'))
}

/// Validates and normalizes an event-bus / pub-sub topic literal into `event:<topic>`.
pub(crate) fn normalize_event_topic(raw: &str) -> Option<String> {
    let topic = unquote(raw).trim();
    if topic.len() < 2 || topic.len() > MAX_TOPIC_BYTES {
        return None;
    }
    if topic
        .bytes()
        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return None;
    }
    if NOISY_EVENTS.contains(&topic) {
        return None;
    }
    Some(format!("event:{topic}"))
}

/// Records polyglot (Python / Go / Rust) event-bus `subscribe`/`on` and `emit`/`publish`
/// calls into `event:<topic>` `SymbolKind::Route` nodes and edges.
pub(crate) fn record_polyglot_event_call(
    src: &[u8],
    call_node: Node<'_>,
    method_name: &str,
    enclosing_sym: Option<u32>,
    parsed: &mut ParsedFile,
) {
    let is_subscribe = matches!(
        method_name,
        "on" | "once"
            | "subscribe"
            | "add_listener"
            | "connect"
            | "On"
            | "Subscribe"
            | "AddListener"
            | "Listen"
    );
    let is_emit = matches!(
        method_name,
        "emit"
            | "publish"
            | "dispatch"
            | "send"
            | "trigger"
            | "Emit"
            | "Publish"
            | "Dispatch"
            | "Send"
    );
    if !is_subscribe && !is_emit {
        return;
    }

    let positional = call_positional_args(call_node);
    let Some(arg0) = positional.first().copied() else {
        return;
    };
    if !is_string_literal_kind(arg0.kind()) {
        return;
    }
    let Some(event_sym) = normalize_event_topic(node_text(src, arg0)) else {
        return;
    };
    // `net.Listen("tcp", ..)`, `sock.connect("localhost")`, `mail.send("welcome")` are not events:
    // generic verbs only count when the literal is namespaced like `order.created`.
    let topic = event_sym.strip_prefix("event:").unwrap_or(&event_sym);
    if is_ambiguous_event_method(method_name) && !topic.contains(['.', ':', '/']) {
        return;
    }
    let line = node_line_start(call_node);

    if is_emit {
        parsed.calls.push(RawCall {
            caller_sym_idx: enclosing_sym,
            receiver: None,
            callee: event_sym,
            line,
        });
        return;
    }

    // Subscribe / listen: wire `event:<topic>` Route -> handler (arg1 if identifier/selector).
    let handler = positional
        .get(1)
        .copied()
        .and_then(|n| extract_handler_target(src, n));
    let sig = match &handler {
        Some((Some(r), c)) => format!("EVENT {event_sym} -> {r}.{c}"),
        Some((None, c)) => format!("EVENT {event_sym} -> {c}"),
        None => format!("EVENT {event_sym}"),
    };
    let route_idx = push_route_symbol(parsed, event_sym, &sig, line, node_line_end(call_node));
    if let Some((receiver, callee)) = handler {
        parsed.calls.push(RawCall {
            caller_sym_idx: Some(route_idx),
            receiver,
            callee,
            line,
        });
    } else if let Some(caller) = enclosing_sym {
        // Inline closure/block subscriber inside an enclosing function.
        if let Some(sym) = parsed.symbols.get(caller as usize) {
            let callee = sym.name.clone();
            let receiver = sym.parent.clone();
            parsed.calls.push(RawCall {
                caller_sym_idx: Some(route_idx),
                receiver,
                callee,
                line,
            });
        }
    }
}

fn is_ambiguous_event_method(method_name: &str) -> bool {
    matches!(
        method_name,
        "connect" | "send" | "dispatch" | "trigger" | "Send" | "Dispatch" | "Listen"
    )
}

fn is_string_literal_kind(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "string_literal"
            | "raw_string_literal"
            | "interpreted_string_literal"
            | "template_string"
    )
}

fn extract_handler_target(src: &[u8], node: Node<'_>) -> Option<(Option<String>, String)> {
    match node.kind() {
        "identifier" => {
            let name = node_text(src, node).trim();
            (!name.is_empty()).then(|| (None, name.to_owned()))
        }
        "attribute" | "selector_expression" | "field_expression" | "scoped_identifier" => {
            let raw = node_text(src, node).trim();
            if let Some((r, c)) = raw.rsplit_once("::").or_else(|| raw.rsplit_once('.')) {
                let c = c.trim();
                let r = r.trim();
                (!c.is_empty()).then(|| ((!r.is_empty()).then(|| r.to_owned()), c.to_owned()))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Parses Rust Actix/Rocket route attributes such as `#[get("/users/{id}")]`.
pub(crate) fn parse_rust_route_attr(attr_text: &str) -> Option<(String, String)> {
    let inner = attr_text
        .trim()
        .strip_prefix("#[")?
        .strip_suffix(']')?
        .trim();
    let (head, rest) = inner.split_once('(')?;
    let method_leaf = head.trim().rsplit("::").next().unwrap_or(head.trim());
    if !matches!(
        method_leaf,
        "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "route"
    ) {
        return None;
    }
    let quote_start = rest.find('"')?;
    let after_open = &rest[quote_start + 1..];
    let quote_end = after_open.find('"')?;
    let path = &after_open[..quote_end];
    if !path.starts_with('/') {
        return None;
    }
    Some((method_leaf.to_ascii_uppercase(), path.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_cross_framework_http_route_parameters() {
        let expected = Some("/api/users/:*/orders/:*".to_owned());
        assert_eq!(normalize_http_route("/api/users/:id/orders/:oid"), expected);
        assert_eq!(
            normalize_http_route("/api/users/{id}/orders/{oid}"),
            expected
        );
        assert_eq!(
            normalize_http_route("/api/users/<int:id>/orders/<uuid:oid>"),
            expected
        );
        assert_eq!(
            normalize_http_route("/api/users/[id]/orders/[oid]"),
            expected
        );
        assert_eq!(
            normalize_http_route("/api/users/${userId}/orders/${orderId}?expand=1"),
            expected
        );
        assert_eq!(normalize_http_route("https://example.com/api"), None);
        assert_eq!(normalize_http_route("//evil.com/path"), None);
    }

    fn route_names(rel: &str, src: &str) -> Vec<String> {
        crate::extract::extract_file(rel, src.as_bytes(), true)
            .symbols
            .into_iter()
            .filter(|s| s.kind == crate::ir::SymbolKind::Route)
            .map(|s| s.name)
            .collect()
    }

    #[test]
    fn generic_verbs_need_a_namespaced_topic_to_count_as_events() {
        let go = "package main\nfunc main() {\n\tln, _ := net.Listen(\"tcp\", \":80\")\n\tbus.Listen(\"order.created\", onOrder)\n}\n";
        let names = route_names("main.go", go);
        assert!(!names.iter().any(|n| n == "event:tcp"), "{names:?}");
        assert!(
            names.iter().any(|n| n == "event:order.created"),
            "{names:?}"
        );

        let py = "def run():\n    sock.connect(\"localhost\")\n    bus.subscribe(\"billing\", on_bill)\n";
        let names = route_names("app.py", py);
        assert!(!names.iter().any(|n| n == "event:localhost"), "{names:?}");
        assert!(names.iter().any(|n| n == "event:billing"), "{names:?}");
    }

    #[test]
    fn tauri_events_are_not_recorded_a_second_time_as_generic_events() {
        let rs = "fn main() {\n    app.listen(\"ping\", |e| {});\n    app.once(\"ping\", |e| {});\n    bus.once(\"order.created\", handler);\n}\n";
        let names = route_names("src/main.rs", rs);
        assert!(names.iter().any(|n| n == "tauri:event:ping"), "{names:?}");
        assert!(!names.iter().any(|n| n == "event:ping"), "{names:?}");
        assert!(
            names.iter().any(|n| n == "event:order.created"),
            "{names:?}"
        );
    }

    #[test]
    fn normalizes_and_filters_event_topics() {
        assert_eq!(
            normalize_event_topic("\"order.created\""),
            Some("event:order.created".to_owned())
        );
        assert_eq!(normalize_event_topic("'error'"), None);
        assert_eq!(normalize_event_topic("'click'"), None);
        assert_eq!(normalize_event_topic("'bad topic with spaces'"), None);
    }
}
