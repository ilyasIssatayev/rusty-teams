//! Reads Jira through a tab on the Jira site in the managed browser. The request runs in
//! that page with the page's own Atlassian cookies, as the Jira web app sends it, so no
//! Atlassian or Microsoft token ever reaches Rust. Only paths on the configured site are
//! fetched, and a tab that left the site is never asked.

use std::fmt;

use chrono::Utc;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use session::TabControl;

use crate::board::{Board, build_board};
use crate::details::{DETAIL_FIELDS, DetailIssue, IssueDetails, is_issue_key};
use crate::models::{BoardConfiguration, Issue, IssuePage};

/// A JSON page on the site that loads without a sign-in: the tab only needs the origin.
const LANDING_PATH: &str = "/rest/api/3/serverInfo";
/// Answers above this size are dropped in the page, never sent over the debug port.
const MAX_ANSWER_CHARS: usize = 8 * 1024 * 1024;
const PAGE_SIZE: u32 = 50;
/// A board with more open issues than this shows the first ones, in rank order.
const MAX_ISSUES: u32 = 500;
/// Boards past this many are left out of the picker.
const MAX_BOARDS: usize = 500;
/// Done issues older than this leave the board, as Jira's Kanban board hides them.
const ISSUE_JQL: &str = "statusCategory != Done OR resolved >= -14d";
const ISSUE_FIELDS: &str =
    "summary,status,labels,assignee,issuetype,priority,parent,statuscategorychangedate";
const TAB_WAIT_STEPS: u32 = 40;
const TAB_WAIT_STEP: std::time::Duration = std::time::Duration::from_millis(250);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The site address is not `https://<name>.atlassian.net`.
    BadSite,
    /// No managed browser answers on the debug port.
    NoBrowser,
    /// The Jira tab did not load or left the site.
    Tab(String),
    /// Jira answered 401: no Atlassian session in the browser profile.
    SignedOut,
    /// Any other status. Carries the status only, never the answer.
    Status(u16),
    /// The answer was not the JSON the board reads.
    Shape,
    /// The issue's workflow has no step into the target column's statuses.
    NoTransition,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::BadSite => write!(
                formatter,
                "the Jira site must be https://<name>.atlassian.net"
            ),
            Error::NoBrowser => write!(formatter, "the browser is not running"),
            Error::Tab(reason) => write!(formatter, "the Jira tab is not ready: {reason}"),
            Error::SignedOut => write!(formatter, "not signed in to Jira"),
            Error::Status(status) => write!(formatter, "Jira answered {status}"),
            Error::Shape => write!(formatter, "Jira answered something unexpected"),
            Error::NoTransition => write!(
                formatter,
                "the workflow does not allow this move; open the issue in Jira to change its status"
            ),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// `https://<name>.atlassian.net` without a trailing slash, or `None` for anything else.
