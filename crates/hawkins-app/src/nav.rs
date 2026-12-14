//! Pages, moving between them, and the messages shown at the top of a page.
//!
//! Flows follow Cloudscape's patterns: each page has breadcrumbs and a header with its
//! actions; results of an action (saved, deleted, exported, failed) show in a message bar at
//! the top; a page with unsaved changes asks before you leave it.

use std::path::PathBuf;

use dioxus::prelude::*;
use hawkins_core::RuleId;

use crate::AppState;
use crate::export;
use crate::ui::alert::{Alert, AlertDescription, AlertVariant};
use crate::ui::alert_dialog::{
    AlertDialog, AlertDialogAction, AlertDialogClose, AlertDialogContent, AlertDialogDescription, AlertDialogFooter,
    AlertDialogHeader, AlertDialogTitle,
};
use crate::ui::breadcrumb::{Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};

/// Every page in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Page {
    Overview,
    Explore,
    Audit,
    Rules,
    /// Create a rule, optionally starting as a copy of a saved one.
    RuleCreate(Option<RuleId>),
    Rule(RuleId),
    RuleEdit(RuleId),
}

/// The sidebar sections. A rule page belongs to "Audit rules".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Overview,
    Explore,
    Audit,
    Rules,
}

impl Section {
    pub(crate) const fn title(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Explore => "Explore",
            Self::Audit => "Audit",
            Self::Rules => "Audit rules",
        }
    }

    pub(crate) fn page(self) -> Page {
        match self {
            Self::Overview => Page::Overview,
            Self::Explore => Page::Explore,
            Self::Audit => Page::Audit,
            Self::Rules => Page::Rules,
        }
    }
}

impl Page {
    pub(crate) const fn section(&self) -> Section {
        match self {
            Self::Overview => Section::Overview,
            Self::Explore => Section::Explore,
            Self::Audit => Section::Audit,
            Self::Rules | Self::RuleCreate(_) | Self::Rule(_) | Self::RuleEdit(_) => Section::Rules,
        }
    }
}

/// How a message looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlashKind {
    Success,
    Error,
}

/// One message in the bar at the top of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Flash {
    pub(crate) id: u64,
    pub(crate) kind: FlashKind,
    pub(crate) text: String,
    /// A saved file, shown with a "Show in Finder" link.
    pub(crate) file: Option<PathBuf>,
}

impl AppState {
    /// Opens `page`. If the current page has unsaved changes, asks first.
    /// Messages from the page you leave are cleared.
    pub(crate) fn go(mut self, page: Page) {
        if *self.dirty.peek() {
            self.pending.set(Some(page));
        } else {
            self.go_now(page);
        }
    }

    /// Opens `page` without asking, dropping unsaved changes.
    pub(crate) fn go_now(mut self, page: Page) {
        self.dirty.set(false);
        self.pending.set(None);
        self.flash.write().clear();
        self.page.set(page);
    }

    /// Adds a message to the top of the page.
    pub(crate) fn flash(mut self, kind: FlashKind, text: impl Into<String>, file: Option<PathBuf>) {
        let id = {
            let mut next = self.next_flash.write();
            *next = next.saturating_add(1);
            *next
        };
        self.flash.write().push(Flash { id, kind, text: text.into(), file });
    }

    pub(crate) fn success(self, text: impl Into<String>) {
        self.flash(FlashKind::Success, text, None);
    }

    pub(crate) fn error(self, text: impl Into<String>) {
        self.flash(FlashKind::Error, text, None);
    }
}

/// The message bar. Each message stays until closed or until you leave the page.
#[component]
pub(crate) fn FlashBar() -> Element {
    let state = use_context::<AppState>();
    let mut flash = state.flash;
    let items = flash.read().clone();
    if items.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "mb-4 flex flex-col gap-2",
            for item in items {
                Alert {
                    key: "{item.id}",
                    variant: if item.kind == FlashKind::Error { AlertVariant::Destructive } else { AlertVariant::Default },
                    class: if item.kind == FlashKind::Success { "border-success/40" } else { "" },
                    AlertDescription { class: "flex flex-row items-center gap-3",
                        span {
                            class: if item.kind == FlashKind::Success { "font-medium text-success" } else { "font-medium" },
                            if item.kind == FlashKind::Success { "✓" } else { "!" }
                        }
                        span { class: "selectable flex-1 break-words text-foreground", "{item.text}" }
                        if let Some(path) = item.file.clone() {
                            Button {
                                variant: ButtonVariant::Link,
                                size: ButtonSize::Sm,
                                title: "{path.display()}",
                                onclick: move |_| export::reveal_in_finder(&path),
                                "Show in Finder"
                            }
                        }
                        Button {
                            variant: ButtonVariant::Ghost,
                            size: ButtonSize::IconSm,
                            title: "Dismiss",
                            onclick: move |_| flash.write().retain(|f| f.id != item.id),
                            "×"
                        }
                    }
                }
            }
        }
    }
}

/// Asks before leaving a page with unsaved changes.
#[component]
pub(crate) fn LeaveDialog() -> Element {
    let state = use_context::<AppState>();
    let mut pending = state.pending;
    let target = pending();
    rsx! {
        AlertDialog {
            AlertDialogContent { class: "max-w-md", open: target.is_some(), on_close: move |()| pending.set(None),
                AlertDialogHeader {
                    AlertDialogTitle { "Leave without saving?" }
                    AlertDialogDescription { "Your changes on this page will be lost." }
                }
                AlertDialogFooter { class: "mt-6",
                    AlertDialogClose { onclick: move |_| pending.set(None), "Stay" }
                    AlertDialogAction {
                        class: "bg-destructive text-white hover:bg-destructive/90",
                        onclick: move |_| {
                            if let Some(page) = target.clone() {
                                state.go_now(page);
                            }
                        },
                        "Leave"
                    }
                }
            }
        }
    }
}

/// A page's breadcrumbs: earlier steps are links, the last is plain text.
#[component]
pub(crate) fn Crumbs(trail: Vec<(String, Page)>, current: String) -> Element {
    let state = use_context::<AppState>();
    rsx! {
        Breadcrumb { class: "mb-2",
            BreadcrumbList {
                for (i, (text, page)) in trail.into_iter().enumerate() {
                    Fragment { key: "{i}",
                        BreadcrumbItem {
                            BreadcrumbLink { onclick: move |_| state.go(page.clone()), "{text}" }
                        }
                        BreadcrumbSeparator {}
                    }
                }
                BreadcrumbItem { BreadcrumbPage { "{current}" } }
            }
        }
    }
}

/// A page title, a line under it, and the page's actions on the right.
#[component]
pub(crate) fn PageHeader(
    #[props(into)] title: String,
    #[props(into, optional)] description: Option<String>,
    #[props(optional)] actions: Option<Element>,
) -> Element {
    rsx! {
        header { class: "mb-6 flex flex-wrap items-end justify-between gap-4",
            div { class: "min-w-0",
                h1 { class: "truncate text-2xl font-semibold tracking-tight", "{title}" }
                if let Some(text) = description {
                    p { class: "text-muted-foreground", "{text}" }
                }
            }
            if let Some(actions) = actions {
                div { class: "flex flex-wrap items-center gap-2", {actions} }
            }
        }
    }
}
