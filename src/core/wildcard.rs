/// Case-insensitive wildcard matching compatible with the masks used in
/// Total Commander (`*`, `?`, and `;`-separated lists such as `*.rs;*.toml`).
///
/// An empty pattern, `*` and `*.*` all match every name (Windows semantics
/// where `*.*` is equivalent to `*`).
pub fn matches_mask(pattern: &str, name: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return true;
    }
    pattern.split(';').any(|part| {
        let part = part.trim();
        if part.is_empty() {
            return false;
        }
        if part == "*" || part == "*.*" {
            return true;
        }
        wildcard_match(&part.to_lowercase(), &name.to_lowercase())
    })
}

/// Quick Filter 比對：若區段含 `*` 或 `?` 採標準萬用字元比對，否則採不分大小寫子字串比對。
pub fn matches_filter(pattern: &str, name: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return true;
    }
    let lower_name = name.to_lowercase();
    pattern.split(';').any(|part| {
        let part = part.trim();
        if part.is_empty() {
            return false;
        }
        if part == "*" || part == "*.*" {
            return true;
        }
        let lower_part = part.to_lowercase();
        if lower_part.contains('*') || lower_part.contains('?') {
            wildcard_match(&lower_part, &lower_name)
        } else {
            lower_name.contains(&lower_part)
        }
    })
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = text.chars().collect();

    let (mut i, mut j) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;

    while i < s.len() {
        if j < p.len() && (p[j] == '?' || p[j] == s[i]) {
            i += 1;
            j += 1;
        } else if j < p.len() && p[j] == '*' {
            star = Some(j);
            mark = i;
            j += 1;
        } else if let Some(star_pos) = star {
            j = star_pos + 1;
            mark += 1;
            i = mark;
        } else {
            return false;
        }
    }

    while j < p.len() && p[j] == '*' {
        j += 1;
    }
    j == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names() {
        assert!(matches_mask("*.txt", "readme.txt"));
        assert!(matches_mask("*.TXT", "ReadMe.txt"));
        assert!(!matches_mask("*.txt", "readme.md"));
        assert!(matches_mask("a?c", "abc"));
        assert!(!matches_mask("a?c", "ac"));
    }

    #[test]
    fn separators_and_wildcards() {
        assert!(matches_mask("*.rs;*.toml", "Cargo.toml"));
        assert!(matches_mask("*.rs;*.toml", "src/main.rs"));
        assert!(!matches_mask("*.rs;*.toml", "main.py"));
        assert!(matches_mask("*", "anything"));
        assert!(matches_mask("", "anything"));
        assert!(matches_mask("*.*", "no-extension"));
    }

    #[test]
    fn star_backtracking() {
        assert!(matches_mask("a*b*c", "axxbyyc"));
        assert!(!matches_mask("a*b*c", "axxbyy"));
        assert!(matches_mask("*report*.pdf", "2026-report-final.pdf"));
    }

    #[test]
    fn quick_filter_supports_substring_and_wildcards() {
        assert!(matches_filter("rep", "2026-Report-final.pdf"));
        assert!(!matches_filter("rep", "notes.txt"));
        assert!(matches_filter("*.rs;toml", "Cargo.toml"));
        assert!(matches_filter("*.rs;toml", "main.rs"));
        assert!(!matches_filter("*.rs", "main.rs.bak"));
    }
}
