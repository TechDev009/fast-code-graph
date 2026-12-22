#!/usr/bin/env python3
"""Scores fcg's TypeScript call edges against typescript-language-server.

Precision: a random sample of fcg edges per confidence tier, checked with go-to-definition.
Recall: a random sample of functions, whose call sites come from find-references. Sites are
grouped by the symbol containing them, because fcg reports callers: it keeps one edge per caller
and target. tsserver only searches loaded projects, so recall is against what it could see.

    cargo build --release -p fcg-core --example dump_call_graph
    python3 bench/call_graph_accuracy.py <typescript-repo>
"""

import argparse
import collections
import json
import pathlib
import queue
import random
import re
import subprocess
import threading
import time

ROOT = pathlib.Path(__file__).resolve().parent.parent
TIERS = {0: "exact", 1: "resolved", 2: "heuristic"}
SOURCE = (".ts", ".tsx")
IDENTIFIER = re.compile(r"^[A-Za-z_$][\w$]*$")


class LanguageServer:
    def __init__(self, repo):
        self.repo = repo
        self.proc = subprocess.Popen(
            ["typescript-language-server", "--stdio"],
            cwd=repo,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        self.inbox = queue.Queue()
        threading.Thread(target=self._read, daemon=True).start()
        self.next_id = 0
        self.timeouts = 0
        self.opened = {}
        self.request(
            "initialize",
            {
                "processId": None,
                "rootUri": repo.as_uri(),
                "capabilities": {"window": {"workDoneProgress": True}},
                # A monorepo loads many projects, past tsserver's default heap.
                "initializationOptions": {"maxTsServerMemory": 8192},
            },
        )
        self.notify("initialized", {})

    def _read(self):
        out = self.proc.stdout
        while True:
            length = 0
            while (line := out.readline()) not in (b"\r\n", b""):
                if line.lower().startswith(b"content-length:"):
                    length = int(line.split(b":")[1])
            if not length:
                return
            self.inbox.put(json.loads(out.read(length)))

    def _send(self, message):
        body = json.dumps({"jsonrpc": "2.0", **message}).encode()
        self.proc.stdin.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
        self.proc.stdin.flush()

    def _next(self, timeout):
        message = self.inbox.get(timeout=timeout)
        if "method" in message and "id" in message:
            count = len(message.get("params", {}).get("items", []))
            self._send({"id": message["id"], "result": [None] * count if count else None})
        return message

    def notify(self, method, params):
        self._send({"method": method, "params": params})

    def request(self, method, params, timeout=20):
        """None when the server gives no answer in time."""
        self.next_id += 1
        self._send({"id": self.next_id, "method": method, "params": params})
        deadline = time.monotonic() + timeout
        try:
            while True:
                message = self._next(max(deadline - time.monotonic(), 0.01))
                if message.get("id") == self.next_id and "method" not in message:
                    return message.get("result")
        except queue.Empty:
            self.timeouts += 1
            return None

    def lines(self, rel):
        """Opens the file on first use; a newly loaded project is waited for."""
        if rel not in self.opened:
            path = self.repo / rel
            text = path.read_text(errors="replace")
            self.opened[rel] = text.split("\n")
            language = "typescriptreact" if rel.endswith("x") else "typescript"
            self.notify(
                "textDocument/didOpen",
                {"textDocument": {"uri": path.as_uri(), "languageId": language, "version": 1, "text": text}},
            )
            self._drain_progress()
        return self.opened[rel]

    def _drain_progress(self):
        active, timeout = set(), 1.5
        while True:
            try:
                message = self._next(timeout)
            except queue.Empty:
                return
            if message.get("method") != "$/progress":
                continue
            params = message["params"]
            kind = params["value"].get("kind")
            if kind == "begin":
                active.add(params["token"])
                timeout = 120
            elif kind == "end":
                active.discard(params["token"])
                timeout = 120 if active else 0.3

    def locations(self, method, rel, line, column, **extra):
        """(repo-relative path, 1-based line, column, end column) for each answer."""
        result = self.request(
            method,
            {
                "textDocument": {"uri": (self.repo / rel).as_uri()},
                "position": {"line": line - 1, "character": column},
                **extra,
            },
        )
        found = []
        for item in result if isinstance(result, list) else [result] if result else []:
            uri = item.get("uri") or item["targetUri"]
            span = item.get("range") or item["targetSelectionRange"]
            path = pathlib.Path.from_uri(uri) if hasattr(pathlib.Path, "from_uri") else from_uri(uri)
            if path.is_relative_to(self.repo):
                target = path.relative_to(self.repo).as_posix()
                found.append(
                    (target, span["start"]["line"] + 1, span["start"]["character"], span["end"]["character"])
                )
        return found


def from_uri(uri):
    from urllib.parse import unquote, urlparse

    return pathlib.Path(unquote(urlparse(uri).path))


def own_source(rel):
    return rel.endswith(SOURCE) and not rel.endswith(".d.ts") and not {"node_modules", "dist"} & set(rel.split("/"))


def builtin(rel):
    """A declaration that ships with the language or runtime: no edge into the repository is right."""
    return "typescript/lib/lib." in rel or "node_modules/@types/" in rel or "bun-types/" in rel


def utf16(text, index):
    return len(text[:index].encode("utf-16-le")) // 2


def declares(lines, number, start, end):
    """Whether `name(` at this position introduces a function instead of calling one."""
    if lines[number][:start].rstrip().endswith("function"):
        return True
    rest = "\n".join([lines[number][end:], *lines[number + 1 : number + 40]])
    opening = rest.find("(")
    depth = 0
    for index in range(opening, len(rest)):
        depth += {"(": 1, ")": -1}.get(rest[index], 0)
        if depth == 0:
            after = rest[index + 1 :].lstrip()
            annotated = after.startswith(":") and "?" not in lines[number][:start]
            return after.startswith("{") or annotated
    return False


def call_columns(lines, line, name):
    """Columns where `name` is called, constructed or used as a JSX element (`line` is 1-based)."""
    text = lines[line - 1]
    columns = []
    for m in re.finditer(rf"(?<![\w$]){re.escape(name)}(?![\w$])", text):
        jsx = text[: m.start()].endswith("<")
        called = re.match(r"\s*(<[^()]*>)?\s*(\?\.)?\(", text[m.end() :])
        if jsx or (called and not declares(lines, line - 1, m.start(), m.end())):
            columns.append(utf16(text, m.start()))
    return columns


def check_edge(server, caller, target, line):
    """True, False, or None when tsserver cannot say."""
    if not own_source(caller["path"]):
        return None
    lines = server.lines(caller["path"])
    columns = call_columns(lines, line, target["name"]) if line <= len(lines) else []
    if not columns:
        return None

    def hits(found):
        return any(p == target["path"] and target["start"] <= n <= target["end"] for p, n, *_ in found)

    answers = []
    for column in columns:
        found = server.locations("textDocument/definition", caller["path"], line, column)
        if hits(found):
            return True
        # An interface or abstract method is right if the target implements it.
        if hits(server.locations("textDocument/implementation", caller["path"], line, column)):
            return True
        answers += [f for f in found if own_source(f[0]) or builtin(f[0])]
    return False if answers else None


def expected_calls(server, symbol):
    """{(path, line): form} for every call tsserver knows of, or None if it cannot be asked."""
    lines = server.lines(symbol["path"])
    for number in range(symbol["start"], min(symbol["end"], symbol["start"] + 5, len(lines)) + 1):
        match = re.search(rf"(?<![\w$]){re.escape(symbol['name'])}(?![\w$])", lines[number - 1])
        if match:
            break
    else:
        return None
    found = server.locations(
        "textDocument/references",
        symbol["path"],
        number,
        utf16(lines[number - 1], match.start()),
        context={"includeDeclaration": False},
    )
    calls = {}
    for path, line, column, end in found:
        if not own_source(path):
            continue
        source = server.lines(path)
        text = source[line - 1]
        if column in call_columns(source, line, text[column:end]):
            before = text[:column]
            calls[(path, line)] = "jsx" if before.endswith("<") else "member" if before.endswith(".") else "bare"
    return calls


def load_graph(dumper, repo):
    dump = subprocess.run([dumper, str(repo)], check=True, capture_output=True, text=True).stdout
    symbols, edges = {}, []
    for row in dump.splitlines():
        fields = row.split("\t")
        if fields[0] == "S" and len(fields) == 7:
            symbols[fields[1]] = {
                "path": fields[2],
                "name": fields[3],
                "kind": fields[4],
                "start": int(fields[5]),
                "end": int(fields[6]),
            }
        elif fields[0] == "E":
            edges.append((fields[1], fields[2], int(fields[3]), int(fields[4])))
    return symbols, edges


def ratio(part, whole):
    return f"{100 * part / whole:5.1f}%  ({part}/{whole})" if whole else "    -"


def candidates(symbols):
    return {
        key: s
        for key, s in symbols.items()
        # A constructor is called as `new Class()`, which fcg records against the class.
        if s["kind"] in ("fn", "method") and s["name"] != "constructor"
        and own_source(s["path"]) and IDENTIFIER.match(s["name"])
    }


def identity(symbol):
    return symbol["path"], symbol["start"], symbol["name"]


def enclosing(spans, path, line):
    """The innermost symbol around a line; the file's own symbol when nothing else holds it."""
    around = [s for s in spans[path] if s["start"] <= line <= s["end"]]
    best = min(around, key=lambda s: (s["end"] - s["start"], s["kind"] == "file"), default=None)
    return identity(best) if best else (path, 1, path)


def precision(server, graph, sample, seed):
    symbols, edges, functions = graph
    wrong = []
    for tier, label in TIERS.items():
        pool = [e for e in edges if e[3] == tier and e[1] in functions and e[0] in symbols]
        verdicts = collections.Counter()
        for caller, target, line, _ in random.Random(seed).sample(pool, min(sample, len(pool))):
            verdict = check_edge(server, symbols[caller], functions[target], line)
            verdicts[verdict] += 1
            if verdict is False:
                wrong.append(f"{label}: {symbols[caller]['path']}:{line} -> {functions[target]['path']}#{functions[target]['name']}")
        judged = verdicts[True] + verdicts[False]
        print(f"  {label:<10}{ratio(verdicts[True], judged)}  unjudged={verdicts[None]} of pool={len(pool)}", flush=True)
    return wrong


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("repo", type=lambda p: pathlib.Path(p).resolve())
    parser.add_argument("--dumper", action="append", help="repeat to compare builds of fcg")
    parser.add_argument("--edges", type=int, default=120, help="edges sampled per tier")
    parser.add_argument("--functions", type=int, default=120)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--examples", type=int, default=0, help="print this many wrong and missed calls")
    args = parser.parse_args()

    dumpers = args.dumper or [ROOT / "target/release/examples/dump_call_graph"]
    graphs = []
    for dumper in dumpers:
        symbols, edges = load_graph(dumper, args.repo)
        graphs.append((symbols, edges, candidates(symbols)))
        print(f"{dumper}: functions={len(graphs[-1][2])} call_edges={len(edges)}", flush=True)

    server = LanguageServer(args.repo)
    wrong, missed = [], [[] for _ in graphs]
    for dumper, graph in zip(dumpers, graphs):
        print(f"precision of {dumper} (edge confirmed by go-to-definition)")
        wrong = precision(server, graph, args.edges, args.seed)

    incoming = []
    for symbols, edges, _ in graphs:
        callers = collections.defaultdict(set)
        for caller, target, _, _ in edges:
            if caller in symbols and target in symbols:
                callers[identity(symbols[target])].add(identity(symbols[caller]))
        incoming.append(callers)
    spans = collections.defaultdict(list)
    for s in graphs[-1][0].values():
        if s["kind"] not in ("heading", "key"):
            spans[s["path"]].append(s)
    # One sample and one set of references, scored against every build.
    functions = sorted(graphs[0][2].values(), key=identity)
    totals, found = collections.Counter(), [collections.Counter() for _ in graphs]
    for symbol in random.Random(args.seed).sample(functions, min(args.functions, len(functions))):
        callers = {}
        for (path, line), form in sorted((expected_calls(server, symbol) or {}).items()):
            caller = enclosing(spans, path, line)
            if caller != identity(symbol):
                callers.setdefault(caller, (form, line))
        for caller, (form, line) in callers.items():
            totals[form] += 1
            for index, known in enumerate(incoming):
                if caller in known[identity(symbol)]:
                    found[index][form] += 1
                else:
                    missed[index].append(f"{form}: {caller[0]}:{line} -> {symbol['path']}#{symbol['name']}")
    for dumper, hits in zip(dumpers, found):
        print(f"recall of {dumper} (caller found by find-references that fcg has)")
        for form in sorted(totals):
            print(f"  {form:<10}{ratio(hits[form], totals[form])}")
        print(f"  {'all':<10}{ratio(sum(hits.values()), sum(totals.values()))}")

    # Examples come from the last build.
    for title, rows in (("wrong", wrong), ("missed", missed[-1])):
        for row in random.Random(args.seed).sample(rows, min(args.examples, len(rows))):
            print(f"{title} {row}")
    print(f"unanswered requests={server.timeouts}")
    server.proc.kill()


if __name__ == "__main__":
    main()
