//! A Jira Cloud board: the REST shapes the board needs, the columns and cards built from
//! them, and a client that reads them through a Jira tab in the managed browser.

mod board;
mod client;
mod demo;
mod details;
mod models;

pub use board::{Board, Card, Column, IssueKind, ParentChip, build_board, parse_jira_time};
pub use client::{
    BoardLocation, BoardSummary, Error, JiraTab, Result, Transition, normalize_site,
    pick_transition,
};
pub use demo::{DEMO_ACCOUNT, demo_board};
pub use details::{IssueDetails, adf_text, is_issue_key};
pub use models::{BoardConfiguration, Issue, IssuePage};
