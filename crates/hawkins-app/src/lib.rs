//! Hawkins desktop app: an AWS FinOps dashboard for macOS.
//!
//! Pages: Overview (this month, last month, six-month trend, top services, budgets), Explore
//! (cost queries the user builds and saves), Audit (every resource that matches one of the
//! user's rules), and Audit rules (list, create, view, edit). The AWS profiles to use are
//! picked at the top of the window; every page shows all of them in one table with a
//! Profile column. Page flows follow Cloudscape patterns: breadcrumbs, a message bar for
//! results, and a check before leaving unsaved changes.
//!
//! The UI uses rust-ui components (the `ui` module) styled by Tailwind (`tailwind.css`), on top of a
//! native macOS glass layer.

mod audit;
mod builder;
mod chart;
mod explore;
mod export;
mod feed;
mod hooks;
mod nav;
mod overview;
mod rules;
mod shared;
mod store;
mod ui;

use std::collections::BTreeSet;

use dioxus::desktop::tao::platform::macos::WindowBuilderExtMacOS;
use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
use dioxus::prelude::*;
use hawkins_aws::discover_profiles;
use hawkins_core::{AuditConfig, AuditReport, ProfileName, Settings};
use window_vibrancy::{NSVisualEffectMaterial, NSVisualEffectState};

use crate::audit::{AuditFilter, AuditPage, load_audit};
use crate::explore::{ExplorePage, ExploreRun, ExploreState, load_explore};
use crate::feed::{Feed, run_all, use_feed};
use crate::nav::{FlashBar, LeaveDialog, Page, Section};
use crate::overview::{Overview, OverviewPage, load_overview};
use crate::rules::{RuleCreatePage, RuleEditPage, RulePage, RulesPage};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::card::{Card, CardContent};
use crate::ui::empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle};
use crate::ui::multi_select::{MultiSelect, MultiSelectContent, MultiSelectGroup, MultiSelectOption, MultiSelectTrigger};

/// Built by Tailwind from `tailwind.css`. Loaded as a Dioxus asset so `dx serve` reloads it.
const CSS: Asset = asset!("/assets/tailwind.css");

/// Opens the Hawkins window and runs until it closes.
///
/// Logs show warnings and errors only. The AWS SDK is very noisy at debug level.
pub fn launch() {
    if let Err(e) = dioxus::logger::init(dioxus::logger::tracing::Level::WARN) {
        eprintln!("logger already set: {e}");
    }
    let window = WindowBuilder::new()
        .with_title("Hawkins")
        .with_inner_size(LogicalSize::new(1220.0, 820.0))
        .with_min_inner_size(LogicalSize::new(860.0, 580.0))
        .with_transparent(true)
        .with_titlebar_transparent(true)
        .with_fullsize_content_view(true)
        .with_title_hidden(true);
    let config = Config::new()
        .with_window(window)
        .with_background_color((0, 0, 0, 0))
        .with_disable_context_menu(true);
    dioxus::LaunchBuilder::desktop().with_cfg(config).launch(App);
}

/// Puts a native macOS glass (vibrancy) layer behind the transparent web view.
fn apply_glass() {
    let window = dioxus::desktop::window();
    if let Err(e) = window_vibrancy::apply_vibrancy(
        window.window.as_ref(),
        NSVisualEffectMaterial::Sidebar,
        Some(NSVisualEffectState::Active),
        None,
    ) {
        // Cosmetic only: the app still works on a plain background.
        eprintln!("glass effect unavailable: {e}");
    }
}

/// Shared UI state.
#[derive(Clone, Copy)]
pub(crate) struct AppState {
    /// Profiles picked at the top of the window.
    pub(crate) selected: Memo<BTreeSet<ProfileName>>,
    pub(crate) page: Signal<Page>,
    /// Bumped by Refresh; a page's data reloads when it changes.
    pub(crate) generation: Signal<u64>,
    /// Saved audit rules. The audit re-runs when they change.
    pub(crate) audit_config: Signal<AuditConfig>,
    /// Why the saved rules could not be read, if they could not.
    pub(crate) config_problem: Signal<Option<String>>,
    /// App settings, such as where audit rules look by default. The audit re-runs when they change.
    pub(crate) settings: Signal<Settings>,
    /// Messages at the top of the page.
    pub(crate) flash: Signal<Vec<nav::Flash>>,
    pub(crate) next_flash: Signal<u64>,
    /// True while the current page has unsaved changes.
    pub(crate) dirty: Signal<bool>,
    /// A page the user tried to open while there were unsaved changes.
    pub(crate) pending: Signal<Option<Page>>,
    /// Filters on the Audit findings table. Kept here so other pages can open it filtered.
    pub(crate) audit_filters: Signal<Vec<AuditFilter>>,
}

