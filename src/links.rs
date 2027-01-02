//! Links in terminal text: Ghostty's URL and file path pattern, what a match
//! points to, and handing it to the system to open.

use fancy_regex::Regex;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Ghostty's default link pattern (`src/config/url.zig`), plus the editor
/// remote schemes (`cursor://vscode-remote/...`, `vscode://vscode-remote/...`).
static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    let schemes = r"https?://|mailto:|ftp://|file:|ssh:|git://|ssh://|tel:|magnet:|ipfs://|ipns://|gemini://|gopher://|news:|cursor://|vscode://";
    let ipv6 = r"(?:\[[:0-9a-fA-F]+(?:[:0-9a-fA-F]*)+\](?::[0-9]+)?)";
    let scheme_chars = r"[\w\-.~:/?#@!$&*+,;=%]";
    let path_chars = r"[\w\-.~:\/?#@!$&*+;=%]";
    let bracketed = r"(?:[\(\[]\w*[\)\]])?";
    let no_trailing_punctuation = r"(?<![,.])";
    let no_trailing_colon = r"(?<!:)";
    let dotted = r"(?=[\w\-.~:\/?#@!$&*+;=%]*\.)";
    let undotted = r"(?![\w\-.~:\/?#@!$&*+;=%]*\.)";
    let dotted_spaces = r"(?:(?<!:) (?!\w+:\/\/)(?!\.{0,2}\/)(?!~\/)[\w\-.~:\/?#@!$&*+;=%]*[\/.])*";
    let any_spaces = r"(?:(?<!:) (?!\w+:\/\/)(?!\.{0,2}\/)(?!~\/)[\w\-.~:\/?#@!$&*+;=%]+)*";
    let rooted = r"(?:\.\.\/|\.\/|(?<!\w)~\/|(?:[\w][\w\-.]*\/)*(?<!\w)\$[A-Za-z_]\w*\/|\.[\w][\w\-.]*\/|(?<![\w~\/])\/(?!\/))";
    let scheme_url = format!("(?:{schemes})(?:{ipv6}|{scheme_chars}+{bracketed})+{no_trailing_punctuation}");
    let rooted_path = format!(
        "{rooted}(?:{dotted}{path_chars}+{dotted_spaces}{no_trailing_colon}|{undotted}{path_chars}+{any_spaces}{no_trailing_colon})"
    );
    let bare_path = format!(r"{dotted}(?<!\$\d*)(?<!\w)[\w][\w\-.]*\/{path_chars}+{no_trailing_colon}");
    Regex::new(&format!("{scheme_url}|{rooted_path}|{bare_path}")).expect("link pattern")
});

/// Windows drive, share and backslash paths, which `PATTERN` doesn't know.
static WINDOWS: LazyLock<Regex> = LazyLock::new(|| {
    let name = r#"[^\s\\/:*?"<>|`,;]"#;
    let drive = format!(r"(?<![\w\\/?])[A-Za-z]:[\\/](?:{name}|[\\/])*");
    let share = format!(r"(?<![\w\\/:])\\\\[\w\-.$]+\\{name}+(?:[\\/]|{name})*");
    let relative = format!(r"(?<![\w\-.\\/:$~@])[\w.~$@][\w\-.~$@+]*\\{name}+(?:[\\/]|{name})*");
    Regex::new(&format!(r"(?:{drive}|{share}|{relative})(?::[0-9]+){{0,2}}")).expect("windows path pattern")
});

/// Every link, path and commit id in one line of text, in order and without overlaps.
/// Only the text is looked at, never the disk.
pub fn all(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    // Word by word: a path then ends at its first blank, and a backtracking error costs one word.
    let mut base = 0;
    for word in text.split(' ') {
        let start = base;
        base += word.len() + 1;
        // Device and verbatim paths are left alone, and so are addresses with a range.
        let bare = word.trim_matches(|c| "()[]{}<>\"'`,;".contains(c)).trim_end_matches('.');
        if device(word) || address(bare) {
            continue;
        }
        for pattern in [&*PATTERN, &*WINDOWS] {
            for m in pattern.find_iter(word).map_while(Result::ok) {
                if let Some(len) = match_length(word, m.range()) {
                    found.push(start + m.start()..start + m.start() + len);
                }
            }
        }
    }
    quoted_paths(text, &mut found);
    commit_ids(text, &mut found);
    // The longest wins, then the earlier one.
    found.sort_by_key(|r| (std::cmp::Reverse(r.len()), r.start));
    let mut kept: Vec<Range<usize>> = Vec::new();
    for range in found {
        if kept.iter().all(|k| range.end <= k.start || k.end <= range.start) {
            kept.push(range);
        }
    }
    kept.sort_by_key(|r| r.start);
    kept
}

/// How much of the pattern's match `word[range]` is a link or a path; None when it is neither.
fn match_length(word: &str, range: Range<usize>) -> Option<usize> {
    let (before, after) = (&word[..range.start], &word[range.end..]);
    let mut found = &word[range.clone()];
    let link = found
        .split_once(':')
        .is_some_and(|(scheme, _)| scheme.len() > 1 && scheme.bytes().all(|b| b.is_ascii_alphabetic() || b"+-.".contains(&b)));
    if link {
        // "tel:" in "hotel:12" is a part of a word.
        if before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        // A link may end in "!" or "?": they go only when the sentence ends there.
        let marks = after.chars().all(|c| ")]}>\"'`.,;:".contains(c));
        found = without_punctuation(found, marks);
    } else {
        // `y.cs(12,5):` names a position, not a part of the path.
        if let Some(open) = found.rfind('(') {
            let position = &word[range.start + open + 1..];
            let close = position.trim_start_matches(|c: char| c.is_ascii_digit() || c == ',');
            let ends = |rest: &str| rest.is_empty() || rest == "." || rest.starts_with([':', ',', ';']);
            if position.starts_with(|c: char| c.is_ascii_digit()) && close.strip_prefix(')').is_some_and(ends) {
                found = &found[..open];
            }
        }
        found = without_punctuation(found, true);
        let drive = found.get(1..2) == Some(":");
        let share = found.starts_with(r"\\");
        // "and/or": an unrooted slash path needs a dot besides the sentence's full stop.
        let plain_words = found.contains('/') && !found.contains(['\\', '.', '$']) && !drive && !found.starts_with(['/', '~']);
        // "localhost:3000/a.html": the rest of a host and its port.
        let port = before.ends_with(':') && found.split_once('/').is_some_and(|(port, _)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()));
        // "one\ntwo", "DOMAIN\user": one backslash and no extension.
        let escape = !drive
            && !share
            && !found.starts_with('.')
            && found.matches(['\\', '/']).count() == 1
            && found.rsplit_once('\\').is_some_and(|(_, name)| !name.contains('.'));
        if plain_words || port || escape || address(found) {
            return None;
        }
    }
    (found.len() > 1).then_some(found.len())
}

/// Whether `text` holds a `\\?\` or `\\.\` path.
fn device(text: &str) -> bool {
    text.contains(r"\\?\") || text.contains(r"\\.\")
}

/// An IP address, alone or with the length of its range.
fn address(text: &str) -> bool {
    let (ip, length) = text.split_once('/').unwrap_or((text, "0"));
    ip.parse::<std::net::IpAddr>().is_ok() && !length.is_empty() && length.bytes().all(|b| b.is_ascii_digit())
}

/// `text` without the punctuation of the sentence around it (`marks`: "!" and "?" too);
/// a bracket it opens itself stays.
fn without_punctuation(mut text: &str, marks: bool) -> &str {
    const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
    // Counted once: a long run of brackets stays quick.
    let mut unopened = PAIRS.map(|(open, close)| text.matches(close).count() as isize - text.matches(open).count() as isize);
    while let Some(last) = text.chars().next_back() {
        let drop = match PAIRS.iter().position(|&(_, close)| close == last) {
            Some(pair) => {
                unopened[pair] -= 1;
                unopened[pair] >= 0
            }
            None => ".,;:\"'`".contains(last) || (marks && "!?".contains(last)),
        };
        if !drop {
            break;
        }
        text = &text[..text.len() - last.len_utf8()];
    }
    text
}

/// Paths with blanks, which count only when a pair of quotes holds the whole of one.
fn quoted_paths(text: &str, found: &mut Vec<Range<usize>>) {
    for quote in ['"', '\'', '`'] {
        let mut open = None;
        for (i, _) in text.match_indices(quote) {
            // An apostrophe inside a word opens and closes nothing.
            let after_word = text[..i].chars().next_back().is_some_and(char::is_alphanumeric);
            let before_word = text[i + 1..].chars().next().is_some_and(char::is_alphanumeric);
            match open {
                Some(start) if !before_word => {
                    if spaced_path(&text[start..i]) {
                        found.push(start..i);
                    }
                    open = None;
                }
                None if !after_word => open = Some(i + 1),
                _ => {}
            }
        }
    }
}

/// Whether quoted text with blanks reads as a path and not as a sentence or a command.
fn spaced_path(text: &str) -> bool {
    let separator = ['/', '\\'];
    let drive = matches!(text.as_bytes(), [d, b':', b'/' | b'\\', ..] if d.is_ascii_alphabetic());
    let rooted = drive || ["/", "\\", "./", ".\\", "../", "..\\", "~/", "~\\"].iter().any(|p| text.starts_with(p));
    text.contains(' ')
        && text.trim() == text
        && text.contains(separator)
        && !["://", " / ", " \\ ", ". ", ", "].iter().any(|s| text.contains(s))
        && !text.starts_with("//")
        && !device(text)
        && (rooted || text.split(' ').next().is_some_and(|w| w.contains(separator)))
}

/// Git object names: 7 to 40 or 64 hex digits standing alone (not a part of a UUID), with a digit and a letter.
fn commit_ids(text: &str, found: &mut Vec<Range<usize>>) {
    let mut base = 0;
    for word in text.split_inclusive(|c: char| !(c.is_alphanumeric() || "_-".contains(c))) {
        let id = word.trim_end_matches(|c: char| !(c.is_alphanumeric() || "_-".contains(c)));
        if matches!(id.len(), 7..=40 | 64)
            && id.bytes().all(|b| b.is_ascii_hexdigit())
            && id.bytes().any(|b| b.is_ascii_digit())
            && id.bytes().any(|b| b.is_ascii_alphabetic())
        {
            found.push(base..base + id.len());
        }
        base += word.len();
    }
}

/// The link in `text` that covers byte `at`.
pub fn find(text: &str, at: usize) -> Option<Range<usize>> {
    for m in PATTERN.find_iter(text) {
        let m = m.ok()?;
        if m.start() > at {
            return None;
        }
        if at < m.end() {
            return Some(m.range());
        }
    }
    None
}

/// The address-shaped word under the pointer, excluding surrounding punctuation.
pub fn word(text: &str, at: usize) -> Option<Range<usize>> {
    word_in(text, at, false)
}

/// A bare file name under the pointer (`plan.md`, `docs\plan.md` on Windows) that
/// is a file in the terminal's folder; the text detector only sees names with a slash.
#[cfg(test)]
pub fn bare_file(text: &str, at: usize, cwd: Option<&Path>) -> Option<(Range<usize>, Target)> {
    bare_file_inner(text, at, cwd).map(|(range, target, _)| (range, target))
}

/// `bare_file`, and a `:12` / `:12:5` right after the name: the range then covers it, and the
/// line comes with it. With such a suffix a name needs no extension (`Makefile:12`), if that file exists.
pub fn bare_file_line(text: &str, at: usize, cwd: Option<&Path>) -> Option<(Range<usize>, Target, Option<u32>)> {
    bare_file_inner(text, at, cwd).map(|(range, target, suffix)| match suffix {
        Some((line, end)) => (range.start..end, target, line),
        None => (range, target, None),
    })
}

/// The `:12` or `:12:5` at the start of `rest`: the line (None for 0 or a huge number) and the length of the suffix.
fn line_suffix(rest: &str) -> Option<(Option<u32>, usize)> {
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let first = digits(rest.strip_prefix(':')?);
    if first == 0 {
        return None;
    }
    let mut len = 1 + first;
    let line = rest[1..len].parse().ok().filter(|l| *l != 0);
    if let Some(col) = rest[len..].strip_prefix(':').map(digits).filter(|n| *n > 0) {
        len += 1 + col;
    }
    Some((line, len))
}

fn bare_file_inner(text: &str, at: usize, cwd: Option<&Path>) -> Option<(Range<usize>, Target, Option<(Option<u32>, usize)>)> {
    // A backslash is always part of the word: a separator on Windows, an ordinary
    // character in a file name elsewhere (so `x\note.md` is never read as `note.md`).
    let mut range = word_in(text, at, true)?;
    if cfg!(windows) {
        // The word loses what it trims or cannot hold: `.\` and `..\` name folders, and
        // `C:` names the drive. A rooted path with no drive would mean the pane's own.
        while range.start > 0 && text.as_bytes()[range.start - 1] == b'.' {
            range.start -= 1;
        }
        if text[range.clone()].starts_with(['/', '\\']) {
            let before = text[..range.start].as_bytes();
            let drive = before.len() >= 2 && before[before.len() - 1] == b':' && before[before.len() - 2].is_ascii_alphabetic();
            let word_before = before.len() >= 3 && (before[before.len() - 3].is_ascii_alphanumeric() || before[before.len() - 3] == b'_');
            if !drive || word_before {
                return None;
            }
            range.start -= 2;
        }
    }
    let name = text[range.clone()].rsplit(['/', '\\']).next()?;
    let suffix = line_suffix(&text[range.end..]).map(|(line, len)| (line, range.end + len));
    let extension = name
        .rsplit_once('.')
        .is_some_and(|(stem, ext)| !stem.is_empty() && (1..=10).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric()));
    if !extension && (suffix.is_none() || name.is_empty() || name.starts_with('.')) {
        return None;
    }
    match resolve(&text[range.clone()], cwd)? {
        target @ Target::File(_) if matches!(&target, Target::File(path) if path.is_file()) => Some((range, target, suffix)),
        _ => None,
    }
}

fn word_in(text: &str, at: usize, backslash: bool) -> Option<Range<usize>> {
    let allowed = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '/' | '.') || (backslash && c == '\\');
    if !text.get(at..)?.chars().next().is_some_and(allowed) {
        return None;
    }
    let start = text[..at].char_indices().rev().find(|(_, c)| !allowed(*c)).map_or(0, |(i, c)| i + c.len_utf8());
    let end = text[at..].char_indices().find(|(_, c)| !allowed(*c)).map_or(text.len(), |(i, _)| at + i);
    let trimmed = text[start..end].trim_matches('.');
    let start = start + text[start..end].len() - text[start..end].trim_start_matches('.').len();
    let end = start + trimmed.len();
    (start <= at && at < end).then_some(start..end)
}

/// Bare addresses refer to the hovered terminal's machine, never its names.
pub fn terminal_address<'a>(word: &str, source: &str, live: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let address = if word.contains('/') {
        word.to_owned()
    } else {
        crate::mirror::qualify(word, source.split_once('/').map(|(machine, _)| machine))
    };
    live.into_iter().any(|a| a == address).then_some(address)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Url(String),
    File(PathBuf),
}