/// Only Atlassian Cloud hosts are allowed: the page fetches with that site's cookies.
pub fn normalize_site(input: &str) -> Option<String> {
    let trimmed = input.trim().trim_end_matches('/');
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = url::Url::parse(&with_scheme).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let name = host.strip_suffix(".atlassian.net")?;
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-');
    (parsed.scheme() == "https"
        && plain
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.port().is_none()
        && parsed.query().is_none()
        && parsed.fragment().is_none()
        && parsed.path().trim_end_matches('/').is_empty())
    .then(|| format!("https://{host}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BoardSummary {
    pub id: u64,
    pub name: String,
    /// `kanban`, `scrum` or `simple`.
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub location: Option<BoardLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardLocation {
    pub project_key: Option<String>,
    pub project_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BoardList {
    #[serde(default)]
    values: Vec<BoardSummary>,
    #[serde(default = "last_page")]
    is_last: bool,
}

fn last_page() -> bool {
    true
}

#[derive(Deserialize)]
struct PageAnswer {
    status: u16,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    origin: String,
}

/// One tab on the Jira site.
pub struct JiraTab {
    site: String,
    control: TabControl,
}

impl JiraTab {
    /// The site's tab in the browser at `endpoint`, opened in the background when there is none.
    pub async fn open(endpoint: &str, site: &str) -> Result<Self> {
        let site = normalize_site(site).ok_or(Error::BadSite)?;
        if let Some(websocket_url) = site_tab(endpoint, &site).await? {
            let (control, _) = session::open_tab(&websocket_url, false)
                .await
                .map_err(|error| Error::Tab(error.to_string()))?;
            return Ok(JiraTab { site, control });
        }
        create_tab(endpoint, &format!("{site}{LANDING_PATH}")).await?;
        for _ in 0..TAB_WAIT_STEPS {
            tokio::time::sleep(TAB_WAIT_STEP).await;
            if let Some(websocket_url) = site_tab(endpoint, &site).await? {
                let (control, _) = session::open_tab(&websocket_url, false)
                    .await
                    .map_err(|error| Error::Tab(error.to_string()))?;
                return Ok(JiraTab { site, control });
            }
        }
        Err(Error::Tab("no tab on the site".into()))
    }

    /// The signed-in account's id, or `None` when the browser profile holds no Atlassian
    /// session for this site.
    pub async fn account_id(&self) -> Result<Option<String>> {
        match self.get::<Value>("/rest/api/3/myself").await {
            Ok(me) => Ok(Some(
                me.get("accountId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            )),
            Err(Error::SignedOut) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn issue(&self, key: &str) -> Result<IssueDetails> {
        if !is_issue_key(key) {
            return Err(Error::Shape);
        }
        let issue: DetailIssue = self
            .get(&format!("/rest/api/3/issue/{key}?fields={DETAIL_FIELDS}"))
            .await?;
        Ok(issue.into())
    }

    /// Every board the account can see, sorted by name.
    pub async fn boards(&self) -> Result<Vec<BoardSummary>> {
        let mut boards: Vec<BoardSummary> = Vec::new();
        loop {
            let path = format!(
                "/rest/agile/1.0/board?startAt={}&maxResults={PAGE_SIZE}",
                boards.len()
            );
            let page: BoardList = self.get(&path).await?;
            let empty = page.values.is_empty();
            boards.extend(page.values);
            if page.is_last || empty || boards.len() >= MAX_BOARDS {
                break;
            }
        }
        boards.sort_by_key(|board| board.name.to_lowercase());
        Ok(boards)
    }

    pub async fn board(&self, board_id: u64) -> Result<Board> {
        let config: BoardConfiguration = self
            .get(&format!("/rest/agile/1.0/board/{board_id}/configuration"))
            .await?;
        let mut issues: Vec<Issue> = Vec::new();
        loop {
            let path = issue_page_path(board_id, issues.len() as u32);
            let page: IssuePage = self.get(&path).await?;
            let received = page.issues.len() as u32;
            issues.extend(page.issues);
            let fetched = issues.len() as u32;
            if received == 0 || fetched >= page.total || fetched >= MAX_ISSUES {
                break;
            }
        }
        Ok(build_board(config, issues, Utc::now()))
    }

    /// Moves the issue into a column: runs the first workflow transition that ends in one of
    /// `status_ids`, as Jira's own board does when a card is dropped on a column.
    pub async fn move_to(&self, key: &str, status_ids: &[String]) -> Result<()> {
        if !is_issue_key(key) {
            return Err(Error::Shape);
        }
        let list: TransitionList = self
            .get(&format!("/rest/api/3/issue/{key}/transitions"))
            .await?;
        let transition =
            pick_transition(&list.transitions, status_ids).ok_or(Error::NoTransition)?;
        self.send(
            "POST",
            &format!("/rest/api/3/issue/{key}/transitions"),
            &json!({ "transition": { "id": transition.id } }),
        )
        .await
    }

    /// Ranks the issue right before `before`, or right after `after` when it goes last.
    pub async fn rank(&self, key: &str, before: Option<&str>, after: Option<&str>) -> Result<()> {
        let keys = [Some(key), before, after];
        if keys.into_iter().flatten().any(|key| !is_issue_key(key)) {
            return Err(Error::Shape);
        }
        let body = match (before, after) {
            (Some(before), _) => json!({ "issues": [key], "rankBeforeIssue": before }),
            (None, Some(after)) => json!({ "issues": [key], "rankAfterIssue": after }),
            (None, None) => return Ok(()),
        };
        self.send("PUT", "/rest/agile/1.0/issue/rank", &body).await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let answer = self.call("GET", path, None).await?;
        match answer.status {
            200 => {}
            401 => return Err(Error::SignedOut),
            status => return Err(Error::Status(status)),
        }
        let body = answer.body.ok_or(Error::Shape)?;
        serde_json::from_str(&body).map_err(|_| Error::Shape)
    }

    /// A write. Jira answers 204 with no body; 207 from the rank call means it failed.
    async fn send(&self, method: &str, path: &str, body: &Value) -> Result<()> {
        let answer = self.call(method, path, Some(body)).await?;
        match answer.status {
            200 | 201 | 204 => Ok(()),
            401 => Err(Error::SignedOut),
            status => Err(Error::Status(status)),
        }
    }

    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<PageAnswer> {
        let answer = self
            .control
            .evaluate(&fetch_script(&self.site, method, path, body))
            .await
            .map_err(|error| Error::Tab(error.to_string()))?;
        let answer: PageAnswer = serde_json::from_value(answer).map_err(|_| Error::Shape)?;
        if answer.origin != self.site {
            return Err(Error::Tab("the tab left the Jira site".into()));
        }
        Ok(answer)
    }
}

fn issue_page_path(board_id: u64, start_at: u32) -> String {
    let jql: String = url::form_urlencoded::byte_serialize(ISSUE_JQL.as_bytes()).collect();
    format!(
        "/rest/agile/1.0/board/{board_id}/issue?startAt={start_at}&maxResults={PAGE_SIZE}&fields={ISSUE_FIELDS}&jql={jql}"
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Transition {
    pub id: String,
    pub to: TransitionTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TransitionTarget {
    pub id: String,
}

#[derive(Deserialize)]
struct TransitionList {
    #[serde(default)]
    transitions: Vec<Transition>,
}

/// The first transition that ends in one of the column's statuses.
pub fn pick_transition<'a>(
    transitions: &'a [Transition],
    status_ids: &[String],
) -> Option<&'a Transition> {
    transitions
        .iter()
        .find(|transition| status_ids.contains(&transition.to.id))
}

/// The page script: sends `method` to `path` on the page's own origin, but only when that
/// origin is `site`. Writes carry `X-Atlassian-Token: no-check`, which Jira's XSRF check asks
/// of a request that is not a form post.
fn fetch_script(site: &str, method: &str, path: &str, body: Option<&Value>) -> String {
    let site = json!(site);
    let method = json!(method);
    let path = json!(path);
    let body = match body {
        Some(body) => json!(body.to_string()),
        None => Value::Null,
    };
    format!(
        r#"(async () => {{
  const origin = location.origin;
  if (origin !== {site}) return {{ status: 0, origin }};
  const body = {body};
  const headers = {{ 'Accept': 'application/json' }};
  if (body !== null) {{
    headers['Content-Type'] = 'application/json';
    headers['X-Atlassian-Token'] = 'no-check';
  }}
  const response = await fetch({path}, {{
    method: {method},
    credentials: 'same-origin',
    headers,
    body: body === null ? undefined : body,
  }});
  const text = await response.text();
  return {{ status: response.status, origin, body: text.length > {MAX_ANSWER_CHARS} ? null : text }};
}})()"#
    )
}

/// The board's own tab: the landing page on the site. A tab the user signs in on is never
/// used, since its page moves to the Atlassian login while the board would read through it.
async fn site_tab(endpoint: &str, site: &str) -> Result<Option<String>> {
    let targets = session::list_targets(endpoint)
        .await
        .map_err(|_| Error::NoBrowser)?;
    Ok(targets
        .into_iter()
        .filter(|target| target.kind == "page" && on_landing(&target.url, site))
        .find_map(|target| target.websocket_url))
}

fn on_landing(url: &str, site: &str) -> bool {
    url.strip_prefix(site)
        .and_then(|rest| rest.strip_prefix(LANDING_PATH))
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['?', '#']))
}

/// Opens a background tab through any page of the browser.
async fn create_tab(endpoint: &str, url: &str) -> Result<()> {
    let targets = session::list_targets(endpoint)
        .await
        .map_err(|_| Error::NoBrowser)?;
    let Some(websocket_url) = targets
        .into_iter()
        .filter(|target| target.kind == "page")
        .find_map(|target| target.websocket_url)
    else {
        return Err(Error::NoBrowser);
    };
    let (control, _) = session::open_tab(&websocket_url, false)
        .await
        .map_err(|error| Error::Tab(error.to_string()))?;
    control
        .call(
            "Target.createTarget",
            json!({ "url": url, "background": true }),
        )
        .await
        .map_err(|error| Error::Tab(error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_atlassian_cloud_sites_are_accepted() {
        let site = Some("https://example.atlassian.net".to_owned());
        assert_eq!(normalize_site("example.atlassian.net"), site);
        assert_eq!(normalize_site("https://Example.atlassian.net/"), site);
        assert_eq!(normalize_site(" https://example.atlassian.net "), site);
        assert_eq!(normalize_site("http://example.atlassian.net"), None);
        assert_eq!(
            normalize_site("https://example.atlassian.net.evil.com"),
            None
        );
        assert_eq!(normalize_site("https://atlassian.net"), None);
        assert_eq!(normalize_site("https://example.atlassian.net/jira"), None);
        assert_eq!(normalize_site("https://example.atlassian.net:8443"), None);
        assert_eq!(normalize_site("https://user@example.atlassian.net"), None);
    }

    #[test]
    fn only_the_landing_tab_on_the_exact_site_is_used() {
        let site = "https://example.atlassian.net";
        assert!(on_landing(
            "https://example.atlassian.net/rest/api/3/serverInfo",
            site
        ));
        assert!(!on_landing(
            "https://example.atlassian.net/jira/boards",
            site
        ));
        assert!(!on_landing("https://example.atlassian.net", site));
        assert!(!on_landing(
            "https://example.atlassian.net/rest/api/3/serverInfoX",
            site
        ));
        assert!(!on_landing(
            "https://example.atlassian.net.evil.com/rest/api/3/serverInfo",
            site
        ));
        assert!(!on_landing("https://id.atlassian.com/login", site));
    }

    #[test]
    fn the_script_checks_the_origin_and_quotes_the_path() {
        let script = fetch_script(
            "https://example.atlassian.net",
            "GET",
            "/rest/x?a=\"b\"",
            None,
        );
        assert!(script.contains(r#"if (origin !== "https://example.atlassian.net")"#));
        assert!(script.contains(r#"fetch("/rest/x?a=\"b\"""#));
        assert!(script.contains("credentials: 'same-origin'"));
    }

    #[test]
    fn a_board_reads_its_type_and_project() {
        let list: BoardList = serde_json::from_str(
            r#"{"isLast": false, "values": [
                {"id": 7, "name": "Example board", "type": "kanban",
                 "location": {"projectKey": "EX", "projectName": "Example"}},
                {"id": 8, "name": "Bare"}
            ]}"#,
        )
        .unwrap();
        assert!(!list.is_last);
        assert_eq!(list.values[0].kind, "kanban");
        let location = list.values[0].location.as_ref().unwrap();
        assert_eq!(location.project_key.as_deref(), Some("EX"));
        assert_eq!(list.values[1].location, None);
    }

    #[test]
    fn writes_carry_the_xsrf_header_and_a_json_body() {
        let body = json!({ "transition": { "id": "31" } });
        let script = fetch_script(
            "https://example.atlassian.net",
            "POST",
            "/rest/api/3/issue/EX-1/transitions",
            Some(&body),
        );
        assert!(script.contains(r#"method: "POST""#));
        assert!(script.contains("'X-Atlassian-Token'] = 'no-check'"));
        assert!(script.contains(r#"const body = "{\"transition\":{\"id\":\"31\"}}";"#));
        let read = fetch_script("https://example.atlassian.net", "GET", "/rest/x", None);
        assert!(read.contains("const body = null;"));
    }

    #[test]
    fn the_transition_into_the_column_is_picked() {
        let list: TransitionList = serde_json::from_value(json!({"transitions": [
            {"id": "11", "name": "Start", "to": {"id": "3"}},
            {"id": "21", "name": "Review", "to": {"id": "4"}},
            {"id": "31", "name": "Done", "to": {"id": "5"}}
        ]}))
        .unwrap();
        let review = ["4".to_owned(), "6".to_owned()];
        assert_eq!(
            pick_transition(&list.transitions, &review).unwrap().id,
            "21"
        );
        assert_eq!(pick_transition(&list.transitions, &["9".to_owned()]), None);
    }

    #[test]
    fn issue_pages_hide_old_done_issues() {
        let path = issue_page_path(7, 50);
        assert!(path.starts_with("/rest/agile/1.0/board/7/issue?startAt=50&maxResults=50"));
        assert!(path.contains("jql=statusCategory+%21%3D+Done+OR+resolved+%3E%3D+-14d"));
    }
}
