use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use fcg_core::graph::GraphExport;
use fcg_core::{Engine, FcgError};

// fcg-allow(unjustifiedAllow): mirrors clap subcommand flags directly.
#[allow(clippy::too_many_arguments)]
pub fn run_ui(
    repo: &Path,
    target: Option<&str>,
    hops: u8,
    max_nodes: usize,
    out_path: Option<&Path>,
    mermaid: bool,
    file_level: bool,
    open_browser: bool,
) -> Result<(), FcgError> {
    let engine = Engine::open(repo)?;
    let export = engine.export_graph(target, hops, max_nodes)?;
    if mermaid {
        let diagram = fcg_core::mermaid::format_mermaid(&export, file_level, max_nodes, 250);
        if let Some(p) = out_path {
            if let Some(parent) = p.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)?;
                }
            }
            fs::write(p, &diagram)?;
        } else {
            print!("{diagram}");
        }
        return Ok(());
    }
    let html = render_html(&engine.paths().repo_root, target, &export)?;

    let dest: PathBuf = match out_path {
        Some(p) => p.to_path_buf(),
        None => engine.paths().worktree_dir.join("graph.html"),
    };
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(&dest, html)?;

    println!(
        "fcg ui: exported {} nodes and {} edges (of {} total symbols / {} edges) -> {}",
        export.nodes.len(),
        export.edges.len(),
        export.total_symbols,
        export.total_edges,
        dest.display()
    );

    if open_browser {
        open_in_browser(&dest);
    }
    Ok(())
}

fn open_in_browser(path: &Path) {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !target.is_file() {
        return;
    }

    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg("--").arg(&target).spawn();

    #[cfg(target_os = "linux")]
    let _ = Command::new("xdg-open").arg(&target).spawn();

    #[cfg(target_os = "windows")]
    let _ = Command::new("rundll32")
        .arg("url.dll,FileProtocolHandler")
        .arg(&target)
        .spawn();
}

fn render_html(
    repo_root: &Path,
    target: Option<&str>,
    export: &GraphExport,
) -> Result<String, FcgError> {
    let repo_name = repo_root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repository");
    let title = match target {
        Some(t) if !t.trim().is_empty() => format!("fcg graph — {t} ({repo_name})"),
        _ => format!("fcg graph — {repo_name}"),
    };
    let json_raw = serde_json::to_string(export)
        .map_err(|e| FcgError::InvalidInput(format!("failed to serialize graph: {e}")))?;
    // Prevent `</script>`, HTML comment breakout (`<!--`), and JS line-separator hazards.
    let json_safe = json_raw
        .replace("</", "<\\/")
        .replace("<!--", "<\\!--")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    let title_safe = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;");

    // Split on `__GRAPH_JSON__` first so neither `__GRAPH_JSON__` in title nor `__TITLE__` in JSON
    // can ever trigger cross-placeholder substitution.
    let (head, tail) = HTML_TEMPLATE.split_once("__GRAPH_JSON__").ok_or_else(|| {
        FcgError::InvalidInput("missing graph placeholder in HTML template".into())
    })?;
    let mut html =
        String::with_capacity(HTML_TEMPLATE.len() + json_safe.len() + title_safe.len() * 2);
    html.push_str(&head.replace("__TITLE__", &title_safe));
    html.push_str(&json_safe);
    html.push_str(&tail.replace("__TITLE__", &title_safe));
    Ok(html)
}

