//! Resolve only the token under a modified click. Never scan paths while drawing.
use super::Terminal;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct FilePosition {
    pub line: usize,
    pub column: Option<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FileReference {
    pub path: String,
    pub position: Option<FilePosition>,
}

impl Terminal {
    pub(crate) fn file_reference(
        &self,
        row: u16,
        col: u16,
        cwd: Option<&Path>,
    ) -> Option<FileReference> {
        let screen = self.screen();
        let index = screen.history_len() - self.scroll_offset() + usize::from(row);
        let line = screen.rows().nth(index)?;
        let col = usize::from(col);
        if line.cell(col)?.attributes().hidden() {
            return None;
        }
        // Never reinterpret another scheme's display label as a path.
        if let Some(link) = line.link(col) {
            return local_uri(link.uri());
        }

        // Join soft wraps, including scrollback. Bound the work on long output
        // and track the clicked byte separately from terminal cell columns.
        let mut start = index;
        while start > 0 && screen.rows().nth(start - 1)?.continues() {
            if index - start >= 128 {
                return None;
            }
            start -= 1;
        }
        let mut text = String::new();
        let mut hit = None;
        for (i, row) in screen.rows().enumerate().skip(start).take(257) {
            for x in 0..row.len().saturating_sub(usize::from(row.ends_in_spacer())) {
                let cell = row.cell(x)?;
                if cell.is_wide_continuation() {
                    continue;
                }
                if i == index && (x == col || (cell.is_wide() && x + 1 == col)) {
                    hit = Some(text.len());
                }
                if cell.attributes().hidden() || row.link(x).is_some() {
                    text.push(' ');
                } else {
                    text.push_str(cell.shown());
                }
                if text.len() > 64 * 1024 {
                    return None;
                }
            }
            if !row.continues() {
                let token = token_at(&text, hit?)?;
                if token.starts_with("file://") {
                    return local_uri(&token);
                }
                return resolve(&token, cwd);
            }
        }
        None
    }
}

fn local_uri(uri: &str) -> Option<FileReference> {
    let path = uri.strip_prefix("file://")?;
    let authority = path.split_once('/')?.0;
    if !authority.is_empty()
        && !authority.eq_ignore_ascii_case("localhost")
        && !std::fs::read_to_string("/proc/sys/kernel/hostname")
            .is_ok_and(|s| s.trim().eq_ignore_ascii_case(authority))
    {
        return None;
    }
    let path = &path[authority.len()..];
    if path.starts_with("//") || path.contains('?') {
        return None;
    }
    resolve(
        &percent_encoding::percent_decode_str(path)
            .decode_utf8()
            .ok()?,
        None,
    )
}

fn token_at(line: &str, hit: usize) -> Option<String> {
    use std::sync::LazyLock;
    // Keep diagnostic suffixes on quoted paths, e.g. "my file.rs":4:2.
    static TOKEN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r#"(?:"([^"]+)"|'([^']+)'|`([^`]+)`)(?P<suffix>:[0-9]+(?::[0-9]+)?|#L[0-9]+)?|[^\s'"`()\[\]{}<>|,;]+"#).unwrap()
    });
    let matched = TOKEN
        .captures_iter(line)
        .find(|m| m.get(0).unwrap().range().contains(&hit))?;
    if let Some(path) = (1..=3).find_map(|i| matched.get(i)) {
        let suffix = matched.name("suffix").map_or("", |s| s.as_str());
        return Some(format!("{}{suffix}", path.as_str()));
    }
    let raw = matched.get(0)?;
    let token = raw.as_str().trim_end_matches(['.', ':', '!']);
    (hit < raw.start() + token.len()).then(|| token.to_owned())
}

fn resolve(token: &str, cwd: Option<&Path>) -> Option<FileReference> {
    let number = |s: &str| s.parse::<usize>().ok().filter(|n| *n > 0);
    let (path, position) = if let Some((path, line)) = token.rsplit_once("#L")
        && let Some(line) = number(line)
    {
        (path, Some(FilePosition { line, column: None }))
    } else if let Some((prefix, last)) = token.rsplit_once(':') {
        let last = number(last)?;
        if let Some((path, line)) = prefix.rsplit_once(':') {
            (
                path,
                Some(FilePosition {
                    line: number(line)?,
                    column: Some(last),
                }),
            )
        } else {
            (
                prefix,
                Some(FilePosition {
                    line: last,
                    column: None,
                }),
            )
        }
    } else {
        (token, None)
    };
    if path.is_empty() || path.contains(':') || path.chars().any(char::is_control) {
        return None;
    }
    let path = if let Some(rest) = path.strip_prefix("~/") {
        dirs::home_dir()?.join(rest)
    } else if Path::new(path).is_absolute() {
        path.into()
    } else {
        cwd?.join(path)
    };
    let path = path.canonicalize().ok()?;
    if !path.is_file() {
        return None;
    }
    Some(FileReference {
        path: path.into_os_string().into_string().ok()?,
        position,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn resolves_wrapped_diagnostics_in_scrollback_by_cell() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("界.rs");
        fs::write(&file, "").unwrap();
        let mut term = Terminal::new(8, 2).unwrap();
        term.process_output("→ ./界.rs:42:7\r\nnext\r\nlast".as_bytes())
            .unwrap();
        term.scroll(2);
        for (row, col) in [(0, 4), (0, 5), (1, 0), (1, 4)] {
            let reference = term.file_reference(row, col, Some(dir.path())).unwrap();
            assert_eq!(Path::new(&reference.path), file);
            assert_eq!(
                reference.position,
                Some(FilePosition {
                    line: 42,
                    column: Some(7)
                })
            );
        }
        assert!(term.file_reference(0, 1, Some(dir.path())).is_none());
    }

    #[test]
    fn quotes_punctuation_and_local_uris() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("my file.rs");
        fs::write(&file, "").unwrap();
        let mut term = Terminal::new(80, 4).unwrap();
        term.process_output(format!("error: (\"my file.rs\":3:5),\r\n\x1b]8;;file://localhost{}/my%20file.rs#L8\x07source\x1b]8;;\x07", dir.path().display()).as_bytes()).unwrap();
        for col in [9, 13, 20, 22] {
            let r = term.file_reference(0, col, Some(dir.path())).unwrap();
            assert_eq!(Path::new(&r.path), file);
            assert_eq!(
                r.position,
                Some(FilePosition {
                    line: 3,
                    column: Some(5)
                })
            );
        }
        let r = term.file_reference(1, 2, None).unwrap();
        assert_eq!(Path::new(&r.path), file);
        assert_eq!(r.position.unwrap().line, 8);
    }

    #[test]
    fn skips_hidden_text_non_files_and_foreign_destinations() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("README"), "").unwrap();
        for text in [
            "\x1b[8mREADME",
            "\x1b]8;;https://example.org\x07README",
            "\x1b]8;;file://remote/etc/passwd\x07README",
            "README:0",
            "./",
            "/dev/null",
            "missing",
            "https://example.org/README",
        ] {
            let mut t = Terminal::new(80, 1).unwrap();
            t.process_output(text.as_bytes()).unwrap();
            assert!(
                t.file_reference(0, 1, Some(dir.path())).is_none(),
                "{text:?}"
            );
        }
    }
}
