#!/usr/bin/env python3
"""Head-to-head benchmark of code-intelligence MCP servers.

Every tool gets its own copy of each corpus and answers the same questions over MCP with its
default settings. The answer key is built by plain text search, independent of any tool: a
function whose name is defined exactly once, and the files that call it.

Install the competitors under one directory, then run with the network blocked. The GitHub
workflow `benchmark.yml` does this on Linux with pinned downloads; by hand on macOS:

    npm install --ignore-scripts --prefix T/codegraph @colbymchenry/codegraph@1.6.7
    gh release download v0.13.0 -R DeusData/codebase-memory-mcp -p '*darwin-arm64.tar.gz'  # unpack to T/cbm/x
    gh release download v1.9.0 -R postrv/narsil-mcp -p '*macos-aarch64.tar.gz'             # unpack to T/narsil/x
    uv venv T/serena/v && VIRTUAL_ENV=T/serena/v uv pip install serena-agent==2.1.0
    pip install code-review-graph==2.4.0.1

    python3 bench/compare.py --tools-dir T --work W --corpus name=path:ext[,ext] ... --out results.json
"""

import argparse
import io
import json
import os
import pathlib
import platform
import queue
import random
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import tokenize

ROOT = pathlib.Path(__file__).resolve().parent.parent
SYMBOLS_PER_CORPUS = 40
TEXT_QUERIES = 12

DEFINITIONS = {
    "ts": r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s+([A-Za-z_]\w*)\s*[<(]",
    "rs": r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_]\w*)",
    "py": r"^\s*(?:async\s+)?def\s+([A-Za-z_]\w*)\s*\(",
}
ANY_BINDING = r"(?:\b(?:function|fn|def|class|struct|trait|interface|type|const|let|var|static)\s+|^[ \t]*)({name})\b\s*(?:[<(=:{{]|$)"
COMMENT = ("//", "#", "*", "/*")
# Comments and string literals; text inside them calls nothing. A template literal that has
# `${..}` is kept, since those do run.
NOT_CODE = {
    "rs": r'//[^\n]*|/\*.*?\*/|b?r(#*)".*?"\1|\'(?:\\.[^\'\n]*|[^\'\\\n])\'|b?"(?:\\.|[^"\\])*"',
    # The first group is what precedes a regex literal, and stays.
    "ts": r'''//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\.|\$(?!\{)|[^`\\$])*`'''
    r'''|((?:[(,=:\[!&|?{};]|\breturn|^)[ \t]*)/(?![/*])(?:\\.|\[(?:\\.|[^\]\\\n])*\]|[^/\\\n\[])+/''',
}


# ---------------------------------------------------------------- answer key


def source_files(corpus, extensions):
    for path in sorted(corpus.rglob("*")):
        if path.is_file() and path.suffix[1:] in extensions and ".git" not in path.parts:
            if not path.name.endswith(".d.ts") and "node_modules" not in path.parts:
                yield path.relative_to(corpus).as_posix()


def blank(text):
    return re.sub(r"[^\n]", " ", text)


def outside_calls(rel, source):
    """Blanks calls on a language's own library, such as `assert.equal()` from `node:assert`:
    they are not calls of a repository function that shares the name."""
    if rel.endswith(".rs"):
        return re.sub(r"\b(?:std|core)(?:::\w+)+", lambda m: blank(m.group()), source)
    if rel.endswith(".py"):
        names = {n for n in re.findall(r"^[ \t]*import (\w+)", source, re.M) if n in sys.stdlib_module_names}
    else:
        clauses = re.findall(r"""^import\s+([^"';]+?)\s+from\s+["']node:""", source, re.M)
        names = {n for clause in clauses for n in re.findall(r"[A-Za-z_$][\w$]*", clause)} - {"as", "type"}
    for name in names:
        source = re.sub(rf"(?<![\w$.]){re.escape(name)}(?:\.[\w$]+)+", lambda m: blank(m.group()), source)
    return source