const HTML_TEMPLATE: &str = r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>__TITLE__</title>
<style>
  :root {
    --bg: #0b0f17;
    --panel: #111827;
    --border: #1f2937;
    --text: #e5e7eb;
    --muted: #9ca3af;
    --accent: #38bdf8;
    --seed: #f59e0b;
  }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  body {
    background: var(--bg);
    color: var(--text);
    font-family: ui-sans-serif, system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
    overflow: hidden;
    height: 100vh;
    display: flex;
  }
  #sidebar {
    width: 320px;
    background: var(--panel);
    border-right: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    padding: 14px;
    gap: 12px;
    z-index: 2;
  }
  h1 { font-size: 15px; font-weight: 600; color: #f9fafb; word-break: break-word; }
  .stats { font-size: 12px; color: var(--muted); }
  input[type="search"] {
    width: 100%;
    padding: 8px 10px;
    border-radius: 6px;
    border: 1px solid var(--border);
    background: #0f172a;
    color: var(--text);
    font-size: 13px;
    outline: none;
  }
  input[type="search"]:focus { border-color: var(--accent); }
  .legend { display: flex; flex-wrap: wrap; gap: 6px; font-size: 11px; color: var(--muted); }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 3px 7px;
    border-radius: 999px;
    background: #0f172a;
    border: 1px solid var(--border);
  }
  .dot { width: 8px; height: 8px; border-radius: 50%; display: inline-block; }
  #inspector {
    flex: 1;
    overflow-y: auto;
    border-top: 1px solid var(--border);
    padding-top: 10px;
    font-size: 12px;
    line-height: 1.5;
  }
  .sig {
    font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
    font-size: 11px;
    background: #0f172a;
    border: 1px solid var(--border);
    border-radius: 6px;
    padding: 8px;
    margin: 8px 0;
    white-space: pre-wrap;
    word-break: break-word;
  }
  .rel-list { list-style: none; margin-top: 4px; }
  .rel-list li {
    padding: 3px 6px;
    border-radius: 4px;
    cursor: pointer;
    color: #cbd5e1;
  }
  .rel-list li:hover { background: #1e293b; color: #fff; }
  #stage { flex: 1; position: relative; }
  canvas { width: 100%; height: 100%; display: block; cursor: grab; }
  canvas:active { cursor: grabbing; }
  .hint {
    position: absolute;
    bottom: 12px;
    right: 14px;
    font-size: 11px;
    color: var(--muted);
    background: rgba(17,24,39,0.82);
    padding: 6px 10px;
    border-radius: 6px;
    border: 1px solid var(--border);
    pointer-events: none;
  }
</style>
</head>
<body>
  <aside id="sidebar">
    <div>
      <h1>__TITLE__</h1>
      <div class="stats" id="stats"></div>
    </div>
    <input id="search" type="search" placeholder="Filter symbol, route, or file..." />
    <div class="legend">
      <span class="chip"><span class="dot" style="background:#f59e0b"></span>Seed</span>
      <span class="chip"><span class="dot" style="background:#38bdf8"></span>Fn / Method</span>
      <span class="chip"><span class="dot" style="background:#a78bfa"></span>Class / Struct</span>
      <span class="chip"><span class="dot" style="background:#34d399"></span>Route / Bridge</span>
      <span class="chip"><span class="dot" style="background:#94a3b8"></span>Other</span>
    </div>
    <div id="inspector">
      <div style="color:var(--muted)">Click any node to inspect its signature, file location, callers, and callees.</div>
    </div>
  </aside>
  <main id="stage">
    <canvas id="canvas"></canvas>
    <div class="hint">Scroll to zoom · Drag background to pan · Drag nodes to pin · Click to inspect</div>
  </main>
<script>
const GRAPH = __GRAPH_JSON__;
const canvas = document.getElementById("canvas");
const ctx = canvas.getContext("2d");
const statsEl = document.getElementById("stats");
const searchEl = document.getElementById("search");
const inspectorEl = document.getElementById("inspector");

statsEl.textContent = `${GRAPH.nodes.length} nodes · ${GRAPH.edges.length} edges (repo: ${GRAPH.total_files} files, ${GRAPH.total_symbols} symbols)`;

const kindColor = (n) => {
  if (n.is_seed) return "#f59e0b";
  if (n.kind === "route") return "#34d399";
  if (n.kind === "fn" || n.kind === "method") return "#38bdf8";
  if (n.kind === "class" || n.kind === "struct" || n.kind === "interface" || n.kind === "trait") return "#a78bfa";
  return "#94a3b8";
};

const nodes = GRAPH.nodes.map((n, i) => {
  const angle = (i / Math.max(1, GRAPH.nodes.length)) * Math.PI * 2;
  const r = n.is_seed ? 10 : 120 + (i % 7) * 35;
  return {
    ...n,
    x: Math.cos(angle) * r,
    y: Math.sin(angle) * r,
    vx: 0,
    vy: 0,
    radius: Math.min(18, Math.max(5, 5 + Math.log2(1 + n.degree) * 2.2)),
  };
});

const byId = new Map(nodes.map((n) => [n.id, n]));
const edges = GRAPH.edges
  .map((e) => ({ ...e, s: byId.get(e.source), t: byId.get(e.target) }))
  .filter((e) => e.s && e.t);

const incoming = new Map();
const outgoing = new Map();
for (const e of edges) {
  if (!outgoing.has(e.source)) outgoing.set(e.source, []);
  if (!incoming.has(e.target)) incoming.set(e.target, []);
  outgoing.get(e.source).push(e);
  incoming.get(e.target).push(e);
}

let width = 0, height = 0;
let camX = 0, camY = 0, zoom = 1;
let selected = nodes.find((n) => n.is_seed) || null;
let dragNode = null;
let panStart = null;
let query = "";

function resize() {
  const dpr = window.devicePixelRatio || 1;
  width = canvas.clientWidth;
  height = canvas.clientHeight;
  canvas.width = Math.floor(width * dpr);
  canvas.height = Math.floor(height * dpr);
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
}
window.addEventListener("resize", resize);
resize();

function screenToWorld(sx, sy) {
  return {
    x: (sx - width / 2) / zoom - camX,
    y: (sy - height / 2) / zoom - camY,
  };
}

function escapeHtml(s) {
  return String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", "\"": "&quot;" }[c]));
}

