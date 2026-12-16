//! One issue as the details panel shows it. The description arrives as Atlassian Document
//! Format and is turned into plain text here, so the panel never loads Jira's HTML or images.

use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::Value;

use crate::board::{IssueKind, ParentChip, parse_jira_time};
use crate::models::{Named, Parent, Person};

/// The fields the details request asks for.
pub(crate) const DETAIL_FIELDS: &str =
    "summary,description,status,assignee,reporter,priority,labels,parent,issuetype,created,updated";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueDetails {
    pub key: String,
    pub summary: String,
    pub status: Option<String>,
    pub kind: IssueKind,
    pub kind_name: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    pub reporter: Option<String>,
    pub labels: Vec<String>,
    pub parent: Option<ParentChip>,
    pub description: String,
    pub created: Option<DateTime<Utc>>,
    pub updated: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
pub(crate) struct DetailIssue {
    key: String,
    fields: DetailFields,
}

#[derive(Deserialize)]
struct DetailFields {
    #[serde(default)]
    summary: String,
    description: Option<Value>,
    status: Option<Named>,
    assignee: Option<Person>,
    reporter: Option<Person>,
    priority: Option<Named>,
    #[serde(default)]
    labels: Vec<String>,
    parent: Option<Parent>,
    issuetype: Option<Named>,
    created: Option<String>,
    updated: Option<String>,
}

impl From<DetailIssue> for IssueDetails {
    fn from(issue: DetailIssue) -> Self {
        let fields = issue.fields;
        let kind_name = fields.issuetype.map(|kind| kind.name);
        IssueDetails {
            key: issue.key,
            summary: fields.summary,
            status: fields.status.map(|status| status.name),
            kind: kind_name
                .as_deref()
                .map_or(IssueKind::Other, IssueKind::from_name),
            kind_name,
            priority: fields.priority.map(|priority| priority.name),
            assignee: fields.assignee.map(|person| person.display_name),
            reporter: fields.reporter.map(|person| person.display_name),
            labels: fields.labels,
            parent: fields.parent.map(|parent| ParentChip {
                key: parent.key,
                summary: parent
                    .fields
                    .map(|fields| fields.summary)
                    .unwrap_or_default(),
            }),
            description: fields
                .description
                .as_ref()
                .map(adf_text)
                .unwrap_or_default(),
            created: fields.created.as_deref().and_then(parse_jira_time),
            updated: fields.updated.as_deref().and_then(parse_jira_time),
        }
    }
}

/// True for a key like `ABC-123`: the only shape that goes into a request path.
pub fn is_issue_key(key: &str) -> bool {
    let Some((project, number)) = key.split_once('-') else {
        return false;
    };
    project
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_uppercase())
        && project.chars().all(|character| {
            character.is_ascii_uppercase() || character.is_ascii_digit() || character == '_'
        })
        && !number.is_empty()
        && number.chars().all(|character| character.is_ascii_digit())
}

/// Plain text of an Atlassian Document Format tree: one blank line between blocks, list
/// items on their own lines with a bullet or number, mentions and emoji by their text.
pub fn adf_text(document: &Value) -> String {
    let mut out = String::new();
    blocks(document, &mut out, 0);
    out.trim().to_owned()
}