def code_only(rel, source):
    """`source` with comments and strings blanked, line structure kept."""
    lines = source.split("\n")
    if rel.endswith(".py"):
        hidden = {tokenize.COMMENT, tokenize.STRING, getattr(tokenize, "FSTRING_MIDDLE", -1)}
        blanked = [list(line) for line in lines]
        for token in tokenize.generate_tokens(io.StringIO(source).readline):
            if token.type not in hidden:
                continue
            (first, start), (last, end) = token.start, token.end
            for row in range(first - 1, last):
                for column in range(start if row == first - 1 else 0, end if row == last - 1 else len(blanked[row])):
                    if column < len(blanked[row]):
                        blanked[row][column] = " "
        return ["".join(line) for line in blanked]
    if rel.endswith(".rs"):
        return re.sub(NOT_CODE["rs"], lambda m: blank(m.group()), source, flags=re.S).split("\n")

    def hide(match):
        kept = match.group(1) or ""
        return kept + blank(match.group()[len(kept) :])

    return re.sub(NOT_CODE["ts"], hide, source, flags=re.S | re.M).split("\n")


def answer_key(corpus, extensions, seed):
    lines = {rel: (corpus / rel).read_text(errors="replace").split("\n") for rel in source_files(corpus, extensions)}
    code = {}
    for rel, content in lines.items():
        source = "\n".join(content)
        # The imports are read before their quoted specifiers are blanked.
        stripped = "\n".join(code_only(rel, source))
        outside = outside_calls(rel, source).split("\n")
        code[rel] = [s if o == l else "".join(c if c == d else " " for c, d in zip(s, o))
                     for s, o, l in zip(stripped.split("\n"), outside, content)]
    definitions = {}
    for rel, content in code.items():
        pattern = re.compile(DEFINITIONS["ts" if rel.endswith(("ts", "tsx")) else rel.rsplit(".", 1)[1]])
        for number, line in enumerate(content, 1):
            if match := pattern.match(line):
                definitions.setdefault(match.group(1), []).append((rel, number))

    text = {rel: "\n".join(content) for rel, content in code.items()}
    candidates = sorted(n for n, found in definitions.items() if len(found) == 1 and len(n) >= 8)
    random.Random(seed).shuffle(candidates)
    chosen = []
    for name in candidates:
        rel, number = definitions[name][0]
        binding = re.compile(ANY_BINDING.format(name=name), re.M)
        if sum(len(binding.findall(t)) for t in text.values()) != 1:
            continue
        call = re.compile(rf"(?<![\w$]){name}\s*(?:::)?(?:<[^()\n]*>)?\(")
        definition = re.compile(rf"\b(?:function|fn|def)\s+{name}\b")
        callers = sorted(
            r for r, t in text.items() if any(call.search(l) and not definition.search(l) for l in t.split("\n"))
        )
        if not any(r != rel for r in callers):
            continue
        body = [l.strip() for l in lines[rel][number - 1 : number + 12]]
        probe = [body[0], next((l for l in body[1:] if len(l) > 12 and not l.startswith(COMMENT)), body[0])]
        chosen.append({"name": name, "path": rel, "line": number, "probe": probe, "callers": callers})
        if len(chosen) == SYMBOLS_PER_CORPUS:
            break

    prose = []
    for path in sorted(corpus.rglob("*")):
        if path.suffix in (".json", ".toml", ".yml", ".yaml", ".md", ".cfg", ".ini") and ".git" not in path.parts:
            if "node_modules" not in path.parts and path.is_file() and path.stat().st_size < 200_000:
                for line in path.read_text(errors="replace").split("\n"):
                    words = re.findall(r"[A-Za-z][A-Za-z0-9_-]{9,}", line)
                    if words:
                        prose.append((max(words, key=len), path.relative_to(corpus).as_posix()))
    # A word is a fair query only if one file in the whole corpus has it, paths included.
    holders = {}
    for path in sorted(corpus.rglob("*")):
        if path.is_file() and ".git" not in path.parts and path.stat().st_size < 2_000_000:
            rel = path.relative_to(corpus).as_posix()
            blob = rel + "\n" + path.read_text(errors="replace")
            for token in set(re.findall(r"[A-Za-z0-9_-]{10,}", blob)):
                for part in {token, *token.split("-"), *token.split("_")}:
                    holders.setdefault(part, set()).add(rel)
    once = sorted({(word, rel) for word, rel in prose if len(holders.get(word, ())) == 1})
    seen = set()
    once = [(w, r) for w, r in once if not (w in seen or seen.add(w))]
    random.Random(seed).shuffle(once)
    return chosen, once[:TEXT_QUERIES], list(lines)


# ---------------------------------------------------------------- MCP