function renderInspector(n) {
  if (!n) {
    inspectorEl.innerHTML = `<div style="color:var(--muted)">Click any node to inspect its signature, file location, callers, and callees.</div>`;
    return;
  }
  const inc = incoming.get(n.id) || [];
  const out = outgoing.get(n.id) || [];
  const label = n.parent ? `${n.parent}.${n.name}` : n.name;
  const itemHtml = (edge, peer) =>
    `<li data-id="${peer.id}"><strong>${escapeHtml(peer.name)}</strong> <span style="color:var(--muted)">(${escapeHtml(edge.kind)} · ${escapeHtml(peer.file)}:${peer.line})</span></li>`;
  inspectorEl.innerHTML = `
    <div style="font-weight:600;font-size:14px;color:#fff">${escapeHtml(label)}</div>
    <div style="color:var(--muted);margin-top:2px">${escapeHtml(n.kind)} · ${escapeHtml(n.file)}:${n.line}</div>
    <div class="sig">${escapeHtml(n.signature)}</div>
    <div style="margin-top:8px;font-weight:600">Callers / Incoming (${inc.length})</div>
    <ul class="rel-list">${inc.slice(0, 25).map((e) => itemHtml(e, e.s)).join("") || "<li style='color:var(--muted)'>None in view</li>"}</ul>
    <div style="margin-top:10px;font-weight:600">Callees / Outgoing (${out.length})</div>
    <ul class="rel-list">${out.slice(0, 25).map((e) => itemHtml(e, e.t)).join("") || "<li style='color:var(--muted)'>None in view</li>"}</ul>
  `;
  inspectorEl.querySelectorAll("li[data-id]").forEach((li) => {
    li.addEventListener("click", () => {
      const target = byId.get(Number(li.dataset.id));
      if (target) {
        selected = target;
        camX = -target.x;
        camY = -target.y;
        renderInspector(target);
      }
    });
  });
}
renderInspector(selected);

searchEl.addEventListener("input", () => {
  query = searchEl.value.trim().toLowerCase();
});

canvas.addEventListener("wheel", (e) => {
  e.preventDefault();
  const factor = e.deltaY < 0 ? 1.12 : 0.89;
  zoom = Math.min(4, Math.max(0.15, zoom * factor));
}, { passive: false });

canvas.addEventListener("mousedown", (e) => {
  const rect = canvas.getBoundingClientRect();
  const w = screenToWorld(e.clientX - rect.left, e.clientY - rect.top);
  for (let i = nodes.length - 1; i >= 0; i--) {
    const n = nodes[i];
    const dx = w.x - n.x, dy = w.y - n.y;
    if (dx * dx + dy * dy <= (n.radius + 4) * (n.radius + 4)) {
      dragNode = n;
      selected = n;
      renderInspector(n);
      return;
    }
  }
  panStart = { x: e.clientX, y: e.clientY, cx: camX, cy: camY };
});

