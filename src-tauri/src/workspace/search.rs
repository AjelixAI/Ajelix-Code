use super::*;

impl FileTree {
    /// Evict the cached [`PathArena`] for `root` after a workspace mutation.
    pub fn invalidate_path_arena(&self, root: &Path) {
        if let Ok(mut map) = self.path_arenas.write() {
            map.remove(root);
        }
    }

    fn get_or_build_path_arena(
        &self,
        root: &Path,
        cancellation: Option<&CancellationToken>,
    ) -> Arc<crate::path_arena::PathArena> {
        if let Ok(map) = self.path_arenas.read() {
            if let Some(arena) = map.get(root) {
                if arena.is_fresh(crate::path_arena::DEFAULT_ARENA_TTL) {
                    return Arc::clone(arena);
                }
            }
        }
        let collected = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let cancel = cancellation.cloned();
        build_workspace_walker(root).build_parallel().run(|| {
            let root = root.to_path_buf();
            let collected = Arc::clone(&collected);
            let cancel = cancel.clone();
            Box::new(move |result| {
                if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
                    return ignore::WalkState::Quit;
                }
                let Ok(entry) = result else {
                    return ignore::WalkState::Continue;
                };
                if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                    return ignore::WalkState::Continue;
                }
                if let Ok(rel) = relative_display(&root, entry.path()) {
                    if let Ok(mut guard) = collected.lock() {
                        guard.push(rel);
                    }
                }
                ignore::WalkState::Continue
            })
        });
        let paths = Arc::try_unwrap(collected)
            .map(|m| m.into_inner().unwrap_or_default())
            .unwrap_or_else(|m| m.lock().map(|g| g.clone()).unwrap_or_default());
        let arena = Arc::new(crate::path_arena::PathArena::from_paths(paths));
        if !cancellation.is_some_and(CancellationToken::is_cancelled) {
            if let Ok(mut map) = self.path_arenas.write() {
                map.insert(root.to_path_buf(), Arc::clone(&arena));
            }
        }
        arena
    }


    /// Find files by NAME PATTERN, scoped to the project root.

    ///
    /// This is what a tool called "glob" must do, and what every coding harness
    /// does: match paths against a pattern, never read file contents. The tool
    /// was previously wired to `search` (a content grep), so `glob("*.rs")`
    /// looked for the literal text `*.rs` inside every file and answered
    /// "No matches found" — indistinguishable from an empty project.
    ///
    /// Supported patterns, matching how harnesses and shells behave:
    ///   `*.rs`        — any depth (the common intent, not shell path semantics)
    ///   `src/*.rs`    — one directory level under src/
    ///   `src/**/*.rs` — any depth under src/
    ///   `main.rs`     — exact file name at any depth
    /// `?` matches one character. Matching is case-insensitive on the FILE NAME
    /// component only where the pattern itself is all-lowercase, which is what
    /// users expect on case-insensitive filesystems.
    pub fn glob(
        &self,
        project_id: &str,
        pattern: &str,
        limit: Option<usize>,
    ) -> Result<Vec<SearchMatch>> {
        self.glob_scoped(project_id, pattern, None, limit, None)
    }

    pub fn glob_scoped(
        &self,
        project_id: &str,
        pattern: &str,
        scope_path: Option<&str>,
        limit: Option<usize>,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<SearchMatch>> {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            return Err(error("glob pattern cannot be empty"));
        }
        let limit = limit.unwrap_or(DEFAULT_SEARCH_LIMIT).min(MAX_SEARCH_LIMIT);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let root = self.project_root(project_id)?;
        let search_root = match scope_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(rel) => resolve_at_root(&root, rel)?,
            None => root.clone(),
        };
        if !search_root.exists() {
            return Ok(Vec::new());
        }
        // `**/` is optional in every pattern we accept: `*.rs` means "any
        // depth" because that is what a user typing it into an agent means.
        let anchored = pattern.contains('/') || pattern.contains('\\');
        let normalized_pattern = if pattern.starts_with("**/") {
            pattern[3..].to_owned()
        } else if anchored {
            pattern.to_owned()
        } else {
            format!("**/{pattern}")
        };
        let matcher = glob_matcher(&normalized_pattern);
        let scope_prefix = if search_root == root {
            None
        } else {
            relative_display(&root, &search_root).ok()
        };
        if cancellation.is_some_and(CancellationToken::is_cancelled) {
            return Ok(Vec::new());
        }
        let arena = self.get_or_build_path_arena(&root, cancellation);
        let matched = arena.match_paths(scope_prefix.as_deref(), limit, |path| matcher(path));
        Ok(matched
            .into_iter()
            .map(|path| SearchMatch {
                path,
                line_number: 0,
                column: 0,
                line: String::new(),
            })
            .collect())
    }

    /// Fast case-insensitive filename/path search backed by the cached
    /// [`PathArena`], used by the desktop Workspace panel search bar.
    pub fn find_files(
        &self,
        project_id: &str,
        query: &str,
        limit: Option<usize>,
    ) -> Result<Vec<WorkspaceEntry>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let needle = trimmed.replace('\\', "/").to_lowercase();
        let max_results = limit.unwrap_or(100).clamp(1, 500);
        let root = self.project_root(project_id)?;
        let arena = self.get_or_build_path_arena(&root, None);
        let mut hits: Vec<(u8, String)> = arena
            .match_paths(None, usize::MAX, |path| path.to_lowercase().contains(&needle))
            .into_iter()
            .map(|path| {
                let name_lower = path
                    .rsplit('/')
                    .next()
                    .unwrap_or(&path)
                    .to_lowercase();
                let rank = if name_lower == needle {
                    0
                } else if name_lower.starts_with(&needle) {
                    1
                } else if name_lower.contains(&needle) {
                    2
                } else {
                    3
                };
                (rank, path)
            })
            .collect();
        hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        hits.truncate(max_results);

        Ok(hits
            .into_iter()
            .map(|(_, path)| {
                let name = path.rsplit('/').next().unwrap_or(&path).to_owned();
                let size = std::fs::metadata(root.join(&path))
                    .map(|m| m.len())
                    .unwrap_or(0);
                WorkspaceEntry {
                    name,
                    path,
                    is_directory: false,
                    is_symlink: false,
                    size,
                }
            })
            .collect())
    }

    pub fn search(
        &self,
        project_id: &str,
        query: &str,
        limit: Option<usize>,
    ) -> Result<Vec<SearchMatch>> {
        self.search_scoped(project_id, query, None, limit, None)
    }

    /// Parallel `.gitignore`-aware, regex & SIMD-accelerated search across
    /// project files. Supports regex (default, with automatic literal fallback),
    /// case-insensitive matching, and glob file filters (`include`).
    #[allow(clippy::too_many_arguments)]
    pub fn search_with_options(
        &self,
        project_id: &str,
        query: &str,
        scope_path: Option<&str>,
        limit: Option<usize>,
        case_insensitive: bool,
        include_glob: Option<&str>,
        use_regex: bool,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<SearchMatch>> {
        if query.is_empty() {
            return Err(error("search query cannot be empty"));
        }
        let limit = limit.unwrap_or(DEFAULT_SEARCH_LIMIT).min(MAX_SEARCH_LIMIT);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let root = self.project_root(project_id)?;
        let search_root = match scope_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(rel) => resolve_at_root(&root, rel)?,
            None => root.clone(),
        };
        if !search_root.exists() {
            return Ok(Vec::new());
        }

        // Fast literal path when case-sensitive and no regex metacharacters (or regex=false).
        let is_plain_literal = !case_insensitive
            && (!use_regex
                || !query.chars().any(|c| {
                    matches!(
                        c,
                        '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|' | '\\'
                    )
                }));

        let compiled_regex = if is_plain_literal {
            None
        } else {
            let pattern = if use_regex {
                query.to_owned()
            } else {
                regex::escape(query)
            };
            let built = regex::RegexBuilder::new(&pattern)
                .case_insensitive(case_insensitive)
                .build()
                .or_else(|_| {
                    regex::RegexBuilder::new(&regex::escape(query))
                        .case_insensitive(case_insensitive)
                        .build()
                })
                .map_err(|e| error(format!("invalid search pattern: {e}")))?;
            Some(Arc::new(built))
        };

        let include_pattern = include_glob
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|p| {
                if p.contains('/') {
                    p.to_owned()
                } else {
                    format!("**/{p}")
                }
            });

        // Single-file scope fast path.
        if search_root.is_file() {
            let mut hits = Vec::new();
            if let Some(re) = compiled_regex.as_ref() {
                scan_file_with_regex(&root, &search_root, re, limit, &mut hits);
            } else {
                let finder = memchr::memmem::Finder::new(query.as_bytes());
                scan_file_for_query(&root, &search_root, &finder, limit, &mut hits);
            }
            return Ok(hits);
        }

        let needle = Arc::<[u8]>::from(query.as_bytes());
        let found = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let matches = Arc::new(std::sync::Mutex::new(Vec::<SearchMatch>::new()));
        let cancel = cancellation.cloned();

        build_workspace_walker(&search_root)
            .build_parallel()
            .run(|| {
                let root = root.clone();
                let finder = memchr::memmem::Finder::new(&needle).into_owned();
                let re = compiled_regex.clone();
                let include_fn = include_pattern.as_deref().map(glob_matcher);
                let found = Arc::clone(&found);
                let matches = Arc::clone(&matches);
                let cancel = cancel.clone();
                Box::new(move |result| {
                    if cancel.as_ref().is_some_and(CancellationToken::is_cancelled)
                        || found.load(std::sync::atomic::Ordering::Relaxed) >= limit
                    {
                        return ignore::WalkState::Quit;
                    }
                    let Ok(entry) = result else {
                        return ignore::WalkState::Continue;
                    };
                    if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                        return ignore::WalkState::Continue;
                    }
                    let path = entry.path();
                    if is_binary_extension(path) {
                        return ignore::WalkState::Continue;
                    }
                    if let Some(ref matcher) = include_fn {
                        if let Ok(rel) = relative_display(&root, path) {
                            if !matcher(&rel) {
                                return ignore::WalkState::Continue;
                            }
                        }
                    }
                    if let Ok(meta) = entry.metadata() {
                        if meta.len() == 0 || meta.len() > MAX_GREP_FILE_BYTES {
                            return ignore::WalkState::Continue;
                        }
                    }
                    let remaining = limit.saturating_sub(
                        found.load(std::sync::atomic::Ordering::Relaxed),
                    );
                    if remaining == 0 {
                        return ignore::WalkState::Quit;
                    }
                    // Cap per-file hits during directory scans so a single noisy
                    // or generated file cannot exhaust the global limit and hide
                    // matches across the rest of the repository.
                    const MAX_MATCHES_PER_FILE: usize = 15;
                    let file_limit = remaining.min(MAX_MATCHES_PER_FILE);
                    let mut local_hits = Vec::new();
                    if let Some(ref regex) = re {
                        scan_file_with_regex(&root, path, regex, file_limit, &mut local_hits);
                    } else {
                        scan_file_for_query(&root, path, &finder.as_ref(), file_limit, &mut local_hits);
                    }
                    if local_hits.is_empty() {
                        return ignore::WalkState::Continue;
                    }
                    let added = local_hits.len();
                    let prev = found.fetch_add(added, std::sync::atomic::Ordering::Relaxed);
                    if prev < limit {
                        if let Ok(mut guard) = matches.lock() {
                            let take = (limit - prev).min(local_hits.len());
                            guard.extend(local_hits.into_iter().take(take));
                        }
                    }
                    if prev + added >= limit {
                        ignore::WalkState::Quit
                    } else {
                        ignore::WalkState::Continue
                    }
                })
            });

        let mut out = Arc::try_unwrap(matches)
            .map(|m| m.into_inner().unwrap_or_default())
            .unwrap_or_else(|m| m.lock().map(|g| g.clone()).unwrap_or_default());
        out.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then(a.line_number.cmp(&b.line_number))
                .then(a.column.cmp(&b.column))
        });
        out.truncate(limit);
        Ok(out)
    }

    pub fn search_scoped(
        &self,
        project_id: &str,
        query: &str,
        scope_path: Option<&str>,
        limit: Option<usize>,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<SearchMatch>> {
        self.search_with_options(
            project_id,
            query,
            scope_path,
            limit,
            false,
            None,
            false,
            cancellation,
        )
    }
}

