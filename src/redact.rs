//! Best-effort hiding of likely credentials in tool inputs shown on the
//! terminal (#70). Display only: the tool still gets its real input, and the
//! session log and approval prompts are untouched.
//!
//! These are heuristics, NOT a security boundary. A secret with an ordinary
//! name, an unknown format, or one built inside a shell command is shown.

const HIDDEN: &str = "[redacted]";
/// A name ending in one of these (`API_KEY`, `authToken`, `db.password`)
/// marks its value as a credential.
const SUFFIXES: &[&str] = &[
    "key",
    "token",
    "secret",
    "password",
    "passwd",
    "credentials",
];
/// Headers whose whole value is a credential.
const HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
];
/// Well-known token formats: OpenAI/Anthropic, GitHub, GitLab, Slack, AWS,
/// Google, npm, Hugging Face, and JWTs.
const PREFIXES: &[&str] = &[
    "sk-",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
    "AKIA",
    "ASIA",
    "AIza",
    "npm_",
    "hf_",
    "eyJ",
];

/// `text` with likely credentials replaced by `[redacted]`.
pub fn redact(text: &str) -> String {
    url_passwords(&tokens(&named_values(&private_keys(text))))
}

/// `-----BEGIN … PRIVATE KEY-----` blocks, up to their END line.
fn private_keys(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("-----BEGIN ") {
        let block = &rest[start..];
        let header = block
            .find("KEY-----")
            .filter(|at| block[..*at].ends_with("PRIVATE "));
        let Some(header) = header.filter(|at| !block[..*at].contains('\n')) else {
            out.push_str(&rest[..start + 5]);
            rest = &rest[start + 5..];
            continue;
        };
        let end = block[header..]
            .find("-----END ")
            .and_then(|at| {
                let from = header + at + 9;
                block[from..].find("-----").map(|dashes| from + dashes + 5)
            })
            .unwrap_or(block.len());
        out.push_str(&rest[..start]);
        out.push_str("[redacted private key]");
        rest = &block[end..];
    }
    out + rest
}

fn sensitive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    HEADERS.contains(&&*lower)
        || SUFFIXES.iter().any(|suffix| {
            lower
                .strip_suffix(suffix)
                .is_some_and(|head| match head.chars().last() {
                    // A bare `key` is usually not a credential (`sort --key=2`).
                    None => *suffix != "key",
                    Some(c) => {
                        "_-.".contains(c)
                        // camelCase (`apiKey`) and `apikey`.
                        || name.as_bytes()[head.len()].is_ascii_uppercase()
                        || (*suffix == "key" && head.ends_with("api"))
                    }
                })
        })
}

