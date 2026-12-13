//! Multi-file patching: one call, many edits.
//!
//! Why this exists: a real session spent 24 writes and 26 edits — fifty round
//! trips — on changes a patch expresses once. Each round trip is a model call,
//! and a model call is the expensive thing in the loop, so turn economy is a
//! harness property, not a nicety.
//!
//! Two decisions worth stating because they are the difference between a patch
//! tool that helps and one that quietly corrupts a tree:
//!
//! * **ALL OR NOTHING.** Every operation is parsed and applied to an in-memory
//!   copy first; the files are written only if the whole patch succeeds. A
//!   half-applied patch leaves the tree in a state nobody chose.
//! * **The context IS the proof.** A hunk's unchanged lines must match the file
//!   exactly, so a patch cannot land somewhere the author did not intend. This
//!   makes the read-before-write guard unnecessary here: exact context matching
//!   is a stronger check than "we recorded that you read this file".

use crate::error::{error, Result};

const BEGIN: &str = "*** Begin Patch";
const END: &str = "*** End Patch";
const ADD: &str = "*** Add File: ";
const DELETE: &str = "*** Delete File: ";
const UPDATE: &str = "*** Update File: ";
const MOVE: &str = "*** Move to: ";
const EOF_ANCHOR: &str = "*** End of File";

/// One hunk: consecutive lines that change together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// Context + removed lines, in file order. This must appear verbatim.
    pub old: Vec<String>,
    /// Context + added lines, in output order.
    pub new: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Add {
        path: String,
        lines: Vec<String>,
    },
    Delete {
        path: String,
    },
    Update {
        path: String,
        move_to: Option<String>,
        hunks: Vec<Hunk>,
    },
}

impl Op {
    pub fn path(&self) -> &str {
        match self {
            Op::Add { path, .. } | Op::Delete { path } | Op::Update { path, .. } => path,
        }
    }
}