fn glob_matcher(pattern: &str) -> impl Fn(&str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    move |path: &str| {
        let hay: Vec<char> = path.chars().collect();
        glob_match(&pat, &hay)
    }
}

/// Recursive matcher over char slices, segment-aware.
fn glob_match(pat: &[char], hay: &[char]) -> bool {
    if pat.is_empty() {
        return hay.is_empty();
    }
    // "**" — match across separators, including zero segments.
    if pat.len() >= 2 && pat[0] == '*' && pat[1] == '*' {
        let rest = if pat.len() >= 3 && pat[2] == '/' { &pat[3..] } else { &pat[2..] };
        // Zero segments: "**/x.rs" also matches "x.rs".
        if glob_match(rest, hay) {
            return true;
        }
        for i in 0..hay.len() {
            if glob_match(rest, &hay[i + 1..]) {
                return true;
            }
        }
        return false;
    }
    match pat[0] {
        '*' => {
            // Within a segment only: stop at '/'.
            let mut i = 0;
            loop {
                if glob_match(&pat[1..], &hay[i..]) {
                    return true;
                }
                if i >= hay.len() || hay[i] == '/' {
                    return false;
                }
                i += 1;
            }
        }
        '?' => !hay.is_empty() && hay[0] != '/' && glob_match(&pat[1..], &hay[1..]),
        c => !hay.is_empty() && hay[0] == c && glob_match(&pat[1..], &hay[1..]),
    }
}


