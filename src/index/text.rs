//! Identifier splitting and query analysis for full-text search.

const STOPWORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "how",
    "i", "in", "into", "is", "it", "of", "on", "or", "our", "should", "so", "that", "the", "then",
    "this", "to", "we", "what", "when", "where", "which", "with",
];

/// `parseHTTPRequest_v2` -> `parse http request v2`
pub fn split_identifier(ident: &str) -> Vec<String> {
    let chars: Vec<char> = ident.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            words.push(std::mem::take(&mut current));
            continue;
        }
        let prev_lower = i > 0 && !chars[i - 1].is_uppercase();
        let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
        if c.is_uppercase() && (prev_lower || next_lower) {
            words.push(std::mem::take(&mut current));
        }
        current.extend(c.to_lowercase());
    }
    words.push(current);
    words.retain(|w| !w.is_empty());
    words
}

/// The identifier itself followed by its parts, ready for indexing.
pub fn expand(ident: &str) -> String {
    let parts = split_identifier(ident);
    if parts.len() > 1 {
        format!("{ident} {}", parts.join(" "))
    } else {
        ident.to_string()
    }
}

/// Convert free text into an FTS5 `OR` query, or `None` if nothing is searchable.
pub fn match_query(query: &str) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    for word in query.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')) {
        terms.push(word.to_lowercase());
        terms.extend(split_identifier(word));
    }
    terms.retain(|t| t.chars().any(char::is_alphanumeric));
    let mut seen = std::collections::HashSet::new();
    terms.retain(|t| seen.insert(t.clone()));
    if terms.iter().any(|t| !STOPWORDS.contains(&t.as_str())) {
        terms.retain(|t| !STOPWORDS.contains(&t.as_str()));
    }
    // Terms hold no quotes, so quoting makes them inert FTS5 strings.
    let quoted: Vec<String> = terms.iter().map(|t| format!("\"{t}\"")).collect();
    (!quoted.is_empty()).then(|| quoted.join(" OR "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_identifiers() {
        assert_eq!(
            split_identifier("parseHTTPRequest_v2"),
            ["parse", "http", "request", "v2"]
        );
        assert_eq!(split_identifier("simple"), ["simple"]);
    }

    #[test]
    fn builds_safe_queries() {
        assert_eq!(
            match_query("fix the loginUser\" OR NEAR(").unwrap(),
            r#""fix" OR "loginuser" OR "login" OR "user" OR "near""#
        );
        assert_eq!(match_query("  ?! "), None);
    }
}