class Mcp:
    def __init__(self, command, cwd, env):
        self.process = subprocess.Popen(
            command, cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
        )
        self.inbox, self.last = queue.Queue(), 0
        threading.Thread(target=self._read, daemon=True).start()
        started = time.perf_counter()
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "bench", "version": "1"}}, 600)
        self.init_ms = (time.perf_counter() - started) * 1000
        self._send({"method": "notifications/initialized"})

    def _read(self):
        for line in self.process.stdout:
            try:
                self.inbox.put(json.loads(line))
            except ValueError:
                pass

    def _send(self, message):
        self.process.stdin.write((json.dumps({"jsonrpc": "2.0", **message}) + "\n").encode())
        self.process.stdin.flush()

    def request(self, method, params, timeout=120):
        self.last += 1
        self._send({"id": self.last, "method": method, "params": params})
        deadline = time.monotonic() + timeout
        while True:
            message = self.inbox.get(timeout=max(deadline - time.monotonic(), 0.01))
            if message.get("id") == self.last and "method" not in message:
                return message.get("result") or {"isError": True, "content": []}
            if "method" in message and "id" in message:
                self._send({"id": message["id"], "result": {}})

    def tool(self, name, arguments):
        """(text, milliseconds, failed)"""
        started = time.perf_counter()
        try:
            result = self.request("tools/call", {"name": name, "arguments": arguments})
        except queue.Empty:
            return "", 120_000.0, True
        text = "\n".join(c.get("text", "") for c in result.get("content", []) if c.get("type") == "text")
        return text, (time.perf_counter() - started) * 1000, bool(result.get("isError"))

    def close(self):
        self.process.kill()
        self.process.wait()


# ---------------------------------------------------------------- tools
# Each question returns a list of (tool, arguments) calls, or None when the tool has no way to ask.


class Tool:
    index_dirs = ()

    def __init__(self, tools_dir, repo, home):
        self.tools, self.repo, self.home = tools_dir, repo, home

    def index(self):
        return None

    def prepare(self, server):
        pass

    def readable(self, answer):
        """The answer with any shorthand written out, for scoring only."""
        return answer


class Fcg(Tool):
    name, index_dirs = "fcg", (".fcg", ".git/fcg")

    def version(self):
        return [str(self.tools / "fcg-bin"), "--version"]

    def index(self):
        return [str(self.tools / "fcg-bin"), "index", str(self.repo)]

    def serve(self):
        return [str(self.tools / "fcg-bin"), "mcp", str(self.repo)]

    def find(self, s):
        return [("fcg_find", {"query": s["name"]})]

    def callers(self, s):
        return [("fcg_impact", {"target": s["name"], "hops": 1, "includeTests": True})]

    def source(self, s):
        return [("fcg_slice", {"spans": [s["name"]]})]

    def text(self, word):
        return [("fcg_find", {"query": word, "kind": "text"})]


class FcgExplore(Fcg):
    """fcg asked with its one broad tool, as CodeGraph is by default."""

    name = "fcg-explore"

    def find(self, s):
        return [("fcg_explore", {"query": s["name"], "includeTests": True})]

    callers = source = find

    def text(self, word):
        return [("fcg_explore", {"query": word})]


class CodeGraph(Tool):
    name, index_dirs = "codegraph", (".codegraph",)

    def base(self):
        return ["node", str(self.tools / "codegraph/node_modules/@colbymchenry/codegraph/npm-shim.js")]

    def version(self):
        return [*self.base(), "--version"]

    def index(self):
        return [*self.base(), "init" if not (self.repo / ".codegraph").exists() else "sync", str(self.repo)]

    def serve(self):
        return [*self.base(), "serve", "--mcp", "--path", str(self.repo)]

    def find(self, s):
        return [("codegraph_explore", {"query": s["name"]})]

    callers = source = find

    def text(self, word):
        return [("codegraph_explore", {"query": word})]


class CodeGraphTools(CodeGraph):
    """CodeGraph asked with its narrow tools, as fcg is. It hides them unless they are named."""

    name = "codegraph-tools"
    env = {"CODEGRAPH_MCP_TOOLS": "explore,search,callers,node"}

    def find(self, s):
        return [("codegraph_search", {"query": s["name"]})]

    # The default limit of 20 would cut off its callers.
    def callers(self, s):
        return [("codegraph_callers", {"symbol": s["name"], "limit": 1000})]

    def source(self, s):
        return [("codegraph_node", {"symbol": s["name"], "includeCode": True})]