/// What a link opens. File paths count only when they exist here; relative
/// ones need the terminal's folder.
pub fn resolve(link: &str, cwd: Option<&Path>) -> Option<Target> {
    resolve_with_line(link, cwd).map(|(target, _)| target)
}

/// `resolve`, and the line a `:12` or `:12:5` suffix names in the file (the column is dropped).
/// A relative path missing from the folder is tried from the git root above it.
pub fn resolve_with_line(link: &str, cwd: Option<&Path>) -> Option<(Target, Option<u32>)> {
    if link.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:")) {
        return file_uri_path(link).and_then(|path| resolve_with_line(&path, cwd));
    }
    // `file.rs:12` looks like a scheme ("file.rs:") but is a file and a line: a dotted name is a
    // scheme only before "//" (`com.example.app://x`).
    let scheme = link.split_once(':').is_some_and(|(s, rest)| {
        s.len() > 1
            && s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && (!s.contains('.') || rest.starts_with("//"))
    });
    // `Makefile:12` is a scheme by its look, but a file by its place: when the rest is only a
    // line (and column) and a file of that name is here, it is a path (`localhost:8080` is not).
    let file_and_line = scheme
        && link.split_once(':').is_some_and(|(name, rest)| {
            rest.split(':').count() <= 2
                && rest.split(':').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                && cwd.is_some_and(|c| {
                    let file = |p: PathBuf| !linked_away(&p) && p.is_file();
                    !network(c) && (file(c.join(name)) || git_root(c).is_some_and(|r| file(r.join(name))))
                })
        });
    if scheme && !file_and_line {
        return Some((Target::Url(link.to_owned()), None));
    }
    let home = std::env::home_dir();
    let expanded = if let Some(rest) = link.strip_prefix("~/") {
        home?.join(rest)
    } else if let Some(var) = link.strip_prefix('$') {
        let (name, rest) = var.split_once('/').unwrap_or((var, ""));
        let base = match name {
            "PWD" => cwd?.to_path_buf(),
            "HOME" => home?,
            _ => PathBuf::from(std::env::var_os(name)?),
        };
        base.join(rest)
    } else {
        PathBuf::from(link)
    };
    let relative = !expanded.is_absolute();
    let full = if relative { cwd?.join(&expanded) } else { expanded.clone() };
    // Checking a share path for existence already reaches out to that machine.
    if network(Path::new(link)) || network(&full) {
        tracing::warn!("refusing network path link {full:?}");
        return None;
    }
    if let Some((path, line)) = existing(&full) {
        return Some((Target::File(path), line));
    }
    if relative && let Some(root) = cwd.and_then(git_root) {
        let full = root.join(&expanded);
        if !network(&full) && let Some((path, line)) = existing(&full) {
            return Some((Target::File(path), line));
        }
    }
    None
}

/// `full` if it exists, else the path left after the period ending a sentence and a
/// `:42` / `:42:7` naming a place in the file, with that line.
fn existing(full: &Path) -> Option<(PathBuf, Option<u32>)> {
    // Windows ignores a trailing period when checking whether a path exists.
    let there = |path: &Path| !linked_away(path) && path.exists();
    if !(cfg!(windows) && full.extension().is_some_and(|ext| ext.is_empty())) && there(full) {
        return Some((full.to_path_buf(), None));
    }
    let mut bare = full.to_str()?.strip_suffix('.').unwrap_or(full.to_str()?);
    let mut line = None;
    for _ in 0..2 {
        match bare.rsplit_once(':') {
            Some((head, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
                bare = head;
                line = n.parse().ok().filter(|l| *l != 0);
            }
            _ => break,
        }
    }
    there(Path::new(bare)).then(|| (PathBuf::from(bare), line))
}

/// The nearest folder above `cwd` (or itself) holding `.git`, a folder or a file. No git is run.
fn git_root(cwd: &Path) -> Option<PathBuf> {
    if network(cwd) {
        return None;
    }
    cwd.ancestors().find(|a| !linked_away(&a.join(".git")) && a.join(".git").exists()).map(Path::to_path_buf)
}

/// Where a Windows drive path (`C:\a b\c.rs`, `C:/x/y.rs`) starts at or before byte `at`, and the
/// ends it may have, longest first: the end of the text or just before a blank (a path may hold
/// spaces, so the caller keeps the longest that exists). Not after a slash or `?`, which
/// would make it the tail of a UNC, NT or device path.
fn drive_path_ends(text: &str, at: usize) -> Option<(usize, Vec<usize>)> {
    let b = text.as_bytes();
    if b.len() < 3 {
        return None;
    }
    let start = (0..=at.min(b.len().saturating_sub(3))).rev().find(|&i| {
        b[i].is_ascii_alphabetic()
            && b[i + 1] == b':'
            && matches!(b[i + 2], b'\\' | b'/')
            && (i == 0 || text[..i].chars().next_back().is_some_and(|c| c.is_whitespace() || "\"'`([<{=>|,;".contains(c)))
    })?;
    // Blanks end a candidate; at most this many words after the first.
    const WORDS: usize = 8;
    let mut ends: Vec<usize> = text[start..].match_indices(' ').map(|(i, _)| start + i).filter(|&e| e > at && !text[start..e].ends_with(' ')).take(WORDS).collect();
    ends.push(text.trim_end().len());
    ends.retain(|&e| e > at && e > start + 3);
    ends.sort_unstable();
    ends.dedup();
    ends.reverse();
    Some((start, ends))
}

/// A file named in quotes around byte `at` (`"b space\\c d.md"`), spaces and all: the text between a
/// matching pair of `"`, `'` or backticks, as a path from the folder or its git root. Only text
/// with a blank in it (the rest is found elsewhere) and only a file that exists.
pub fn quoted_file(text: &str, at: usize, cwd: Option<&Path>) -> Option<(Range<usize>, Target, Option<u32>)> {
    for quote in ['"', '\'', '`'] {
        let marks: Vec<usize> = text.match_indices(quote).map(|(i, _)| i).collect();
        for pair in marks.chunks_exact(2) {
            let (start, end) = (pair[0] + quote.len_utf8(), pair[1]);
            if !(start <= at && at < end) {
                continue;
            }
            let inner = &text[start..end];
            if !inner.contains(' ') || inner.trim() != inner {
                return None;
            }
            return match resolve_with_line(inner, cwd)? {
                (target @ Target::File(_), line) => Some((start..end, target, line)),
                _ => None,
            };
        }
    }
    None
}

/// A Windows drive path under byte `at` that exists: the longest of the words after the drive
/// that names a file (a trailing `,` `)` and the like dropped, a `:12` line kept apart).
pub fn drive_file(text: &str, at: usize, cwd: Option<&Path>) -> Option<(Range<usize>, Target, Option<u32>)> {
    if !cfg!(windows) {
        return None;
    }
    let (start, ends) = drive_path_ends(text, at)?;
    for end in ends {
        let whole = &text[start..end];
        let trimmed = whole.trim_end_matches([',', ';', ')', ']', '\'', '"', '`']);
        for slice in [whole, trimmed] {
            if slice.len() > 3
                && let Some((target @ Target::File(_), line)) = resolve_with_line(slice, cwd)
            {
                return Some((start..start + slice.len(), target, line));
            }
        }
    }
    None
}

/// The local path a `file:` URI names: no host or `localhost`, percent-decoded.
/// Any other host is another machine and is refused.
fn file_uri_path(uri: &str) -> Option<String> {
    let rest = uri.get(5..)?.strip_prefix("//")?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
        tracing::warn!("refusing file link to another machine {host:?}");
        return None;
    }
    let path = path.split(['?', '#']).next()?;
    let raw = path.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' {
            let hex = raw.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            bytes.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            i += 3;
        } else {
            bytes.push(raw[i]);
            i += 1;
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    if path.is_empty() || path.contains('\0') {
        return None;
    }
    // `/C:/dir/file` is a drive path on Windows.
    if cfg!(windows)
        && let Some(drive) = path.strip_prefix('/')
        && drive.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && drive.as_bytes().get(1) == Some(&b':')
    {
        return Some(drive.to_owned());
    }
    Some(path)
}

/// UNC, `//host`, device and NT object paths (`\??\UNC\host\…`) in any slash
/// mix, which can name another machine. On Windows any prefix but a drive
/// letter is refused too.
pub(crate) fn network(path: &Path) -> bool {
    let text = path.as_os_str().to_string_lossy();
    let slash = ['/', '\\'];
    let unc_or_nt = text
        .strip_prefix(slash)
        .is_some_and(|rest| rest.starts_with(slash) || rest.strip_prefix("??").is_some_and(|rest| rest.starts_with(slash)));
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next() {
        return unc_or_nt || !matches!(prefix.kind(), std::path::Prefix::Disk(_));
    }
    unc_or_nt
}

/// Windows: a link's target or a folder that names another machine or a device. A drive or a
/// volume written in full (`\\?\C:\…`) is this disk.
pub(crate) fn elsewhere(path: &Path) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let text = path.as_os_str().to_string_lossy().replace('/', "\\");
    match text.strip_prefix(r"\\?\").or_else(|| text.strip_prefix(r"\??\")) {
        Some(rest) => !(rest.as_bytes().get(1) == Some(&b':') || rest.starts_with("Volume{")),
        None => text.starts_with(r"\\"),
    }
}

/// Windows: whether a link on the way to `path`, or `path` itself, leads to another machine.
/// Targets are read, never followed, so nothing is sent there.
pub(crate) fn linked_away(path: &Path) -> bool {
    use std::path::Component;
    if !cfg!(windows) {
        return false;
    }
    let mut path = path.to_path_buf();
    // Windows gives up after 63 links.
    for _ in 0..64 {
        let mut here = PathBuf::new();
        let mut parts = path.components();
        let target = loop {
            let Some(part) = parts.next() else { return false };
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    here.pop();
                }
                Component::Normal(name) => {
                    // `name:stream` is a stream of `name`.
                    match name.to_str().and_then(|n| n.split_once(':')) {
                        Some((file, _)) => here.push(file),
                        None => here.push(name),
                    }
                    if let Ok(target) = std::fs::read_link(&here) {
                        break target;
                    }
                }
                root => here.push(root),
            }
        };
        if elsewhere(&target) {
            return true;
        }
        // A relative target starts in the link's folder; `join` keeps a full one.
        here.pop();
        path = here.join(target).join(parts.as_path());
    }
    true
}

/// Invisible and bidi format characters: they disguise where a link goes.
pub(crate) fn hidden(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
}

/// Only web and mail links reach the system opener: any other scheme can name
/// a local program or a protocol handler that starts one.
fn web_or_mail(url: &str) -> bool {
    // Explorer splits its argument on commas; a properly encoded URL carries
    // these only percent-encoded.
    let unencoded = |c: char| matches!(c, ',' | '"' | '\\' | '`');
    if url.chars().any(|c| c.is_whitespace() || c.is_control() || hidden(c) || unencoded(c)) {
        return false;
    }
    url.split_once(':').is_some_and(|(scheme, rest)| {
        scheme.eq_ignore_ascii_case("mailto")
            || ((scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) && rest.starts_with("//"))
    })
}

/// A `mailto:` link keeps only the fields of a message: some mail programs take others, such as
/// a file to attach. Other links are left as they are.
fn plain_mail(url: &str) -> String {
    let mail = url.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("mailto:"));
    let Some((to, query)) = url.split_once('?').filter(|_| mail) else {
        return url.to_owned();
    };
    let fields: Vec<&str> = query
        .split('&')
        .filter(|field| {
            let name = field.split('=').next().unwrap_or_default();
            ["to", "cc", "bcc", "subject", "body"].iter().any(|known| name.eq_ignore_ascii_case(known))
        })
        .collect();
    if fields.is_empty() { to.to_owned() } else { format!("{to}?{}", fields.join("&")) }
}

/// Extensions that open in HyperOx's editor (scripts too: they are read, never run).
const TEXT: &[&str] = &[
    "txt", "md", "markdown", "json", "jsonc", "toml", "yaml", "yml", "rs", "js", "mjs", "cjs", "ts", "tsx", "jsx", "py", "go", "java", "kt", "c", "h", "cpp",
    "hpp", "cs", "rb", "php", "sh", "bash", "zsh", "fish", "html", "htm", "css", "scss", "xml", "csv", "log", "ini", "cfg", "conf", "env",
];

/// Well-known text files without an extension (exact names) that open in HyperOx's editor too.
const TEXT_NAMES: &[&str] = &[
    "Makefile", "makefile", "GNUmakefile", "Dockerfile", "Containerfile", "Justfile", "justfile", "Procfile", "Gemfile", "Rakefile", "Vagrantfile",
    "Brewfile", "Jenkinsfile", "LICENSE", "LICENCE", "README", "CHANGELOG", "NOTICE", "AUTHORS", "CODEOWNERS",
];

/// Only known document types open in the system's default app.
const DOCUMENTS: &[&str] = &[
    "pdf", "epub", "rtf", "docx", "xlsx", "pptx", "odt", "ods", "odp", "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "ico",
];

/// What a click on a file does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// Opens in HyperOx's editor.
    Text,
    /// Opens in the system's default app.
    System,
    /// Shown in its folder: folders and every file not known to be text or a document.
    Reveal,
}

/// On Windows a file name with `:` names a stream inside another file.
fn stream(path: &Path) -> bool {
    cfg!(windows) && path.file_name().is_some_and(|n| n.to_string_lossy().contains(':'))
}

pub fn kind(path: &Path) -> Kind {
    fn by_extension(path: &Path) -> Kind {
        if stream(path) {
            return Kind::Reveal;
        }
        // `.env`, `.env.local`, `.envrc`: environment files, named by their start (the JS panel's nonText agrees).
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().starts_with(".env")) {
            return Kind::Text;
        }
        if path.extension().is_none() && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| TEXT_NAMES.contains(&n)) {
            return Kind::Text;
        }
        // An extension with anything but letters and digits (`a.txt:stream`, `a.`) is not one.
        let Some(ext) = path.extension().and_then(|e| e.to_str()).filter(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric())) else {
            return Kind::Reveal;
        };
        let ext = ext.to_ascii_lowercase();
        if TEXT.contains(&ext.as_str()) {
            Kind::Text
        } else if DOCUMENTS.contains(&ext.as_str()) {
            Kind::System
        } else {
            Kind::Reveal
        }
    }
    // Windows ignores a trailing dot or space, so `a.exe.` is `a.exe`.
    let trailing = path.file_name().and_then(|n| n.to_str()).is_none_or(|n| n.ends_with(['.', ' ']));
    if trailing || linked_away(path) || path.is_dir() {
        return Kind::Reveal;
    }
    let kind = by_extension(path);
    // A link counts for the file it leads to as well: that one must be known too, and a document for `System`.
    match std::fs::canonicalize(path).map(|real| by_extension(&real)) {
        Ok(Kind::Reveal) | Err(_) => Kind::Reveal,
        Ok(real) if kind == Kind::System && real != Kind::System => Kind::Reveal,
        Ok(_) => kind,
    }
}

