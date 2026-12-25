use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// A single logical segment within an [`ArtifactPath`].
///
/// Raw bytes preserve non-UTF-8 identities losslessly. `occurrence`
/// distinguishes duplicate member names inside archives.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PathSegment {
    pub raw: Vec<u8>,
    pub occurrence: u32,
}

impl PathSegment {
    pub fn new(raw: Vec<u8>, occurrence: u32) -> Self {
        Self { raw, occurrence }
    }

    pub fn from_bytes(raw: &[u8]) -> Self {
        Self {
            raw: raw.to_vec(),
            occurrence: 0,
        }
    }

    /// Deterministically escape raw bytes into valid printable UTF-8 text.
    pub fn display_escaped(&self) -> String {
        escape_bytes(&self.raw)
    }
}

/// Logical path identifying an artifact or nested member.
///
/// Canonical ordering compares raw segment bytes and then duplicate occurrence.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ArtifactPath {
    pub segments: Vec<PathSegment>,
}

impl ArtifactPath {
    pub fn root() -> Self {
        Self {
            segments: Vec::new(),
        }
    }

    pub fn from_fs_path(path: &Path) -> Self {
        let bytes = os_str_bytes(path.as_os_str());
        Self {
            segments: vec![PathSegment::from_bytes(bytes)],
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            segments: vec![PathSegment::from_bytes(bytes)],
        }
    }

    pub fn join_segment(&self, segment: PathSegment) -> Self {
        let mut segments = Vec::with_capacity(self.segments.len() + 1);
        segments.extend_from_slice(&self.segments);
        segments.push(segment);
        Self { segments }
    }

    /// Render a deterministic, escaped display representation of the path.
    pub fn display_escaped(&self) -> String {
        if self.segments.is_empty() {
            return "<root>".to_string();
        }
        let mut out = String::new();
        for (idx, seg) in self.segments.iter().enumerate() {
            if idx > 0 {
                out.push('/');
            }
            out.push_str(&seg.display_escaped());
            if seg.occurrence > 0 {
                let _ = write!(out, "#{}", seg.occurrence);
            }
        }
        out
    }

    /// Encode raw path bytes as lowercase hexadecimal for lossless machine use.
    pub fn raw_bytes_hex(&self) -> String {
        let mut total = Vec::new();
        for (idx, seg) in self.segments.iter().enumerate() {
            if idx > 0 {
                total.push(b'/');
            }
            total.extend_from_slice(&seg.raw);
        }
        bytes_to_hex(&total)
    }
}

/// Extract encoded bytes from an `OsStr` without lossy UTF-8 conversion.
pub fn os_str_bytes(s: &OsStr) -> &[u8] {
    s.as_encoded_bytes()
}

/// Lowercase hexadecimal encoding of raw bytes.
pub fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Escape arbitrary bytes deterministically into printable UTF-8 text.
///
/// Valid UTF-8 scalar values that are not control characters pass through
/// unchanged; ASCII/C1 control characters and invalid UTF-8 bytes are escaped.
pub fn escape_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut remaining = bytes;
    while !remaining.is_empty() {
        match std::str::from_utf8(remaining) {
            Ok(valid) => {
                push_escaped_str(&mut out, valid);
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    if let Ok(valid) = std::str::from_utf8(&remaining[..valid_len]) {
                        push_escaped_str(&mut out, valid);
                    }
                }
                let invalid_len = err.error_len().unwrap_or(remaining.len() - valid_len);
                for &b in &remaining[valid_len..valid_len + invalid_len] {
                    let _ = write!(out, "\\x{b:02x}");
                }
                remaining = &remaining[valid_len + invalid_len..];
            }
        }
    }
    out
}

fn push_escaped_str(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xff {
                    let _ = write!(out, "\\x{code:02x}");
                } else {
                    let _ = write!(out, "\\u{{{code:x}}}");
                }
            }
            c => out.push(c),
        }
    }
}

/// Match a logical relative path against a simple glob pattern.
///
/// Supports `*` (any chars except `/`), `**` (any chars including `/`),
/// and `?` (any single char except `/`). Backslashes are normalized to `/`.
/// If `pattern` contains no `/`, it matches either the full path or the
/// final path component (so `*.log` matches both `a.log` and `sub/a.log`).
pub fn glob_matches(pattern: &str, path: &str) -> bool {
    let pat = pattern.replace('\\', "/");
    let p = path.replace('\\', "/");
    if glob_match_chars(&pat, &p) {
        return true;
    }
    if !pat.contains('/') {
        if let Some(base) = p.rsplit('/').next() {
            return glob_match_chars(&pat, base);
        }
    }
    false
}

enum GlobToken {
    GlobStarSlash,
    GlobStar,
    Star,
    Question,
    Literal(char),
}