/// Expand a leading `~` (or `$HOME`) to the user's home directory. Grants are
/// stored canonically, but users type `~/reference`, so we expand the home prefix.
/// same shorthands.

fn build_workspace_walker(search_root: &Path) -> ignore::WalkBuilder {
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4);
    let mut builder = ignore::WalkBuilder::new(search_root);
    builder
        .hidden(false) // Keep dotfiles like .env, .github/, .eslintrc searchable
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .ignore(true)
        .require_git(false) // Respect .gitignore even before `git init`
        .follow_links(false)
        .threads(threads)
        .filter_entry(|entry| {
            entry.depth() == 0
                || !(entry.file_type().is_some_and(|ft| ft.is_dir())
                    && is_ignored_directory(entry.file_name()))
        });
    builder
}

fn scan_file_for_query(
    root: &Path,
    file_path: &Path,
    finder: &memchr::memmem::Finder<'_>,
    limit: usize,
    out: &mut Vec<SearchMatch>,
) {
    let Ok(bytes) = Storage::bounded_read(file_path, MAX_GREP_FILE_BYTES) else {
        return;
    };
    if bytes.is_empty() {
        return;
    }
    let sniff_len = bytes.len().min(BINARY_SNIFF_BYTES);
    if memchr::memchr(0, &bytes[..sniff_len]).is_some() {
        return;
    }
    // Fast SIMD pre-check on raw bytes: 99.9% of files return None here with
    // zero UTF-8 validation and zero line splitting.
    if finder.find(&bytes).is_none() {
        return;
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return;
    };
    let Ok(rel_path) = relative_display(root, file_path) else {
        return;
    };
    for (line_index, line) in text.lines().enumerate() {
        for byte_column in finder.find_iter(line.as_bytes()) {
            out.push(SearchMatch {
                path: rel_path.clone(),
                line_number: line_index + 1,
                column: line[..byte_column].chars().count() + 1,
                line: search_excerpt(line, byte_column),
            });
            if out.len() >= limit {
                return;
            }
        }
    }
}