fn children(node: &Value) -> &[Value] {
    node.get("content")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn blocks(node: &Value, out: &mut String, depth: usize) {
    for child in children(node) {
        block(child, out, depth);
    }
}

fn block(node: &Value, out: &mut String, depth: usize) {
    match node.get("type").and_then(Value::as_str).unwrap_or_default() {
        "bulletList" | "orderedList" => {
            let ordered = node.get("type").and_then(Value::as_str) == Some("orderedList");
            for (index, item) in children(node).iter().enumerate() {
                let marker = if ordered {
                    format!("{}. ", index + 1)
                } else {
                    "• ".to_owned()
                };
                out.push_str(&"  ".repeat(depth));
                out.push_str(&marker);
                let mut text = String::new();
                for part in children(item) {
                    match part.get("type").and_then(Value::as_str) {
                        Some("bulletList" | "orderedList") => {
                            text.push('\n');
                            block(part, &mut text, depth + 1);
                        }
                        _ => text.push_str(&inline_text(part)),
                    }
                }
                out.push_str(text.trim_end());
                out.push('\n');
            }
            out.push('\n');
        }
        "codeBlock" | "paragraph" | "heading" | "blockquote" | "panel" => {
            let text = if children(node)
                .iter()
                .any(|child| child.get("type").and_then(Value::as_str) == Some("paragraph"))
            {
                let mut inner = String::new();
                blocks(node, &mut inner, depth);
                inner
            } else {
                inline_text(node)
            };
            let text = text.trim_end();
            if !text.is_empty() {
                out.push_str(text);
                out.push_str("\n\n");
            }
        }
        "rule" => out.push_str("———\n\n"),
        _ => blocks(node, out, depth),
    }
}

fn inline_text(node: &Value) -> String {
    match node.get("type").and_then(Value::as_str).unwrap_or_default() {
        "text" => node
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "hardBreak" => "\n".to_owned(),
        "mention" | "emoji" | "status" | "date" => node
            .pointer("/attrs/text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        "inlineCard" => node
            .pointer("/attrs/url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        _ => children(node).iter().map(inline_text).collect(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn paragraphs_lists_and_mentions_become_plain_text() {
        let document = json!({
            "type": "doc",
            "content": [
                {"type": "heading", "content": [{"type": "text", "text": "Goal"}]},
                {"type": "paragraph", "content": [
                    {"type": "text", "text": "Ask "},
                    {"type": "mention", "attrs": {"text": "@Alex Example"}},
                    {"type": "hardBreak"},
                    {"type": "text", "text": "today"}
                ]},
                {"type": "bulletList", "content": [
                    {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "one"}]}]},
                    {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "two"}]}]}
                ]},
                {"type": "orderedList", "content": [
                    {"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "first"}]}]}
                ]}
            ]
        });
        assert_eq!(
            adf_text(&document),
            "Goal\n\nAsk @Alex Example\ntoday\n\n• one\n• two\n\n1. first"
        );
    }

    #[test]
    fn an_empty_or_odd_document_is_empty_text() {
        assert_eq!(adf_text(&json!(null)), "");
        assert_eq!(adf_text(&json!({"type": "doc", "content": []})), "");
    }

    #[test]
    fn only_plain_issue_keys_go_into_a_path() {
        assert!(is_issue_key("ABC-123"));
        assert!(is_issue_key("A1_B-7"));
        assert!(!is_issue_key("abc-123"));
        assert!(!is_issue_key("ABC-"));
        assert!(!is_issue_key("ABC-12/../x"));
        assert!(!is_issue_key("ABC-1?x=1"));
        assert!(!is_issue_key("-1"));
    }

    #[test]
    fn details_read_the_issue_fields() {
        let issue: DetailIssue = serde_json::from_value(json!({
            "key": "EX-1",
            "fields": {
                "summary": "First",
                "status": {"name": "In progress"},
                "assignee": {"displayName": "Alex Example", "accountId": "a1"},
                "reporter": {"displayName": "Sam Sample"},
                "issuetype": {"name": "Bug"},
                "labels": ["API"],
                "description": {"type": "doc", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "Steps"}]}]},
                "created": "2026-12-01T09:00:00.000+0100"
            }
        }))
        .unwrap();
        let details = IssueDetails::from(issue);
        assert_eq!(details.status.as_deref(), Some("In progress"));
        assert_eq!(details.kind, IssueKind::Bug);
        assert_eq!(details.reporter.as_deref(), Some("Sam Sample"));
        assert_eq!(details.description, "Steps");
        assert!(details.created.is_some());
        assert_eq!(details.updated, None);
    }
}
