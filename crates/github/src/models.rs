//! The parts of GitHub's REST answers the pull request panel shows.

use chrono::{DateTime, Utc};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct User {
    pub login: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullState {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    #[serde(default)]
    pub body: Option<String>,
    pub state: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub merged: bool,
    pub user: Option<User>,
    pub head: Branch,
    pub base: Branch,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    #[serde(default)]
    pub changed_files: u64,
    pub updated_at: Option<DateTime<Utc>>,
}

impl PullRequest {
    pub fn state(&self) -> PullState {
        match (self.state.as_str(), self.merged, self.draft) {
            (_, true, _) => PullState::Merged,
            ("closed", _, _) => PullState::Closed,
            (_, _, true) => PullState::Draft,
            _ => PullState::Open,
        }
    }

    pub fn author(&self) -> &str {
        self.user.as_ref().map_or("", |user| user.login.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Branch {
    #[serde(rename = "ref")]
    pub name: String,
    /// The commit review comments are anchored to.
    pub sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FileChange {
    pub filename: String,
    pub status: String,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    /// Missing for binary files and very large diffs.
    #[serde(default)]
    pub patch: Option<String>,
}

/// A comment on the conversation tab.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Comment {
    pub id: u64,
    pub user: Option<User>,
    #[serde(default)]
    pub body: String,
    pub created_at: Option<DateTime<Utc>>,
}

/// A comment on lines of the diff.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ReviewComment {
    pub id: u64,
    pub user: Option<User>,
    #[serde(default)]
    pub body: String,
    pub path: String,
    pub line: Option<u32>,
    pub start_line: Option<u32>,
    pub in_reply_to_id: Option<u64>,
    pub created_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    Commented,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Review {
    pub user: Option<User>,
    pub state: String,
    #[serde(default)]
    pub body: Option<String>,
    pub submitted_at: Option<DateTime<Utc>>,
}

impl Review {
    pub fn state(&self) -> ReviewState {
        match self.state.as_str() {
            "APPROVED" => ReviewState::Approved,
            "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
            "COMMENTED" => ReviewState::Commented,
            _ => ReviewState::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn pull(state: &str, merged: bool, draft: bool) -> PullRequest {
        serde_json::from_value(json!({
            "number": 1, "title": "Example", "state": state, "merged": merged, "draft": draft,
            "user": {"login": "example"},
            "head": {"ref": "feature", "sha": "abc"},
            "base": {"ref": "main", "sha": "def"}
        }))
        .unwrap()
    }

    #[test]
    fn the_state_reads_like_github_shows_it() {
        assert_eq!(pull("open", false, false).state(), PullState::Open);
        assert_eq!(pull("open", false, true).state(), PullState::Draft);
        assert_eq!(pull("closed", true, false).state(), PullState::Merged);
        assert_eq!(pull("closed", false, false).state(), PullState::Closed);
        assert_eq!(pull("open", false, false).author(), "example");
    }
}