class CodebaseMemory(Tool):
    name = "codebase-memory-mcp"
    index_dirs = ("~/.cache/codebase-memory-mcp",)

    def binary(self):
        return str(self.tools / "cbm/x/codebase-memory-mcp")

    def version(self):
        return [self.binary(), "--version"]

    def index(self):
        return [self.binary(), "cli", "index_repository", json.dumps({"repo_path": str(self.repo)})]

    def serve(self):
        return [self.binary()]

    def prepare(self, server):
        listed = server.tool("list_projects", {"format": "json"})[0]
        names = re.findall(r'"name"\s*:\s*"([^"]+)"', listed) or re.findall(r"^\s*([\w-]+-repo[\w-]*)", listed, re.M)
        self.project = names[0] if names else str(self.repo).strip("/").replace("/", "-")

    def find(self, s):
        return [("search_graph", {"project": self.project, "name_pattern": f"^{s['name']}$"})]

    def callers(self, s):
        return [("trace_path", {"project": self.project, "function_name": s["name"], "direction": "inbound", "depth": 1,
                                "include_tests": True})]

    def readable(self, answer):
        # Callers that share a module are listed under one `prefix:` line.
        prefix, names = "", []
        for line in answer.split("\n"):
            if line.endswith(":") and line[:1] != " " and " " not in line:
                prefix = line[:-1]
            elif prefix and line.startswith("  ") and line.split():
                names.append(f"{prefix}.{line.split()[0]}")
        return "\n".join([answer, *names])

    def source(self, s):
        # The snippet tool takes the qualified name, which only a search gives.
        def calls(server):
            found, took, failed = ask(server, self.find(s))
            qualified = re.search(rf"([\w.-]+\.{s['name']})\b", found)
            if failed or not qualified:
                return found, took, failed
            body, more, failed = ask(
                server, [("get_code_snippet", {"project": self.project, "qualified_name": qualified.group(1)})]
            )
            return f"{found}\n{body}", took + more, failed

        return calls

    def text(self, word):
        return [("search_code", {"project": self.project, "pattern": word})]


class Narsil(Tool):
    name = "narsil-mcp"
    index_dirs = ("~/narsil-index",)

    def binary(self):
        return str(self.tools / "narsil/x/narsil-mcp")

    def version(self):
        return [self.binary(), "--version"]

    def serve(self):
        return [self.binary(), "--repos", str(self.repo), "--call-graph", "--persist", "--index-path", str(self.home / "narsil-index")]

    def prepare(self, server):
        # It indexes in the background after start-up and says when it is done. The short poll keeps
        # this script's waiting out of the index time.
        deadline = time.monotonic() + 600
        while "✓ Complete" not in server.tool("get_index_status", {})[0]:
            if time.monotonic() > deadline:
                raise TimeoutError("narsil-mcp did not report its index as complete")
            time.sleep(0.01)

    def find(self, s):
        return [("find_symbols", {"repo": self.repo.name, "pattern": s["name"]})]

    def callers(self, s):
        return [("get_callers", {"repo": self.repo.name, "function": s["name"]})]

    def source(self, s):
        return [("get_symbol_definition", {"repo": self.repo.name, "symbol": s["name"]})]

    def text(self, word):
        return [("search_code", {"repo": self.repo.name, "query": word})]


class Serena(Tool):
    name, index_dirs = "serena", (".serena",)

    def binary(self):
        return str(self.tools / "serena/v/bin/serena")

    def version(self):
        return [self.binary(), "--version"]

    def index(self):
        return [self.binary(), "project", "index", str(self.repo)]

    def serve(self):
        return [self.binary(), "start-mcp-server", "--project", str(self.repo), "--context", "ide-assistant",
                "--enable-web-dashboard", "false", "--agent-interface", "tools"]

    def find(self, s):
        return [("find_symbol", {"name_path_pattern": s["name"]})]

    def callers(self, s):
        return [("find_referencing_symbols", {"name_path": s["name"], "relative_path": s["path"]})]

    def source(self, s):
        return [("find_symbol", {"name_path_pattern": s["name"], "include_body": True})]

    def text(self, word):
        return None


