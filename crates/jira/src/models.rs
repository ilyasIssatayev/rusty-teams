//! The parts of the Jira Cloud REST answers the board reads. Every other field is ignored.
//!
//! - `GET /rest/agile/1.0/board/{id}/configuration` → [`BoardConfiguration`]
//! - `GET /rest/agile/1.0/board/{id}/issue` → [`IssuePage`]

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardConfiguration {
    pub name: String,
    pub column_config: ColumnConfig,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ColumnConfig {
    pub columns: Vec<ConfigColumn>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConfigColumn {
    pub name: String,
    #[serde(default)]
    pub statuses: Vec<IdRef>,
    /// The WIP limit, when the board sets one.
    pub max: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IdRef {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuePage {
    #[serde(default)]
    pub start_at: u32,
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub issues: Vec<Issue>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Issue {
    pub key: String,
    pub fields: IssueFields,
}

#[derive(Debug, Clone, Deserialize)]
pub struct IssueFields {
    #[serde(default)]
    pub summary: String,
    pub status: IdRef,
    #[serde(default)]
    pub labels: Vec<String>,
    pub assignee: Option<Person>,
    pub issuetype: Option<Named>,
    pub priority: Option<Named>,
    pub parent: Option<Parent>,
    /// When the issue last changed status category: the start of the "days" badge.
    pub statuscategorychangedate: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub display_name: String,
    #[serde(default)]
    pub account_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Named {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Parent {
    pub key: String,
    pub fields: Option<ParentFields>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ParentFields {
    #[serde(default)]
    pub summary: String,
}
