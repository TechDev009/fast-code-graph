//! Calls of a name that the graph ties to no definition, listed beside `impact` as leads to check.

use std::collections::{HashMap, HashSet};

use crate::budget::BudgetedWriter;
use crate::error::FcgError;
use crate::graph::{CodeGraph, EdgeKind};
use crate::ids::{FileId, SymbolId};
use crate::ir::{Lang, SymbolKind, SYM_FLAG_IS_TEST};
use crate::refs::{find_enclosing_symbol_id, scan_file_references, uses_hash_comments};
use crate::seeds::resolve_graph_seeds_filtered;
use crate::{read_confined_text, scan_in_order, walker};

use super::Engine;

/// Shorter names are called everywhere, so a list of them leads nowhere.
const MIN_NAME: usize = 3;
const MAX_SCAN_BYTES: usize = 16 * 1024 * 1024;
const MAX_MENTIONS: usize = 200;
const MAX_FILE_ROWS: usize = 8;
const LINES_PER_ROW: usize = 8;

/// A lead, never a caller: the call may well reach some other definition of the name.
#[derive(Debug, Clone)]
pub struct Mention {
    pub path: String,
    pub line: u32,
    pub symbol: Option<String>,
}

impl Engine {
    /// Calls of the function `target` names that no resolved edge accounts for.
    pub fn mentions(&self, target: &str, include_tests: bool) -> Result<Vec<Mention>, FcgError> {
        let target = target.trim();
        let graph = self.load_graph()?;
        let asked = target.rsplit(['#', '.', ':']).next().unwrap_or(target);
        let is_function =
            |kind: SymbolKind| matches!(kind, SymbolKind::Function | SymbolKind::Method);
        let seeds = resolve_graph_seeds_filtered(&graph, target, true);
        let named = |&id: &SymbolId| {
            graph
                .symbol(id)
                .is_some_and(|s| s.name == asked && is_function(s.kind))
        };
        if asked.len() < MIN_NAME || !seeds.iter().any(named) {
            return Ok(Vec::new());
        }

        let definitions: Vec<(SymbolId, FileId, u32)> = graph
            .symbols_iter()
            .filter(|s| s.name == asked && is_function(s.kind))
            .map(|s| (s.id, s.file_id, s.line_start))
            .collect();
        let tied: HashSet<SymbolId> = definitions
            .iter()
            .flat_map(|&(id, ..)| graph.incoming_edges(id))
            .filter(|edge| matches!(edge.kind, EdgeKind::Calls | EdgeKind::TestedBy))
            .map(|edge| edge.target)
            .collect();
        let languages: HashSet<Lang> = definitions
            .iter()
            .filter_map(|&(_, file, _)| graph.file_path(file))
            .map(family)
            .collect();

        let candidates = self.load_trigrams()?.query_candidates(asked);
        let every = || graph.files_iter().map(|(id, _)| id).collect();
        let mut files: Vec<(FileId, &str)> = candidates
            .unwrap_or_else(every)
            .into_iter()
            .filter_map(|id| graph.file_path(id).map(|path| (id, path)))
            .filter(|(_, path)| languages.contains(&family(path)))
            .filter(|(_, path)| include_tests || !Lang::is_test_path(path))
            .collect();
        files.sort_by(|a, b| a.1.cmp(b.1));
        let readable = walker::readable_paths_with_config(
            &self.paths.repo_root,
            &self.config,
            files.iter().map(|(_, path)| *path),
        )?;
        let max_file = self.config.index.max_file_size_bytes;

        let (found, _) = scan_in_order(&files, MAX_SCAN_BYTES, MAX_MENTIONS, |&(file, path)| {
            let content = read_confined_text(&readable, &self.paths.repo_root, path, max_file)?;
            let declared: Vec<u32> = definitions
                .iter()
                .filter(|&&(_, at, _)| at == file)
                .map(|&(.., line)| line)
                .collect();
            let calls = calls_in(&content, asked, path, &declared);
            let local = calls
                .into_iter()
                .filter_map(|line| untied(&graph, &tied, include_tests, (file, path), line))
                .collect();
            Some((content.len(), local))
        });
        Ok(found)
    }
}

/// Lines that call `name` in code, leaving out the line that declares each definition of it.
fn calls_in(content: &str, name: &str, path: &str, declared: &[u32]) -> Vec<u32> {
    let lines: Vec<&str> = content.lines().collect();
    let lang = Lang::from_rel_path(path);
    let called = |&(line, column, ..): &(u32, u32, _, _)| {
        let text = lines.get(line as usize - 1)?;
        let at = column as usize - 1;
        let (before, rest) = (text.get(..at)?, text.get(at + name.len()..)?);
        // A line of a doctest is documentation, not code.
        let code = !text.trim_start().starts_with(">>>");
        // `new name()` builds a type, which is no call of a function.
        let built = before.split_whitespace().next_back() == Some("new");
        (code && !built && opens_call(rest) && !declares(lang, before, rest)).then_some(line)
    };
    let mut calls: Vec<u32> = scan_file_references(content, &[name], uses_hash_comments(path))
        .iter()
        .filter_map(called)
        .collect();
    calls.dedup();
    // A definition may start on an attribute or decorator line above its name.
    let mut skip = HashMap::new();
    for &start in declared {
        if let Some(&line) = calls.iter().find(|&&line| line >= start) {
            skip.insert(line, ());
        }
    }
    calls.retain(|line| !skip.contains_key(line));
    calls
}

