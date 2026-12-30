//! The pull request button in the chat header and the panel it opens: the GitHub pull
//! requests linked in this chat. Built with the `github` feature.

use std::cell::RefCell;

use gpui_kit::assets::IconName;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use teams_core::public_links;

use super::ConversationView;
use crate::i18n::tr_with;
use crate::views::pr_panel::{GITHUB_ENABLED, PrPanel, PrPanelEvent, SharedPr};

const BUTTON_SIZE: f32 = 32.;
/// Messages read for links, newest first.
const SCAN_LIMIT: usize = 500;

/// The chat's pull request links, kept until the chat or its message count changes.
#[derive(Default)]
pub(super) struct PrLinks(RefCell<Option<((String, usize), Vec<SharedPr>)>>);

/// The main window's chat, where a clicked pull request link opens the panel.
struct PrLinkTarget {
    view: WeakEntity<ConversationView>,
    window: AnyWindowHandle,
}

impl Global for PrLinkTarget {}

pub fn register_pr_link_target(view: &Entity<ConversationView>, window: &Window, cx: &mut App) {
    cx.set_global(PrLinkTarget {
        view: view.downgrade(),
        window: window.window_handle(),
    });
}

/// Opens a clicked pull request link in the panel beside the chat on screen. `false` leaves
/// the link to the browser. The panel opens right after the click, outside the click's own
/// window update; a pull request that is not linked in that chat opens in the browser then.
pub fn open_pull_request_link(url: &str, cx: &mut App) -> bool {
    if !GITHUB_ENABLED {
        return false;
    }
    let Some(pr) = github::pr_ref(url) else {
        return false;
    };
    let Some(target) = cx.try_global::<PrLinkTarget>() else {
        return false;
    };
    let (view, window, url) = (target.view.clone(), target.window, url.to_owned());
    cx.defer(move |cx| {
        let opened = window
            .update(cx, |_, window, cx| {
                view.update(cx, |view, cx| view.open_pull_request(pr, window, cx))
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if !opened {
            app_base::open_link::open_url(cx, &url);
        }
    });
    true
}

impl ConversationView {
    /// The pull requests linked in this chat, newest first, each once.
    pub(super) fn shared_prs(&self, cx: &App) -> Vec<SharedPr> {
        let Some(conversation_id) = self.conversation_id() else {
            return Vec::new();
        };
        let key = (conversation_id.clone(), self.rows.borrow().len());
        if let Some((cached, links)) = self.pr_links.0.borrow().as_ref()
            && *cached == key
        {
            return links.clone();
        }
        let records = self
            .app
            .read(cx)
            .store
            .messages(&conversation_id, None, SCAN_LIMIT)
            .unwrap_or_default();
        let mut links: Vec<SharedPr> = Vec::new();
        for record in &records {
            for url in public_links(record) {
                let Some(pr) = github::pr_ref(&url) else {
                    continue;
                };
                let shared = SharedPr {
                    pr,
                    message_id: record.message_id.clone(),
                    author: record.sender_name.clone().unwrap_or_default(),
                    created_at: record.created_at,
                };
                match links.iter_mut().find(|known| known.pr == shared.pr) {
                    Some(known) if known.created_at < shared.created_at => *known = shared,
                    Some(_) => {}
                    None => links.push(shared),
                }
            }
        }
        links.sort_by(|left, right| right.created_at.cmp(&left.created_at));
        *self.pr_links.0.borrow_mut() = Some((key, links.clone()));
        links
    }

    /// Shown in chats and channels that have pull request links.
    pub(super) fn pull_requests_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !GITHUB_ENABLED || self.pinned || self.draft_active {
            return None;
        }
        let count = self.shared_prs(cx).len();
        if count == 0 {
            return None;
        }
        let open = self.pr_panel.is_some();
        Some(
            Button::new("pull-requests-toggle")
                .icon(IconName::Github)
                .ghost()
                .size(px(BUTTON_SIZE))
                .rounded(px(8.))
                .when(open, |button| button.selected(true))
                .tooltip(tr_with(
                    "github.button_tooltip",
                    &[("count", &count.to_string())],
                ))
                .on_click(cx.listener(|this, _, window, cx| this.toggle_pull_requests(window, cx)))
                .into_any_element(),
        )
    }

    /// The pull requests linked in this message, in the order they appear, each once.
    pub(super) fn message_pull_requests(&self, message_id: &str, cx: &App) -> Vec<github::PrRef> {
        if !GITHUB_ENABLED || self.pinned || self.draft_active {
            return Vec::new();
        }
        let Some(conversation_id) = self.conversation_id() else {
            return Vec::new();
        };
        let Some(record) = self
            .app
            .read(cx)
            .message_record(&conversation_id, message_id)
        else {
            return Vec::new();
        };
        let mut prs: Vec<github::PrRef> = Vec::new();
        for pr in public_links(&record)
            .iter()
            .filter_map(|url| github::pr_ref(url))
        {
            if !prs.contains(&pr) {
                prs.push(pr);
            }
        }
        prs
    }

    /// Shows `pr` in the panel, opening it first. Only for a pull request linked in this chat.
    pub(super) fn open_pull_request(
        &mut self,
        pr: github::PrRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.pinned || self.draft_active {
            return false;
        }
        let Some(shared) = self
            .shared_prs(cx)
            .into_iter()
            .find(|shared| shared.pr == pr)
        else {
            return false;
        };
        if self.pr_panel.is_none() {
            self.toggle_pull_requests(window, cx);
        }
        if let Some(panel) = &self.pr_panel {
            panel.update(cx, |panel, cx| panel.show(shared, cx));
        }
        true
    }

    pub(super) fn toggle_pull_requests(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pr_panel.is_some() {
            self.close_pull_requests(cx);
            return;
        }
        let Some(selection) = self
            .current
            .as_ref()
            .map(|current| current.selection.clone())
        else {
            return;
        };
        self.channel_details_open = false;
        self.find_panel = None;
        self.find_subscription = None;
        self.close_copilot();
        let links = self.shared_prs(cx);
        let panel = cx.new(|cx| PrPanel::new(links, window, cx));
        let subscription = cx.subscribe(
            &panel,
            move |this, _, event: &PrPanelEvent, cx| match event {
                PrPanelEvent::Close => this.close_pull_requests(cx),
                PrPanelEvent::Jump(message_id) => {
                    let (selection, message_id) = (selection.clone(), message_id.clone());
                    this.app.update(cx, |state, cx| {
                        state.jump_to_message(selection, message_id, cx)
                    });
                }
            },
        );
        self.pr_panel = Some(panel);
        self.pr_subscription = Some(subscription);
        cx.notify();
    }

    pub(super) fn close_pull_requests(&mut self, cx: &mut Context<Self>) {
        self.pr_panel = None;
        self.pr_subscription = None;
        cx.notify();
    }
}
