use crate::ir::{compact_signature, ParsedFile, RawCall, RawSymbol, SymbolKind, SYM_FLAG_EXPORTED};

pub fn attach_nextjs_app_route(rel_path: &str, parsed: &mut ParsedFile) {
    let norm = rel_path.trim_start_matches("./");
    let after_app = if let Some(rest) = norm.strip_prefix("src/app/") {
        rest
    } else if let Some(rest) = norm.strip_prefix("app/") {
        rest
    } else {
        return;
    };
    let Some(dir_part) = after_app
        .strip_suffix("/route.ts")
        .or_else(|| after_app.strip_suffix("/route.tsx"))
        .or_else(|| after_app.strip_suffix("/route.js"))
        .or_else(|| after_app.strip_suffix("/route.mjs"))
    else {
        return;
    };

    let mut clean_segments: Vec<&str> = Vec::new();
    for seg in dir_part.split('/') {
        if seg.is_empty() || (seg.starts_with('(') && seg.ends_with(')')) {
            continue;
        }
        clean_segments.push(seg);
    }
    let route_path = format!("/{}", clean_segments.join("/"));

    let mut http_handlers: Vec<(String, u32)> = Vec::new();
    for sym in &parsed.symbols {
        if (sym.flags & SYM_FLAG_EXPORTED) != 0
            && matches!(
                sym.name.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
            )
        {
            http_handlers.push((sym.name.clone(), sym.line_start));
        }
    }
    if http_handlers.is_empty() {
        return;
    }
    let methods: Vec<&str> = http_handlers.iter().map(|(m, _)| m.as_str()).collect();
    let line = http_handlers[0].1;
    let route_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
    parsed.symbols.push(RawSymbol {
        name: route_path.clone(),
        parent: None,
        kind: SymbolKind::Route,
        line_start: line,
        line_end: line,
        signature: compact_signature(
            &format!("NEXT_ROUTE {route_path} ({})", methods.join(", ")),
            150,
        ),
        flags: SYM_FLAG_EXPORTED,
    });
    for (handler, hline) in http_handlers {
        parsed.calls.push(RawCall {
            caller_sym_idx: Some(route_idx),
            receiver: None,
            callee: handler,
            line: hline,
        });
    }
}

/// Connects Next.js `middleware.{ts,js}` / `proxy.{ts,js}` `config.matcher` patterns to
/// their matched `nav:<path>` or `/api/...` routes so `fcg impact` and `fcg trace` surface
/// middleware that executes before route/page handlers.
pub fn attach_nextjs_middleware_routes(rel_path: &str, parsed: &mut ParsedFile, bytes: &[u8]) {
    let norm = rel_path.trim_start_matches("./");
    let is_mw_file = matches!(
        norm,
        "middleware.ts"
            | "middleware.js"
            | "src/middleware.ts"
            | "src/middleware.js"
            | "proxy.ts"
            | "proxy.js"
            | "src/proxy.ts"
            | "src/proxy.js"
    );
    if !is_mw_file {
        return;
    }
    let mw_sym = parsed
        .symbols
        .iter()
        .enumerate()
        .find(|(_, s)| {
            matches!(s.name.as_str(), "middleware" | "proxy")
                && matches!(s.kind, SymbolKind::Function | SymbolKind::Const)
        })
        .map(|(i, s)| {
            (
                u32::try_from(i).unwrap_or(u32::MAX),
                s.name.clone(),
                s.line_start,
            )
        });
    let Some((_, mw_name, mw_line)) = mw_sym else {
        return;
    };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    // Locate `matcher:` outside `//` line comments.
    let mut after_colon: Option<&str> = None;
    let mut search_from = 0usize;
    while let Some(rel_pos) = text[search_from..].find("matcher") {
        let pos = search_from + rel_pos;
        let line_start = text[..pos].rfind('\n').map_or(0, |n| n + 1);
        let prefix_on_line = text[line_start..pos].trim_start();
        let tail = &text[pos + "matcher".len()..];
        let trimmed_tail = tail.trim_start();
        if !prefix_on_line.starts_with("//") && trimmed_tail.starts_with(':') {
            after_colon = Some(trimmed_tail[1..].trim_start());
            break;
        }
        search_from = pos + "matcher".len();
    }
    let Some(after_colon) = after_colon else {
        return;
    };
    let snippet = if let Some(arr_start) = after_colon.find('[') {
        let Some(arr_end) = after_colon[arr_start..].find(']') else {
            return;
        };
        &after_colon[arr_start..arr_start + arr_end + 1]
    } else {
        after_colon.lines().next().unwrap_or("")
    };

    let mut matched_routes: Vec<String> = Vec::new();
    let mut scan = snippet;
    while let Some(q_idx) = scan.find(['"', '\'']) {
        let quote = scan.as_bytes()[q_idx] as char;
        let tail = &scan[q_idx + 1..];
        let Some(end_idx) = tail.find(quote) else {
            break;
        };
        let raw_pat = tail[..end_idx].trim();
        scan = &tail[end_idx + 1..];
        if !raw_pat.starts_with('/') || raw_pat.len() > 256 {
            continue;
        }
        // Strip Next.js wildcard suffixes like `/:path*` or `/(.*)` to get the base route prefix.
        let base = raw_pat
            .split("/:")
            .next()
            .unwrap_or(raw_pat)
            .split("/(")
            .next()
            .unwrap_or(raw_pat)
            .trim_end_matches('/');
        let clean = if base.is_empty() { "/" } else { base };
        let route_key = if clean == "/api" || clean.starts_with("/api/") {
            clean.to_owned()
        } else if let Some(nav) = crate::extract::normalize_nav_route(clean) {
            nav
        } else {
            continue;
        };
        if !matched_routes.contains(&route_key) && matched_routes.len() < 16 {
            matched_routes.push(route_key);
        }
    }

    for route_key in matched_routes {
        let route_idx = u32::try_from(parsed.symbols.len()).unwrap_or(u32::MAX);
        parsed.symbols.push(RawSymbol {
            name: route_key.clone(),
            parent: None,
            kind: SymbolKind::Route,
            line_start: mw_line,
            line_end: mw_line,
            signature: compact_signature(&format!("NEXT_MIDDLEWARE {route_key} -> {mw_name}"), 150),
            flags: SYM_FLAG_EXPORTED,
        });
        parsed.calls.push(RawCall {
            caller_sym_idx: Some(route_idx),
            receiver: None,
            callee: mw_name.clone(),
            line: mw_line,
        });
    }
}