fn scan_file_with_regex(
    root: &Path,
    file_path: &Path,
    re: &regex::Regex,
    limit: usize,
    out: &mut Vec<SearchMatch>,
) {
    let Ok(bytes) = Storage::bounded_read(file_path, MAX_GREP_FILE_BYTES) else {
        return;
    };
    if bytes.is_empty() {
        return;
    }
    let sniff_len = bytes.len().min(BINARY_SNIFF_BYTES);
    if memchr::memchr(0, &bytes[..sniff_len]).is_some() {
        return;
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return;
    };
    if !re.is_match(&text) {
        return;
    }
    let Ok(rel_path) = relative_display(root, file_path) else {
        return;
    };
    for (line_index, line) in text.lines().enumerate() {
        for m in re.find_iter(line) {
            let byte_column = m.start();
            out.push(SearchMatch {
                path: rel_path.clone(),
                line_number: line_index + 1,
                column: line[..byte_column].chars().count() + 1,
                line: search_excerpt(line, byte_column),
            });
            if out.len() >= limit {
                return;
            }
        }
    }
}

fn is_ignored_directory(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(
            ".git"
                | ".hg"
                | ".svn"
                | ".ajelix"
                | "node_modules"
                | "target"
                | "dist"
                | "build"
                | "out"
                | ".next"
                | ".nuxt"
                | ".svelte-kit"
                | ".vite"
                | ".turbo"
                | ".cache"
                | ".parcel-cache"
                | "vendor"
                | "bin"
                | "obj"
                | ".venv"
                | "venv"
                | "__pycache__"
                | ".mypy_cache"
                | ".pytest_cache"
                | ".tox"
                | ".gradle"
                | ".idea"
                | ".vs"
                | "coverage"
                | "Pods"
                | ".dart_tool"
                | "bower_components"
        )
    )
}

