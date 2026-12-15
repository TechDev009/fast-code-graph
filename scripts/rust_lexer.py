"""
Zero-dependency Rust lexer and `#[cfg(test)]` / `#[test]` scope classifier.

Shared by `scripts/check_rust_anti_slop.py` and `scripts/check_rust_clones.py`.
Handles:
  - line comments (`//`, `///`, `//!`) and arbitrarily nested block comments
  - normal, byte, and C strings (`"..."`, `b"..."`, `c"..."`)
  - raw strings with arbitrary `#` counts (`r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`)
  - char/byte-char literals vs. lifetimes (`'a`, `'static`, `'_'`, `b'x'`, `'\\u{1F600}'`)
  - raw identifiers (`r#type`, `r#match`)
  - multi-character Rust operators (`::`, `->`, `=>`, `..=`, etc.)
  - `#[cfg(test)]`, `#![cfg(test)]`, and `#[test]` / `#[*::test]` item ranges
"""

from __future__ import annotations

from dataclasses import dataclass

THREE_CHAR_OPS = frozenset({"..=", "<<=", ">>="})
TWO_CHAR_OPS = frozenset(
    {
        "::",
        "->",
        "=>",
        "..",
        "==",
        "!=",
        "<=",
        ">=",
        "&&",
        "||",
        "<<",
        ">>",
        "+=",
        "-=",
        "*=",
        "/=",
        "%=",
        "&=",
        "|=",
        "^=",
    }
)


@dataclass(frozen=True, slots=True)
class RustToken:
    kind: str  # ident | number | string | char | lifetime | punct | comment
    text: str
    line: int
    col: int
    start: int
    end: int
    in_test: bool = False


def _is_ident_start(ch: str) -> bool:
    code = ord(ch)
    return (65 <= code <= 90) or (97 <= code <= 122) or code == 95 or code >= 128


def _is_ident_continue(ch: str) -> bool:
    code = ord(ch)
    return _is_ident_start(ch) or (48 <= code <= 57)


def _is_digit(ch: str) -> bool:
    code = ord(ch)
    return 48 <= code <= 57


def _match_raw_string(src: str, pos: int) -> int:
    n = len(src)
    i = pos
    c0 = src[i]
    if c0 in ("b", "c"):
        if i + 1 >= n or src[i + 1] != "r":
            return -1
        i += 2
    elif c0 == "r":
        i += 1
    else:
        return -1

    hashes = 0
    while i < n and src[i] == "#":
        hashes += 1
        i += 1
    if i >= n or src[i] != '"':
        return -1
    i += 1

    while i < n:
        if src[i] == '"':
            if hashes == 0:
                return i + 1
            if i + 1 + hashes <= n and src[i + 1 : i + 1 + hashes] == "#" * hashes:
                return i + 1 + hashes
        i += 1
    return n


def _scan_quoted_string(src: str, quote_pos: int) -> int:
    n = len(src)
    i = quote_pos + 1
    while i < n:
        ch = src[i]
        if ch == "\\":
            i += 2
            continue
        if ch == '"':
            return i + 1
        i += 1
    return n


def _match_char_literal(src: str, quote_pos: int) -> int:
    n = len(src)
    nxt = quote_pos + 1
    if nxt >= n:
        return -1
    ch = src[nxt]
    if ch in ("\n", "\r"):
        return -1
    if ch == "\\":
        i = nxt + 2
        while i < n and i - quote_pos <= 16:
            cur = src[i]
            if cur == "'":
                return i + 1
            if cur in ("\n", "\r"):
                return -1
            i += 1
        return -1
    if nxt + 1 < n and src[nxt + 1] == "'":
        return nxt + 2
    return -1