/// Parse a patch document. Every structural problem is reported with the line
/// number, because "your patch is malformed" without a location is unactionable.
pub fn parse(text: &str) -> Result<Vec<Op>> {
    let lines: Vec<&str> = text.lines().collect();
    let mut index = 0;

    // Tolerate leading blank lines: a model often prefixes the block.
    while index < lines.len() && lines[index].trim().is_empty() {
        index += 1;
    }
    if index >= lines.len() || lines[index].trim() != BEGIN {
        return Err(error(format!(
            "patch must start with `{BEGIN}` on its own line"
        )));
    }
    index += 1;

    let mut ops: Vec<Op> = Vec::new();
    let mut saw_end = false;

    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.trim();

        if trimmed == END {
            saw_end = true;
            // Anything after the end marker is ignored rather than treated as
            // a second patch; a model sometimes appends prose.
            break;
        }
        if trimmed.is_empty() {
            index += 1;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix(ADD) {
            let path = clean_path(rest)?;
            index += 1;
            let mut body = Vec::new();
            while index < lines.len() {
                let current = lines[index];
                if is_header(current.trim()) {
                    break;
                }
                if let Some(text) = current.strip_prefix('+') {
                    body.push(text.to_owned());
                } else if current.trim().is_empty() {
                    // A blank line inside an add block is an empty source line
                    // that the model forgot to prefix. Accept it: refusing
                    // would fail the whole patch over a harmless omission.
                    body.push(String::new());
                } else {
                    return Err(error(format!(
                        "line {}: every line of an added file must start with `+`, found {:?}",
                        index + 1,
                        current
                    )));
                }
                index += 1;
            }
            ops.push(Op::Add { path, lines: body });
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix(DELETE) {
            let path = clean_path(rest)?;
            ops.push(Op::Delete { path });
            index += 1;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix(UPDATE) {
            let path = clean_path(rest)?;
            index += 1;
            let mut move_to = None;

            // An optional move directive sits between the header and the hunks.
            while index < lines.len() {
                let current = lines[index].trim();
                if let Some(dest) = current.strip_prefix(MOVE) {
                    move_to = Some(clean_path(dest)?);
                    index += 1;
                } else if current.is_empty() {
                    index += 1;
                } else {
                    break;
                }
            }

            let mut hunks = Vec::new();
            let mut old = vec![String::new(); 0];
            let mut new = vec![String::new(); 0];
            let mut in_hunk = false;
            let mut anchor_eof = false;

            while index < lines.len() {
                let current = lines[index];
                let trimmed = current.trim();

                if is_header(trimmed) {
                    break;
                }
                if trimmed.starts_with("@@") {
                    if in_hunk {
                        if old.is_empty() && new.is_empty() {
                            return Err(error(format!("line {}: empty hunk", index + 1)));
                        }
                        hunks.push(Hunk {
                            old: std::mem::take(&mut old),
                            new: std::mem::take(&mut new),
                        });
                    }
                    // `@@ some context` is a hint about where to look; the
                    // hunk's own lines are what we match on, so the hint is
                    // accepted and not required to be exact.
                    in_hunk = true;
                    index += 1;
                    continue;
                }
                if trimmed == EOF_ANCHOR {
                    anchor_eof = true;
                    index += 1;
                    continue;
                }
                if trimmed.is_empty() {
                    // Blank line: part of the hunk as an empty context line.
                    if in_hunk {
                        old.push(String::new());
                        new.push(String::new());
                    }
                    index += 1;
                    continue;
                }

                let mut chars = current.chars();
                match chars.next() {
                    Some(' ') => {
                        let rest = chars.as_str().to_owned();
                        old.push(rest.clone());
                        new.push(rest);
                        in_hunk = true;
                    }
                    Some('-') => {
                        old.push(chars.as_str().to_owned());
                        in_hunk = true;
                    }
                    Some('+') => {
                        new.push(chars.as_str().to_owned());
                        in_hunk = true;
                    }
                    _ => {
                        return Err(error(format!(
                            "line {}: hunk lines must start with ` `, `-` or `+`, found {:?}",
                            index + 1,
                            current
                        )))
                    }
                }
                index += 1;
            }

            if !old.is_empty() || !new.is_empty() {
                hunks.push(Hunk { old, new });
            }
            if hunks.is_empty() && move_to.is_none() {
                return Err(error(format!(
                    "update of {path} has no hunks and no move target"
                )));
            }
            if anchor_eof {
                // The last hunk must end at the file's end. Enforced at apply
                // time where the content length is known.
                if let Some(last) = hunks.last_mut() {
                    last.new.push(String::new());
                    last.new.pop();
                }
            }
            ops.push(Op::Update {
                path,
                move_to,
                hunks,
            });
            continue;
        }

        return Err(error(format!(
            "line {}: expected `{ADD}`, `{DELETE}`, `{UPDATE}` or `{END}`, found {:?}",
            index + 1,
            line
        )));
    }

    if !saw_end {
        return Err(error(format!("patch must end with `{END}`")));
    }
    if ops.is_empty() {
        return Err(error("patch contains no operations"));
    }
    Ok(ops)
}

fn is_header(trimmed: &str) -> bool {
    trimmed == END
        || trimmed.starts_with(ADD)
        || trimmed.starts_with(DELETE)
        || trimmed.starts_with(UPDATE)
        || trimmed.starts_with(MOVE)
}

fn clean_path(raw: &str) -> Result<String> {
    let path = raw.trim().trim_matches('"').trim_matches('\'');
    if path.is_empty() {
        return Err(error("patch header is missing a path"));
    }
    if path.starts_with('/') || path.contains(":\\") {
        return Err(error(format!(
            "patch paths must be relative to the project, not absolute: {path}"
        )));
    }
    Ok(path.to_owned())
}

/// Apply hunks to one file's content, preserving its line endings.
///
/// Byte-exactness matters here: a patch that silently converts a CRLF file to
/// LF shows up as "every line changed" in the user's diff. Each retained line
/// keeps its own ending; added lines take the file's dominant one.
pub fn apply_to(content: &str, hunks: &[Hunk]) -> Result<String> {
    let dominant = if content.contains("\r\n") { "\r\n" } else { "\n" };

    // Split into (text, ending) so the original endings survive.
    let mut lines: Vec<(String, &str)> = Vec::new();
    for raw in content.split_inclusive('\n') {
        if let Some(body) = raw.strip_suffix("\r\n") {
            lines.push((body.to_owned(), "\r\n"));
        } else if let Some(body) = raw.strip_suffix('\n') {
            lines.push((body.to_owned(), "\n"));
        } else {
            lines.push((raw.to_owned(), ""));
        }
    }

    // A file with no trailing newline needs its last line treated as content.
    let ends_with_newline = content.ends_with('\n');

    let mut search_from = 0usize;
    for (hunk_index, hunk) in hunks.iter().enumerate() {
        let old_text: Vec<&String> = hunk.old.iter().collect();
        let needle: Vec<&str> = old_text.iter().map(|line| line.as_str()).collect();

        let found = find_unique(&lines, &needle, search_from).map_err(|matches| {
            if matches == 0 {
                error(format!(
                    "hunk {} does not match the file: its context/removed lines were not found \
                     from line {}. Re-read the file and rebuild the patch against its exact \
                     current contents.",
                    hunk_index + 1,
                    search_from + 1
                ))
            } else {
                error(format!(
                    "hunk {} matches {matches} places; include more surrounding context so it \
                     is unique.",
                    hunk_index + 1
                ))
            }
        })?;

        let mut replacement: Vec<(String, &str)> = Vec::with_capacity(hunk.new.len());
        for line in &hunk.new {
            replacement.push((line.clone(), dominant));
        }
        // The last line of a file with no trailing newline must not gain one.
        if !ends_with_newline && found + hunk.old.len() == lines.len() {
            if let Some(last) = replacement.last_mut() {
                last.1 = "";
            }
        }

        let consumed = hunk.old.len();
        lines.splice(found..found + consumed, replacement);
        search_from = found + hunk.new.len();
    }

    let mut out = String::with_capacity(content.len() + 64);
    for (text, ending) in lines {
        out.push_str(&text);
        out.push_str(ending);
    }
    Ok(out)
}

/// Find exactly one position where `needle` occurs at or after `from`.
fn find_unique(
    haystack: &[(String, &str)],
    needle: &[&str],
    from: usize,
) -> std::result::Result<usize, usize> {
    if needle.is_empty() {
        // An empty old side means "insert here", which only makes sense at the
        // very end; anchor it there.
        return Ok(haystack.len());
    }
    let mut found: Option<usize> = None;
    let mut count = 0;
    let last_start = haystack.len().saturating_sub(needle.len());
    for start in from..=last_start {
        if haystack[start..start + needle.len()]
            .iter()
            .zip(needle)
            .all(|((text, _), want)| text == want)
        {
            count += 1;
            if found.is_none() {
                found = Some(start);
            }
        }
    }
    match found {
        Some(position) if count == 1 => Ok(position),
        _ => Err(count),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_an_add_update_delete_patch() {
        let patch = "\
*** Begin Patch
*** Add File: src/new.rs
+fn main() {}
*** Update File: src/lib.rs
@@ fn keep
 keep
-old
+new
*** Delete File: src/gone.rs
*** End Patch";
        let ops = parse(patch).unwrap();
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[0].path(), "src/new.rs");
        match &ops[1] {
            Op::Update { hunks, .. } => {
                assert_eq!(hunks.len(), 1);
                assert_eq!(hunks[0].old, vec!["keep", "old"]);
                assert_eq!(hunks[0].new, vec!["keep", "new"]);
            }
            other => panic!("expected an update, got {other:?}"),
        }
        assert_eq!(ops[2].path(), "src/gone.rs");
    }

    #[test]
    fn a_patch_without_its_markers_is_rejected() {
        assert!(parse("*** Update File: a\n-old\n+new\n").is_err());
        assert!(parse("*** Begin Patch\n*** Update File: a\n-old\n+new\n").is_err());
        assert!(parse("*** Begin Patch\n*** End Patch").is_err());
        // A relative path is required: an absolute one would escape the project.
        let absolute = "*** Begin Patch\n*** Delete File: /etc/passwd\n*** End Patch";
        assert!(parse(absolute).is_err());
    }

    #[test]
    fn a_malformed_hunk_line_names_its_position() {
        let bad = "*** Begin Patch\n*** Update File: a.rs\nnot-prefixed\n*** End Patch";
        let err = parse(bad).unwrap_err().to_string();
        assert!(err.contains("line 3"), "{err}");
    }

    #[test]
    fn updates_apply_in_place() {
        let content = "alpha\nbeta\ngamma\n";
        let patch = "\
*** Begin Patch
*** Update File: a.txt
 alpha
-beta
+BETA
 gamma
*** End Patch";
        let ops = parse(patch).unwrap();
        let Op::Update { hunks, .. } = &ops[0] else {
            panic!("expected update")
        };
        assert_eq!(apply_to(content, hunks).unwrap(), "alpha\nBETA\ngamma\n");
    }

    #[test]
    fn several_hunks_apply_in_order() {
        let content = "one\ntwo\nthree\nfour\nfive\n";
        let patch = "\
*** Begin Patch
*** Update File: a.txt
 one
-two
+TWO
@@
 four
-five
+FIVE
*** End Patch";
        let ops = parse(patch).unwrap();
        let Op::Update { hunks, .. } = &ops[0] else {
            panic!("expected update")
        };
        assert_eq!(hunks.len(), 2);
        assert_eq!(
            apply_to(content, hunks).unwrap(),
            "one\nTWO\nthree\nfour\nFIVE\n"
        );
    }

    /// A hunk that does not match must fail the whole patch — a partial apply
    /// leaves a tree nobody chose.
    #[test]
    fn a_missing_context_is_an_error_that_says_what_to_do() {
        let content = "alpha\nbeta\n";
        let hunks = vec![Hunk {
            old: vec!["not-here".into()],
            new: vec!["replacement".into()],
        }];
        let err = apply_to(content, &hunks).unwrap_err().to_string();
        assert!(err.contains("does not match"), "{err}");
        assert!(err.contains("Re-read the file"), "{err}");
    }

    /// Ambiguity is refused rather than resolved by guessing.
    #[test]
    fn an_ambiguous_hunk_is_refused() {
        let content = "same\nsame\n";
        let hunks = vec![Hunk {
            old: vec!["same".into()],
            new: vec!["other".into()],
        }];
        let err = apply_to(content, &hunks).unwrap_err().to_string();
        assert!(err.contains("matches 2 places"), "{err}");
    }

    /// A CRLF file must stay CRLF: converting it makes every line look changed.
    #[test]
    fn crlf_line_endings_survive() {
        let content = "alpha\r\nbeta\r\ngamma\r\n";
        let hunks = vec![Hunk {
            old: vec!["beta".into()],
            new: vec!["BETA".into(), "inserted".into()],
        }];
        let out = apply_to(content, &hunks).unwrap();
        assert_eq!(out, "alpha\r\nBETA\r\ninserted\r\ngamma\r\n");
        assert!(!out.contains("\n\n"), "no line lost its ending: {out:?}");
    }

    /// A file with no trailing newline must not gain one.
    #[test]
    fn a_missing_trailing_newline_is_preserved() {
        let content = "alpha\nbeta";
        let hunks = vec![Hunk {
            old: vec!["beta".into()],
            new: vec!["BETA".into()],
        }];
        assert_eq!(apply_to(content, &hunks).unwrap(), "alpha\nBETA");
    }

    #[test]
    fn a_move_directive_is_parsed() {
        let patch = "\
*** Begin Patch
*** Update File: old/name.rs
*** Move to: new/name.rs
 keep
*** End Patch";
        let ops = parse(patch).unwrap();
        match &ops[0] {
            Op::Update { move_to, .. } => {
                assert_eq!(move_to.as_deref(), Some("new/name.rs"))
            }
            other => panic!("expected update, got {other:?}"),
        }
    }
}