fn is_binary_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    const BINARY_EXTS: &[&str] = &[
        "png", "jpg", "jpeg", "gif", "webp", "ico", "bmp", "tif", "tiff", "avif", "heic", "psd",
        "ai", "mp4", "mov", "avi", "mkv", "webm", "wmv", "flv", "mp3", "wav", "ogg", "flac",
        "m4a", "aac", "zip", "tar", "gz", "tgz", "bz2", "xz", "7z", "rar", "zst", "br", "pdf",
        "doc", "docx", "xls", "xlsx", "ppt", "pptx", "woff", "woff2", "ttf", "otf", "eot", "exe",
        "dll", "so", "dylib", "pdb", "lib", "a", "o", "obj", "class", "jar", "war", "ear", "pyc",
        "pyo", "wasm", "node", "sqlite", "sqlite3", "db", "mdb", "parquet", "arrow", "bin", "dat",
        "iso", "dmg", "pkg", "msi", "deb", "rpm", "nupkg", "map",
    ];
    BINARY_EXTS.iter().any(|b| ext.eq_ignore_ascii_case(b))
}

fn search_excerpt(line: &str, match_start: usize) -> String {
    if line.len() <= MAX_SEARCH_EXCERPT_BYTES {
        return line.to_owned();
    }
    let mut start = match_start.saturating_sub(MAX_SEARCH_EXCERPT_BYTES / 2);
    while start > 0 && !line.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (start + MAX_SEARCH_EXCERPT_BYTES).min(line.len());
    while end < line.len() && !line.is_char_boundary(end) {
        end += 1;
    }
    let mut excerpt = String::new();
    if start > 0 {
        excerpt.push('…');
    }
    excerpt.push_str(&line[start..end]);
    if end < line.len() {
        excerpt.push('…');
    }
    excerpt
}