def tokenize_rust(src: str) -> list[RustToken]:
    """Tokenize Rust source into tokens with 1-based line and column."""
    tokens: list[RustToken] = []
    n = len(src)
    i = 0
    line = 1
    line_start = 0

    def advance_lines(start: int, end: int) -> None:
        nonlocal line, line_start
        nl_count = src.count("\n", start, end)
        if nl_count:
            line += nl_count
            line_start = src.rfind("\n", start, end) + 1

    while i < n:
        ch = src[i]

        if ch in (" ", "\t", "\r", "\n"):
            if ch == "\n":
                line += 1
                line_start = i + 1
            i += 1
            continue

        start_line = line
        start_col = i - line_start + 1

        if ch == "/" and i + 1 < n:
            nxt = src[i + 1]
            if nxt == "/":
                end = src.find("\n", i + 2)
                if end == -1:
                    end = n
                tokens.append(RustToken("comment", src[i:end], start_line, start_col, i, end))
                i = end
                continue
            if nxt == "*":
                depth = 1
                end = i + 2
                while end < n and depth > 0:
                    if src[end : end + 2] == "/*":
                        depth += 1
                        end += 2
                    elif src[end : end + 2] == "*/":
                        depth -= 1
                        end += 2
                    else:
                        end += 1
                advance_lines(i, end)
                tokens.append(RustToken("comment", src[i:end], start_line, start_col, i, end))
                i = end
                continue

        if ch in ("r", "b", "c"):
            raw_end = _match_raw_string(src, i)
            if raw_end != -1:
                advance_lines(i, raw_end)
                tokens.append(RustToken("string", src[i:raw_end], start_line, start_col, i, raw_end))
                i = raw_end
                continue

        if ch in ("b", "c") and i + 1 < n and src[i + 1] == '"':
            end = _scan_quoted_string(src, i + 1)
            advance_lines(i, end)
            tokens.append(RustToken("string", src[i:end], start_line, start_col, i, end))
            i = end
            continue

        if ch == "b" and i + 1 < n and src[i + 1] == "'":
            end = _match_char_literal(src, i + 1)
            if end != -1:
                tokens.append(RustToken("char", src[i:end], start_line, start_col, i, end))
                i = end
                continue

        if ch == '"':
            end = _scan_quoted_string(src, i)
            advance_lines(i, end)
            tokens.append(RustToken("string", src[i:end], start_line, start_col, i, end))
            i = end
            continue

        if ch == "'":
            char_end = _match_char_literal(src, i)
            if char_end != -1:
                tokens.append(RustToken("char", src[i:char_end], start_line, start_col, i, char_end))
                i = char_end
                continue
            if i + 1 < n and _is_ident_start(src[i + 1]):
                end = i + 2
                while end < n and _is_ident_continue(src[end]):
                    end += 1
                tokens.append(RustToken("lifetime", src[i:end], start_line, start_col, i, end))
                i = end
                continue

        if ch == "r" and i + 2 < n and src[i + 1] == "#" and _is_ident_start(src[i + 2]):
            end = i + 3
            while end < n and _is_ident_continue(src[end]):
                end += 1
            tokens.append(RustToken("ident", src[i:end], start_line, start_col, i, end))
            i = end
            continue

        if _is_ident_start(ch):
            end = i + 1
            while end < n and _is_ident_continue(src[end]):
                end += 1
            tokens.append(RustToken("ident", src[i:end], start_line, start_col, i, end))
            i = end
            continue

        if _is_digit(ch):
            end = i + 1
            while end < n:
                c = src[end]
                if _is_ident_continue(c):
                    end += 1
                    continue
                if c == "." and end + 1 < n and src[end + 1] != "." and _is_digit(src[end + 1]):
                    end += 1
                    continue
                if c in ("+", "-") and end > i and src[end - 1] in ("e", "E"):
                    end += 1
                    continue
                break
            tokens.append(RustToken("number", src[i:end], start_line, start_col, i, end))
            i = end
            continue

        if i + 2 < n and src[i : i + 3] in THREE_CHAR_OPS:
            tokens.append(RustToken("punct", src[i : i + 3], start_line, start_col, i, i + 3))
            i += 3
            continue

        if i + 1 < n and src[i : i + 2] in TWO_CHAR_OPS:
            tokens.append(RustToken("punct", src[i : i + 2], start_line, start_col, i, i + 2))
            i += 2
            continue

        tokens.append(RustToken("punct", src[i], start_line, start_col, i, i + 1))
        i += 1

    return tokens


def find_matching_close(tokens: list[RustToken], open_idx: int, open_ch: str, close_ch: str) -> int:
    """Find the matching closing punctuation token index, or the last token index."""
    depth = 0
    for i in range(open_idx, len(tokens)):
        t = tokens[i]
        if t.kind != "punct":
            continue
        if t.text == open_ch:
            depth += 1
        elif t.text == close_ch:
            depth -= 1
            if depth == 0:
                return i
    return len(tokens) - 1