fn tokenize_glob(pattern: &str) -> Vec<GlobToken> {
    let pat: Vec<char> = pattern.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < pat.len() {
        if pat[i] == '*' && i + 1 < pat.len() && pat[i + 1] == '*' {
            let mut end = i + 2;
            while end < pat.len() && pat[end] == '*' {
                end += 1;
            }
            if (i == 0 || pat[i - 1] == '/') && end < pat.len() && pat[end] == '/' {
                tokens.push(GlobToken::GlobStarSlash);
                i = end + 1;
            } else {
                tokens.push(GlobToken::GlobStar);
                i = end;
            }
        } else if pat[i] == '*' {
            tokens.push(GlobToken::Star);
            i += 1;
        } else if pat[i] == '?' {
            tokens.push(GlobToken::Question);
            i += 1;
        } else {
            tokens.push(GlobToken::Literal(pat[i]));
            i += 1;
        }
    }
    tokens
}

fn glob_match_chars(pattern: &str, text: &str) -> bool {
    let tokens = tokenize_glob(pattern);
    let txt: Vec<char> = text.chars().collect();
    let n = txt.len();
    let mut prev = vec![false; n + 1];
    let mut next = vec![false; n + 1];
    prev[0] = true;

    for token in tokens {
        match token {
            GlobToken::GlobStarSlash => {
                next.fill(false);
                let mut reachable = false;
                for ti in 0..=n {
                    if prev[ti] {
                        reachable = true;
                        next[ti] = true;
                    }
                    if ti > 0 && txt[ti - 1] == '/' && reachable {
                        next[ti] = true;
                    }
                }
            }
            GlobToken::GlobStar => {
                let mut reachable = false;
                for ti in 0..=n {
                    if prev[ti] {
                        reachable = true;
                    }
                    next[ti] = reachable;
                }
            }
            GlobToken::Star => {
                next[0] = prev[0];
                for ti in 1..=n {
                    next[ti] = prev[ti] || (txt[ti - 1] != '/' && next[ti - 1]);
                }
            }
            GlobToken::Question => {
                next[0] = false;
                for ti in 1..=n {
                    next[ti] = txt[ti - 1] != '/' && prev[ti - 1];
                }
            }
            GlobToken::Literal(c) => {
                next[0] = false;
                for ti in 1..=n {
                    next[ti] = txt[ti - 1] == c && prev[ti - 1];
                }
            }
        }
        std::mem::swap(&mut prev, &mut next);
    }

    prev[n]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_ordering_uses_raw_bytes_then_occurrence() {
        let a0 = ArtifactPath {
            segments: vec![PathSegment::new(b"alpha".to_vec(), 0)],
        };
        let a1 = ArtifactPath {
            segments: vec![PathSegment::new(b"alpha".to_vec(), 1)],
        };
        let b0 = ArtifactPath {
            segments: vec![PathSegment::new(b"beta".to_vec(), 0)],
        };
        assert!(a0 < a1);
        assert!(a1 < b0);
    }

    #[test]
    fn escape_bytes_handles_invalid_utf8_and_controls() {
        let input = b"ok\x1b[31m\n\xff\xfe";
        assert_eq!(escape_bytes(input), "ok\\x1b[31m\\n\\xff\\xfe");
    }

    #[test]
    fn display_escaped_marks_duplicate_occurrence() {
        let p = ArtifactPath::root()
            .join_segment(PathSegment::new(b"dir".to_vec(), 0))
            .join_segment(PathSegment::new(b"file".to_vec(), 2));
        assert_eq!(p.display_escaped(), "dir/file#2");
    }

    #[test]
    fn glob_matches_patterns() {
        assert!(glob_matches("*.log", "debug.log"));
        assert!(glob_matches("*.log", "sub/debug.log"));
        assert!(!glob_matches("*.log", "sub/debug.txt"));
        assert!(glob_matches("sub/*.txt", "sub/a.txt"));
        assert!(!glob_matches("sub/*.txt", "sub/deep/a.txt"));
        assert!(glob_matches("build/**", "build/a/b/c.o"));
        assert!(glob_matches("**/foo.txt", "foo.txt"));
        assert!(glob_matches("**/foo.txt", "a/b/foo.txt"));
        assert!(!glob_matches("**/foo.txt", "barfoo.txt"));
        assert!(glob_matches("a/**/b.txt", "a/b.txt"));
        assert!(glob_matches("a/**/b.txt", "a/x/y/b.txt"));
        assert!(!glob_matches("a/**/b.txt", "a/xb.txt"));
        assert!(!glob_matches("a/**/b.txt", "ax/b.txt"));
        assert!(glob_matches("file?.txt", "file1.txt"));
        assert!(!glob_matches("file?.txt", "file12.txt"));
        assert!(glob_matches("sub/*.log", "sub\\error.log"));
    }
}