/// Whether what follows the name is an argument list, after type arguments if any.
fn opens_call(rest: &str) -> bool {
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("::").unwrap_or(rest);
    if !rest.starts_with('<') {
        return rest.starts_with('(');
    }
    let mut depth = 0usize;
    for (at, c) in rest.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            return rest[at + 1..].trim_start().starts_with('(');
        }
    }
    false
}

/// Whether this is the head of a declaration the index holds no symbol for, such as a prototype.
fn declares(lang: Lang, before: &str, rest: &str) -> bool {
    match lang {
        Lang::C | Lang::Cpp | Lang::Java | Lang::CSharp => typed(before),
        Lang::TypeScript | Lang::Tsx => {
            let head = before.trim();
            let after = rest.rsplit_once(')').map_or("", |(_, after)| after);
            let after = after.trim_start();
            head.is_empty() && (after.starts_with(':') || after.starts_with('{'))
        }
        _ => false,
    }
}

/// Whether a return type, or the `~` of a destructor, stands before the name.
fn typed(before: &str) -> bool {
    const STATEMENTS: [&str; 6] = ["return", "else", "case", "throw", "await", "co_return"];
    if before.ends_with('~') {
        return true;
    }
    let head = before.trim_end();
    if head.len() == before.len() {
        return false;
    }
    // `Type*`, `Type&` and `List<T>` hug their base; `a * f()` and `a > f()` do not.
    let base = head.trim_end_matches(['*', '&', '>']);
    if base.ends_with(char::is_whitespace) {
        return false;
    }
    let word = base
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap_or_default();
    (!word.is_empty() || base.ends_with(']')) && !STATEMENTS.contains(&word)
}

fn untied(
    graph: &CodeGraph,
    tied: &HashSet<SymbolId>,
    include_tests: bool,
    (file, path): (FileId, &str),
    line: u32,
) -> Option<Mention> {
    let enclosing = find_enclosing_symbol_id(graph, file, line);
    // A call outside every function belongs to the file's own symbol.
    let caller = enclosing.or_else(|| graph.file_root_sym(file));
    if caller.is_some_and(|id| tied.contains(&id)) {
        return None;
    }
    let symbol = enclosing.and_then(|id| graph.symbol(id));
    if !include_tests && symbol.is_some_and(|s| s.flags & SYM_FLAG_IS_TEST != 0) {
        return None;
    }
    Some(Mention {
        path: path.to_owned(),
        line,
        symbol: symbol.map(|s| s.name.to_owned()),
    })
}

/// Languages that can call one another directly.
fn family(path: &str) -> Lang {
    match Lang::from_rel_path(path) {
        Lang::Tsx | Lang::JavaScript | Lang::Svelte | Lang::Vue => Lang::TypeScript,
        Lang::Cpp => Lang::C,
        Lang::Kotlin | Lang::Scala => Lang::Java,
        other => other,
    }
}

/// One row per file, under a header that says what the rows are not.
pub(super) fn write_mentions(writer: &mut BudgetedWriter, mentions: &[Mention]) {
    let mut files: Vec<(&str, Vec<String>)> = Vec::new();
    for mention in mentions {
        let entry = match &mention.symbol {
            Some(symbol) => format!("{symbol}:{}", mention.line),
            None => format!("top-level:{}", mention.line),
        };
        match files.last_mut() {
            Some((path, entries)) if *path == mention.path => entries.push(entry),
            _ => files.push((&mention.path, vec![entry])),
        }
    }
    if files.is_empty() {
        return;
    }
    let header = format!(
        "# unresolved: {} calls of this name tied to no definition; check before counting",
        mentions.len()
    );
    if !writer.push_line(&header) {
        return;
    }
    for (path, entries) in files.iter().take(MAX_FILE_ROWS) {
        let shown = &entries[..entries.len().min(LINES_PER_ROW)];
        let more = entries.len() - shown.len();
        let tail = if more > 0 {
            format!(", +{more}")
        } else {
            String::new()
        };
        if !writer.push_line(&format!("{path}: {}{tail}", shown.join(", "))) {
            return;
        }
    }
    if files.len() > MAX_FILE_ROWS {
        writer.push_line(&format!("+{} more files", files.len() - MAX_FILE_ROWS));
    }
}