/// How a target reaches the system.
enum Opener {
    /// A system command: xdg-open or open, or explorer showing a file.
    Command(std::process::Command),
    /// A web or mail link for Windows' default handler. Explorer would read
    /// `=` in a query as its own arguments; the handler gets the literal URL.
    #[cfg(windows)]
    Shell(String),
}

/// How the system is handed a target, or `None` when it could start a program.
/// Files are only ever shown in their folder, never opened.
fn opener(target: &Target) -> Option<Opener> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer.exe"
    } else {
        "xdg-open"
    };
    let mut command = std::process::Command::new(opener);
    match target {
        Target::Url(url) if web_or_mail(url) => {
            #[cfg(windows)]
            return Some(Opener::Shell(plain_mail(url)));
            #[cfg(not(windows))]
            command.arg(plain_mail(url));
        }
        Target::Url(url) => {
            tracing::warn!("refusing to open link {url:?}: only http, https and mailto links open");
            return None;
        }
        Target::File(path) if network(path) || linked_away(path) => {
            tracing::warn!("refusing network path link {path:?}");
            return None;
        }
        Target::File(path) => {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // Explorer parses `/select,"path"` itself, not as one quoted argument.
                let mut select = std::ffi::OsString::from("/select,\"");
                select.push(path.components().collect::<PathBuf>());
                select.push("\"");
                command.raw_arg(select);
            }
            #[cfg(target_os = "macos")]
            command.arg("-R").arg(path);
            #[cfg(not(any(windows, target_os = "macos")))]
            command.arg(path.parent().unwrap_or(path));
        }
    }
    Some(Opener::Command(command))
}

/// Hands a web or mail link to the system's default handler, or shows a file
/// selected in its folder. A failure is told in a toast.
pub fn open(target: &Target) {
    if let Err(why) = start(target, false) {
        not_opened(&shown(target), &why);
    }
}

fn shown(target: &Target) -> String {
    match target {
        Target::File(path) => path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned(),
        // The link itself can be long or hold a sign-in value.
        Target::Url(_) => "The link".to_owned(),
    }
}

fn not_opened(name: &str, why: &str) {
    tracing::warn!("cannot open {name}: {why}");
    crate::mods::trouble("Couldn't open it", format!("{name}: {why}"));
}

/// [`open`] (`default_app`: the file's own app) that answers once the program for it has started,
/// without waiting for it. A failure after that is told in a toast.
pub fn start(target: &Target, default_app: bool) -> Result<(), String> {
    let name = shown(target);
    match way(target, default_app)? {
        Way::Command(mut command) => {
            let program = command.get_program().to_owned();
            let mut child = quiet(&mut command).spawn().map_err(|e| format!("Couldn't run {program:?}: {e}"))?;
            let started = std::time::Instant::now();
            // Reaped off the UI thread so it never lingers as a zombie.
            std::thread::spawn(move || {
                // Explorer answers 1 even when it worked; a program that ran for long did open it.
                if let Ok(status) = child.wait()
                    && !cfg!(windows)
                    && !status.success()
                    && started.elapsed() < std::time::Duration::from_secs(30)
                {
                    not_opened(&name, &format!("{program:?} could not open it ({status})."));
                }
            });
        }
        // ShellExecuteW can pump messages; never reenter GPUI while it handles a click.
        #[cfg(windows)]
        Way::Shell(what) => drop(std::thread::spawn(move || {
            if let Err(why) = shell_execute(&what) {
                not_opened(&name, &why);
            }
        })),
    }
    Ok(())
}

/// [`open`] for a link that holds a sign-in value. macOS shows a program's arguments to other users,
/// so there the link reaches the default browser through `osascript`'s input.
pub fn open_private(url: &str) {
    if let Err(why) = start_private(url) {
        not_opened("The link", &why);
    }
}

/// [`open_private`] that answers why nothing was started.
pub fn start_private(url: &str) -> Result<(), String> {
    if !cfg!(target_os = "macos") || !web_or_mail(url) {
        return start(&Target::Url(url.to_owned()), false);
    }
    let mut child = std::process::Command::new("osascript")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("Couldn't run osascript: {e}"))?;
    // `web_or_mail` lets no quote or backslash through.
    if let Some(mut input) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut input, format!("open location \"{url}\"\n").as_bytes());
    }
    std::thread::spawn(move || {
        if let Ok(status) = child.wait()
            && !status.success()
        {
            not_opened("The link", &format!("osascript could not open it ({status})."));
        }
    });
    Ok(())
}

/// A text file the editor may not read: the default app opens it when both its name and the file it
/// leads to pass `default_app_reads`, otherwise it is shown in its folder.
pub fn open_text_elsewhere(path: &Path) {
    let default_app = default_app_reads(path) && !linked_away(path) && std::fs::canonicalize(path).is_ok_and(|real| default_app_reads(&real));
    let target = Target::File(path.to_path_buf());
    if let Err(why) = start(&target, default_app) {
        not_opened(&shown(&target), &why);
    }
}

/// A `TEXT` extension that is not a script's, on a file that is not a stream.
fn default_app_reads(path: &Path) -> bool {
    const SCRIPTS: &[&str] = &["js", "jsx", "mjs", "cjs", "py", "sh", "bash", "zsh", "fish", "rb", "php"];
    let Some(ext) = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase) else {
        return false;
    };
    !stream(path) && TEXT.contains(&ext.as_str()) && !SCRIPTS.contains(&ext.as_str())
}

enum Way {
    Command(std::process::Command),
    /// A link or a file for `ShellExecuteW`.
    #[cfg(windows)]
    Shell(std::ffi::OsString),
}

/// What opens `target` (`default_app`: a known document or text file, in its own app).
fn way(target: &Target, default_app: bool) -> Result<Way, String> {
    const REFUSED: &str = "Only web and mail links, and files on this computer, are opened.";
    Ok(match target {
        Target::File(path) if default_app => {
            if network(path) || linked_away(path) {
                return Err(REFUSED.to_owned());
            }
            #[cfg(windows)]
            {
                Way::Shell(path.components().collect::<PathBuf>().into_os_string())
            }
            #[cfg(not(windows))]
            {
                let mut command = std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
                command.arg(path);
                Way::Command(command)
            }
        }
        _ => match opener(target).ok_or(REFUSED)? {
            Opener::Command(command) => Way::Command(command),
            #[cfg(windows)]
            Opener::Shell(url) => Way::Shell(url.into()),
        },
    })
}

fn quiet(command: &mut std::process::Command) -> &mut std::process::Command {
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
}

/// [`start`] that waits for the system's answer and says why nothing opened: not for the UI thread.
pub fn try_open(target: &Target, default_app: bool) -> Result<(), String> {
    match way(target, default_app)? {
        Way::Command(mut command) => {
            let program = command.get_program().to_owned();
            let status = quiet(&mut command).status().map_err(|e| format!("Couldn't run {program:?}: {e}"))?;
            // Explorer answers 1 even when it worked: on Windows only its start counts.
            if !cfg!(windows) && !status.success() {
                return Err(format!("{program:?} could not open it ({status})."));
            }
            Ok(())
        }
        #[cfg(windows)]
        Way::Shell(what) => shell_execute(&what),
    }
}

