//! Columns and cards as the board shows them, built from the board configuration and
//! its issues. Issues arrive in rank order and keep it inside each column.

use chrono::{DateTime, Utc};

use crate::models::{BoardConfiguration, Issue};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    pub name: String,
    pub columns: Vec<Column>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    /// The WIP limit, when the board sets one.
    pub max: Option<u32>,
    /// The statuses this column stands for: a card moved here takes one of them.
    pub status_ids: Vec<String>,
    pub cards: Vec<Card>,
}

impl Column {
    /// More cards than the WIP limit allows: Jira marks the column red.
    pub fn over_limit(&self) -> bool {
        self.max.is_some_and(|max| self.cards.len() > max as usize)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub key: String,
    pub summary: String,
    pub labels: Vec<String>,
    pub kind: IssueKind,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    /// The assignee's Atlassian account id, for "Only my issues".
    pub assignee_id: Option<String>,
    pub parent: Option<ParentChip>,
    /// Whole days since the issue last changed status category.
    pub days_in_status: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentChip {
    pub key: String,
    pub summary: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueKind {
    Story,
    Task,
    Bug,
    Subtask,
    Other,
}

impl IssueKind {
    pub fn from_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "story" => IssueKind::Story,
            "task" => IssueKind::Task,
            "bug" => IssueKind::Bug,
            "sub-task" | "subtask" => IssueKind::Subtask,
            _ => IssueKind::Other,
        }
    }
}

/// Builds the board. An issue whose status sits in no column is left out, as Jira does.
pub fn build_board(config: BoardConfiguration, issues: Vec<Issue>, now: DateTime<Utc>) -> Board {
    let mut columns: Vec<Column> = config
        .column_config
        .columns
        .iter()
        .map(|column| Column {
            name: column.name.clone(),
            max: column.max,
            status_ids: column
                .statuses
                .iter()
                .map(|status| status.id.clone())
                .collect(),
            cards: Vec::new(),
        })
        .collect();
    for issue in issues {
        let status = issue.fields.status.id.as_str();
        let Some(index) = config
            .column_config
            .columns
            .iter()
            .position(|column| column.statuses.iter().any(|known| known.id == status))
        else {
            continue;
        };
        columns[index].cards.push(card(issue, now));
    }
    Board {
        name: config.name,
        columns,
    }
}

fn card(issue: Issue, now: DateTime<Utc>) -> Card {
    let fields = issue.fields;
    Card {
        key: issue.key,
        summary: fields.summary,
        labels: fields.labels,
        kind: fields
            .issuetype
            .map_or(IssueKind::Other, |kind| IssueKind::from_name(&kind.name)),
        priority: fields.priority.map(|priority| priority.name),
        assignee_id: fields
            .assignee
            .as_ref()
            .and_then(|person| person.account_id.clone()),
        assignee: fields.assignee.map(|person| person.display_name),
        parent: fields.parent.map(|parent| ParentChip {
            key: parent.key,
            summary: parent
                .fields
                .map(|fields| fields.summary)
                .unwrap_or_default(),
        }),
        days_in_status: fields
            .statuscategorychangedate
            .as_deref()
            .and_then(parse_jira_time)
            .map(|since| (now - since).num_days().max(0)),
    }
}

/// Jira writes `2026-11-02T09:30:00.000+0100`: no colon in the offset, so not RFC 3339.
pub fn parse_jira_time(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%z")
        .or_else(|_| DateTime::parse_from_rfc3339(text))
        .ok()
        .map(|time| time.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;
    use crate::models::IssuePage;

    const CONFIG: &str = r#"{
        "id": 1,
        "name": "Example board",
        "columnConfig": {
            "columns": [
                { "name": "To do", "statuses": [{ "id": "1" }] },
                { "name": "In progress", "statuses": [{ "id": "3" }, { "id": "4" }], "max": 1 },
                { "name": "Done", "statuses": [{ "id": "5" }] }
            ],
            "constraintType": "issueCount"
        }
    }"#;

    const ISSUES: &str = r#"{
        "startAt": 0,
        "maxResults": 50,
        "total": 4,
        "issues": [
            {
                "key": "EX-1",
                "fields": {
                    "summary": "First",
                    "status": { "id": "3" },
                    "labels": ["API"],
                    "assignee": { "displayName": "Alex Example" },
                    "issuetype": { "name": "Story" },
                    "priority": { "name": "Medium" },
                    "parent": { "key": "EX-100", "fields": { "summary": "Example epic" } },
                    "statuscategorychangedate": "2026-12-04T09:30:00.000+0100"
                }
            },
            { "key": "EX-2", "fields": { "summary": "Second", "status": { "id": "4" } } },
            { "key": "EX-3", "fields": { "summary": "Unmapped", "status": { "id": "99" } } },
            { "key": "EX-4", "fields": { "summary": "Done", "status": { "id": "5" }, "issuetype": { "name": "Bug" } } }
        ]
    }"#;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 14, 12, 0, 0).unwrap()
    }

    fn board() -> Board {
        let config: BoardConfiguration = serde_json::from_str(CONFIG).unwrap();
        let page: IssuePage = serde_json::from_str(ISSUES).unwrap();
        build_board(config, page.issues, now())
    }

    #[test]
    fn issues_land_in_the_column_of_their_status_in_rank_order() {
        let board = board();
        let keys: Vec<Vec<&str>> = board
            .columns
            .iter()
            .map(|column| column.cards.iter().map(|card| card.key.as_str()).collect())
            .collect();
        assert_eq!(keys, [vec![], vec!["EX-1", "EX-2"], vec!["EX-4"]]);
    }

    #[test]
    fn an_issue_with_an_unmapped_status_is_left_out() {
        let board = board();
        let all = board.columns.iter().flat_map(|column| &column.cards);
        assert!(all.into_iter().all(|card| card.key != "EX-3"));
    }

    #[test]
    fn a_column_over_its_wip_limit_is_marked() {
        let board = board();
        assert!(!board.columns[0].over_limit());
        assert!(board.columns[1].over_limit());
        assert!(!board.columns[2].over_limit());
    }

    #[test]
    fn card_fields_come_from_the_issue() {
        let card = &board().columns[1].cards[0];
        assert_eq!(card.summary, "First");
        assert_eq!(card.labels, ["API"]);
        assert_eq!(card.kind, IssueKind::Story);
        assert_eq!(card.priority.as_deref(), Some("Medium"));
        assert_eq!(card.assignee.as_deref(), Some("Alex Example"));
        assert_eq!(
            card.parent,
            Some(ParentChip {
                key: "EX-100".into(),
                summary: "Example epic".into()
            })
        );
        assert_eq!(card.days_in_status, Some(10));
    }

    #[test]
    fn missing_fields_stay_empty() {
        let card = &board().columns[1].cards[1];
        assert_eq!(card.kind, IssueKind::Other);
        assert!(card.labels.is_empty());
        assert_eq!(card.assignee, None);
        assert_eq!(card.days_in_status, None);
    }

    #[test]
    fn jira_and_rfc_3339_times_both_parse() {
        let jira = parse_jira_time("2026-12-04T09:30:00.000+0100").unwrap();
        let rfc = parse_jira_time("2026-12-04T08:30:00Z").unwrap();
        assert_eq!(jira, rfc);
        assert_eq!(parse_jira_time("yesterday"), None);
    }

    #[test]
    fn issue_kinds_match_jira_names() {
        assert_eq!(IssueKind::from_name("Bug"), IssueKind::Bug);
        assert_eq!(IssueKind::from_name("Sub-task"), IssueKind::Subtask);
        assert_eq!(IssueKind::from_name("Epic"), IssueKind::Other);
    }
}