impl AppState {
    /// The picked profiles, in name order.
    pub(crate) fn picked(&self) -> Vec<ProfileName> {
        self.selected.read().iter().cloned().collect()
    }
}

/// Every page's data. Each loads only while its page is open (see [`use_feed`]).
#[derive(Clone, Copy)]
pub(crate) struct Feeds {
    pub(crate) overview: Feed<Overview>,
    pub(crate) explore: Feed<ExploreRun>,
    pub(crate) audit: Feed<AuditReport>,
}

/// The AWS profiles found in `~/.aws`, or why they could not be read.
#[derive(Clone, PartialEq)]
struct ProfileList(Result<Vec<ProfileName>, String>);

#[component]
fn App() -> Element {
    use_hook(apply_glass);
    let profiles: Result<Vec<ProfileName>, String> =
        use_hook(|| discover_profiles().map(|s| s.into_iter().collect()).map_err(|e| e.to_string()));
    let first = profiles.as_ref().ok().and_then(|p| p.first().map(ToString::to_string));
    // The picker works on names; `selected` is the valid profiles among them.
    let names = use_signal(move || first.into_iter().collect::<BTreeSet<String>>());
    let selected = use_memo(move || names.read().iter().filter_map(|n| ProfileName::new(n).ok()).collect());
    let page = use_signal(|| Page::Overview);
    let generation = use_signal(|| 0_u64);
    let loaded = use_hook(|| store::load(store::RULES).map_err(|e| store::describe(&e)));
    let (start_config, start_problem) = match loaded {
        Ok(c) => (c, None),
        Err(e) => (AuditConfig::default(), Some(e)),
    };
    let audit_config = use_signal(move || start_config);
    let config_problem = use_signal(move || start_problem);
    let settings_loaded = use_hook(|| store::load::<Settings>(store::SETTINGS).map_err(|e| store::describe(&e)));
    let (start_settings, settings_problem) = match settings_loaded {
        Ok(s) => (s, None),
        Err(e) => (Settings::default(), Some(e)),
    };
    let settings = use_signal(move || start_settings);
    let state = use_context_provider(|| AppState {
        selected,
        page,
        generation,
        audit_config,
        config_problem,
        settings,
        flash: Signal::new(Vec::new()),
        next_flash: Signal::new(0),
        dirty: Signal::new(false),
        pending: Signal::new(None),
        audit_filters: Signal::new(Vec::new()),
    });
    // A bad settings file is reported once; the defaults are used and the file is left alone
    // until the user changes a setting.
    use_hook(move || {
        if let Some(problem) = settings_problem {
            state.error(format!("{problem}. Using default settings."));
        }
    });
    let form = use_context_provider(ExploreState::new);
    use_context_provider(|| ProfileList(profiles.clone()));
    use_context_provider(|| builder::SampleCache(Signal::new(std::collections::BTreeMap::new())));

    let overview = use_feed(
        move || page.read().section() == Section::Overview,
        move || (state.picked(), generation()),
        |(picked, _)| run_all(picked, load_overview),
    );
    let explore = use_feed(
        move || page.read().section() == Section::Explore,
        move || (state.picked(), generation(), form.query()),
        |(picked, _, query)| async move {
            let query = query?;
            run_all(picked, move |p| load_explore(p, query.clone())).await
        },
    );
    // The rule page shows the latest findings too, so the audit runs there as well.
    let audit = use_feed(
        move || matches!(*page.read(), Page::Audit | Page::Rule(_)),
        move || (state.picked(), generation(), audit_config(), settings.read().audit_regions().clone()),
        |(picked, _, config, regions)| async move {
            config.enabled().next()?;
            run_all(picked, move |p| load_audit(p, config.clone(), regions.clone())).await
        },
    );
    use_context_provider(|| Feeds { overview, explore, audit });

    let current = page();
    let none_picked = selected.read().is_empty() && matches!(current.section(), Section::Overview | Section::Explore | Section::Audit);

    rsx! {
        document::Stylesheet { href: CSS }
        div { class: "flex h-screen text-sidebar-foreground",
            Sidebar {}
            // shadcn "inset" sidebar layout: the main area is one solid panel next to the glass sidebar.
            main { class: "relative m-2 ml-0 flex min-w-0 flex-1 flex-col overflow-hidden rounded-xl border bg-background text-foreground shadow-sm",
                TopBar { names }
                div { class: "min-h-0 flex-1 overflow-y-auto px-6 pb-6 pt-4",
                    FlashBar {}
                    if none_picked {
                        Card {
                            CardContent {
                                Empty {
                                    EmptyHeader {
                                        EmptyTitle { "No profile picked" }
                                        EmptyDescription { "Pick one or more AWS profiles at the top right." }
                                    }
                                }
                            }
                        }
                    } else {
                        match current {
                            Page::Overview => rsx! { OverviewPage {} },
                            Page::Explore => rsx! { ExplorePage {} },
                            Page::Audit => rsx! { AuditPage {} },
                            Page::Rules => rsx! { RulesPage {} },
                            Page::RuleCreate(from) => rsx! { RuleCreatePage { key: "{from:?}", from } },
                            Page::Rule(id) => rsx! { RulePage { key: "{id}", id } },
                            Page::RuleEdit(id) => rsx! { RuleEditPage { key: "{id}", id } },
                        }
                    }
                }
            }
        }
        LeaveDialog {}
    }
}

