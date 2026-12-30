//! GitHub pull requests shared in Teams chats: the links in messages, the pull request with
//! its comments and diff, approving and commenting. The token comes from the GitHub CLI
//! (`gh auth token`) and stays in memory; requests go to `api.github.com` only.

mod client;
mod diff;
mod links;
mod models;
mod review;
mod snippet;
mod token;

pub use client::{Error, GitHub, Result};
pub use diff::{DiffLine, LineKind, parse_patch};
pub use links::{PrRef, pr_ref};
pub use models::{
    Comment, FileChange, PullRequest, PullState, Review, ReviewComment, ReviewState, User,
};
pub use review::{Finding, MAX_FINDINGS, Severity, parse_findings, place_findings, review_prompt};
pub use snippet::snippet;
pub use token::{Token, gh_token};
