/// Smart file-name filter supporting:
/// - Plain substring matching (`report`)
/// - Wildcards `*` and `?` (`*.rs`, `img_??.png`)
/// - Extension filters (`ext:jpg,png`, `ext:.pdf`, `ext:rs;toml`, `ext:=md`)
/// - Extension exclusions (`-ext:lnk`, `-ext:tmp,bak`)
/// - Combined queries (`report ext:pdf,docx -ext:tmp`)
///
/// Inspired by `rustyfiles`'s `namefilter.rs` (MIT).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NameFilter {
    /// Trimmed name portion (lowercase), empty if matching all names.
    pub name: String,
    /// True if `name` contains wildcard characters (`*` or `?`).
    is_glob: bool,
    /// Included extensions (lowercase, without leading dot). Empty = any.
    pub exts: Vec<String>,
    /// Excluded extensions (lowercase, without leading dot).
    pub not_exts: Vec<String>,
}

impl NameFilter {
    /// Parses a raw filter string into structured name and extension rules.
    pub fn parse(text: &str) -> Self {
        let mut exts = Vec::new();
        let mut not_exts = Vec::new();
        let mut name_parts = Vec::new();

        for word in text.split_whitespace() {
            if let Some((exclude, list)) = parse_ext_word(word) {
                let target = if exclude { &mut not_exts } else { &mut exts };
                for raw in list.trim_start_matches('=').split([',', ';']) {
                    let ext = raw
                        .trim()
                        .trim_start_matches(['*', '.'])
                        .to_lowercase();
                    if !ext.is_empty() && !target.contains(&ext) {
                        target.push(ext);
                    }
                }
            } else {
                name_parts.push(word);
            }
        }

        let name = name_parts.join(" ").to_lowercase();
        let is_glob = name.contains('*') || name.contains('?');
        Self {
            name,
            is_glob,
            exts,
            not_exts,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.exts.is_empty() && self.not_exts.is_empty()
    }

    /// Returns `true` if `file_name` matches both the extension and name rules.
    pub fn matches(&self, file_name: &str) -> bool {
        if !self.ext_ok(file_name) {
            return false;
        }
        if self.name.is_empty() {
            return true;
        }
        let lower = file_name.to_lowercase();
        if self.is_glob {
            wildcard_match(&self.name, &lower)
        } else {
            lower.contains(&self.name)
        }
    }

    fn ext_ok(&self, file_name: &str) -> bool {
        if self.exts.is_empty() && self.not_exts.is_empty() {
            return true;
        }
        // Names with no dot or only a leading dot (`.gitignore`) have no extension.
        let ext = match file_name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => ext,
            _ => return self.exts.is_empty(),
        };

        let matches_list = |list: &[String]| {
            if ext.is_ascii() {
                list.iter().any(|e| e.eq_ignore_ascii_case(ext))
            } else {
                let lower = ext.to_lowercase();
                list.iter().any(|e| e == &lower)
            }
        };

        !matches_list(&self.not_exts) && (self.exts.is_empty() || matches_list(&self.exts))
    }
}

fn parse_ext_word(word: &str) -> Option<(bool, &str)> {
    let (exclude, rest) = match word.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, word),
    };
    let head = rest.get(..4)?;
    let list = &rest[4..];
    if head.eq_ignore_ascii_case("ext:") && !list.trim_matches(['.', ',', ';', '=']).is_empty() {
        Some((exclude, list))
    } else {
        None
    }
}

/// Case-sensitive `*` and `?` matcher (callers pass lowercased strings).
/// Iterative two-pointer algorithm: O(n) typical, never exponential on nasty patterns.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();

    let (mut pi, mut ti) = (0, 0);
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0;

    while ti < txt.len() {
        if pi < pat.len() && (pat[pi] == '?' || pat[pi] == txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_substring_and_wildcards() {
        let f = NameFilter::parse("app");
        assert!(f.matches("apple.txt"));
        assert!(f.matches("MyApp.rs"));
        assert!(!f.matches("banana.txt"));

        let g = NameFilter::parse("*.rs");
        assert!(g.matches("main.rs"));
        assert!(!g.matches("main.toml"));

        let q = NameFilter::parse("img_??.png");
        assert!(q.matches("img_01.png"));
        assert!(!q.matches("img_1.png"));
        assert!(!q.matches("img_123.png"));
    }

    #[test]
    fn matches_ext_and_exclusions() {
        let f = NameFilter::parse("report ext:pdf,docx");
        assert!(f.matches("Report_2026.PDF"));
        assert!(f.matches("annual_report.docx"));
        assert!(!f.matches("report.txt"));
        assert!(!f.matches("notes.pdf"));

        let ex = NameFilter::parse("-ext:lnk,tmp");
        assert!(ex.matches("app.exe"));
        assert!(ex.matches(".gitignore"));
        assert!(!ex.matches("Desktop.lnk"));
        assert!(!ex.matches("cache.TMP"));
    }
}
