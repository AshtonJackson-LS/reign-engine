//! Compiler errors and warnings with their file and line, read from what
//! `cargo --message-format=short` prints: one line each, such as
//!
//! ```text
//! src/components/player.rs:12:5: error[E0308]: mismatched types: expected `Fx`, found integer
//! ```
//!
//! For tools and AI agents (`--check-code`), and anywhere else that wants
//! to point at the line a build stopped on.

/// How serious a diagnostic is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warning => "warning",
        }
    }
}

/// One error or warning at a place in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub level: Level,
    /// As cargo printed it: relative to the project for its own files.
    pub file: String,
    pub line: u32,
    pub column: u32,
    /// Like `E0308`; empty for lints and errors without one.
    pub code: String,
    pub message: String,
}

/// A line of short-format output as a [`Diagnostic`]; `None` for anything
/// else (progress, `Compiling ...`, a summary such as `warning: 2
/// warnings emitted`). Paths may have colons in them (`C:\...` on Windows).
pub fn parse_short(line: &str) -> Option<Diagnostic> {
    let line = line.trim_end();
    for (colon, _) in line.match_indices(':') {
        let (file, rest) = (&line[..colon], &line[colon + 1..]);
        if file.is_empty() {
            continue;
        }
        let Some((number, rest)) = rest.split_once(':') else { continue };
        let Ok(at_line) = number.parse::<u32>() else { continue };
        let Some((number, rest)) = rest.split_once(':') else { continue };
        let Ok(column) = number.parse::<u32>() else { continue };
        let rest = rest.trim_start();
        let (level, rest) = if let Some(r) = rest.strip_prefix("error") {
            (Level::Error, r)
        } else if let Some(r) = rest.strip_prefix("warning") {
            (Level::Warning, r)
        } else {
            continue;
        };
        let (code, rest) = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            Some((code, r)) => (code.to_owned(), r),
            None => (String::new(), rest),
        };
        let Some(message) = rest.strip_prefix(':') else { continue };
        return Some(Diagnostic {
            level,
            file: file.to_owned(),
            line: at_line,
            column,
            code,
            message: message.trim().to_owned(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_and_warnings_with_their_place() {
        let d = parse_short(
            "src/components/player.rs:12:5: error[E0308]: mismatched types: expected `Fx`",
        )
        .unwrap();
        assert_eq!(
            d,
            Diagnostic {
                level: Level::Error,
                file: "src/components/player.rs".into(),
                line: 12,
                column: 5,
                code: "E0308".into(),
                message: "mismatched types: expected `Fx`".into(),
            }
        );
        let w = parse_short("src/lib.rs:3:9: warning: unused variable: `x`").unwrap();
        assert_eq!((w.level, w.code.as_str(), w.line), (Level::Warning, "", 3));
    }

    #[test]
    fn windows_paths_keep_their_drive() {
        let d = parse_short(r"C:\Users\me\game\src\lib.rs:7:1: error: expected item").unwrap();
        assert_eq!((d.file.as_str(), d.line, d.column), (r"C:\Users\me\game\src\lib.rs", 7, 1));
    }

    #[test]
    fn other_lines_are_not_diagnostics() {
        for line in [
            "   Compiling game v0.1.0 (/x)",
            "warning: `game` (lib) generated 2 warnings",
            "error: could not compile `game` (lib) due to 1 previous error",
            "    Building [=====>  ] 254/257: game",
            "note: src/x.rs:1:1: not a level",
        ] {
            assert_eq!(parse_short(line), None, "{line}");
        }
    }
}
