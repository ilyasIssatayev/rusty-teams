//! Local settings for this fork's own features (`TEAMS_JIRA_SITE`, `TEAMS_GITHUB_USER`):
//! the environment first, else `.env` in the working directory, the repository for
//! `cargo run`. `.env` is git-ignored.

const ENV_FILE: &str = ".env";

pub fn value(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .or_else(|| {
            std::fs::read_to_string(ENV_FILE)
                .ok()
                .and_then(|text| file_value(&text, key))
        })
        .filter(|value| !value.is_empty())
}

/// The value of `key` in `.env` text: `KEY=value` lines, optionally `export`ed or quoted.
pub fn file_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (name, value) = line.split_once('=')?;
        (name.trim() == key).then(|| value.trim().trim_matches(['"', '\'']).to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::file_value;

    #[test]
    fn env_file_values_are_read_plain_quoted_or_exported() {
        let text = "# Jira\nOTHER=1\nTEAMS_JIRA_SITE=example.atlassian.net\n";
        let site = Some("example.atlassian.net".to_owned());
        assert_eq!(file_value(text, "TEAMS_JIRA_SITE"), site);
        assert_eq!(
            file_value(
                "export TEAMS_JIRA_SITE=\"example.atlassian.net\"",
                "TEAMS_JIRA_SITE"
            ),
            site
        );
        assert_eq!(file_value("# TEAMS_JIRA_SITE=x", "TEAMS_JIRA_SITE"), None);
        assert_eq!(file_value("TEAMS_JIRA_SITES=x", "TEAMS_JIRA_SITE"), None);
    }
}
