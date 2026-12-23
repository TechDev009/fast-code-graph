use fcg_core::graph::ImpactDirection;
use fcg_core::Engine;
use tempfile::TempDir;

const CALLERS: usize = 60;

#[test]
fn a_long_caller_list_names_more_files_and_counts_the_rest() {
    let dir = TempDir::new().expect("tempdir");
    std::fs::write(
        dir.path().join("shared.ts"),
        "export function sharedHelper() {}\n",
    )
    .expect("write");
    for n in 0..CALLERS {
        let source = format!(
            "import {{ sharedHelper }} from './shared'\nexport function aRatherLongCallerName{n:02}() {{\n  sharedHelper()\n}}\n"
        );
        std::fs::write(dir.path().join(format!("caller{n:02}.ts")), source).expect("write");
    }
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");
    let (hits, _) = engine
        .impact("sharedHelper", ImpactDirection::Callers, 1, true)
        .expect("impact");

    // Every file fits where 29 rows with symbol names did.
    let text = engine.format_impact("sharedHelper", 1, &hits, 0, 400, None);
    assert_eq!(listed(&text), CALLERS, "{text}");
    assert!(text.contains("aRatherLongCallerName"), "{text}");

    let tight = engine.format_impact("sharedHelper", 1, &hits, 0, 150, None);
    assert_eq!(listed(&tight) + omitted(&tight), CALLERS, "{tight}");
    assert!(omitted(&tight) > 1, "{tight}");

    let whole = engine.format_impact("sharedHelper", 1, &hits, 0, 20_000, None);
    assert!(!whole.contains("names only"), "{whole}");
}

/// Files the answer names: one per symbol row, or each name on an overflow line.
fn listed(text: &str) -> usize {
    let mut names_only = false;
    let mut files = 0;
    for line in text.lines() {
        if line.starts_with("# more caller files") {
            names_only = true;
        } else if line.starts_with('#') {
        } else if names_only {
            let names = line.split_once("/: ").map_or(line, |(_, names)| names);
            files += names.split(", ").count();
        } else {
            files += 1;
        }
    }
    files
}

fn omitted(text: &str) -> usize {
    text.lines()
        .find_map(|l| l.strip_prefix("# omitted: "))
        .and_then(|n| n.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .expect("omitted count")
}

#[test]
fn a_folder_of_callers_states_its_path_once() {
    let dir = TempDir::new().expect("tempdir");
    let folder = dir.path().join("docs/quite/deeply/nested/examples");
    std::fs::create_dir_all(&folder).expect("mkdir");
    std::fs::write(
        dir.path().join("shared.ts"),
        "export function shared_setup() {}\n",
    )
    .expect("write");
    for n in 0..CALLERS {
        let source =
            format!("import {{ shared_setup }} from '../../../../../shared'\nshared_setup({n})\n");
        std::fs::write(folder.join(format!("sample{n:02}.ts")), source).expect("write");
    }
    let engine = Engine::open(dir.path()).expect("open");
    engine.sync().expect("sync");
    let (hits, _) = engine
        .impact("shared_setup", ImpactDirection::Callers, 1, true)
        .expect("impact");

    let text = engine.format_impact("shared_setup", 1, &hits, 0, 400, None);

    assert!(
        text.contains("docs/quite/deeply/nested/examples/: sample"),
        "{text}"
    );
    // One path per line would have stopped well short of them all.
    assert!(!text.contains("# omitted"), "{text}");
    assert!(text.contains("sample59.ts"), "{text}");
}
