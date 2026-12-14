//! A Jira Cloud board: the REST shapes the board needs, the columns and cards built from
//! them, and a client that reads them through a Jira tab in the managed browser.

mod board;
mod client;
mod demo;
mod models;

pub use board::{Board, Card, Column, IssueKind, ParentChip, build_board, parse_jira_time};
pub use client::{BoardLocation, BoardSummary, Error, JiraTab, Result, normalize_site};
pub use demo::demo_board;
pub use models::{BoardConfiguration, Issue, IssuePage};