window.addEventListener("mousemove", (e) => {
  if (dragNode) {
    const rect = canvas.getBoundingClientRect();
    const w = screenToWorld(e.clientX - rect.left, e.clientY - rect.top);
    dragNode.x = w.x;
    dragNode.y = w.y;
    dragNode.vx = 0;
    dragNode.vy = 0;
  } else if (panStart) {
    camX = panStart.cx + (e.clientX - panStart.x) / zoom;
    camY = panStart.cy + (e.clientY - panStart.y) / zoom;
  }
});

window.addEventListener("mouseup", () => {
  dragNode = null;
  panStart = null;
});

let tick = 0;
function step() {
  if (tick < 260) {
    tick++;
    const rep = 950;
    for (let i = 0; i < nodes.length; i++) {
      const a = nodes[i];
      for (let j = i + 1; j < nodes.length; j++) {
        const b = nodes[j];
        let dx = b.x - a.x, dy = b.y - a.y;
        const d2 = dx * dx + dy * dy + 25;
        if (d2 > 160000) continue;
        const f = rep / d2;
        const fx = dx * f * 0.04, fy = dy * f * 0.04;
        a.vx -= fx; a.vy -= fy;
        b.vx += fx; b.vy += fy;
      }
    }
    for (const e of edges) {
      const dx = e.t.x - e.s.x, dy = e.t.y - e.s.y;
      const dist = Math.hypot(dx, dy) || 1;
      const desired = 95;
      const f = (dist - desired) * 0.015;
      const fx = (dx / dist) * f, fy = (dy / dist) * f;
      e.s.vx += fx; e.s.vy += fy;
      e.t.vx -= fx; e.t.vy -= fy;
    }
    for (const n of nodes) {
      if (n === dragNode) continue;
      n.vx = (n.vx - n.x * 0.002) * 0.85;
      n.vy = (n.vy - n.y * 0.002) * 0.85;
      n.x += n.vx;
      n.y += n.vy;
    }
  }

  ctx.clearRect(0, 0, width, height);
  ctx.save();
  ctx.translate(width / 2, height / 2);
  ctx.scale(zoom, zoom);
  ctx.translate(camX, camY);

  for (const e of edges) {
    const hi = selected && (e.source === selected.id || e.target === selected.id);
    ctx.strokeStyle = hi ? "rgba(56,189,248,0.85)" : "rgba(148,163,184,0.18)";
    ctx.lineWidth = hi ? 1.6 / zoom : 1 / zoom;
    ctx.beginPath();
    ctx.moveTo(e.s.x, e.s.y);
    ctx.lineTo(e.t.x, e.t.y);
    ctx.stroke();
  }

  for (const n of nodes) {
    const matches = !query || n.name.toLowerCase().includes(query) || n.file.toLowerCase().includes(query);
    ctx.globalAlpha = matches ? 1 : 0.16;
    ctx.fillStyle = kindColor(n);
    ctx.beginPath();
    ctx.arc(n.x, n.y, n.radius, 0, Math.PI * 2);
    ctx.fill();
    if (selected && selected.id === n.id) {
      ctx.strokeStyle = "#ffffff";
      ctx.lineWidth = 2.2 / zoom;
      ctx.stroke();
    }
    if (zoom > 0.55 || n.is_seed || (selected && selected.id === n.id) || (query && matches)) {
      ctx.fillStyle = "#e2e8f0";
      ctx.font = `${Math.max(9, 11 / Math.sqrt(zoom))}px ui-sans-serif, system-ui, sans-serif`;
      ctx.fillText(n.name, n.x + n.radius + 4, n.y + 3);
    }
  }
  ctx.globalAlpha = 1;
  ctx.restore();
  requestAnimationFrame(step);
}
requestAnimationFrame(step);
</script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_html_blocks_cross_placeholder_injection() {
        let export = GraphExport {
            total_files: 1,
            total_symbols: 1,
            total_edges: 0,
            nodes: Vec::new(),
            edges: Vec::new(),
        };
        let html = render_html(
            Path::new("/tmp/demo"),
            Some("__GRAPH_JSON__<script>"),
            &export,
        )
        .expect("render html");
        assert!(html.contains("<title>fcg graph — __GRAPH_JSON__&lt;script&gt; (demo)</title>"));
        assert!(html.contains("const GRAPH = {\"total_files\":1"));
    }
}