/// The top of the main panel: drags the window, and holds the profile picker.
#[component]
fn TopBar(names: Signal<BTreeSet<String>>) -> Element {
    let list = use_context::<ProfileList>();
    let picked = names.read().iter().cloned().collect::<Vec<_>>();
    let summary = match picked.as_slice() {
        [] => "Pick profiles".to_owned(),
        [one] => one.clone(),
        [one, rest @ ..] => format!("{one} +{}", rest.len()),
    };
    rsx! {
        div {
            class: "flex h-12 shrink-0 items-center justify-end gap-2 border-b px-4",
            onmousedown: move |_| dioxus::desktop::window().drag(),
            match list.0 {
                Err(e) => rsx! { p { class: "text-xs text-destructive selectable", "AWS profiles could not be read: {e}" } },
                Ok(all) if all.is_empty() => rsx! {
                    p { class: "text-xs text-muted-foreground", "No profiles in ~/.aws/config. Run: aws configure sso" }
                },
                Ok(all) => rsx! {
                    span { class: "text-xs text-muted-foreground", "AWS profiles" }
                    // Clicks on the picker must not start a window drag.
                    div { onmousedown: move |e| e.stop_propagation(),
                        MultiSelect { values: names,
                            MultiSelectTrigger { class: "w-56",
                                span { class: "truncate", title: "{picked.join(\", \")}", "{summary}" }
                            }
                            MultiSelectContent { class: "w-56",
                                MultiSelectGroup {
                                    for profile in all {
                                        MultiSelectOption { key: "{profile}", value: profile.to_string(), class: "px-2 py-1.5", "{profile}" }
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

#[component]
fn Sidebar() -> Element {
    let state = use_context::<AppState>();
    let section = state.page.read().section();
    rsx! {
        nav { class: "flex w-56 shrink-0 flex-col gap-0.5 overflow-y-auto px-2 pb-3 pt-11",
            div { class: "px-2 pb-2 text-base font-semibold", "Hawkins" }
            div { class: "flex h-8 items-center px-2 text-xs font-medium text-sidebar-foreground/70", "Cost" }
            for s in [Section::Overview, Section::Explore] {
                NavItem { key: "{s.title()}", section: s, active: section == s }
            }
            div { class: "mt-2 flex h-8 items-center px-2 text-xs font-medium text-sidebar-foreground/70", "Waste" }
            for s in [Section::Audit, Section::Rules] {
                NavItem { key: "{s.title()}", section: s, active: section == s }
            }
        }
    }
}

#[component]
fn NavItem(section: Section, active: bool) -> Element {
    let state = use_context::<AppState>();
    rsx! {
        Button {
            variant: ButtonVariant::Ghost,
            size: ButtonSize::Sm,
            class: if active { "w-full justify-start bg-sidebar-accent font-medium text-sidebar-accent-foreground hover:bg-sidebar-accent" } else { "w-full justify-start font-normal hover:bg-sidebar-accent" },
            onclick: move |_| state.go(section.page()),
            "{section.title()}"
        }
    }
}
