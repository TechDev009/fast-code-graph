#!/usr/bin/env python3
"""The head-to-head in compare.py, on one repository per popular language.

compare.py's answer key reads Rust, Python and TypeScript. Here universal-ctags, which none of
the tools under test uses as its judge, says where functions are defined, in any of the languages.
Swift, Scala and Lua are read by pattern instead.

    languages.py <compare.py arguments>      run the comparison
    languages.py key <corpus> <extensions>   print what would be asked, and fail if too little
    languages.py report <results.json>...    write the Markdown report to stdout
"""
import json
import pathlib
import random
import re
import subprocess
import sys

import compare

MIN_SYMBOLS = 10
FUNCTION_KINDS = {"function", "method", "func", "subroutine", "generator", "singletonMethod"}
C_STYLE = r'//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\\n])*"|\'(?:\\.|[^\'\\\n])*\''
TRIPLE_QUOTED = r'""".*?"""|//[^\n]*|/\*.*?\*/|"(?:\\.|[^"\\\n])*"|\'(?:\\.|[^\'\\\n])\''
# ctags has no dependable parser for these: Swift, Scala and Blood lack one, Lua's keeps `M.` in the name.
BY_PATTERN = {
    "swift": [r"\bfunc\s+([A-Za-z_]\w*)"],
    "scala": [r"\bdef\s+([A-Za-z_]\w*)"],
    "blood": [r"\bfn\s+(?:[A-Za-z_]\w*\.)*([A-Za-z_]\w*)"],
    "lua": [r"\bfunction\s+(?:[\w.]+[.:])?([A-Za-z_]\w*)\s*\(", r"([A-Za-z_]\w*)\s*=\s*function\b"],
}
# Comments and strings, blanked before looking for calls. Other files go to compare.code_only.
NOT_CODE = {
    "c": C_STYLE, "h": C_STYLE, "cc": C_STYLE, "cpp": C_STYLE,
    "java": r'""".*?"""|' + C_STYLE,
    "blood": C_STYLE,
    "cs": r'@"(?:""|[^"])*"|' + C_STYLE,
    "go": r"`[^`]*`|" + C_STYLE,
    "php": r"#(?!\[)[^\n]*|" + C_STYLE,
    "kt": TRIPLE_QUOTED, "scala": TRIPLE_QUOTED, "swift": TRIPLE_QUOTED,
    # A string with `#{..}` runs what is inside, so it stays.
    "rb": r"""^=begin.*?^=end|"(?:\\.|#(?!\{)|[^"\\\n#])*"|'(?:\\.|[^'\\\n])*'|#(?!\{)[^\n]*""",
    "lua": r"""--\[(=*)\[.*?\]\1\]|--[^\n]*|\[(=*)\[.*?\]\2\]|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'""",
    # A shell's double quotes can run `$(..)`, so they stay.
    "sh": r"(?:^|(?<=\s))#[^\n]*|'[^']*'",
}


def code_lines(rel, source):
    pattern = NOT_CODE.get(rel.rsplit(".", 1)[-1])
    if pattern is None:
        return compare.code_only(rel, source)
    return re.sub(pattern, lambda m: compare.blank(m.group()), source, flags=re.S | re.M if not rel.endswith(".sh") else re.M).split("\n")


def call_pattern(rel, name):
    if rel.endswith(".sh"):
        # A shell calls by naming a command: `name arg`, with no parentheses.
        return re.compile(rf"(?:^|[;&|({{`]|\$\(|\b(?:if|then|else|elif|do|while|until)\s|!\s)\s*{name}(?=\s|$|[;)&|<>`])")
    called = rf"(?<![\w$]){name}\s*(?:::)?(?:<[^()\n]*>)?\("
    if rel.endswith(".rb"):
        # Ruby leaves parentheses out: `x.name`, `name :a`, `name do`, `name { .. }`.
        called += (rf"|(?<=\.){name}(?![\w?!:(])(?![ \t]*=(?!=))"
                   rf"|(?<![\w:@$.])(?<!def ){name}(?=[ \t]+(?:[:'\"@\[&*\w]|do\b)|[ \t]*\{{)")
    return re.compile(called)


def tags(corpus, files):
    """(name, file, line, kind, language) for every definition and prototype ctags finds."""
    matched = [rel for rel in files if rel.rsplit(".", 1)[-1] in BY_PATTERN]
    for rel in matched:
        patterns = BY_PATTERN[rel.rsplit(".", 1)[-1]]
        for number, line in enumerate(code_lines(rel, (corpus / rel).read_text(errors="replace")), 1):
            for name in {name for pattern in patterns for name in re.findall(pattern, line)}:
                yield name, rel, number, "function", ""
    parsed = [rel for rel in files if rel not in set(matched)]
    if not parsed:
        return
    command = ["ctags", "-f", "-", "--sort=no", "--excmd=number", "--fields=+nKl",
               "--kinds-C=+p", "--kinds-C++=+p", "-L", "-"]
    listing = subprocess.run(command, cwd=corpus, input="\n".join(parsed), capture_output=True, text=True,
                             errors="replace", check=True).stdout
    for row in listing.splitlines():
        parts = row.split("\t")
        if len(parts) < 4 or row.startswith("!_"):
            continue
        fields = dict(p.split(":", 1) for p in parts[4:] if ":" in p)
        if "line" in fields:
            yield parts[0], parts[1], int(fields["line"]), parts[3], fields.get("language", "")