class CodeReviewGraph(Tool):
    name, index_dirs = "code-review-graph", (".code-review-graph",)

    def version(self):
        return ["code-review-graph", "--version"]

    def index(self):
        command = "build" if not (self.repo / ".code-review-graph").exists() else "update"
        return ["code-review-graph", command, "--repo", str(self.repo)]

    def serve(self):
        return ["code-review-graph", "serve", "--repo", str(self.repo)]

    def find(self, s):
        return [("semantic_search_nodes_tool", {"query": s["name"]})]

    def callers(self, s):
        return [("query_graph_tool", {"pattern": "callers_of", "target": s["name"]})]

    def source(self, s):
        return [("semantic_search_nodes_tool", {"query": s["name"], "include_source": True, "limit": 1})]

    def text(self, word):
        return None


TOOLS = [Fcg, FcgExplore, CodeGraph, CodeGraphTools, CodebaseMemory, Narsil, Serena, CodeReviewGraph]


# ---------------------------------------------------------------- measuring


class PeakMemory:
    """Peak resident memory of every process whose command line mentions this run's directory,
    so that background daemons are counted too."""

    def __init__(self, marker):
        self.marker, self.peak, self.done = marker, 0, threading.Event()

    def __enter__(self):
        self.thread = threading.Thread(target=self._watch, daemon=True)
        self.thread.start()
        return self

    def sample(self):
        listing = subprocess.run(["ps", "axwwo", "rss=,command="], capture_output=True, text=True).stdout
        total = sum(int(l.split()[0]) for l in listing.splitlines() if self.marker in l and "compare.py" not in l)
        self.peak = max(self.peak, total)

    def _watch(self):
        while not self.done.wait(0.02):
            self.sample()

    def __exit__(self, *_):
        self.done.set()
        self.thread.join()


def size_mb(paths):
    total = 0
    for root in paths:
        for path in root.rglob("*") if root.is_dir() else []:
            if path.is_file() and not path.is_symlink():
                total += path.stat().st_size
    return round(total / 1e6, 2)


def mentioned(response, files):
    """Corpus files an answer refers to, by path or by codebase-memory-mcp's qualified names."""
    found = {rel for rel in files if rel in response}
    modules = {rel.rsplit(".", 1)[0].replace("/", "."): rel for rel in files}
    modules.update({m.removesuffix(".__init__"): rel for m, rel in modules.items()})
    for qualified in re.findall(r"-repo\.([\w$.-]+)", response):
        parts = qualified.strip(".").split(".")
        for end in range(len(parts), 0, -1):
            if rel := modules.get(".".join(parts[:end])):
                found.add(rel)
                break
    return found


# A tool may also list calls of the name that it says it could not tie to the function. It does not
# claim those as callers, so each answer is scored without them and again with them.
LEADS = re.compile(r"(?m)^(?:# unresolved:.*(?:\n(?!#).*)*"
                   r"|\*\*Other `[^`\n]*` references the index could not tie to a definition\*\*.*(?:\n- .*)*)")


def without_leads(answer):
    return LEADS.sub("", answer)


def ask(server, calls):
    if callable(calls):
        return calls(server)
    text, elapsed, failed = [], 0.0, False
    for name, arguments in calls:
        answer, took, error = server.tool(name, arguments)
        text.append(answer)
        elapsed += took
        failed = failed or error
    return "\n".join(text), elapsed, failed


def settle(result, answers):
    """Blank what was not measured, so a failure never reads as a score of zero or a fast time."""
    if answers and all("language server manager is not initialized" in a for a in answers):
        result["unavailable"] = "its language server was not available offline"
        for key in list(result):
            if key.endswith(("_score", "_ms", "_tokens")) and key not in ("init_ms", "schema_tokens"):
                result[key] = None
    if "index_error" in result:
        result["index_error"] = "the index command failed"  # its output holds local paths
        result.update(cold_index_ms=None, warm_index_ms=None)
    # An empty reference list from Serena means its language server never loaded the workspace.
    if result["tool"] == "serena" and result.get("callers_tokens") == 0:
        result["no_references"] = "it returned no references, so its caller columns are not scored"
        result.update(recall_score=None, precision_score=None, recall_leads_score=None,
                      precision_leads_score=None, callers_ms=None, callers_tokens=None)
    return result


