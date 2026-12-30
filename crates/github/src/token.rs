//! The GitHub CLI's token for github.com. Read when needed, kept in memory, never written
//! or logged: `Token` has no `Debug` and no `Display`.

use std::path::Path;

use tokio::process::Command;

/// Where `gh` usually lives; a Dock-started app does not get the shell's `PATH`.
const GH_CANDIDATES: [&str; 4] = [
    "/opt/homebrew/bin/gh",
    "/usr/local/bin/gh",
    "/usr/bin/gh",
    "gh",
];

pub struct Token(pub(crate) String);

/// `gh auth token` for github.com, for `user` when set, else the account `gh` has active.
pub async fn gh_token(user: Option<&str>) -> Result<Token, String> {
    let program = GH_CANDIDATES
        .iter()
        .find(|candidate| !candidate.starts_with('/') || Path::new(candidate).exists())
        .copied()
        .unwrap_or("gh");
    let mut command = Command::new(program);
    command.args(["auth", "token", "--hostname", "github.com"]);
    if let Some(user) = user.filter(|user| plain_user(user)) {
        command.args(["--user", user]);
    }
    let output = command
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|_| "the GitHub CLI (gh) is not installed".to_owned())?;
    if !output.status.success() {
        return Err("the GitHub CLI is not signed in: run `gh auth login`".to_owned());
    }
    let token = String::from_utf8(output.stdout)
        .map_err(|_| "the GitHub CLI answered something unexpected".to_owned())?
        .trim()
        .to_owned();
    if token.is_empty() || token.chars().any(char::is_whitespace) {
        return Err("the GitHub CLI answered something unexpected".to_owned());
    }
    Ok(Token(token))
}

/// A GitHub login: letters, digits, `-` and `_` (managed accounts add `_suffix`).
fn plain_user(user: &str) -> bool {
    user.chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphanumeric())
        && user
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
}

#[cfg(test)]
mod tests {
    use super::plain_user;

    #[test]
    fn only_plain_logins_reach_the_command_line() {
        assert!(plain_user("example-user"));
        assert!(plain_user("example_ACME1"));
        assert!(!plain_user("--hostname"));
        assert!(!plain_user("a b"));
        assert!(!plain_user(""));
    }
}