/// Opens a web or mail link (already checked by `web_or_mail`) or a file
/// (a known document or text type) with its registered handler, without a
/// command line in between. Neither has a NUL.
#[cfg(windows)]
fn shell_execute(target: &std::ffi::OsStr) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize},
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    };

    let wide: Vec<u16> = target.encode_wide().chain([0]).collect();
    let initialized = unsafe { CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) };
    let result = unsafe {
        ShellExecuteW(std::ptr::null_mut(), std::ptr::null(), wide.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL)
    } as isize;
    if initialized >= 0 {
        unsafe { CoUninitialize() };
    }
    if result <= 32 {
        return Err(format!("Windows could not open it (ShellExecuteW returned {result})."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(text: &str) -> Option<&str> {
        PATTERN.find(text).unwrap().map(|m| m.as_str())
    }

    fn every(text: &str) -> Vec<&str> {
        all(text).into_iter().map(|r| &text[r]).collect()
    }

    #[test]
    fn all_finds_links_without_the_punctuation_around_them() {
        for (text, want) in [
            ("https://a.b/c_(d)", "https://a.b/c_(d)"),
            ("(https://a.b/c_(d)).", "https://a.b/c_(d)"),
            ("[docs](https://a.b/c)", "https://a.b/c"),
            ("<https://a.b/c>, then", "https://a.b/c"),
            ("see \"https://a.b/c?d=e&f#g\".", "https://a.b/c?d=e&f#g"),
            ("https://a.b/c...", "https://a.b/c"),
            ("mailto:me@a.b,", "mailto:me@a.b"),
            ("file:///C:/x/y.rs", "file:///C:/x/y.rs"),
            ("vscode://file/x.rs", "vscode://file/x.rs"),
        ] {
            assert_eq!(every(text), [want], "{text}");
        }
    }

    #[test]
    fn all_finds_paths_that_exist_nowhere_and_ends_them_at_the_first_blank() {
        for (text, want) in [
            (r"C:\x\y.rs:12", r"C:\x\y.rs:12"),
            (r"at C:\x\y.rs:12:5: oops", r"C:\x\y.rs:12:5"),
            ("C:/x/y.rs:12", "C:/x/y.rs:12"),
            (r"(src\a.rs)", r"src\a.rs"),
            (r"..\a.rs,", r"..\a.rs"),
            (r"\\server\share\x", r"\\server\share\x"),
            (r"open \\no-such-server\c$\x.txt:3.", r"\\no-such-server\c$\x.txt:3"),
            ("(see src/a.rs)", "src/a.rs"),
            ("'src/a.rs':", "src/a.rs"),
            ("src/a.rs:12:5,", "src/a.rs:12:5"),
            ("/no/such/dir", "/no/such/dir"),
            ("~/x/y.rs;", "~/x/y.rs"),
            ("../a.rs", "../a.rs"),
        ] {
            assert_eq!(every(text), [want], "{text}");
        }
        assert_eq!(every(r"C:\My Files\a.rs"), [r"C:\My", r"Files\a.rs"]);
    }

    #[test]
    fn all_keeps_the_blanks_of_a_path_only_between_a_pair_of_quotes() {
        assert_eq!(every(r#"open "C:\My Files\a b.rs"."#), [r"C:\My Files\a b.rs"]);
        assert_eq!(every("'/home/a b/c.txt'"), ["/home/a b/c.txt"]);
        assert_eq!(every("`src/a b.rs`"), ["src/a b.rs"]);
        assert_eq!(every(r#""C:\My Files\a.rs"#), [r"C:\My", r"Files\a.rs"], "no closing quote");
        assert_eq!(every("don't open src/a.rs, it's src/b.rs"), ["src/a.rs", "src/b.rs"], "apostrophes are no quotes");
        assert_eq!(every("'cargo run src/a.rs'"), ["src/a.rs"], "a command is no path");
        assert_eq!(every("\"\" '' ``"), Vec::<&str>::new());
    }

    #[test]
    fn all_takes_commit_ids_of_7_to_40_or_64_digits_standing_alone() {
        let id = |n: usize| "1a".repeat(32)[..n].to_owned();
        for (n, found) in [(6, false), (7, true), (40, true), (41, false), (63, false), (64, true)] {
            assert_eq!(all(&id(n)).len(), found as usize, "{n}");
        }
        assert_eq!(all(&"1a".repeat(33)), [] as [Range<usize>; 0], "66 digits");
        assert_eq!(every("index 1a2b3c4..5D6E7F8 (9a8b7c6),"), ["1a2b3c4", "5D6E7F8", "9a8b7c6"]);
        for no in ["1234567", "abcdefa", "x1a2b3c4", "1a2b3c4_", "1a2b3c4\u{e9}", "550e8400-e29b-41d4-a716-446655440000"] {
            assert_eq!(all(no), [] as [Range<usize>; 0], "{no}");
        }
    }

    #[test]
    fn all_leaves_out_what_is_no_link_path_or_commit() {
        for no in ["", " ", "main.rs", "main.rs:12", "plan.md", "192.168.1.1", "127.0.0.1:8080", "3.14", "12:30:45", "and/or", "C:", "/", "//", r"\", r"\\server", "~/", "./", "..."] {
            assert_eq!(all(no), [] as [Range<usize>; 0], "{no:?}");
        }
    }

    #[test]
    fn all_keeps_the_longest_of_overlapping_finds() {
        assert_eq!(every("objects/1a2b3c4d.txt"), ["objects/1a2b3c4d.txt"]);
        assert_eq!(every("https://a.b/commit/1a2b3c4d"), ["https://a.b/commit/1a2b3c4d"]);
        assert_eq!(every(r"C:/x\y/1a2b3c4d.rs"), [r"C:/x\y/1a2b3c4d.rs"]);
    }

    #[test]
    fn all_is_quick_on_a_long_word_and_still_finds_its_neighbours() {
        for part in ["/", ":", r"\", "a/", "/:"] {
            let text = format!("src/a.rs {} src/b.rs", part.repeat(10_000 / part.len()));
            let start = std::time::Instant::now();
            let found = every(&text);
            assert!(start.elapsed().as_secs() < 10, "{part}: {:?}", start.elapsed());
            assert_eq!((found.first(), found.last()), (Some(&"src/a.rs"), Some(&"src/b.rs")), "{part}");
        }
    }

    #[test]
    fn all_leaves_out_names_numbers_and_words_that_only_contain_a_link_or_path() {
        for no in ["Makefile:12: recipe failed", "profile:dev", "hotel:12", "one and/or.", "10.0.0.0/8"] {
            assert_eq!(every(no), Vec::<&str>::new(), "{no}");
        }
    }

    #[test]
    fn all_ends_a_path_before_a_position_in_brackets_a_mark_or_a_quoted_sentence() {
        for (text, want) in [
            (r"C:\x\y.cs(12,5): error", r"C:\x\y.cs"),
            ("in src/a.rs!", "src/a.rs"),
            ("in src/a.rs?", "src/a.rs"),
            (r#""open C:\x\y.rs now""#, r"C:\x\y.rs"),
        ] {
            assert_eq!(every(text), [want], "{text}");
        }
    }

    #[test]
    fn a_suffix_names_the_line() {
        let dir = std::env::temp_dir().join(format!("h0x-links-line-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("file.rs");
        std::fs::write(&file, "x\n").unwrap();
        std::fs::write(dir.join("README.md"), "x\n").unwrap();
        let line = |link: &str| resolve_with_line(link, Some(&dir)).map(|(t, l)| (t, l));
        assert_eq!(line("file.rs:12"), Some((Target::File(file.clone()), Some(12))));
        assert_eq!(line("file.rs:12:5"), Some((Target::File(file.clone()), Some(12))));
        assert_eq!(line("file.rs:12."), Some((Target::File(file.clone()), Some(12))));
        assert_eq!(line("file.rs"), Some((Target::File(file.clone()), None)));
        assert_eq!(line("README.md"), Some((Target::File(dir.join("README.md")), None)));
        assert_eq!(line("file.rs:").and_then(|(_, l)| l), None, "a colon alone names no line");
        assert_eq!(line("file.rs:x"), None);
        assert_eq!(resolve("file.rs:12", Some(&dir)), Some(Target::File(file.clone())), "resolve still drops the suffix");
        if cfg!(windows) {
            let abs = format!("{}:7", file.display());
            assert_eq!(resolve_with_line(&abs, None), Some((Target::File(file.clone()), Some(7))), "a drive colon is no line");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_relative_path_is_tried_from_the_git_root() {
        let dir = std::env::temp_dir().join(format!("h0x-links-root-{}", std::process::id()));
        let sub = dir.join("crates").join("app");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(dir.join(".git"), "gitdir: elsewhere\n").unwrap();
        std::fs::write(dir.join("src").join("x.rs"), "x\n").unwrap();
        std::fs::write(sub.join("near.rs"), "x\n").unwrap();
        assert_eq!(git_root(&sub), Some(dir.clone()), ".git may be a file");
        assert_eq!(resolve("src/x.rs", Some(&sub)), Some(Target::File(dir.join("src").join("x.rs"))));
        assert_eq!(resolve_with_line("src/x.rs:3", Some(&sub)).and_then(|(_, l)| l), Some(3));
        assert_eq!(resolve("near.rs", Some(&sub)), Some(Target::File(sub.join("near.rs"))), "the folder's own file wins");
        assert_eq!(resolve("src/none.rs", Some(&sub)), None);
        std::fs::remove_file(dir.join(".git")).unwrap();
        std::fs::create_dir(dir.join(".git")).unwrap();
        assert_eq!(git_root(&sub), Some(dir.clone()), ".git may be a folder");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn drive_paths_start_at_a_drive_and_never_inside_unc_or_nt_paths() {
        let ends = |t: &str, at: usize| drive_path_ends(t, at);
        let t = r"see C:\a b\c.rs now";
        let (start, e) = ends(t, 5).unwrap();
        assert_eq!(start, 4);
        assert_eq!(e.iter().map(|&e| &t[start..e]).collect::<Vec<_>>(), [r"C:\a b\c.rs now", r"C:\a b\c.rs", r"C:\a"]);
        // Hovering before the end of a shorter candidate drops the candidates left of it.
        assert_eq!(ends(t, 12).unwrap().1.iter().map(|&e| &t[start..e]).collect::<Vec<_>>(), [r"C:\a b\c.rs now", r"C:\a b\c.rs"]);
        let (start, e) = ends("C:/x/y.rs", 0).unwrap();
        assert_eq!((start, e), (0, vec![9]));
        assert_eq!(ends(r"open (D:\proj\file.md)", 12).unwrap().0, 6);
        assert_eq!(ends(r"\\?\C:\x\y.rs", 5), None, "NT path");
        assert_eq!(ends(r"\\host\share\C:\x", 15), None, "UNC");
        assert_eq!(ends("//host/C:/x", 8), None);
        assert_eq!(ends(r"\\.\C:\x", 5), None, "device path");
        assert_eq!(ends(r"abC:\x", 3), None, "a drive letter is a letter on its own");
        assert_eq!(ends("C:", 0), None);
        assert_eq!(ends("plain text", 3), None);
    }

    #[test]
    #[cfg(windows)]
    fn a_drive_path_with_spaces_is_found_when_it_exists() {
        let dir = std::env::temp_dir().join(format!("h0x links drive {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("c d.rs");
        std::fs::write(&file, "x\n").unwrap();
        let shown = format!("error in {}:12, see above", file.display());
        let at = shown.find("links").unwrap();
        let (range, target, line) = drive_file(&shown, at, None).unwrap();
        assert_eq!(target, Target::File(file.clone()));
        assert_eq!(line, Some(12));
        assert_eq!(&shown[range], format!("{}:12", file.display()));
        let slashes = format!("{}", file.display()).replace('\\', "/");
        assert_eq!(drive_file(&slashes, 3, None).map(|(_, t, _)| t), Some(Target::File(file.clone())));
        assert_eq!(drive_file(r"C:\no\such\file.rs", 3, None), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn line_suffix_edges_overflow_dotfiles_and_schemes() {
        let dir = std::env::temp_dir().join(format!("h0x-links-edges-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("file.rs");
        std::fs::write(&file, "x\n").unwrap();
        std::fs::write(dir.join(".env"), "x\n").unwrap();
        let line = |link: &str| resolve_with_line(link, Some(&dir));
        let at = |n: Option<u32>| Some((Target::File(file.clone()), n));
        assert_eq!(line("file.rs:99999999999"), at(None), "a line past u32 still opens the file");
        assert_eq!(line("file.rs:4294967295"), at(Some(u32::MAX)));
        assert_eq!(line("file.rs:4294967296"), at(None));
        assert_eq!(line("file.rs:007"), at(Some(7)));
        assert_eq!(line("file.rs:12:5."), at(Some(12)));
        assert_eq!(line("file.rs:12:5:3"), None, "two numbers at most");
        assert_eq!(line("file.rs:-1"), None);
        assert_eq!(line("file.rs:1e3"), None);
        assert_eq!(line("file.rs:\u{661}\u{662}"), None, "only ASCII digits name a line");
        assert_eq!(line(".env:3"), Some((Target::File(dir.join(".env")), Some(3))), "a dot file is no scheme");
        // Dotted names are paths unless `//` follows; missing ones resolve to nothing, not a URL.
        for missing in ["v1.2:3", "a.b:c", "node.js:", "example.com:8080", "none.rs:12"] {
            assert!(!matches!(line(missing), Some((Target::Url(_), _))), "{missing:?}");
            assert_eq!(line(missing), None, "{missing:?}");
        }
        for url in ["com.example.app://x", "x+y.z://a", "mailto:me@x.y", "https://x.y:8443/p", "HTTPS://x.y:8443/p:12", "localhost:8080"] {
            assert_eq!(line(url), Some((Target::Url(url.to_owned()), None)), "{url:?}");
        }
        assert_eq!(resolve_with_line("file.rs:12", None), None, "a relative path needs a folder");
        // A `file:` URI keeps its line too.
        let shown = file.to_string_lossy().replace('\\', "/").replace(' ', "%20");
        let uri = if cfg!(windows) { format!("file:///{shown}:12") } else { format!("file://{shown}:12") };
        assert_eq!(resolve_with_line(&uri, None), at(Some(12)), "{uri}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Line numbers count from 1: `file.rs:0` opens the file, at no line.
    #[test]
    fn line_zero_names_no_line() {
        let dir = std::env::temp_dir().join(format!("h0x-links-zero-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("file.rs"), "x\n").unwrap();
        assert_eq!(resolve_with_line("file.rs:0", Some(&dir)), Some((Target::File(dir.join("file.rs")), None)));
        assert_eq!(resolve_with_line("file.rs:0:0", Some(&dir)), Some((Target::File(dir.join("file.rs")), None)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `Makefile:12`, `Dockerfile:3`: a file with no extension and a line is a file, not a
    /// `Makefile:` scheme, when that file exists.
    #[test]
    fn an_existing_file_without_an_extension_takes_a_line() {
        let dir = std::env::temp_dir().join(format!("h0x-links-noext-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["Makefile", "Dockerfile"] {
            std::fs::write(dir.join(name), "x\n").unwrap();
            assert_eq!(resolve_with_line(&format!("{name}:12"), Some(&dir)), Some((Target::File(dir.join(name)), Some(12))), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_and_line_in_a_network_folder_is_answered_without_the_files_there() {
        // Every shape of a share, by its text alone; no path is opened.
        for share in [r"\\h0x.invalid\share", "//h0x.invalid/share", r"\\?\UNC\h0x.invalid\share", r"\\h0x.invalid\share\a b\src"] {
            assert!(network(Path::new(share)), "{share}");
        }
        // The same kind of path to a folder of this disk, so nothing here can reach a network.
        let dir = std::env::temp_dir().join(format!("h0x-links-netdir-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for (file, text) in [(".git", "gitdir: x\n"), ("Makefile", "x\n"), ("a.rs", "x\n"), ("a b.md", "x\n"), ("sub/Dockerfile", "x\n")] {
            std::fs::write(dir.join(file), text).unwrap();
        }
        let net = if cfg!(windows) { dir.canonicalize().unwrap() } else { PathBuf::from(format!("/{}", dir.display())) }.join("sub");
        assert!(network(&net) && net.join("Dockerfile").is_file(), "{net:?}");
        // The folder's own file, one at the git root and one that is nowhere: all alike.
        for link in ["Dockerfile:12", "Makefile:12:5", "Nowhere:12", "localhost:8080"] {
            assert_eq!(resolve_with_line(link, Some(&net)), Some((Target::Url(link.into()), None)), "{link}");
        }
        for link in ["Dockerfile", "a.rs:12:5", "./a.rs", "$PWD/Dockerfile"] {
            assert_eq!(resolve_with_line(link, Some(&net)), None, "{link}");
        }
        assert_eq!(bare_file_line("Dockerfile:12", 2, Some(&net)), None);
        assert_eq!(quoted_file("\"a b.md\"", 2, Some(&net)), None);
        // An ordinary folder still finds both.
        let line = |link: &str, cwd: &Path| resolve_with_line(link, Some(cwd));
        assert_eq!(line("Dockerfile:12", &dir.join("sub")), Some((Target::File(dir.join("sub").join("Dockerfile")), Some(12))));
        assert_eq!(line("Makefile:12:5", &dir.join("sub")), Some((Target::File(dir.join("Makefile")), Some(12))));
        assert_eq!(resolve_with_line("Makefile:12", None), Some((Target::Url("Makefile:12".into()), None)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn git_root_takes_the_nearest_repo_and_a_file_as_the_folder_never_a_share() {
        let dir = std::env::temp_dir().join(format!("h0x-links-roots-{}", std::process::id()));
        let inner = dir.join("vendor").join("lib");
        let deep = inner.join("src").join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(inner.join(".git"), "gitdir: elsewhere\n").unwrap();
        std::fs::write(dir.join("top.rs"), "x\n").unwrap();
        std::fs::write(inner.join("lib.rs"), "x\n").unwrap();
        assert_eq!(git_root(&deep), Some(inner.clone()), "the nearest .git wins");
        assert_eq!(git_root(&dir), Some(dir.clone()), "the folder itself");
        assert_eq!(git_root(&inner.join("lib.rs")), Some(inner.clone()), "a file as the folder: its own folder's repo");
        assert_eq!(resolve_with_line("lib.rs:4", Some(&deep)), Some((Target::File(inner.join("lib.rs")), Some(4))));
        assert_eq!(resolve("./lib.rs", Some(&deep)), Some(Target::File(inner.join("lib.rs"))));
        assert_eq!(resolve("top.rs", Some(&deep)), None, "only the nearest root is tried");
        assert_eq!(resolve(&deep.join("lib.rs").to_string_lossy(), Some(&deep)), None, "an absolute path is never moved to the root");
        assert_eq!(resolve("lib.rs", None), None);
        for share in [r"\\host\share\x", "//host/share/x", r"\\?\UNC\host\share\x"] {
            assert_eq!(git_root(Path::new(share)), None, "{share}");
        }
        let _ = git_root(Path::new(if cfg!(windows) { "C:\\" } else { "/" }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn drive_path_ends_at_text_edges_quotes_and_neighbours() {
        let ends = |t: &str, at: usize| drive_path_ends(t, at);
        let words = |t: &str, at: usize| ends(t, at).map(|(s, e)| e.iter().map(|&e| t[s..e].to_owned()).collect::<Vec<_>>());
        assert!(ends("C:\\", 0).is_none_or(|(_, e)| e.is_empty()), "a bare drive is no file");
        assert!(ends("C:/", 2).is_none_or(|(_, e)| e.is_empty()));
        assert_eq!(words("C:\\x\\y.rs is here", 0).unwrap()[0..2], ["C:\\x\\y.rs is here".to_owned(), "C:\\x\\y.rs is".to_owned()]);
        assert_eq!(words("C:\\x\\y.rs is here", 0).unwrap().last().map(String::as_str), Some("C:\\x\\y.rs"));
        let t = "see C:\\x\\y.rs";
        assert_eq!(ends(t, t.len() - 1), Some((4, vec![t.len()])), "at the end of the text");
        assert_eq!(ends("see C:\\x\\y.rs   ", 6), Some((4, vec![13])), "trailing blanks are no end");
        assert_eq!(ends("open \"C:\\a b\\c.rs\" now", 8).unwrap().0, 6);
        assert_eq!(ends("x='c:/a/b.rs'", 5).unwrap().0, 3);
        assert_eq!(ends("\u{9519}\u{8bef} C:\\x\\y.rs", 9).unwrap().0, 7, "after a multi-byte word");
        assert_eq!(ends("\u{9519}C:\\x\\y.rs", 4), None, "glued to a word");
        assert_eq!(ends("1C:\\x", 1), None);
        assert_eq!(ends("C:\\a D:\\b", 8).unwrap().0, 5, "the drive nearest left of the pointer");
        assert_eq!(ends("C:\\a D:\\b", 2).unwrap().0, 0);
        assert!(ends("C:\\x\\y.rs", 999).is_none_or(|(_, e)| e.is_empty()), "a pointer past the text");
        assert!(ends("C:\\a b c d e f g h i j k l", 0).unwrap().1.len() <= 9, "a few words at most");
        assert_eq!(ends("ab", 0), None);
        assert_eq!(ends("", 0), None);
        // A pointer inside a multi-byte character never panics.
        let t = "\u{e9}\u{e9} C:\\\u{e9}\u{e9}\\x.rs \u{e9}";
        for at in 0..t.len() + 2 {
            let _ = ends(t, at);
        }
    }

    #[test]
    #[cfg(not(windows))]
    fn drive_paths_are_a_windows_thing() {
        assert_eq!(drive_file("C:\\x\\y.rs", 3, None), None);
        assert_eq!(drive_file("/tmp/x C:/y.rs", 9, None), None);
    }

    #[test]
    #[cfg(windows)]
    fn a_drive_path_in_brackets_quotes_or_at_the_text_edges_is_found() {
        let dir = std::env::temp_dir().join(format!("h0x-links-edge-drive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("b.rs");
        std::fs::write(&file, "x\n").unwrap();
        let shown = file.display().to_string();
        let found = |text: &str| {
            let at = text.find(&shown[..3]).unwrap() + 4;
            drive_file(text, at, None).map(|(r, t, l)| (text[r].to_owned(), t, l))
        };
        let want = |text: &str, line: Option<u32>| Some((text.to_owned(), Target::File(file.clone()), line));
        assert_eq!(found(&format!("({shown}:12)")), want(&format!("{shown}:12"), Some(12)));
        assert_eq!(found(&format!("\"{shown}\"")), want(&shown, None));
        assert_eq!(found(&format!("'{shown}:3:9',")), want(&format!("{shown}:3:9"), Some(3)));
        assert_eq!(found(&shown), want(&shown, None), "the whole text");
        assert_eq!(found(&format!("{shown}:7 then more")), want(&format!("{shown}:7"), Some(7)), "at the start");
        assert_eq!(found(&format!("error at {shown}:99999999999")), want(&format!("{shown}:99999999999"), None), "at the end, a line past u32");
        assert_eq!(drive_file("C:\\", 0, None), None);
        assert_eq!(drive_file("see C:\\ now", 5, None), None);
        let unc = format!(r"\\localhost\{}", shown.replacen(':', "$", 1));
        assert_eq!(drive_file(&unc, 14, None), None, "never a share");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_bare_name_keeps_its_line_and_an_extensionless_one_needs_it() {
        let dir = std::env::temp_dir().join(format!("h0x-links-bareline-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("deep")).unwrap();
        std::fs::write(dir.join("plan-test.md"), "x\n").unwrap();
        std::fs::write(dir.join("Makefile"), "x\n").unwrap();
        std::fs::write(dir.join("deep").join("x.rs"), "x\n").unwrap();
        let hit = |text: &str, at: usize| bare_file_line(text, at, Some(&dir)).map(|(r, t, l)| (text[r].to_owned(), t, l));
        assert_eq!(hit("see plan-test.md:12 now", 6), Some(("plan-test.md:12".into(), Target::File(dir.join("plan-test.md")), Some(12))));
        assert_eq!(hit("plan-test.md:12:5: x", 2), Some(("plan-test.md:12:5".into(), Target::File(dir.join("plan-test.md")), Some(12))));
        assert_eq!(hit("plan-test.md", 2), Some(("plan-test.md".into(), Target::File(dir.join("plan-test.md")), None)));
        assert_eq!(hit("plan-test.md: x", 2), Some(("plan-test.md".into(), Target::File(dir.join("plan-test.md")), None)), "a colon alone is no line");
        assert_eq!(hit("plan-test.md:0", 2).map(|h| h.2), Some(None));
        assert_eq!(hit("Makefile:12", 3), Some(("Makefile:12".into(), Target::File(dir.join("Makefile")), Some(12))));
        assert_eq!(hit("Makefile", 3), None, "no extension and no line: not a link");
        assert_eq!(hit("Makefile:", 3), None);
        assert_eq!(hit("Nothere:12", 3), None, "the file must exist");
        assert_eq!(hit("deep:12", 1), None, "a folder is no file");
        assert_eq!(hit(".env:3", 1), None);
        if cfg!(windows) {
            assert_eq!(hit(r"see deep\x.rs:20", 6).map(|h| h.2), Some(Some(20)));
        }
        // `bare_file` itself is unchanged: the name alone.
        assert_eq!(bare_file("plan-test.md:12", 2, Some(&dir)).map(|(r, _)| &"plan-test.md:12"[r]), Some("plan-test.md"));
        assert_eq!(bare_file("Makefile:12", 2, Some(&dir)).map(|(r, _)| &"Makefile:12"[r]), Some("Makefile"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_quoted_relative_path_with_spaces_is_a_link_when_the_file_exists() {
        let dir = std::env::temp_dir().join(format!("h0x-links-quoted-{}", std::process::id()));
        let sub = dir.join("pkg");
        std::fs::create_dir_all(dir.join("b space")).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(dir.join(".git"), "gitdir: x\n").unwrap();
        std::fs::write(dir.join("b space").join("c d.md"), "x\n").unwrap();
        let want = dir.join("b space").join("c d.md");
        let hit = |text: &str, at: usize, cwd: &Path| quoted_file(text, at, Some(cwd)).map(|(r, t, l)| (text[r].to_owned(), t, l));
        let text = "open \"b space/c d.md\" now";
        assert_eq!(hit(text, 8, &dir), Some(("b space/c d.md".into(), Target::File(want.clone()), None)));
        assert_eq!(hit(text, 18, &dir).map(|h| h.1), Some(Target::File(want.clone())), "any word of it");
        assert_eq!(hit("open 'b space/c d.md:7' now", 8, &dir).map(|h| h.2), Some(Some(7)));
        assert_eq!(hit(text, 8, &sub).map(|h| h.1), Some(Target::File(want.clone())), "from the git root");
        assert_eq!(hit(text, 1, &dir), None, "outside the quotes");
        assert_eq!(hit(text, 24, &dir), None, "outside the quotes");
        assert_eq!(hit("open \"b space/none.md\" now", 8, &dir), None, "the file must exist");
        assert_eq!(hit("open \"b space/c d.md now", 8, &dir), None, "no closing quote");
        assert_eq!(hit("open \"c.md\" now", 8, &dir), None, "no blank: not this rule's");
        assert_eq!(hit("open \" b space/c d.md\" now", 8, &dir), None, "padded quotes");
        assert_eq!(hit("say \"https://x.y/a b\" now", 8, &dir), None, "a URL is no file");
        assert_eq!(hit("open \"b space/c d.md\" now", 8, Path::new("")), None);
        assert_eq!(quoted_file(text, 8, None), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Ghostty's own cases (`src/config/url.zig`).
    #[test]
    fn matches_like_ghostty() {
        let cases = [
            ("hello https://example.com world", "https://example.com"),
            ("https://example.com/foo(bar) more", "https://example.com/foo(bar)"),
            ("https://example.com/foo(bar)baz more", "https://example.com/foo(bar)baz"),
            ("Link inside (https://example.com) parens", "https://example.com"),
            ("Link period https://example.com. More text.", "https://example.com"),
            ("Link trailing comma https://example.com, more text.", "https://example.com"),
            ("Link in double quotes \"https://example.com\" and more", "https://example.com"),
            ("Link in single quotes 'https://example.com' and more", "https://example.com"),
            ("some file with https://google.com https://duckduckgo.com links.", "https://google.com"),
            ("and links in it. links https://yahoo.com mailto:test@example.com ssh://1.2.3.4", "https://yahoo.com"),
            ("also match http://example.com non-secure links", "http://example.com"),
            ("match tel://+12123456789 phone numbers", "tel://+12123456789"),
            ("match with query url https://example.com?query=1&other=2 and more text.", "https://example.com?query=1&other=2"),
            (
                "url with dashes [mode 2027](https://github.com/contour-terminal/terminal-unicode-core) for better unicode support",
                "https://github.com/contour-terminal/terminal-unicode-core",
            ),
            ("dot.http://example.com", "http://example.com"),
            ("weird characters https://example.com/~user/?query=1&other=2#hash and more", "https://example.com/~user/?query=1&other=2#hash"),
            ("square brackets https://example.com/[foo] and more", "https://example.com/[foo]"),
            (
                "[13]:TooManyStatements: TempFile#assign_temp_file_to_entity has approx 7 statements [https://example.com/docs/Too-Many-Statements.md]",
                "https://example.com/docs/Too-Many-Statements.md",
            ),
            ("match ftp://example.com ftp links", "ftp://example.com"),
            ("match file://example.com file links", "file://example.com"),
            ("match ssh://example.com ssh links", "ssh://example.com"),
            ("match git://example.com git links", "git://example.com"),
            ("/tmp/test.txt http://www.google.com", "/tmp/test.txt"),
            ("match tel:+18005551234 tel links", "tel:+18005551234"),
            ("match magnet:?xt=urn:btih:1234567890 magnet links", "magnet:?xt=urn:btih:1234567890"),
            ("match ipfs://QmSomeHashValue ipfs links", "ipfs://QmSomeHashValue"),
            ("match ipns://QmSomeHashValue ipns links", "ipns://QmSomeHashValue"),
            ("match gemini://example.com gemini links", "gemini://example.com"),
            ("match gopher://example.com gopher links", "gopher://example.com"),
            ("match news:comp.infosystems.www.servers.unix news links", "news:comp.infosystems.www.servers.unix"),
            ("/Users/ghostty.user/code/example.py", "/Users/ghostty.user/code/example.py"),
            ("/Users/ghostty.user/code/../example.py", "/Users/ghostty.user/code/../example.py"),
            ("/Users/ghostty.user/code/../example.py hello world", "/Users/ghostty.user/code/../example.py"),
            ("../example.py", "../example.py"),
            ("../example.py ", "../example.py"),
            ("first time ../example.py contributor ", "../example.py"),
            ("[link](/home/user/ghostty.user/example)", "/home/user/ghostty.user/example"),
            ("Serving HTTP on :: port 8000 (http://[::]:8000/)", "http://[::]:8000/"),
            ("IPv6 address https://[2001:db8::1]:8080/path", "https://[2001:db8::1]:8080/path"),
            ("IPv6 localhost http://[::1]:3000", "http://[::1]:3000"),
            ("Complex IPv6 https://[2001:db8:85a3:8d3:1319:8a2e:370:7348]:443/", "https://[2001:db8:85a3:8d3:1319:8a2e:370:7348]:443/"),
            ("IPv6 with path https://[2001:db8::1]/path/to/resource", "https://[2001:db8::1]/path/to/resource"),
            ("IPv6 with query https://[2001:db8::1]:8080/api?param=value&other=123", "https://[2001:db8::1]:8080/api?param=value&other=123"),
            ("IPv6 compressed http://[2001:db8::]:80/", "http://[2001:db8::]:80/"),
            ("IPv6 multiple zeros http://[2001:0:0:0:0:0:0:1]", "http://[2001:0:0:0:0:0:0:1]"),
            ("IPv6 link-local https://[fe80::1234:5678:9abc]", "https://[fe80::1234:5678:9abc]"),
            ("IPv6 multicast http://[ff02::1]/stream", "http://[ff02::1]/stream"),
            ("IPv6 in markdown [link](http://[2001:db8::1]/docs)", "http://[2001:db8::1]/docs"),
            ("./spaces-end.   ", "./spaces-end."),
            ("./space middle", "./space middle"),
            ("../test folder/file.txt", "../test folder/file.txt"),
            ("/tmp/test folder/file.txt", "/tmp/test folder/file.txt"),
            ("/tmp/test  folder/file.txt", "/tmp/test"),
            ("diff --git a/src/font/shaper/harfbuzz.zig b/src/font/shaper/harfbuzz.zig", "a/src/font/shaper/harfbuzz.zig"),
            ("/tmp/foo /tmp/bar", "/tmp/foo"),
            ("/tmp/foo.txt /tmp/bar.txt", "/tmp/foo.txt"),
            ("src/config/url.zig", "src/config/url.zig"),
            ("app/folder/file.rb:1", "app/folder/file.rb:1"),
            ("modified:   src/config/url.zig", "src/config/url.zig"),
            ("lib/ghostty/terminal.zig:42:10", "lib/ghostty/terminal.zig:42:10"),
            ("some-pkg/src/file.txt more text", "some-pkg/src/file.txt"),
            ("src/foo.c,baz.txt", "src/foo.c"),
            ("~/foo/bar.txt", "~/foo/bar.txt"),
            ("open ~/Documents/notes.md please", "~/Documents/notes.md"),
            ("~/.config/ghostty/config", "~/.config/ghostty/config"),
            ("directory: ~/src/ghostty-org/ghostty", "~/src/ghostty-org/ghostty"),
            ("$HOME/src/config/url.zig", "$HOME/src/config/url.zig"),
            ("space dir: $PWD/src/ghostty/main.zig", "$PWD/src/ghostty/main.zig"),
            ("foo/$BAR/baz", "foo/$BAR/baz"),
            (".foo/bar/$VAR", ".foo/bar/$VAR"),
            (".config/ghostty/config", ".config/ghostty/config"),
            ("loaded from .local/share/ghostty/state.db now", ".local/share/ghostty/state.db"),
            ("../some/where", "../some/where"),
            ("  - shared/src/foo/SomeItem.m:12, shared/src/", "shared/src/foo/SomeItem.m:12"),
            ("foo.local/share", "foo.local/share"),
            ("2024/report.txt", "2024/report.txt"),
            ("./foo bar,baz", "./foo bar"),
            ("/tmp/foo bar,baz", "/tmp/foo bar"),
            ("./.config/ghostty: Needs upstream (main)", "./.config/ghostty"),
            ("./Downloads: Operation not permitted", "./Downloads"),
        ];
        for (input, expect) in cases {
            assert_eq!(first(input), Some(expect), "{input:?}");
        }
        for input in ["input/output", "foo/bar", "$10/bar", "$10/$20", "$10/bar.txt", "foo/bar,baz.txt", "foo$BAR/baz.txt", "foo~/bar.txt", "// foo bar", "//foo"] {
            assert_eq!(first(input), None, "{input:?}");
        }
    }

    #[test]
    fn editor_remote_links_keep_their_whole_uri() {
        for url in [
            "cursor://vscode-remote/ssh-remote+dev_host/data/1/user/my_project",
            "vscode://vscode-remote/ssh-remote+dev_host/data/1/user/my_project",
        ] {
            let text = format!("Open {url} to continue.");
            let at = text.find(url).unwrap();
            let range = find(&text, at).unwrap();
            assert_eq!(&text[range.clone()], url);
            assert_eq!(resolve(&text[range], None), Some(Target::Url(url.into())));
        }
    }

    #[test]
    fn editor_links_are_found_from_any_character_and_beside_other_links() {
        // A Windows drive inside an editor URI, and a line and column after it.
        let cursor = "cursor://file/C:/Users/me/project/src/main.rs:12:5";
        let https = "https://example.com/a";
        let text = format!("{cursor} {https}");
        for at in [0, 3, cursor.len() - 1] {
            assert_eq!(find(&text, at).map(|r| &text[r]), Some(cursor), "at {at}");
        }
        assert_eq!(find(&text, cursor.len()), None, "the space between them is no link");
        let at = text.find(https).unwrap();
        assert_eq!(find(&text, at).map(|r| &text[r]), Some(https), "other schemes are unchanged");
        assert_eq!(resolve(cursor, None), Some(Target::Url(cursor.into())));
        assert_eq!(resolve(https, None), Some(Target::Url(https.into())));
        // Only the `//` form is a scheme the pattern knows.
        assert_eq!(find("cursor:foo", 0), None);
        assert_eq!(find("vscode", 0), None);
    }

    #[test]
    fn finds_the_link_under_the_pointer() {
        let text = "see https://a.com and /tmp/x.txt.";
        assert_eq!(find(text, 0), None);
        assert_eq!(find(text, 4).map(|r| &text[r]), Some("https://a.com"));
        assert_eq!(find(text, 16).map(|r| &text[r]), Some("https://a.com"));
        assert_eq!(find(text, 17), None);
        assert_eq!(find(text, 25).map(|r| &text[r]), Some("/tmp/x.txt."));
    }

    #[test]
    fn extracts_address_words_at_the_pointer() {
        for (text, expected) in [
            ("<t1hg>", "t1hg"),
            ("[\"macbook/t2w\"]", "macbook/t2w"),
            ("terminal=t1hg,", "t1hg"),
            ("'my-machine_2/t2w'.", "my-machine_2/t2w"),
            ("before t1hg after", "t1hg"),
            ("é t1hg", "t1hg"),
            ("<build.box/t1>.", "build.box/t1"),
            ("1.2.3.4/t1", "1.2.3.4/t1"),
            ("...t1hg.", "t1hg"),
        ] {
            let at = text.find(expected).unwrap();
            for (i, _) in expected.char_indices() {
                assert_eq!(word(text, at + i).map(|r| &text[r]), Some(expected), "{text}");
            }
        }
        for (text, at) in [("<t1>", 0), ("t1 ", 2), ("", 0), ("t1", 2), ("é", 1)] {
            assert_eq!(word(text, at), None);
        }
    }

    #[test]
    fn matches_only_live_addresses_relative_to_the_source_machine() {
        let live = ["t1", "t2", "macbook/t1", "macbook/t2w", "my-machine_2/t3", "build.box/t1", "box/t1"];
        for (word, source, expected) in [
            ("t1", "t2", Some("t1")),
            ("t1", "macbook/t2w", Some("macbook/t1")),
            ("t1", "build.box/t2", Some("build.box/t1")),
            ("t2", "macbook/t1", None),
            ("macbook/t2w", "t1", Some("macbook/t2w")),
            ("my-machine_2/t3", "macbook/t1", Some("my-machine_2/t3")),
            ("t99", "t1", None),
            ("Build", "t1", None),
            ("t", "t1", None),
            ("other/t1", "t1", None),
            ("macbook/t1/extra", "t1", None),
        ] {
            assert_eq!(terminal_address(word, source, live), expected.map(str::to_owned), "{word} in {source}");
        }
    }

    #[test]
    fn dotted_machines_never_match_a_different_suffix_machine() {
        let text = "<build.box/t1>.";
        let range = word(text, text.find("t1").unwrap()).unwrap();
        assert_eq!(&text[range.clone()], "build.box/t1");
        assert_eq!(terminal_address(&text[range.clone()], "t2", ["box/t1"]), None);
        assert_eq!(terminal_address(&text[range], "t2", ["box/t1", "build.box/t1"]), Some("build.box/t1".into()));
    }

    #[test]
    fn files_resolve_only_when_they_exist() {
        let dir = std::env::temp_dir().join(format!("h0x-links-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "").unwrap();
        let file = Target::File(dir.join("src/main.rs"));
        assert_eq!(resolve("src/main.rs", Some(&dir)), Some(file.clone()));
        assert_eq!(resolve("src/main.rs:42:7", Some(&dir)), Some(file.clone()));
        assert_eq!(resolve("src/main.rs.", Some(&dir)), Some(file.clone()));
        assert_eq!(resolve("src/.", Some(&dir)), Some(Target::File(dir.join("src/."))));
        assert_eq!(resolve("src/..", Some(&dir)), Some(Target::File(dir.join("src/.."))));
        assert_eq!(resolve("$PWD/src/main.rs", Some(&dir)), Some(file.clone()));
        assert_eq!(resolve(dir.join("src/main.rs").to_str().unwrap(), None), Some(file));
        assert_eq!(resolve("src/gone.rs", Some(&dir)), None);
        assert_eq!(resolve("src/main.rs", None), None);
        assert_eq!(resolve("https://a.com/x", None), Some(Target::Url("https://a.com/x".into())));
        #[cfg(unix)]
        {
            let dotted = dir.join("src/main.rs.");
            std::fs::write(&dotted, "").unwrap();
            assert_eq!(resolve("src/main.rs.", Some(&dir)), Some(Target::File(dotted)));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn opener_args(target: &Target) -> Option<Vec<String>> {
        opener(target).map(|o| match o {
            Opener::Command(c) => c.get_args().map(|a| a.to_string_lossy().into_owned()).collect(),
            #[cfg(windows)]
            Opener::Shell(url) => vec![url],
        })
    }

    #[test]
    fn query_links_keep_their_full_target() {
        for url in ["https://example.com/?a=1&b=2", "https://localhost:17480/login?t=abc%3D%3D"] {
            let text = format!("Dashboard: {url}");
            let range = find(&text, text.find(url).unwrap()).unwrap();
            assert_eq!(&text[range.clone()], url);
            assert_eq!(resolve(&text[range], None), Some(Target::Url(url.into())));
        }
        // A file: link is never a Url: it names a local file that exists, or nothing.
        let winver = "file:///C:/Windows/System32/winver.exe";
        let text = format!("Dashboard: {winver}");
        let range = find(&text, text.find(winver).unwrap()).unwrap();
        assert_eq!(&text[range.clone()], winver);
        let expected = (cfg!(windows) && Path::new("C:/Windows/System32/winver.exe").exists()).then(|| Target::File(PathBuf::from("C:/Windows/System32/winver.exe")));
        assert_eq!(resolve(&text[range], None), expected);
        // The whole query reaches the handler; a file: link still never does.
        for url in ["https://example.com/?a=1&b=2", "https://localhost:17480/login?t=abc%3D%3D"] {
            assert_eq!(opener_args(&Target::Url(url.into())), Some(vec![url.to_owned()]), "{url}");
        }
        assert_eq!(opener_args(&Target::Url("file:///C:/Windows/System32/winver.exe".into())), None);
    }

    #[test]
    fn only_web_and_mail_links_reach_the_opener() {
        for url in ["https://a.com/x", "HTTP://A.COM", "Https://a.com", "mailto:a@b.c", "MAILTO:a@b.c"] {
            assert_eq!(opener_args(&Target::Url(url.into())), Some(vec![url.to_owned()]), "{url}");
        }
        for url in [
            "",
            "javascript:alert(1)",
            "file:///C:/Windows/System32/calc.exe",
            "FILE:///etc/passwd",
            "smb://server/share/a.bat",
            "ms-settings:",
            "ms-msdt:/id",
            "search-ms:query=x",
            "vscode://file/x",
            "ftp://a.com/x",
            "http:a.com",
            "https:\\\\server\\share",
            "\\\\server\\share\\a.bat",
            "https://a.com/x y",
            "https://a.com/x\ty",
            "https://a.com/\u{7}",
            "https://a.com/\n",
            "mailto:a@b.c\r\n",
            " https://a.com",
        ] {
            assert_eq!(opener_args(&Target::Url(url.into())), None, "{url:?}");
        }
    }

    #[test]
    fn links_with_invisible_or_bidi_characters_never_reach_the_opener() {
        assert!(web_or_mail("https://a.com/gpj.exe"));
        for c in [
            '\u{00AD}', '\u{034F}', '\u{061C}', '\u{180E}', '\u{200B}', '\u{200F}', '\u{2028}', '\u{2029}', '\u{202A}', '\u{202E}', '\u{2060}', '\u{2064}', '\u{2065}', '\u{2066}', '\u{2069}', '\u{206A}', '\u{206F}', '\u{FEFF}',
            '\u{E0000}', '\u{E0001}', '\u{E007F}',
        ] {
            for url in [format!("https://a.com/{c}gpj.exe"), format!("{c}https://a.com/"), format!("mailto:a{c}@b.c")] {
                assert!(!web_or_mail(&url), "{url:?}");
                assert_eq!(opener_args(&Target::Url(url.clone())), None, "{url:?}");
            }
        }
        assert!(!web_or_mail("https://a.com/\u{202E}gpj.exe"));
        assert!(!web_or_mail("https://a\u{200B}.com/"));
        // Just outside the refused ranges.
        for c in [
            '\u{00AC}', '\u{00AE}', '\u{034E}', '\u{0350}', '\u{061B}', '\u{061D}', '\u{180D}', '\u{180F}', '\u{200A}', '\u{2010}', '\u{2027}', '\u{202F}', '\u{205F}', '\u{2070}', '\u{FEFE}',
            '\u{FF00}', '\u{DFFFF}', '\u{E0080}',
        ] {
            let url = format!("https://a.com/{c}");
            assert_eq!(web_or_mail(&url), !c.is_whitespace() && !c.is_control(), "{url:?}");
        }
    }

    #[test]
    fn files_are_shown_in_their_folder_never_opened() {
        let dir = std::env::temp_dir();
        for name in ["y.exe", "a.bat", "a.cmd", "a.ps1", "a.sh", "a.lnk", "A.app", "notes.txt"] {
            let path = dir.join(name);
            let args = opener_args(&Target::File(path.clone())).unwrap();
            // macOS passes the path after `-R`, which reveals it in Finder; the exact args are asserted below.
            #[cfg(not(target_os = "macos"))]
            assert!(!args.iter().any(|a| Path::new(a) == path.as_path()), "{name}: {args:?}");
            #[cfg(windows)]
            assert_eq!(args, [format!("/select,\"{}\"", path.components().collect::<PathBuf>().display())]);
            #[cfg(target_os = "macos")]
            assert_eq!(args, ["-R".to_owned(), path.display().to_string()]);
            #[cfg(not(any(windows, target_os = "macos")))]
            assert_eq!(args, [path.parent().unwrap().display().to_string()]);
        }
        #[cfg(windows)]
        {
            assert_eq!(opener_args(&Target::File(PathBuf::from(r"C:\x\y.exe"))), Some(vec![r#"/select,"C:\x\y.exe""#.to_owned()]));
            assert_eq!(opener_args(&Target::File(PathBuf::from(r"C:\x/src/y.bat"))), Some(vec![r#"/select,"C:\x\src\y.bat""#.to_owned()]));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_link_leads_away_only_when_its_target_is_another_machine() {
        for path in [r"\\host\share", "//host/share/a", r"\\?\UNC\host\share", r"\??\UNC\host\share", r"\\.\pipe\x"] {
            assert!(elsewhere(Path::new(path)), "{path}");
        }
        for path in [r"C:\a", r"\\?\C:\a", r"\??\C:\a", r"\\?\Volume{0}\a", r"..\a", r"\a"] {
            assert!(!elsewhere(Path::new(path)), "{path}");
        }
        let dir = std::env::temp_dir().join(format!("h0x-links-away-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::fs::write(dir.join("real").join("a.txt"), "x").unwrap();
        // Symbolic links need Developer Mode or elevation: skipped without. Making one opens nothing.
        if std::os::windows::fs::symlink_dir(r"\\h0x.invalid\share", dir.join("away")).is_ok() {
            std::os::windows::fs::symlink_dir("away", dir.join("chain")).unwrap();
            for link in ["away", r"away\a.txt", r"away\a.txt:12", "chain", r"real\..\chain\a.txt"] {
                assert!(linked_away(&dir.join(link)), "{link}");
                assert_eq!(resolve(link, Some(&dir)), None, "{link}");
                assert_eq!(kind(&dir.join(link)), Kind::Reveal, "{link}");
            }
            std::os::windows::fs::symlink_dir("real", dir.join("near")).unwrap();
            assert!(!linked_away(&dir.join(r"near\a.txt")));
        }
        assert!(!linked_away(&dir.join(r"real\a.txt")));
        assert!(!linked_away(&dir.join("missing")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn network_paths_are_refused() {
        for path in [r"\\server\share\a.bat", "//server/share/a.bat", r"\\?\UNC\server\share\a.exe"] {
            assert_eq!(opener_args(&Target::File(PathBuf::from(path))), None, "{path}");
            assert_eq!(resolve(path, None), None, "{path}");
            assert_eq!(resolve(path, Some(&std::env::temp_dir())), None, "{path}");
        }
        assert_eq!(resolve("", None), None);
    }

    /// Only refused targets: anything else would start the system's opener.
    #[test]
    fn try_open_says_that_a_refused_target_was_not_opened() {
        for url in ["", "javascript:alert(1)", "file:///a/b.txt", "h0x-test://a", r"\\server\share\a.pdf"] {
            let target = Target::Url(url.into());
            assert!(opener(&target).is_none(), "{url:?}");
            for default_app in [false, true] {
                assert!(try_open(&target, default_app).is_err_and(|why| !why.is_empty()), "{url:?} {default_app}");
            }
        }
        for path in ["//server/share/a.pdf", r"\\server\share\a.pdf", r"\\?\UNC\server\share\a.pdf"] {
            assert!(network(Path::new(path)), "{path}");
            for default_app in [false, true] {
                assert!(try_open(&Target::File(path.into()), default_app).is_err_and(|why| !why.is_empty()), "{path} {default_app}");
            }
        }
    }

    #[test]
    fn spoofed_and_injected_links_are_refused() {
        for url in [
            "mailto:a@b.c\nBcc:evil@x.com",
            "mailto:a@b.c\r\nBcc:evil@x.com",
            "https://a.com/\u{85}",
            "https://a.com/\u{a0}x",
            "https://a.com/\u{2028}x",
            "https://a.com/\u{3000}x",
            "https://a.com/\u{0}",
            "https://a.com/\u{9b}",
            "https:",
            "https:/a.com",
            "https ://a.com",
            "http//a.com",
        ] {
            assert_eq!(opener_args(&Target::Url(url.into())), None, "{url:?}");
        }
        // Hosts are the browser's business: any https link without whitespace opens as given.
        for url in ["https://xn--e1afmkfd.xn--p1ai/", "https://bücher.de/", "https://a.com?q=1", "https://a.com#top", "MailTo:a@b.c?subject=hi%0Athere"] {
            assert_eq!(opener_args(&Target::Url(url.into())), Some(vec![url.to_owned()]), "{url}");
        }
    }

    #[test]
    fn mixed_slash_network_paths_and_remote_folders_are_refused() {
        for path in [r"\/server/share/a.bat", r"/\server\share\a.bat", r"\\.\PIPE\x", "//?/UNC/server/share/a.exe"] {
            assert_eq!(opener_args(&Target::File(PathBuf::from(path))), None, "{path}");
            assert_eq!(resolve(path, None), None, "{path}");
            assert_eq!(resolve(path, Some(&std::env::temp_dir())), None, "{path}");
        }
        // A relative link in a terminal whose folder is a share names the other machine too.
        for cwd in [r"\\server\share\project", "//server/share/project"] {
            for link in ["a.txt", "src/main.rs:42", "$PWD/a.txt"] {
                assert_eq!(resolve(link, Some(Path::new(cwd))), None, "{cwd} {link}");
            }
        }
    }

    #[test]
    fn nt_object_paths_are_refused() {
        for path in [
            r"\??\UNC\host\share\x",
            "/??/UNC/host/x",
            r"\??\GLOBALROOT\Device\x",
            r"/??\UNC\host\share\x",
            r"\??/UNC/host/share/x",
            r"\??\C:\x",
        ] {
            assert!(network(Path::new(path)), "{path}");
            assert_eq!(opener_args(&Target::File(PathBuf::from(path))), None, "{path}");
            assert_eq!(resolve(path, None), None, "{path}");
            assert_eq!(resolve(path, Some(&std::env::temp_dir())), None, "{path}");
            // A remote pane's POSIX folder: the link replaces it whole on Windows.
            assert_eq!(resolve(path, Some(Path::new("/home/u"))), None, "{path}");
            assert!(network(&Path::new("/home/u").join(path)) || cfg!(not(windows)), "{path}");
        }
        // Lookalikes that are ordinary names stay local.
        for path in ["/home/u/??/x", "??/x", "/?/x", r"\?x", "/home/u/src/a.rs", "src/a.rs"] {
            assert!(!network(Path::new(path)), "{path}");
        }
        assert!(!network(&Path::new("/home/u").join("src/a.rs")));
        #[cfg(windows)]
        {
            for path in [r"C:\x\y.txt", "C:/x", "C:x", r"\x\y"] {
                assert!(!network(Path::new(path)), "{path}");
            }
            for path in [r"\\?\C:\x", r"\\?\UNC\host\share\x", r"\\.\C:\x", r"\\?\GLOBALROOT\Device\x", r"\\host\share\x"] {
                assert!(network(Path::new(path)), "{path}");
            }
        }
    }

    #[test]
    fn urls_explorer_would_split_are_refused() {
        for url in ["https://x/,C:/a.cmd", "https://x/\"a", r"https://x/a\b", "https://x/`a`", "mailto:a@b.c,d@e.f"] {
            assert!(!web_or_mail(url), "{url}");
            assert_eq!(opener_args(&Target::Url(url.into())), None, "{url}");
        }
        for url in ["https://x/%2CC:/a.cmd", "https://x/%22a", "https://x/a%5Cb"] {
            assert!(web_or_mail(url), "{url}");
            assert_eq!(opener_args(&Target::Url(url.into())), Some(vec![url.to_owned()]), "{url}");
        }
    }

    #[test]
    fn file_uris_name_a_path_of_this_machine_only() {
        for (uri, path) in [
            ("file:///tmp/a.txt", "/tmp/a.txt"),
            ("FILE:///tmp/a.txt", "/tmp/a.txt"),
            ("File://localhost/tmp/a.txt", "/tmp/a.txt"),
            ("file://LOCALHOST/tmp/a.txt", "/tmp/a.txt"),
            ("file:///tmp/My%20Notes/a%20b.txt", "/tmp/My Notes/a b.txt"),
            ("file:///tmp/a.txt?line=4#L4", "/tmp/a.txt"),
            ("file:///tmp/a.txt#?x", "/tmp/a.txt"),
            // Encoded `#` and `?` are part of the name, decoded only after the query is cut.
            ("file:///tmp/a%23b%3fc.txt", "/tmp/a#b?c.txt"),
            ("file:///tmp/%C3%BC%c3%bc.txt", "/tmp/üü.txt"),
            ("file:///tmp/ü.txt", "/tmp/ü.txt"),
            ("file:///", "/"),
        ] {
            assert_eq!(file_uri_path(uri).as_deref(), Some(path), "{uri}");
        }
        // `/C:/…` is a drive path on Windows only.
        for (uri, drive) in [("file:///C:/Users/a%20b/x.txt", "C:/Users/a b/x.txt"), ("file://localhost/c:/x.txt", "c:/x.txt")] {
            let expected = if cfg!(windows) { drive.to_owned() } else { format!("/{drive}") };
            assert_eq!(file_uri_path(uri), Some(expected), "{uri}");
        }
        for uri in [
            // Another machine, however it is spelled.
            "file://server/share/a.txt",
            "file://evil.com/etc/passwd",
            "file://localhost.evil.com/tmp/a.txt",
            "file://127.0.0.1/tmp/a.txt",
            "file://user@localhost/tmp/a.txt",
            "file://localhost:80/tmp/a.txt",
            "file://localhost?x",
            // Not `file://`.
            "file:",
            "file:/tmp/a.txt",
            "file:tmp/a.txt",
            // No path.
            "file://",
            "file://localhost",
            "file://?/tmp/a.txt",
            // Bad escapes, NUL and bytes that are not UTF-8.
            "file:///tmp/%zz.txt",
            "file:///tmp/%2",
            "file:///tmp/%",
            "file:///tmp/%g0.txt",
            "file:///tmp/a%00.txt",
            "file:///%00",
            "file:///tmp/%ff.txt",
            "file:///tmp/%C3.txt",
            "file:///tmp/%C3%28.txt",
        ] {
            assert_eq!(file_uri_path(uri), None, "{uri}");
            assert_eq!(resolve(uri, Some(&std::env::temp_dir())), None, "{uri}");
        }
    }

    #[test]
    fn file_uris_resolve_to_files_that_exist_here_and_never_to_shares() {
        let dir = std::env::temp_dir().join(format!("h0x-file-uri-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("My Notes")).unwrap();
        let file = dir.join("My Notes").join("a b.txt");
        std::fs::write(&file, "").unwrap();
        // `file:///C:/…` on Windows, `file:///tmp/…` elsewhere.
        let uri = |path: &Path| {
            let text = path.to_str().unwrap().replace('\\', "/").replace(' ', "%20");
            if text.starts_with('/') { format!("file://{text}") } else { format!("file:///{text}") }
        };
        let found = Some(Target::File(file.clone()));
        assert_eq!(resolve(&uri(&file), None), found);
        assert_eq!(resolve(&format!("{}?x=1#top", uri(&file)), None), found);
        assert_eq!(resolve(&uri(&file).replacen("file://", "file://localhost", 1), None), found);
        assert_eq!(resolve(&uri(&file).replacen("file://", "FILE://", 1), Some(Path::new("/elsewhere"))), found);
        assert_eq!(resolve(&uri(&dir), None), Some(Target::File(dir.clone())));
        assert_eq!(resolve(&uri(&dir.join("gone.txt")), None), None);
        assert_eq!(resolve(&uri(&file).replacen("file://", "file://server", 1), None), None);
        // A file: link never becomes a web link handed to the opener.
        assert!(!matches!(resolve(&uri(&file), None), Some(Target::Url(_))));
        // Shares hidden in the path: an empty host, then `//server` or encoded backslashes.
        for uri in [
            "file:////server/share/a.txt",
            "file://localhost//server/share/a.txt",
            "file:///%5C%5Cserver%5Cshare%5Ca.txt",
            "file:///%2F%2Fserver/share/a.txt",
            "file:///%5C%3F%3F%5CUNC%5Cserver%5Cshare%5Ca.txt",
        ] {
            assert_eq!(resolve(uri, None), None, "{uri}");
            assert_eq!(resolve(uri, Some(&dir)), None, "{uri}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn text_files_open_in_the_editor_documents_go_to_the_system_and_the_rest_are_revealed() {
        let dir = std::env::temp_dir().join(format!("h0x-kind-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let touch = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, "").unwrap();
            path
        };
        for name in [
            "a.txt", "a.md", "a.markdown", "a.json", "a.jsonc", "Cargo.toml", "a.yaml", "a.yml", "a.rs", "a.js", "a.mjs", "a.cjs", "a.ts", "a.tsx", "a.jsx", "a.py",
            "a.go", "a.java", "a.kt", "a.c", "a.h", "a.cpp", "a.hpp", "a.cs", "a.rb", "a.php", "a.sh", "a.bash", "a.zsh", "a.fish", "a.html", "a.htm", "a.css",
            "a.scss", "a.xml", "a.csv", "a.log", "a.ini", "a.cfg", "a.conf", "a.env", "superbase.env", "a.config.env", "UPPER.TXT", "Mixed.Md", "release.notes.rs", "a b.txt",
        ] {
            assert_eq!(kind(&touch(name)), Kind::Text, "{name}");
        }
        // Windows mixed slashes.
        std::fs::write(dir.join("sub").join("b.md"), "").unwrap();
        assert_eq!(kind(&dir.join("sub/b.md")), Kind::Text);
        for ext in [
            "exe", "bat", "cmd", "com", "ps1", "psm1", "vbs", "vbe", "wsf", "msi", "msp", "lnk", "scr", "reg", "app", "dmg", "pkg", "deb", "rpm", "appimage", "jar", "url",
            "hta", "jse", "wsh", "wsc", "pif", "cpl", "msc", "inf", "scf", "application", "appx", "msix", "command", "run",
        ] {
            for name in [format!("x.{ext}"), format!("X.{}", ext.to_ascii_uppercase()), format!("notes.txt.{ext}")] {
                assert_eq!(kind(&touch(&name)), Kind::Reveal, "{name}");
            }
        }
        for name in ["Run.Bat", "a.AppImage", "SETUP.Exe", "a.MsI"] {
            assert_eq!(kind(&touch(name)), Kind::Reveal, "{name}");
        }
        for name in ["a.png", "a.PDF", "a.docx", "a.xlsx"] {
            assert_eq!(kind(&touch(name)), Kind::System, "{name}");
        }
        for name in ["a.svg", "a.mp4", "a.zip", "a.tar.gz"] {
            assert_eq!(kind(&touch(name)), Kind::Reveal, "{name}");
        }
        // No plain extension: none, an empty one, a dotfile, a stream, a lookalike letter.
        // Well-known text files without an extension open in the editor (0.1.29: `Makefile:12` links).
        for name in TEXT_NAMES {
            assert_eq!(kind(&touch(name)), Kind::Text, "{name}");
        }
        for name in ["makefile.exe", "Makefile.bat", "MAKEFILE", "Makefile2", "build"] {
            assert_ne!(kind(&touch(name)), Kind::Text, "{name}");
        }
        for name in [".bashrc", ".txt", "a.txt:stream", "a.txt::$DATA", "a.еxe", "a.tхt", "a.exe ", "a.txt.", "a.exe.", "a."] {
            let path = dir.join(name);
            let _ = std::fs::write(&path, "");
            assert_eq!(kind(&path), Kind::Reveal, "{name:?}");
        }
        // A folder, even one named like a document, and a file that is gone.
        std::fs::create_dir_all(dir.join("folder.txt")).unwrap();
        assert_eq!(kind(&dir.join("folder.txt")), Kind::Reveal);
        assert_eq!(kind(&dir), Kind::Reveal);
        assert_eq!(kind(&dir.join("gone.txt")), Kind::Reveal);
        assert_eq!(kind(Path::new("")), Kind::Reveal);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Names starting `.env` are text in any case; otherwise only the last extension counts, and an unknown one
    // is only revealed.
    #[test]
    fn env_files_are_text_by_their_last_extension_only() {
        let dir = std::env::temp_dir().join(format!("h0x-kind-env-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let touch = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, "A=1\n").unwrap();
            path
        };
        for name in ["UPPER.ENV", "Mixed.Env", "my project.env"] {
            assert_eq!(kind(&touch(name)), Kind::Text, "{name}");
        }
        for name in [".env", ".env.local", ".ENV.example", ".envrc"] {
            assert_eq!(kind(&touch(name)), Kind::Text, "{name}");
        }
        for name in ["a.env.example", "x.envrc", "a.env2x"] {
            assert_eq!(kind(&touch(name)), Kind::Reveal, "{name}");
        }
        // Gone, or named with a trailing dot: never text.
        assert_eq!(kind(&dir.join("gone.env")), Kind::Reveal);
        assert_eq!(kind(&dir.join("a.env.")), Kind::Reveal);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // The Files panel's TEXT_EXT (defaults/mods/files/main.js) is this TEXT list, item for item.
    #[test]
    fn text_matches_the_files_panel_text_ext_list() {
        let js = include_str!("../defaults/mods/files/main.js");
        let line = js.lines().find(|l| l.trim_start().starts_with("const TEXT_EXT = new Set([")).expect("TEXT_EXT in main.js");
        let inner = line.split_once('[').and_then(|(_, rest)| rest.split_once(']')).map(|(inside, _)| inside).expect("one array literal");
        let ext: Vec<&str> = inner.split(',').map(|s| s.trim().trim_matches('"')).filter(|s| !s.is_empty()).collect();
        assert_eq!(ext, TEXT, "main.js TEXT_EXT and links.rs TEXT differ");
        let mut unique = TEXT.to_vec();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), TEXT.len(), "no extension twice");
        assert!(TEXT.iter().all(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())), "lower-case letters and digits only");
    }

    #[test]
    fn a_link_named_like_a_document_that_leads_to_a_program_is_only_revealed() {
        let dir = std::env::temp_dir().join(format!("h0x-kind-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for target in ["prog.exe", "setup.MSI", "script"] {
            std::fs::write(dir.join(target), "").unwrap();
        }
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        #[cfg(unix)]
        let link = |target: &str, name: &str| std::os::unix::fs::symlink(dir.join(target), dir.join(name)).is_ok();
        // Symbolic links need Developer Mode or elevation on Windows: skipped without.
        #[cfg(windows)]
        let link = |target: &str, name: &str| {
            if target == "folder" {
                std::os::windows::fs::symlink_dir(dir.join(target), dir.join(name)).is_ok()
            } else {
                std::os::windows::fs::symlink_file(dir.join(target), dir.join(name)).is_ok()
            }
        };
        for (target, name) in [("prog.exe", "notes.txt"), ("setup.MSI", "photo.png"), ("script", "readme.md"), ("folder", "doc.txt")] {
            if link(target, name) {
                assert_eq!(kind(&dir.join(name)), Kind::Reveal, "{name} -> {target}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unlisted_types_are_revealed_in_any_case_and_only_the_last_extension_counts() {
        let dir = std::env::temp_dir().join(format!("h0x-kind-unlisted-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder.pdf")).unwrap();
        let touch = |name: &str| {
            let path = dir.join(name);
            // Some of these names cannot be made on every system; they are revealed there as well.
            let _ = std::fs::write(&path, "");
            path
        };
        for ext in [
            "pyw", "pyz", "chm", "xll", "diagcab", "jnlp", "terminal", "tool", "inetloc", "webloc", "fileloc", "workflow", "svg", "doc", "xls", "docm", "xlsm", "zip",
            "desktop",
        ] {
            let mixed = format!("{}{}", ext[..1].to_ascii_uppercase(), &ext[1..]);
            for name in [format!("a.{ext}"), format!("B.{}", ext.to_ascii_uppercase()), format!("c.{mixed}"), format!("report.pdf.{ext}"), format!("notes.txt.{ext}")] {
                assert_eq!(kind(&touch(&name)), Kind::Reveal, "{name}");
            }
        }
        // Next to a listed type, but not one.
        for name in ["a.pd", "a.pdfx", "a.xpdf", "a.jpe", "a.docxx", "a.txtx", "a.pdf~", "a.7z", "pdf", "report", ".pdf"] {
            assert_eq!(kind(&touch(name)), Kind::Reveal, "{name}");
        }
        for name in ["a.pdf.", "a.pdf ", "a.pdf. ", "a.pdf...", "a.pdf:stream", "a.pdf::$DATA", "a.pdf:b.pyw"] {
            assert_eq!(kind(&touch(name)), Kind::Reveal, "{name:?}");
        }
        // Elsewhere `:` is an ordinary character.
        if cfg!(windows) {
            assert_eq!(kind(&touch("a.zip:b.pdf")), Kind::Reveal, "a stream inside another file");
        }
        assert_eq!(kind(&dir.join("folder.pdf")), Kind::Reveal, "a folder named like a document");
        assert_eq!(kind(&dir.join("folder.pdf/")), Kind::Reveal, "and with a slash after it");
        assert_eq!(kind(&touch("folder.pdf/report")), Kind::Reveal, "the folder's extension is not the file's");
        assert_eq!(kind(&dir.join("gone.pdf")), Kind::Reveal);
        assert_eq!(kind(Path::new("")), Kind::Reveal);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_listed_document_type_goes_to_the_system_in_any_case() {
        let dir = std::env::temp_dir().join(format!("h0x-kind-documents-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("My Files.d")).unwrap();
        let touch = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, "").unwrap();
            path
        };
        for ext in [
            "pdf", "epub", "rtf", "docx", "xlsx", "pptx", "odt", "ods", "odp", "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "ico",
        ] {
            for name in [format!("a.{ext}"), format!("B.{}", ext.to_ascii_uppercase()), format!("a.exe.{ext}"), format!("My Files.d/a b.{ext}")] {
                assert_eq!(kind(&touch(&name)), Kind::System, "{name}");
            }
        }
        assert_eq!(kind(&touch("Mixed.PdF")), Kind::System);
        assert!(DOCUMENTS.iter().all(|e| !TEXT.contains(e)), "a type is text or a document, never both");
        #[cfg(windows)]
        {
            let back = dir.to_str().unwrap().replace('/', "\\");
            for path in [format!(r"{back}\My Files.d\a b.pdf"), format!(r"{back}\My Files.d/a b.pdf"), format!("{}/My Files.d/a b.pdf", back.replace('\\', "/"))] {
                assert_eq!(kind(Path::new(&path)), Kind::System, "{path}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_listed_text_types_that_are_not_scripts_may_go_to_the_default_app() {
        for path in [
            "notes.txt", "NOTES.TXT", "Mixed.Md", "a.csv", "a.log", "a.json", "a.exe.txt", "a.py.txt", "my project.env", ".env.txt", r"C:\Users\me\My Files\a b.txt",
            "C:/Users/me/notes.md", "/Users/me/Documents/notes.txt",
        ] {
            assert!(default_app_reads(Path::new(path)), "{path}");
        }
        for ext in ["js", "jsx", "mjs", "cjs", "py", "sh", "bash", "zsh", "fish", "rb", "php"] {
            for name in [format!("a.{ext}"), format!("A.{}", ext.to_ascii_uppercase()), format!("notes.txt.{ext}"), format!(".env.{ext}")] {
                assert!(!default_app_reads(Path::new(&name)), "{name}");
            }
        }
        for path in [
            // No extension at all, though the editor reads some of these.
            "", "/", ".", "..", "notes", "Makefile", "README", ".env", ".envrc", ".txt",
            // Not a text type.
            ".env.exe", ".ENV.EXE", ".env.command", ".env.pyw", ".env.local", "report.pdf", "report.pdf.pyw", "notes.txt.pyw", "a.svg", "a.webloc",
            // Not a plain extension.
            "a.txt.", "a.txt ", "a.", "a.txt:stream", "a.txt::$DATA",
            // The folder's extension is not the file's.
            r"C:\notes.txt\run.exe", "/Users/me/notes.txt/run", "/Users/me/notes.txt/run.command",
        ] {
            assert!(!default_app_reads(Path::new(path)), "{path:?}");
        }
    }

    // A name starting `.env` is read in the editor whatever follows; it is never one for the default app.
    #[test]
    fn env_names_with_another_extension_are_text_and_never_go_to_the_default_app() {
        let dir = std::env::temp_dir().join(format!("h0x-kind-env-ext-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".env.d")).unwrap();
        for name in [".env.exe", ".Env.Command", ".env.pyw", ".env.pdf"] {
            let path = dir.join(name);
            std::fs::write(&path, "").unwrap();
            assert_eq!(kind(&path), Kind::Text, "{name}");
            assert!(!default_app_reads(&path), "{name}");
        }
        assert_eq!(kind(&dir.join(".env.d")), Kind::Reveal, "a folder");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_goes_to_the_system_only_when_it_and_its_file_are_both_documents() {
        let dir = std::env::temp_dir().join(format!("h0x-kind-link-types-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["real.pdf", "real.txt", "real.py", "real.pyw", "real.zip", ".env.exe"] {
            std::fs::write(dir.join(file), "").unwrap();
        }
        for (name, target, expected) in [
            ("a.pdf", "real.pdf", Kind::System),
            ("b.png", "real.pdf", Kind::System),
            ("c.pdf", "real.pyw", Kind::Reveal),
            ("d.pdf", "real.zip", Kind::Reveal),
            ("e.pdf", "real.txt", Kind::Reveal),
            ("f.pdf", "real.py", Kind::Reveal),
            ("g.pdf", ".env.exe", Kind::Reveal),
            ("h.pdf", "missing.pdf", Kind::Reveal),
            // A link to a link counts for the last file.
            ("i.pdf", "c.pdf", Kind::Reveal),
            ("j.pdf", "a.pdf", Kind::System),
            // The link's own name counts too.
            ("k.pyw", "real.pdf", Kind::Reveal),
            ("l", "real.pdf", Kind::Reveal),
            ("m.txt", "real.pyw", Kind::Reveal),
            ("n.txt", "real.txt", Kind::Text),
        ] {
            let path = dir.join(name);
            std::os::unix::fs::symlink(dir.join(target), &path).unwrap();
            assert_eq!(kind(&path), expected, "{name} -> {target}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_forward_slash_files_are_selected_with_backslashes() {
        assert_eq!(opener_args(&Target::File(PathBuf::from("C:/x/y.exe"))), Some(vec![r#"/select,"C:\x\y.exe""#.to_owned()]));
        assert_eq!(opener_args(&Target::File(PathBuf::from("C:/My Files/a b.txt"))), Some(vec![r#"/select,"C:\My Files\a b.txt""#.to_owned()]));
    }

    #[cfg(windows)]
    #[test]
    fn only_checked_web_and_mail_links_reach_the_windows_shell_handler() {
        for url in ["https://a.com/?a=1&b=2", "HTTP://A.COM", "mailto:a@b.c"] {
            assert!(matches!(opener(&Target::Url(url.into())), Some(Opener::Shell(u)) if u == url), "{url}");
        }
        for url in [
            "",
            "file:///C:/Windows/System32/calc.exe",
            "FILE://server/share/a.exe",
            r"C:\Windows\System32\calc.exe",
            "C:/x/y.exe",
            r"\\server\share\a.bat",
            r"\\?\C:\x.exe",
            r"\\.\PIPE\x",
            r"\??\C:\x.exe",
            "ms-settings:",
            "https://x/,C:/a.cmd",
            "https://a.com/\u{202E}gpj.exe",
        ] {
            assert!(opener(&Target::Url(url.into())).is_none(), "{url:?}");
        }
        // A file, even one named like a link, is only shown selected by explorer.
        for (path, select) in [
            (r"C:\x\y.exe", r#"/select,"C:\x\y.exe""#),
            ("C:/x/https:/a.com", r#"/select,"C:\x\https:\a.com""#),
            (r"C:\x\mailto:a@b.c", r#"/select,"C:\x\mailto:a@b.c""#),
        ] {
            match opener(&Target::File(PathBuf::from(path))) {
                Some(Opener::Command(c)) => {
                    assert_eq!(c.get_program(), std::ffi::OsStr::new("explorer.exe"), "{path}");
                    let args: Vec<String> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
                    assert_eq!(args, [select.to_owned()], "{path}");
                }
                _ => panic!("{path}: not shown in its folder"),
            }
        }
        for path in [r"\\server\share\a.bat", r"\\?\C:\x.exe", r"\\.\C:\x", r"\\.\COM1", r"\??\C:\x", r"\\?\GLOBALROOT\Device\x"] {
            assert!(opener(&Target::File(PathBuf::from(path))).is_none(), "{path}");
        }
    }

    #[test]
    fn bare_file_names_link_when_they_exist_in_the_folder() {
        let dir = std::env::temp_dir().join(format!("h0x-bare-file-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::write(dir.join("plan.md"), "").unwrap();
        std::fs::write(dir.join("docs").join("plan2.md"), "").unwrap();
        std::fs::write(dir.join("my plan.md"), "").unwrap();
        std::fs::write(dir.join("t3"), "").unwrap();
        let hit = |text: &str, at: usize| bare_file(text, at, Some(&dir)).map(|(r, t)| (text[r].to_owned(), t));
        let plan = Target::File(dir.join("plan.md"));
        assert_eq!(hit("see plan.md now", 6), Some(("plan.md".into(), plan.clone())));
        assert_eq!(hit("plan.md,", 2), Some(("plan.md".into(), plan.clone())));
        assert_eq!(hit("(plan.md)", 3), Some(("plan.md".into(), plan)));
        assert_eq!(hit("see missing.md now", 6), None);
        assert_eq!(hit("t3", 0), None, "no extension");
        assert_eq!(hit(".md", 1), None, "leading dot only");
        assert_eq!(hit("plan.verylongext1", 2), None);
        assert_eq!(hit("see plan.md now", 0), None);
        assert_eq!(bare_file("plan.md", 0, None), None);
        // A name with spaces is not joined: only the word under the pointer counts.
        assert_eq!(hit("my plan.md", 0), None);
        assert_eq!(hit("my plan.md", 5), Some(("plan.md".into(), Target::File(dir.join("plan.md")))));
        if cfg!(windows) {
            let text = r"open docs\plan2.md.";
            assert_eq!(hit(text, 8), Some((r"docs\plan2.md".into(), Target::File(dir.join(r"docs\plan2.md")))));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bare_file_names_with_odd_cases_punctuation_and_lengths() {
        let dir = std::env::temp_dir().join(format!("h0x-bare-odd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["UPPER.MD", "café.md", "日本.txt", "archive.tar.gz", "a.abcdefghij", "a.abcdefghijk", "a.m-d", "note.md"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let hit = |text: &str, at: usize| bare_file(text, at, Some(&dir)).map(|(r, t)| (text[r].to_owned(), t));
        let file = |name: &str| Some((name.to_owned(), Target::File(dir.join(name))));
        assert_eq!(hit("UPPER.MD", 0), file("UPPER.MD"), "an uppercase extension");
        assert_eq!(hit("open café.md", 6), file("café.md"));
        assert_eq!(hit("日本.txt", 0), file("日本.txt"));
        assert_eq!(hit("x archive.tar.gz y", 4), file("archive.tar.gz"));
        assert_eq!(hit("a.abcdefghij", 0), file("a.abcdefghij"), "a ten-letter extension");
        assert_eq!(hit("a.abcdefghijk", 0), None, "eleven letters is no extension");
        assert_eq!(hit("a.m-d", 0), None, "an extension of letters and digits only");
        for text in ["note.md.", "note.md,", "note.md;", "note.md:", "'note.md'", "`note.md`", "[note.md]", "\"note.md\"", "note.md!"] {
            let at = text.find('n').unwrap();
            assert_eq!(hit(text, at), file("note.md"), "{text:?}");
        }
        assert_eq!(hit("note.md", 7), None, "just past the end");
        assert_eq!(hit("note.md", 99), None, "far past the end");
        assert_eq!(hit("", 0), None, "empty text");
        assert_eq!(hit("note.md", 2), file("note.md"));
        assert_eq!(bare_file("note.md", 0, Some(Path::new(""))), None, "an empty folder name is no folder");
        if !cfg!(windows) {
            // Only Windows reads a backslash as a separator.
            assert_eq!(hit(r"x\note.md", 2), None);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_named_like_a_file_is_not_a_bare_file_link() {
        let dir = std::env::temp_dir().join(format!("h0x-bare-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs.md")).unwrap();
        assert_eq!(bare_file("see docs.md now", 4, Some(&dir)), None, "a folder");
        assert_eq!(bare_file("see docs.md/ now", 4, Some(&dir)), None, "a folder with its slash");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_bare_names_keep_their_drive_and_dot_folders() {
        let dir = std::env::temp_dir().join(format!("h0x-bare-win-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("plan.md"), "").unwrap();
        std::fs::write(dir.join("sub").join("plan.md"), "").unwrap();
        let same = |found: Option<(Range<usize>, Target)>, want: PathBuf| match found {
            Some((_, Target::File(path))) => path.canonicalize().ok() == want.canonicalize().ok(),
            _ => false,
        };
        let sub = dir.join("sub");
        // `.\` and `..\` name the pane's folder and its parent, never the drive's root.
        assert!(same(bare_file(r"open .\plan.md", 7, Some(&sub)), sub.join("plan.md")), r".\plan.md");
        assert!(same(bare_file(r"open ..\plan.md", 8, Some(&sub)), dir.join("plan.md")), r"..\plan.md");
        // Another drive's path is that drive's: not the same folders on the pane's drive.
        let full = dir.join("plan.md").display().to_string();
        let drive = full.as_bytes()[0];
        let other = if drive.eq_ignore_ascii_case(&b'Q') { 'R' } else { 'Q' };
        let elsewhere = format!("{other}{}", &full[1..]);
        let at = elsewhere.rfind("plan").unwrap();
        assert_eq!(bare_file(&elsewhere, at, Some(&sub)), None, "{elsewhere}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Runs itself again in child processes whose PATH holds only stand-ins, or nothing, so no browser opens.
    #[cfg(unix)]
    #[test]
    fn a_private_link_reaches_the_opener_whole_and_on_macos_never_as_an_argument() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;
        const NAME: &str = "a_private_link_reaches_the_opener_whole_and_on_macos_never_as_an_argument";
        const CHILD: &str = "H0X_TEST_LINKS_PRIVATE";
        let url = "https://a.test/login/?client=x&port=51000&state=aZ0-_'$(id)%22#é";
        if let Some(dir) = std::env::var_os(CHILD) {
            for refused in ["", "https://a.test/\"b", "https://a.test/\\b", "https://a.test/\nb", "https://a.test/\rb", "file:///a/b", "javascript:1", "a-b:c"] {
                open_private(refused);
            }
            open_private(url);
            // The stand-ins run on their own: wait for the valid link, then a little for any other.
            let dir = PathBuf::from(dir);
            for _ in 0..500 {
                if !dir.join("bin/open").exists() || std::fs::read_to_string(dir.join("seen")).is_ok_and(|s| s.ends_with('\n')) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(300));
            return;
        }
        for present in [true, false] {
            let dir = std::env::temp_dir().join(format!("h0x-links-private-{present}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("bin")).unwrap();
            if present {
                let first_argument = "printf '%s\\n' \"${0##*/} $# $1\" >> \"$H0X_TEST_LINKS_PRIVATE/seen\"";
                let input = "IFS= read -r line; printf '%s\\n' \"${0##*/} $# $line\" >> \"$H0X_TEST_LINKS_PRIVATE/seen\"";
                for (name, text) in [("open", first_argument), ("xdg-open", first_argument), ("osascript", input)] {
                    let path = dir.join("bin").join(name);
                    std::fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
                }
            }
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("links::tests::{NAME}"), "--nocapture", "--test-threads=1"])
                .env(CHILD, &dir)
                .env("H0X_ADE_HOME", &dir)
                .env("PATH", dir.join("bin"))
                .output()
                .unwrap();
            let seen = std::fs::read_to_string(dir.join("seen")).unwrap_or_default();
            let _ = std::fs::remove_dir_all(&dir);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            let want = match (present, cfg!(target_os = "macos")) {
                (false, _) => String::new(),
                (true, true) => format!("osascript 0 open location \"{url}\"\n"),
                (true, false) => format!("xdg-open 1 {url}\n"),
            };
            assert_eq!(seen, want);
        }
    }
}