def _is_test_attribute_body(body: list[RustToken]) -> bool:
    if not body or body[0].kind != "ident":
        return False
    first = body[0]
    if len(body) == 1 and first.text in ("test", "wasm_bindgen_test"):
        return True

    saw_colons = False
    for i, tok in enumerate(body):
        if tok.kind == "punct" and tok.text == "(":
            break
        if tok.kind == "punct" and tok.text == "::":
            saw_colons = True
        if saw_colons and tok.kind == "ident" and tok.text in ("test", "wasm_bindgen_test"):
            nxt = body[i + 1] if i + 1 < len(body) else None
            if nxt is None or (nxt.kind == "punct" and nxt.text == "("):
                return True

    if first.text == "cfg" and len(body) > 1 and body[1].text == "(":
        not_depth = 0
        paren_depth = 0
        i = 2
        while i < len(body):
            tok = body[i]
            if tok.kind == "ident" and tok.text == "not" and i + 1 < len(body) and body[i + 1].text == "(":
                not_depth += 1
                paren_depth += 1
                i += 2
                continue
            if tok.kind == "punct" and tok.text == "(":
                if not_depth > 0:
                    paren_depth += 1
                i += 1
                continue
            if tok.kind == "punct" and tok.text == ")":
                if not_depth > 0:
                    paren_depth -= 1
                    if paren_depth == 0:
                        not_depth = 0
                i += 1
                continue
            if not_depth == 0 and tok.kind == "ident" and tok.text == "test":
                prev = body[i - 1] if i > 0 else None
                nxt = body[i + 1] if i + 1 < len(body) else None
                prev_ok = prev is not None and prev.text in ("(", ",")
                next_ok = nxt is not None and nxt.text in (")", ",")
                if prev_ok and next_ok:
                    return True
            i += 1

    return False


def mark_test_code_tokens(code_tokens: list[RustToken]) -> list[bool]:
    """Mark non-comment tokens that lie inside `#[cfg(test)]`, `#![cfg(test)]`, or `#[test]` items."""
    n = len(code_tokens)
    is_test = [False] * n
    i = 0

    while i < n:
        tok = code_tokens[i]
        if tok.kind != "punct" or tok.text != "#":
            i += 1
            continue

        inner = i + 1 < n and code_tokens[i + 1].kind == "punct" and code_tokens[i + 1].text == "!"
        bracket_idx = i + 2 if inner else i + 1
        if (
            bracket_idx >= n
            or code_tokens[bracket_idx].kind != "punct"
            or code_tokens[bracket_idx].text != "["
        ):
            i += 1
            continue

        close_bracket = find_matching_close(code_tokens, bracket_idx, "[", "]")
        body = code_tokens[bracket_idx + 1 : close_bracket]

        if not _is_test_attribute_body(body):
            i = close_bracket + 1
            continue

        if inner:
            for k in range(i, n):
                is_test[k] = True
            break

        cursor = close_bracket + 1
        while (
            cursor + 1 < n
            and code_tokens[cursor].kind == "punct"
            and code_tokens[cursor].text == "#"
            and code_tokens[cursor + 1].kind == "punct"
            and code_tokens[cursor + 1].text == "["
        ):
            cursor = find_matching_close(code_tokens, cursor + 1, "[", "]") + 1

        paren = 0
        bracket = 0
        item_end = cursor
        while cursor < n:
            cur = code_tokens[cursor]
            if cur.kind == "punct":
                if cur.text == "(":
                    paren += 1
                elif cur.text == ")":
                    paren = max(0, paren - 1)
                elif cur.text == "[":
                    bracket += 1
                elif cur.text == "]":
                    bracket = max(0, bracket - 1)
                elif paren == 0 and bracket == 0:
                    if cur.text == "{":
                        item_end = find_matching_close(code_tokens, cursor, "{", "}")
                        break
                    if cur.text == ";":
                        item_end = cursor
                        break
            cursor += 1
            item_end = cursor

        limit = min(item_end, n - 1)
        for k in range(i, limit + 1):
            is_test[k] = True
        i = limit + 1

    return is_test


def lex_rust(src: str) -> list[RustToken]:
    """Return all tokens (including comments) annotated with `in_test`."""
    all_tokens = tokenize_rust(src)
    code_tokens: list[RustToken] = []
    code_indices: list[int] = []
    for idx, tok in enumerate(all_tokens):
        if tok.kind != "comment":
            code_tokens.append(tok)
            code_indices.append(idx)

    test_marks = mark_test_code_tokens(code_tokens)
    in_test_all = [False] * len(all_tokens)
    for k, marked in enumerate(test_marks):
        if marked:
            in_test_all[code_indices[k]] = True

    return [
        RustToken(
            tok.kind,
            tok.text,
            tok.line,
            tok.col,
            tok.start,
            tok.end,
            in_test_all[idx],
        )
        for idx, tok in enumerate(all_tokens)
    ]
