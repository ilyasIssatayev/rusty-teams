//! The REST calls the panel makes. Every request goes to `api.github.com` with the token
//! from [`crate::token`]; errors carry the status only, never GitHub's answer.

use std::fmt;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::links::PrRef;
use crate::models::{Comment, FileChange, PullRequest, Review, ReviewComment};
use crate::token::Token;

const API: &str = "https://api.github.com";
const PER_PAGE: usize = 100;
/// Pages read per list at most: 3000 files or comments.
const MAX_PAGES: usize = 30;
const TIMEOUT: Duration = Duration::from_secs(30);
const USER_AGENT: &str = "rusty-teams";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The token was refused: signed out, or no access to this repository.
    Unauthorized,
    /// Not found, or hidden from this account (GitHub answers 404 for private repositories).
    NotFound,
    /// Rate limited or blocked by an organization policy such as SSO.
    Forbidden,
    /// GitHub refused the request, e.g. approving your own pull request.
    Rejected(u16),
    Status(u16),
    Network,
    Shape,
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Unauthorized => {
                write!(formatter, "GitHub refused the sign-in; run `gh auth login`")
            }
            Error::NotFound => write!(formatter, "not found, or this account has no access"),
            Error::Forbidden => write!(
                formatter,
                "GitHub refused access (rate limit or organization single sign-on); try `gh auth refresh`"
            ),
            Error::Rejected(status) => write!(formatter, "GitHub refused this action ({status})"),
            Error::Status(status) => write!(formatter, "GitHub answered {status}"),
            Error::Network => write!(formatter, "GitHub could not be reached"),
            Error::Shape => write!(formatter, "GitHub answered something unexpected"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub struct GitHub {
    client: reqwest::Client,
    token: Token,
}

impl GitHub {
    pub fn new(token: Token) -> Result<Self> {
        session::ensure_crypto_provider();
        let client = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| Error::Network)?;
        Ok(GitHub { client, token })
    }

    pub async fn pull(&self, pr: &PrRef) -> Result<PullRequest> {
        self.get(&format!("/repos/{}/pulls/{}", pr.path(), pr.number))
            .await
    }

    pub async fn files(&self, pr: &PrRef) -> Result<Vec<FileChange>> {
        self.pages(&format!("/repos/{}/pulls/{}/files", pr.path(), pr.number))
            .await
    }

    pub async fn comments(&self, pr: &PrRef) -> Result<Vec<Comment>> {
        self.pages(&format!(
            "/repos/{}/issues/{}/comments",
            pr.path(),
            pr.number
        ))
        .await
    }

    pub async fn review_comments(&self, pr: &PrRef) -> Result<Vec<ReviewComment>> {
        self.pages(&format!(
            "/repos/{}/pulls/{}/comments",
            pr.path(),
            pr.number
        ))
        .await
    }

    pub async fn reviews(&self, pr: &PrRef) -> Result<Vec<Review>> {
        self.pages(&format!("/repos/{}/pulls/{}/reviews", pr.path(), pr.number))
            .await
    }

    /// The signed-in login, so the panel can tell your own pull requests and reviews apart.
    pub async fn me(&self) -> Result<String> {
        let user: Value = self.get("/user").await?;
        user.get("login")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or(Error::Shape)
    }

    pub async fn approve(&self, pr: &PrRef, body: &str) -> Result<()> {
        let mut review = json!({ "event": "APPROVE" });
        if !body.trim().is_empty() {
            review["body"] = json!(body);
        }
        self.post(
            &format!("/repos/{}/pulls/{}/reviews", pr.path(), pr.number),
            &review,
        )
        .await
    }

    /// A comment on the conversation tab.
    pub async fn comment(&self, pr: &PrRef, body: &str) -> Result<()> {
        self.post(
            &format!("/repos/{}/issues/{}/comments", pr.path(), pr.number),
            &json!({ "body": body }),
        )
        .await
    }

    /// A comment on lines of `path`, from `start` to `end`, anchored to the head commit.
    /// Each end is a side (`RIGHT` new file, `LEFT` old file) and a line on it.
    pub async fn comment_lines(
        &self,
        pr: &PrRef,
        commit: &str,
        path: &str,
        start: (&str, u32),
        end: (&str, u32),
        body: &str,
    ) -> Result<()> {
        let mut comment = json!({
            "body": body,
            "commit_id": commit,
            "path": path,
            "side": end.0,
            "line": end.1,
        });
        if start != end {
            comment["start_line"] = json!(start.1);
            comment["start_side"] = json!(start.0);
        }
        self.post(
            &format!("/repos/{}/pulls/{}/comments", pr.path(), pr.number),
            &comment,
        )
        .await
    }

    /// One review with a summary and line comments, as GitHub's "Review changes" sends it.
    /// `COMMENT` only: it neither approves nor requests changes.
    pub async fn submit_review(
        &self,
        pr: &PrRef,
        commit: &str,
        body: &str,
        comments: &[crate::review::Finding],
    ) -> Result<()> {
        let comments: Vec<Value> = comments
            .iter()
            .map(|finding| {
                json!({
                    "path": finding.path,
                    "line": finding.line,
                    "side": finding.side,
                    "body": finding.comment_body(),
                })
            })
            .collect();
        self.post(
            &format!("/repos/{}/pulls/{}/reviews", pr.path(), pr.number),
            &json!({
                "commit_id": commit,
                "event": "COMMENT",
                "body": body,
                "comments": comments,
            }),
        )
        .await
    }

    pub async fn reply(&self, pr: &PrRef, comment_id: u64, body: &str) -> Result<()> {
        self.post(
            &format!(
                "/repos/{}/pulls/{}/comments/{comment_id}/replies",
                pr.path(),
                pr.number
            ),
            &json!({ "body": body }),
        )
        .await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let response = self
            .request(reqwest::Method::GET, path)
            .send()
            .await
            .map_err(|_| Error::Network)?;
        let response = checked(response)?;
        let bytes = response.bytes().await.map_err(|_| Error::Network)?;
        serde_json::from_slice(&bytes).map_err(|_| Error::Shape)
    }

    async fn pages<T: DeserializeOwned>(&self, path: &str) -> Result<Vec<T>> {
        let mut all = Vec::new();
        for page in 1..=MAX_PAGES {
            let batch: Vec<T> = self
                .get(&format!("{path}?per_page={PER_PAGE}&page={page}"))
                .await?;
            let full = batch.len() == PER_PAGE;
            all.extend(batch);
            if !full {
                break;
            }
        }
        Ok(all)
    }

    async fn post(&self, path: &str, body: &Value) -> Result<()> {
        let response = self
            .request(reqwest::Method::POST, path)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(|_| Error::Network)?;
        checked(response).map(drop)
    }

    fn request(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{API}{path}"))
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .bearer_auth(&self.token.0)
    }
}

fn checked(response: reqwest::Response) -> Result<reqwest::Response> {
    let status = response.status().as_u16();
    match status {
        200..=299 => Ok(response),
        401 => Err(Error::Unauthorized),
        403 | 429 => Err(Error::Forbidden),
        404 => Err(Error::NotFound),
        422 => Err(Error::Rejected(status)),
        status => Err(Error::Status(status)),
    }
}