def is_function(kind, language):
    # ctags calls a Python method a "member", which elsewhere is a field.
    return kind in FUNCTION_KINDS or (language == "Python" and kind == "member")


def answer_key(corpus, extensions, seed):
    """As compare.answer_key: functions defined once, and the other files that call them."""
    files = list(compare.source_files(corpus, extensions))
    lines = {rel: (corpus / rel).read_text(errors="replace").split("\n") for rel in files}
    code = {rel: code_lines(rel, "\n".join(content)) for rel, content in lines.items()}
    definitions, declared = {}, {}
    for name, rel, number, kind, language in tags(corpus, files):
        declared.setdefault(name, set()).add((rel, number))
        if kind == "prototype":
            continue
        definitions.setdefault(name, []).append((rel, number, is_function(kind, language)))

    candidates = sorted(
        name for name, found in definitions.items()
        if len(found) == 1 and found[0][2] and len(name) >= 8 and re.fullmatch(r"[A-Za-z_]\w*", name)
    )
    random.Random(seed).shuffle(candidates)
    chosen = []
    for name in candidates:
        rel, number, _ = definitions[name][0]
        callers = []
        for other, content in code.items():
            if not any(name in line for line in content):
                continue
            call = call_pattern(other, name)
            if any(call.search(line) and (other, n) not in declared[name] for n, line in enumerate(content, 1)):
                callers.append(other)
        if not any(other != rel for other in callers):
            continue
        body = [l.strip() for l in lines[rel][number - 1 : number + 12]]
        probe = [body[0], next((l for l in body[1:] if len(l) > 12 and not l.startswith(compare.COMMENT)), body[0])]
        chosen.append({"name": name, "path": rel, "line": number, "probe": probe, "callers": sorted(callers)})
        if len(chosen) == compare.SYMBOLS_PER_CORPUS:
            break
    # With no source files, compare's key is just its text queries.
    words = compare_key(corpus, set(), seed)[1]
    return chosen, words, files


compare_key = compare.answer_key

TOOLS = ["fcg", "fcg-explore", "codegraph", "codegraph-tools", "codebase-memory-mcp", "narsil-mcp", "code-review-graph"]
MEASURES = [
    ("recall_score", "Callers found (%)"),
    ("precision_score", "Callers that are real (%)"),
    ("recall_leads_score", "Callers found, counting leads (%)"),
    ("precision_leads_score", "Real, counting leads (%)"),
    ("source_score", "Right source returned (%)"),
    ("cold_index_ms", "Time to index (s)"),
    ("callers_tokens", "Tokens per caller answer"),
]


def cell(value, key):
    if value is None:
        return "n/a"
    return f"{value / 1000:.2f}" if key == "cold_index_ms" else f"{value:.0f}"


def report(paths):
    reports = [json.loads(pathlib.Path(p).read_text()) for p in paths]
    corpora = {name: info for r in reports for name, info in r["corpora"].items()}
    runs = {(row["tool"], row["corpus"]): row for r in reports for row in r["runs"]}
    names = sorted(corpora)
    out = ["# Ten languages", "",
           "One widely used repository for each of ten popular languages. These were chosen by hand, "
           "not drawn at random, and each language runs on its own runner.", "",
           "| Repository | Source files | Functions asked |", "| :--- | ---: | ---: |"]
    out += [f"| {n} | {corpora[n]['files']} | {corpora[n]['symbols']} |" for n in names]
    for key, title in MEASURES:
        out += ["", f"## {title}", "", "| Repository | " + " | ".join(TOOLS) + " |",
                "| :--- |" + " ---: |" * len(TOOLS)]
        for n in names:
            out.append(f"| {n} | " + " | ".join(cell(runs.get((t, n), {}).get(key), key) for t in TOOLS) + " |")
    out += ["", "## Reading this", "",
            "- The answer key is universal-ctags for definitions and a text search for calls, not a compiler.",
            "- `n/a` means the tool gave no result there, often because its language server could not run offline.",
            f"- {reports[0]['machine']}."]
    return "\n".join(out) + "\n"


def main():
    if sys.argv[1:2] == ["report"]:
        print(report(sys.argv[2:]), end="")
    elif sys.argv[1:2] == ["key"]:
        chosen, words, files = answer_key(pathlib.Path(sys.argv[2]).resolve(), set(sys.argv[3].split(",")), 1)
        print(f"{len(files)} source files, {len(chosen)} functions, {len(words)} text queries")
        for symbol in chosen[:5]:
            print(f"  {symbol['name']} {symbol['path']}:{symbol['line']} <- {symbol['callers'][:3]}")
        if len(chosen) < MIN_SYMBOLS:
            sys.exit("too few functions to be worth measuring")
    else:
        compare.answer_key = answer_key
        compare.main()


if __name__ == "__main__":
    main()
