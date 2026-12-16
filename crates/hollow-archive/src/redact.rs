//! Scrubs log lines before they're shown, copied or saved, so a log pasted
//! into a public issue carries no Windows account name, home folder or IP
//! address. The log never holds keys, tokens or packet contents to begin with.

/// Who to scrub: the home folder and the account name.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    home: Option<String>,
    user: Option<String>,
}

impl Redactor {
    pub fn new(home: Option<String>, user: Option<String>) -> Self {
        let keep = |s: Option<String>, min: usize| s.filter(|s| s.trim().len() >= min);
        Self {
            home: keep(home, 3),
            // A one- or two-letter name would blank out ordinary words.
            user: keep(user, 3),
        }
    }

    /// From this machine's environment.
    pub fn from_env() -> Self {
        let home = directories::UserDirs::new().map(|d| d.home_dir().display().to_string());
        let user = std::env::var("USERNAME").ok().or_else(|| std::env::var("USER").ok());
        Self::new(home, user)
    }

    pub fn apply(&self, line: &str) -> String {
        let mut out = line.to_string();
        if let Some(home) = &self.home {
            for form in [home.clone(), home.replace('\\', "/")] {
                out = replace_ci(&out, &form, "%USERPROFILE%");
            }
        }
        if let Some(user) = &self.user {
            out = replace_ci(&out, user, "<user>");
        }
        mask_ipv4(&out)
    }
}

/// Case-insensitive (ASCII) replace: Windows paths come in any case.
fn replace_ci(haystack: &str, needle: &str, with: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let lower_h = haystack.to_ascii_lowercase();
    let lower_n = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut last = 0;
    for (i, _) in lower_h.match_indices(&lower_n) {
        if i < last {
            continue;
        }
        out.push_str(&haystack[last..i]);
        out.push_str(with);
        last = i + needle.len();
    }
    out.push_str(&haystack[last..]);
    out
}

/// Replace anything shaped like an IPv4 address (four dot-separated numbers up
/// to 255) with `x.x.x.x`. Version numbers like 3.4.1 have only three parts.
fn mask_ipv4(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        let boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'.');
        if boundary && bytes[i].is_ascii_digit() {
            if let Some(len) = ipv4_len(&bytes[i..]) {
                out.push_str("x.x.x.x");
                i += len;
                continue;
            }
        }
        // Copy one whole UTF-8 character.
        let ch = s[i..].chars().next().unwrap_or_default();
        out.push(ch);
        i += ch.len_utf8().max(1);
    }
    out
}

fn ipv4_len(b: &[u8]) -> Option<usize> {
    let mut i = 0;
    for part in 0..4 {
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() && i - start < 3 {
            i += 1;
        }
        if i == start {
            return None;
        }
        let n: u32 = std::str::from_utf8(&b[start..i]).ok()?.parse().ok()?;
        if n > 255 {
            return None;
        }
        if part < 3 {
            if b.get(i) != Some(&b'.') {
                return None;
            }
            i += 1;
        }
    }
    // Not part of a longer number or dotted run.
    match b.get(i) {
        Some(c) if c.is_ascii_alphanumeric() || *c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit) => None,
        _ => Some(i),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r() -> Redactor {
        Redactor::new(Some(r"C:\Users\Rodrigo".into()), Some("Rodrigo".into()))
    }

    #[test]
    fn home_folder_and_name() {
        assert_eq!(
            r().apply(r"saved C:\Users\Rodrigo\Documents\Hollow Archive\zzz.json"),
            r"saved %USERPROFILE%\Documents\Hollow Archive\zzz.json"
        );
        assert_eq!(r().apply("c:/users/rodrigo/x"), "%USERPROFILE%/x");
        assert_eq!(r().apply(r"D:\rodrigo-games\zzz"), r"D:\<user>-games\zzz");
    }

    #[test]
    fn ip_addresses() {
        assert_eq!(
            r().apply("connect 192.168.1.20:20501 failed"),
            "connect x.x.x.x:20501 failed"
        );
        assert_eq!(r().apply("from 10.0.0.1."), "from x.x.x.x.");
    }

    #[test]
    fn leaves_versions_and_counts_alone() {
        for line in [
            "data files 3.4.1 (downloaded)",
            "Hollow Archive v3.3.4",
            "1.2.3.4.5",
            "999.1.1.1",
            "inventory: 43 agents, 733 w-engines, 642 discs, 49 materials",
            "session key derived (clock delta -1s)",
        ] {
            assert_eq!(r().apply(line), line);
        }
    }

    #[test]
    fn short_or_missing_names_are_not_scrubbed() {
        let r = Redactor::new(None, Some("ab".into()));
        assert_eq!(r.apply("tab ab"), "tab ab");
    }
}
