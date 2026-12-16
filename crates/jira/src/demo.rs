//! A made-up board for `--demo` and screenshots. No real project, issue or person.

use crate::board::{Board, Card, Column, IssueKind, ParentChip};

const PEOPLE: [&str; 4] = ["Alex Example", "Sam Sample", "Robin Test", "Kim Demo"];
/// The demo viewer: cards assigned to this id are "my issues".
pub const DEMO_ACCOUNT: &str = "demo-0";

struct DemoCard {
    key: u32,
    summary: &'static str,
    labels: &'static [&'static str],
    kind: IssueKind,
    epic: Option<(u32, &'static str)>,
    days: Option<i64>,
}

const CHECKOUT: (u32, &str) = (100, "Checkout redesign");
const SEARCH: (u32, &str) = (200, "Faster search");
const ONBOARDING: (u32, &str) = (300, "New user onboarding");

const fn demo(
    key: u32,
    summary: &'static str,
    labels: &'static [&'static str],
    kind: IssueKind,
    epic: Option<(u32, &'static str)>,
    days: Option<i64>,
) -> DemoCard {
    DemoCard {
        key,
        summary,
        labels,
        kind,
        epic,
        days,
    }
}

fn column(name: &str, max: Option<u32>, cards: &[DemoCard]) -> Column {
    Column {
        name: name.to_owned(),
        max,
        status_ids: vec![name.to_owned()],
        cards: cards
            .iter()
            .map(|card| Card {
                key: format!("DEMO-{}", card.key),
                summary: card.summary.to_owned(),
                labels: card
                    .labels
                    .iter()
                    .map(|label| (*label).to_owned())
                    .collect(),
                kind: card.kind,
                priority: Some("Medium".to_owned()),
                assignee: Some(PEOPLE[card.key as usize % PEOPLE.len()].to_owned()),
                assignee_id: Some(format!("demo-{}", card.key as usize % PEOPLE.len())),
                parent: card.epic.map(|(key, summary)| ParentChip {
                    key: format!("DEMO-{key}"),
                    summary: summary.to_owned(),
                }),
                days_in_status: card.days,
            })
            .collect(),
    }
}

pub fn demo_board() -> Board {
    use IssueKind::{Bug, Story, Subtask, Task};
    Board {
        name: "Demo board".to_owned(),
        columns: vec![
            column(
                "Selected for development",
                None,
                &[
                    demo(
                        101,
                        "Show delivery dates in the cart summary",
                        &["UI"],
                        Story,
                        Some(CHECKOUT),
                        Some(12),
                    ),
                    demo(
                        102,
                        "Remember the last used payment method",
                        &["API", "UI"],
                        Story,
                        Some(CHECKOUT),
                        Some(5),
                    ),
                    demo(
                        201,
                        "Index product tags for search",
                        &["API"],
                        Task,
                        Some(SEARCH),
                        Some(30),
                    ),
                ],
            ),
            column("Blocked", None, &[]),
            column(
                "On hold",
                None,
                &[demo(
                    103,
                    "Gift card codes are rejected after midnight",
                    &["API"],
                    Bug,
                    Some(CHECKOUT),
                    Some(41),
                )],
            ),
            column(
                "In progress",
                Some(3),
                &[
                    demo(
                        202,
                        "Highlight matching words in results",
                        &["UI"],
                        Story,
                        Some(SEARCH),
                        Some(4),
                    ),
                    demo(
                        301,
                        "Welcome screen with three short steps",
                        &["UI"],
                        Story,
                        Some(ONBOARDING),
                        Some(8),
                    ),
                    demo(
                        203,
                        "Cache popular queries for one minute",
                        &["API"],
                        Task,
                        Some(SEARCH),
                        Some(2),
                    ),
                    demo(
                        104,
                        "Write tests for the shipping cost rules",
                        &["API"],
                        Subtask,
                        Some(CHECKOUT),
                        Some(1),
                    ),
                ],
            ),
            column(
                "Code review",
                None,
                &[demo(
                    302,
                    "Skip button on every onboarding step",
                    &["UI"],
                    Task,
                    Some(ONBOARDING),
                    Some(1),
                )],
            ),
            column(
                "Test",
                None,
                &[demo(
                    204,
                    "Empty state when nothing matches",
                    &["UI"],
                    Story,
                    Some(SEARCH),
                    Some(3),
                )],
            ),
            column(
                "Acceptance",
                None,
                &[
                    demo(
                        105,
                        "Order summary e-mail with item pictures",
                        &["API", "UI"],
                        Story,
                        Some(CHECKOUT),
                        Some(6),
                    ),
                    demo(
                        303,
                        "Invite teammates during sign-up",
                        &["UI"],
                        Story,
                        Some(ONBOARDING),
                        None,
                    ),
                ],
            ),
            column(
                "Done",
                None,
                &[
                    demo(
                        106,
                        "Fix rounding of discounts in the total",
                        &["API"],
                        Bug,
                        Some(CHECKOUT),
                        None,
                    ),
                    demo(
                        205,
                        "Search box keeps its text after going back",
                        &["UI"],
                        Bug,
                        Some(SEARCH),
                        None,
                    ),
                    demo(
                        304,
                        "Pick a profile picture during sign-up",
                        &["UI"],
                        Story,
                        Some(ONBOARDING),
                        None,
                    ),
                ],
            ),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::demo_board;

    #[test]
    fn the_demo_board_has_only_demo_keys() {
        let board = demo_board();
        assert_eq!(board.columns.len(), 8);
        let cards: Vec<_> = board
            .columns
            .iter()
            .flat_map(|column| &column.cards)
            .collect();
        assert!(cards.len() > 10);
        assert!(cards.iter().all(|card| card.key.starts_with("DEMO-")));
    }

    #[test]
    fn in_progress_shows_the_wip_warning() {
        let board = demo_board();
        let column = board
            .columns
            .iter()
            .find(|column| column.name == "In progress")
            .unwrap();
        assert!(column.over_limit());
    }
}