def run_tool(kind, tools_dir, work, sandbox, corpus_name, corpus, key):
    symbols, words, files = key
    # A fresh directory each time: a tool that leaves a daemon behind can keep its old one alive.
    (work / kind.name).mkdir(parents=True, exist_ok=True)
    run = pathlib.Path(tempfile.mkdtemp(prefix=f"{corpus_name}-", dir=work / kind.name))
    repo, home = run / "repo", run / "home"
    shutil.copytree(corpus, repo, symlinks=True)
    home.mkdir()
    # Serena fetches language servers on first use; reuse ones already on disk, since the
    # benchmark has no network.
    cached = pathlib.Path(os.path.expanduser("~/.serena/language_servers"))
    if kind is Serena and cached.is_dir():
        shutil.copytree(cached, home / ".serena/language_servers", symlinks=True)
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "TMPDIR": os.environ.get("TMPDIR", "/tmp"),
           "CODEGRAPH_TELEMETRY": "0", "DO_NOT_TRACK": "1",
           # A language server that drives cargo needs the toolchain, which the new HOME hides.
           **{k: os.environ[k] for k in ("RUSTUP_HOME", "CARGO_HOME", "CARGO_NET_OFFLINE", "UV_CACHE_DIR", "UV_OFFLINE", "UV_PYTHON_INSTALL_DIR") if k in os.environ}}
    env.update(getattr(kind, "env", {}))
    tool = kind(tools_dir, repo, home)
    result = {"tool": tool.name, "corpus": corpus_name}

    with PeakMemory(str(run)) as memory:
        if tool.index():
            for label in ("cold_index_ms", "warm_index_ms"):
                started = time.perf_counter()
                # A question from an index command gets its default, never a wait for a person.
                done = subprocess.run(sandbox + tool.index(), cwd=repo, env=env, capture_output=True, timeout=1800,
                                      input=b"\n" * 100)
                result[label] = round((time.perf_counter() - started) * 1000)
                if done.returncode != 0:
                    result["index_error"] = (done.stderr or done.stdout).decode(errors="replace")[-400:]
        started = time.perf_counter()
        server = Mcp(sandbox + tool.serve(), repo, env)
        try:
            tool.prepare(server)
            if not tool.index():
                result["cold_index_ms"] = round((time.perf_counter() - started) * 1000)
            listed = server.request("tools/list", {})["tools"]
            result.update(init_ms=round(server.init_ms, 1), tools=len(listed), schema_tokens=len(json.dumps(listed)) // 4)
            ask(server, tool.find(symbols[0]))
            samples, answers = {}, []
            scores = {name: [] for name in ("find", "source", "recall", "precision", "recall_leads", "precision_leads", "text")}
            for symbol in symbols:
                # A tool with one broad question is asked it once: repeated in a session, it may
                # answer "already shown".
                asked = {}
                for question in ("find", "callers", "source"):
                    calls = getattr(tool, question)(symbol)
                    if repr(calls) not in asked:
                        asked[repr(calls)] = ask(server, calls)
                    answer, elapsed, failed = asked[repr(calls)]
                    answers.append(answer)
                    samples.setdefault(question, []).append((elapsed, len(answer.encode()) / 4))
                    result.setdefault("examples", {}).setdefault(question, answer[:1500])
                    if question == "find":
                        scores["find"].append(not failed and bool(mentioned(answer, [symbol["path"]])))
                    elif question == "source":
                        flat = re.sub(r"[ \t]+", " ", re.sub(r"(?m)^\s*\d+\s*(\||→|:|\t)\s?", "", answer.replace("\\n", "\n")))
                        scores["source"].append(not failed and all(re.sub(r"[ \t]+", " ", p) in flat for p in symbol["probe"]))
                    else:
                        readable = "" if failed else tool.readable(answer)
                        truth = set(symbol["callers"])
                        for suffix, text in (("", without_leads(readable)), ("_leads", readable)):
                            named = mentioned(text, files)
                            # Naming the defining file is not a claim that it calls, unless it does.
                            claimed = named - ({symbol["path"]} - truth)
                            scores["recall" + suffix].append(len(named & truth) / len(truth))
                            if claimed:
                                scores["precision" + suffix].append(len(claimed & truth) / len(claimed))
            for word, rel in words:
                calls = tool.text(word)
                if calls is None:
                    break
                answer, elapsed, failed = ask(server, calls)
                samples.setdefault("text", []).append((elapsed, len(answer.encode()) / 4))
                scores["text"].append(not failed and rel in answer)
            for question, values in samples.items():
                result[f"{question}_ms"] = round(statistics.median(v[0] for v in values), 2)
                result[f"{question}_tokens"] = round(statistics.median(v[1] for v in values))
            for name, values in scores.items():
                result[f"{name}_score"] = round(100 * sum(values) / len(values), 1) if values else None
        finally:
            # A fast server can answer everything between two samples; it is still resident here.
            memory.sample()
            server.close()
    result["raw"] = {"scores": scores, "samples": samples}
    result["peak_memory_mb"] = round(memory.peak / 1024) or None
    result["index_disk_mb"] = size_mb(
        [home / d[2:] if d.startswith("~/") else repo / d for d in tool.index_dirs]
    )
    # Daemons outlive their client; stop the ones this run started.
    for line in subprocess.run(["ps", "axwwo", "pid=,command="], capture_output=True, text=True).stdout.splitlines():
        pid, command = line.strip().split(None, 1)
        if str(run) in command and "compare.py" not in command:
            try:
                os.kill(int(pid), 9)
            except OSError:
                pass
    return settle(result, answers)


def machine():
    if platform.system() == "Darwin":
        system = f"macOS {platform.mac_ver()[0]}"
    else:
        system = platform.freedesktop_os_release()["PRETTY_NAME"]
    return f"{platform.machine()} {system}, {os.cpu_count()} cores"


def median_of(results):
    """The first run's answers, with each timing and the peak memory taken as the median."""
    merged = dict(results[0], timed_runs=len(results))
    for key in merged:
        if key.endswith("_ms") or key == "peak_memory_mb":
            values = [r[key] for r in results if r.get(key) is not None]
            merged[key] = statistics.median(values) if values else None
    return merged


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--tools-dir", type=pathlib.Path, required=True)
    parser.add_argument("--work", type=pathlib.Path, required=True)
    parser.add_argument("--corpus", action="append", required=True, help="name=path:ext[,ext]")
    parser.add_argument("--sandbox", type=pathlib.Path, help="sandbox-exec profile for every tool process")
    parser.add_argument("--only", help="comma-separated tool names")
    parser.add_argument("--runs", type=int, default=1, help="repeat each tool and report median timings")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--shard", help="K/N: ask every Nth function from the Kth, for bench/ci/merge.py to join")
    parser.add_argument("--out", type=pathlib.Path, required=True)
    args = parser.parse_args()
    examples = {}
    sandbox = ["sandbox-exec", "-f", str(args.sandbox)] if args.sandbox else []
    tools_dir, work = args.tools_dir.resolve(), args.work.resolve()

    report = {"machine": machine(),
              "symbols_per_corpus": SYMBOLS_PER_CORPUS, "seed": args.seed, "versions": {}, "corpora": {}, "runs": []}
    for spec in args.corpus:
        name, rest = spec.split("=", 1)
        path, extensions = rest.rsplit(":", 1)
        path = pathlib.Path(path).resolve()
        key = answer_key(path, set(extensions.split(",")), args.seed)
        if args.shard:
            part, parts = map(int, args.shard.split("/"))
            key = (key[0][part::parts], key[1] if part == 0 else [], key[2])
            report["shard"] = args.shard
        report["corpora"][name] = {"files": len(key[2]), "symbols": len(key[0]), "text_queries": len(key[1])}
        for kind in TOOLS:
            if args.only and kind.name not in args.only.split(","):
                continue
            probe = kind(tools_dir, path, work)
            version = subprocess.run(probe.version(), capture_output=True, text=True, env={**os.environ, "HOME": str(work)})
            report["versions"][kind.name] = (version.stdout or version.stderr).strip().split("\n")[0]
            try:
                repeats = [run_tool(kind, tools_dir, work, sandbox, name, path, key) for _ in range(args.runs)]
                result = median_of(repeats)
            except Exception as error:  # a tool that cannot run is a result, not a crash
                result = {"tool": kind.name, "corpus": name, "failed": f"{type(error).__name__}: {error}"}
            # Raw answers hold local paths, so they stay out of the publishable report.
            examples[f"{kind.name}/{name}"] = result.pop("examples", {})
            args.out.with_suffix(".examples.json").write_text(json.dumps(examples, indent=1))
            if not args.shard:
                result.pop("raw", None)
            report["runs"].append(result)
            args.out.write_text(json.dumps(report, indent=1))
            print(json.dumps(result), flush=True)


if __name__ == "__main__":
    main()
