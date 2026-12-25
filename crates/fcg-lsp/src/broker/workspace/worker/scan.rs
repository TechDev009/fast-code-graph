use super::*;
use ignore::WalkBuilder;

pub(super) fn discover(c: &Context, q: &mut Queue, first: bool) {
    let mut next = BTreeMap::new();
    let mut truncated = false;
    let walker = WalkBuilder::new(&c.root)
        .follow_links(false)
        .require_git(false)
        .filter_entry(|entry| {
            !matches!(
                entry.file_name().to_str(),
                Some(
                    "node_modules"
                        | "target"
                        | "dist"
                        | "build"
                        | "vendor"
                        | "coverage"
                        | "__pycache__"
                        | ".git"
                        | ".runrail"
                )
            )
        })
        .build();
    for entry in walker {
        let Ok(entry) = entry else {
            truncated = true;
            continue;
        };
        if !entry.file_type().is_some_and(|kind| kind.is_file())
            || LspLanguage::from_path(entry.path()).is_none()
        {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(&c.root) else {
            continue;
        };
        let path = rel.to_string_lossy().replace('\\', "/");
        if is_sensitive_rel_path(&path) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            truncated = true;
            continue;
        };
        if next.len() >= MAX_FILES {
            truncated = true;
            break;
        }
        if meta.len() > MAX_DOCUMENT_BYTES as u64 {
            truncated = true;
            continue;
        }
        next.insert(
            path,
            (
                meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                meta.len(),
            ),
        );
    }
    let mut changes = Vec::new();
    let mut groups = HashSet::new();
    for (path, stamp) in &next {
        if q.disk.get(path) == Some(stamp) {
            continue;
        }
        if first {
            let file = c.root.join(path);
            let Some(lang) = LspLanguage::from_path(&file) else {
                continue;
            };
            let spec = crate::registry::builtin_spec(lang.server_group());
            let key = (
                crate::registry::detect_project_root(&c.root, &file, &spec.root_markers),
                lang.server_group(),
            );
            if groups.insert(key) {
                q.priority.push_back(path.clone());
            } else if c.background {
                q.normal.push_back(path.clone());
            }
        } else {
            let kind = if q.disk.contains_key(path) { 2 } else { 1 };
            if let Ok(uri) = path_to_file_uri(&c.root.join(path)) {
                changes.push(json!({"uri":uri,"type":kind}));
            }
            q.touched.insert(path.clone(), Instant::now());
            if !q.active.contains(path)
                || !c
                    .broker
                    .overlays
                    .lock()
                    .is_ok_and(|o| o.contains_key(&c.root.join(path)))
            {
                q.invalidate(c, path);
                if q.active.contains(path) {
                    q.priority.push_front(path.clone());
                } else {
                    q.priority.push_back(path.clone());
                }
            }
        }
    }
    let removed: Vec<_> = q
        .disk
        .keys()
        .filter(|p| !next.contains_key(*p))
        .cloned()
        .collect();
    for path in removed {
        let file = c.root.join(&path);
        if let Ok(uri) = path_to_file_uri(&file) {
            changes.push(json!({"uri":uri,"type":3}));
        }
        q.touched.insert(path.clone(), Instant::now());
        if !q.active.contains(&path) {
            for client in c.clients() {
                let _ = client.close_document(&file);
            }
            q.invalidate(c, &path);
            if let Ok(mut b) = c.board.lock() {
                b.set(
                    &path,
                    json!({"path":path,"status":"deleted","fresh":true,"diagnostics":[]}),
                );
            }
        }
    }
    if !changes.is_empty() {
        q.pulled.clear();
        for client in c.clients() {
            for batch in changes.chunks(128) {
                let _ = client.notify("workspace/didChangeWatchedFiles", json!({"changes":batch}));
            }
        }
    }
    q.disk = next;
    if let Ok(mut b) = c.board.lock() {
        b.total = q.disk.len();
        b.truncated |= truncated || !c.background;
    }
}

pub(super) fn affected(c: &Context, q: &mut Queue) {
    let paths: Vec<_> = q
        .touched
        .iter()
        .filter(|(_, time)| time.elapsed() > Duration::from_millis(500))
        .map(|(path, _)| path.clone())
        .collect();
    if paths.is_empty() {
        return;
    }
    let mut deps = HashSet::new();
    if paths.len() > 8 {
        deps.extend(q.disk.keys().cloned());
    } else {
        for p in &paths {
            deps.extend((c.dependents)(&c.root, p));
        }
    }
    for p in paths {
        q.touched.remove(&p);
        deps.remove(&p);
    }
    for path in deps {
        if q.disk.contains_key(&path) {
            q.invalidate(c, &path);
            if q.active.contains(&path) {
                q.priority.push_front(path);
            } else {
                q.normal.push_front(path);
            }
        }
    }
}