/// Values that follow a sensitive name: `NAME=value`, `name: value`,
/// `"name": "value"`, `&name=value`, `--name value`, `Authorization: …`.
fn named_values(text: &str) -> String {
    let bytes = text.as_bytes();
    let named = |b: u8| b.is_ascii_alphanumeric() || b"_-.".contains(&b);
    let quote = |at: usize| bytes.get(at).copied().filter(|b| b"\"'".contains(b));
    let spaces = |mut at: usize| {
        while bytes.get(at) == Some(&b' ') {
            at += 1;
        }
        at
    };
    let mut out = String::new();
    let (mut copied, mut at) = (0, 0);
    while at < bytes.len() {
        if !named(bytes[at]) {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && named(bytes[at]) {
            at += 1;
        }
        let name = text[start..at].trim_start_matches('-');
        // `$TOKEN` and `${TOKEN:-x}` read a variable; they hold no value.
        let variable = text[..start].ends_with('$') || text[..start].ends_with("${");
        if variable || !sensitive_name(name) {
            continue;
        }
        // The quote that opened before the name, if the name does not close it.
        let open = start
            .checked_sub(1)
            .and_then(quote)
            .filter(|q| quote(at) != Some(*q));
        let after = if open.is_none() && quote(at).is_some() {
            at + 1
        } else {
            at
        };
        let separator = spaces(after);
        let value = match bytes.get(separator) {
            Some(b'=' | b':') => spaces(separator + 1),
            // `--password hunter2`
            _ if text[start..at].starts_with("--") && separator > at => separator,
            _ => continue,
        };
        let header = HEADERS.contains(&&*name.to_ascii_lowercase());
        let (from, to) = match quote(value) {
            // `"token:" rest`: that quote closes the one before the name.
            Some(q) if open == Some(q) => continue,
            Some(q) => {
                let len = text[value + 1..]
                    .find(q as char)
                    .unwrap_or(text.len() - value - 1);
                (value + 1, value + 1 + len)
            }
            None => {
                let ends = |c: char| match header {
                    true => "\"'\n".contains(c),
                    false => c.is_whitespace() || "&;,\"')|\\".contains(c),
                };
                (
                    value,
                    text[value..]
                        .find(ends)
                        .map_or(text.len(), |len| value + len),
                )
            }
        };
        // Keep an auth scheme (`Bearer`, `Basic`) in front of the credential.
        let scheme = text[from..to]
            .split_once(' ')
            .filter(|(scheme, _)| header && scheme.chars().all(|c| c.is_ascii_alphabetic()));
        let from = from + scheme.map_or(0, |(scheme, _)| scheme.len() + 1);
        // Not a literal: a variable, a placeholder, a regex or a nested value.
        if from == to || text[from..].starts_with(['$', '(', '\\', '[', '<', '{', '-']) {
            continue;
        }
        out.push_str(&text[copied..from]);
        out.push_str(HIDDEN);
        (copied, at) = (to, to);
    }
    out + &text[copied..]
}

/// Tokens recognizable by their prefix, at least 20 characters with a digit.
fn tokens(text: &str) -> String {
    let token = |c: char| c.is_ascii_alphanumeric() || "_-".contains(c);
    let mut out = String::new();
    let mut rest = text;
    let mut boundary = true;
    while let Some(c) = rest.chars().next() {
        if boundary && PREFIXES.iter().any(|prefix| rest.starts_with(prefix)) {
            let len = rest.find(|c| !(token(c) || c == '.')).unwrap_or(rest.len());
            if len >= 20 && rest[..len].contains(|c: char| c.is_ascii_digit()) {
                out.push_str(HIDDEN);
                rest = &rest[len..];
                boundary = true;
                continue;
            }
        }
        out.push(c);
        boundary = !token(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The password in `scheme://user:password@host`.
fn url_passwords(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(scheme) = rest.find("://") {
        let authority = &rest[scheme + 3..];
        let len = authority
            .find(|c: char| c.is_whitespace() || "/?#\"'".contains(c))
            .unwrap_or(authority.len());
        let password = authority[..len].rfind('@').and_then(|at| {
            let colon = authority[..at].find(':')?;
            Some((scheme + 3 + colon + 1, scheme + 3 + at))
        });
        match password {
            Some((from, to)) if &rest[from..to] != HIDDEN => {
                out.push_str(&rest[..from]);
                out.push_str(HIDDEN);
                rest = &rest[to..];
            }
            _ => {
                out.push_str(&rest[..scheme + 3]);
                rest = authority;
            }
        }
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn values_of_sensitive_names_are_hidden_and_the_rest_stays() {
        for (text, shown) in [
            (
                "MRPIP_API_KEY=abc123 mrpip --verbose",
                "MRPIP_API_KEY=[redacted] mrpip --verbose",
            ),
            (
                "export GITHUB_TOKEN=abc; gh pr list",
                "export GITHUB_TOKEN=[redacted]; gh pr list",
            ),
            (
                "DB_PASSWORD='hunter two' ./run",
                "DB_PASSWORD='[redacted]' ./run",
            ),
            (
                "CLIENT_SECRET=\"a b\" make",
                "CLIENT_SECRET=\"[redacted]\" make",
            ),
            (
                "printf 'API_KEY=abc\\nDEBUG=1\\n' > .env",
                "printf 'API_KEY=[redacted]\\nDEBUG=1\\n' > .env",
            ),
            (
                "cat > .env <<EOF\nPORT=80\nAWS_SECRET_ACCESS_KEY = abc/def+1\nEOF",
                "cat > .env <<EOF\nPORT=80\nAWS_SECRET_ACCESS_KEY = [redacted]\nEOF",
            ),
            (
                "mysql --password=hunter2 -u root db",
                "mysql --password=[redacted] -u root db",
            ),
            (
                "tool --token abc --count 3",
                "tool --token [redacted] --count 3",
            ),
            (
                "{\"apiKey\": \"abc\", \"name\": \"pip\"}",
                "{\"apiKey\": \"[redacted]\", \"name\": \"pip\"}",
            ),
            ("password: hunter2", "password: [redacted]"),
            (
                "https://api.example.com/v1?api_key=abc&page=2",
                "https://api.example.com/v1?api_key=[redacted]&page=2",
            ),
            (
                "apikey=abc x-auth-token=def",
                "apikey=[redacted] x-auth-token=[redacted]",
            ),
        ] {
            assert_eq!(redact(text), shown);
        }
    }

    #[test]
    fn authorization_headers_and_url_passwords_are_hidden() {
        for (text, shown) in [
            (
                "curl -H \"Authorization: Bearer abc.def\" https://example.com/a",
                "curl -H \"Authorization: Bearer [redacted]\" https://example.com/a",
            ),
            (
                "curl -H 'X-Api-Key: abc' -H 'Accept: text/html' https://example.com",
                "curl -H 'X-Api-Key: [redacted]' -H 'Accept: text/html' https://example.com",
            ),
            (
                "curl -H 'Cookie: a=1; b=2' example.com",
                "curl -H 'Cookie: [redacted]' example.com",
            ),
            (
                "git clone https://ben:hunter2@github.com/a/b.git",
                "git clone https://ben:[redacted]@github.com/a/b.git",
            ),
        ] {
            assert_eq!(redact(text), shown);
        }
    }

    #[test]
    fn recognizable_tokens_are_hidden_wherever_they_appear() {
        for (text, shown) in [
            (
                "echo sk-proj-abcdefghij0123456789 | pbcopy",
                "echo [redacted] | pbcopy",
            ),
            (
                "gh auth login --with-token <<< ghp_abcdefghijklmnopqrstuvwxyz0123456789",
                "gh auth login --with-token <<< [redacted]",
            ),
            (
                "aws configure set id AKIAIOSFODNN7EXAMPLE",
                "aws configure set id [redacted]",
            ),
            ("x=xoxb-1234567890-abcdefghijkl", "x=[redacted]"),
            (
                "curl -d eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.abc_def-123 host",
                "curl -d [redacted] host",
            ),
            (
                "echo '-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\n-----END OPENSSH PRIVATE KEY-----' > id",
                "echo '[redacted private key]' > id",
            ),
        ] {
            assert_eq!(redact(text), shown);
        }
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for text in [
            "cargo test --lib guard 2>&1 | tail -20",
            "sort --key=2 file | head; cut -d: -f1 /etc/passwd",
            "monkey=1 turkey: 2 keyboard=us",
            "grep -n \"token:\" src/main.rs",
            "rg 'api_key\\s*=' --type rust",
            "password = (\\w+)",
            "curl -H \"Authorization: Bearer $TOKEN\" https://example.com",
            "export API_KEY=\"$(pass show api)\"; echo ${GITHUB_TOKEN:?}",
            "ssh-keygen -t ed25519 -f ~/.ssh/id_key && git config user.signingkey ABC",
            "pip install sk-learn-contrib-extra-long-name",
            "https://example.com/a?page=2#top and git@github.com:a/b.git",
            "echo -----BEGIN CERTIFICATE-----",
            "fn token(c: char) -> bool { c == 'é' }",
            "",
        ] {
            assert_eq!(redact(text), text);
        }
    }
}
