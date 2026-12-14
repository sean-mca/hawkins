//! Hawkins desktop app: an AWS FinOps dashboard for macOS.
//!
//! Pick one or more AWS CLI profiles on the left. Each view loads every picked profile in
//! parallel: cost this month vs last month, a six-month trend, a cost explorer the user
//! drives (group by, filters, dates, step, cost type), and an audit made only of rules the
//! user writes in the Rules view. Each card can save its data as CSV to the Downloads folder.
//!
//! The UI uses rust-ui components (the `ui` module) styled by Tailwind (`tailwind.css`), on top of a
//! native macOS glass layer.

mod audit;
mod chart;
mod cost;
mod explore;
mod export;
mod hooks;
mod rules;
mod rules_store;
mod shared;
mod ui;

use std::collections::{BTreeMap, BTreeSet};

use dioxus::desktop::tao::platform::macos::WindowBuilderExtMacOS;
use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
use dioxus::prelude::*;
use hawkins_aws::discover_profiles;
use hawkins_core::export::combine_csv;
use hawkins_core::{AuditConfig, ProfileName};
use window_vibrancy::{NSVisualEffectMaterial, NSVisualEffectState};

use crate::audit::AuditCard;
use crate::cost::{DashboardCard, TrendCard};
use crate::explore::{ExploreState, ExploreView};
use crate::rules::RulesView;
use crate::shared::{CsvExport, ExportButton};
use crate::ui::button::{Button, ButtonSize, ButtonVariant};
use crate::ui::card::{Card, CardContent};
use crate::ui::checkbox::Checkbox;
use crate::ui::empty::{Empty, EmptyDescription, EmptyHeader, EmptyTitle};
use crate::ui::separator::Separator;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Dashboard,
    Trend,
    Explore,
    Audit,
    Rules,
}

impl Tab {
    const ALL: [Self; 5] = [Self::Dashboard, Self::Trend, Self::Explore, Self::Audit, Self::Rules];

    const fn title(self) -> &'static str {
        match self {
            Self::Dashboard => "Cost",
            Self::Trend => "Trend",
            Self::Explore => "Explore",
            Self::Audit => "Audit",
            Self::Rules => "Audit rules",
        }
    }

    /// Short name used in export file names.
    pub(crate) const fn slug(self) -> &'static str {
        match self {
            Self::Dashboard => "cost",
            Self::Trend => "trend",
            Self::Explore => "explore",
            Self::Audit => "audit",
            Self::Rules => "rules",
        }
    }

    const fn subtitle(self) -> &'static str {
        match self {
            Self::Dashboard => "This month so far vs all of last month, by service",
            Self::Trend => "Total cost per month, last six months",
            Self::Explore => "Group, filter, and slice costs any way you like",
            Self::Audit => "Every resource that matches one of your rules",
            Self::Rules => "Decide what the audit looks for: any resource type, any region, any property",
        }
    }

    /// True if the view shows one card per picked profile.
    const fn needs_profiles(self) -> bool {
        !matches!(self, Self::Rules)
    }
}

/// Shared UI state.
#[derive(Clone, Copy)]
pub(crate) struct AppState {
    pub(crate) selected: Signal<BTreeSet<ProfileName>>,
    pub(crate) tab: Signal<Tab>,
    /// Bumped by the refresh button; every card reloads when it changes.
    pub(crate) generation: Signal<u64>,
    /// Saved audit rules. The audit re-runs when they change.
    pub(crate) audit_config: Signal<AuditConfig>,
    /// Why the saved rules could not be read, if they could not.
    pub(crate) config_problem: Signal<Option<String>>,
    /// CSV of every loaded card, by view slug and profile. Feeds "Export all".
    pub(crate) exports: Signal<BTreeMap<(&'static str, ProfileName), String>>,
}

#[component]
fn App() -> Element {
    use_hook(apply_glass);
    let profiles: Result<Vec<ProfileName>, String> =
        use_hook(|| discover_profiles().map(|s| s.into_iter().collect()).map_err(|e| e.to_string()));
    let first = profiles.as_ref().ok().and_then(|p| p.first().cloned());
    let selected = use_signal(move || first.into_iter().collect::<BTreeSet<_>>());
    let tab = use_signal(|| Tab::Dashboard);
    let mut generation = use_signal(|| 0_u64);
    let loaded = use_hook(|| rules_store::load().map_err(|e| rules_store::describe(&e)));
    let (start_config, start_problem) = match loaded {
        Ok(c) => (c, None),
        Err(e) => (AuditConfig::default(), Some(e)),
    };
    let audit_config = use_signal(move || start_config);
    let config_problem = use_signal(move || start_problem);
    let exports = use_signal(BTreeMap::new);
    use_context_provider(|| AppState { selected, tab, generation, audit_config, config_problem, exports });
    use_context_provider(ExploreState::new);

    let current = tab();
    let picked: Vec<ProfileName> = selected.read().iter().cloned().collect();
    let none_picked = picked.is_empty() && current.needs_profiles();
    // One file for every picked profile whose card has loaded.
    let export_all = (current.needs_profiles() && picked.len() > 1).then(|| {
        let map = exports.read();
        let parts: Vec<&str> =
            picked.iter().filter_map(|p| map.get(&(current.slug(), p.clone())).map(String::as_str)).collect();
        let ready = parts.len();
        (combine_csv(parts).ok(), ready)
    });
    let picked_count = picked.len();

    rsx! {
        document::Stylesheet { href: CSS }
        div { class: "flex h-screen text-sidebar-foreground",
            Sidebar { profiles }
            // shadcn "inset" sidebar layout: the main area is one solid panel next to the glass sidebar.
            main { class: "relative m-2 ml-0 min-w-0 flex-1 overflow-y-auto rounded-xl border bg-background px-6 pb-6 text-foreground shadow-sm",
                div {
                    class: "sticky top-0 z-10 -mx-6 h-6 bg-background",
                    onmousedown: move |_| dioxus::desktop::window().drag(),
                }
                header { class: "mb-6 flex items-end justify-between gap-4",
                    div {
                        h1 { class: "text-2xl font-semibold tracking-tight", "{current.title()}" }
                        p { class: "text-muted-foreground", "{current.subtitle()}" }
                    }
                    if current.needs_profiles() {
                        div { class: "flex items-center gap-2",
                            match export_all {
                                Some((Some(body), ready)) => rsx! {
                                    ExportButton {
                                        key: "{current.slug()}",
                                        name: "all-profiles",
                                        export: CsvExport { view: current.slug(), body },
                                        text: "Export all",
                                        title: "One CSV for {ready} of {picked_count} profiles (the ones that have loaded)",
                                    }
                                },
                                Some((None, _)) => rsx! {
                                    Button {
                                        variant: ButtonVariant::Outline,
                                        size: ButtonSize::Sm,
                                        disabled: true,
                                        title: "Wait for a profile to load",
                                        "Export all"
                                    }
                                },
                                None => rsx! {},
                            }
                            Button {
                                variant: ButtonVariant::Outline,
                                disabled: none_picked,
                                onclick: move |_| *generation.write() += 1,
                                "Refresh"
                            }
                        }
                    }
                }
                if none_picked {
                    Card {
                        CardContent {
                            Empty {
                                EmptyHeader {
                                    EmptyTitle { "No profile picked" }
                                    EmptyDescription { "Pick one or more AWS profiles on the left." }
                                }
                            }
                        }
                    }
                } else {
                    match current {
                        Tab::Rules => rsx! { RulesView { picked } },
                        Tab::Explore => rsx! { ExploreView { picked } },
                        _ => rsx! {
                            div { class: "flex flex-col gap-4",
                                for profile in picked {
                                    match current {
                                        Tab::Trend => rsx! { TrendCard { key: "t-{profile}", profile } },
                                        Tab::Audit => rsx! { AuditCard { key: "a-{profile}", profile } },
                                        _ => rsx! { DashboardCard { key: "d-{profile}", profile } },
                                    }
                                }
                            }
                        },
                    }
                }
            }
        }
    }
}

#[component]
fn Sidebar(profiles: Result<Vec<ProfileName>, String>) -> Element {
    let state = use_context::<AppState>();
    let mut tab = state.tab;
    let mut selected = state.selected;

    rsx! {
        nav { class: "flex w-60 shrink-0 flex-col gap-0.5 overflow-y-auto px-2 pb-3 pt-11",
            div { class: "px-2 pb-2 text-base font-semibold", "Hawkins" }
            SectionLabel { "Views" }
            for t in Tab::ALL {
                Button {
                    key: "{t.slug()}",
                    variant: ButtonVariant::Ghost,
                    size: ButtonSize::Sm,
                    class: if tab() == t { "w-full justify-start bg-sidebar-accent font-medium text-sidebar-accent-foreground hover:bg-sidebar-accent" } else { "w-full justify-start font-normal hover:bg-sidebar-accent" },
                    onclick: move |_| tab.set(t),
                    "{t.title()}"
                }
            }
            Separator { class: "my-2" }
            SectionLabel { "AWS profiles" }
            match profiles {
                Err(e) => rsx! { p { class: "px-2 text-xs text-destructive selectable", "{e}" } },
                Ok(list) if list.is_empty() => rsx! {
                    p { class: "px-2 text-xs text-muted-foreground", "No profiles in ~/.aws/config. Run: aws configure sso" }
                },
                Ok(list) => rsx! {
                    for profile in list {
                        ProfileToggle {
                            key: "{profile}",
                            on: selected.read().contains(&profile),
                            profile: profile.clone(),
                            ontoggle: move |p: ProfileName| {
                                let mut set = selected.write();
                                if !set.remove(&p) {
                                    set.insert(p);
                                }
                            },
                        }
                    }
                },
            }
        }
    }
}

#[component]
fn SectionLabel(children: Element) -> Element {
    rsx! {
        div { class: "flex h-8 items-center px-2 text-xs font-medium text-sidebar-foreground/70", {children} }
    }
}

#[component]
fn ProfileToggle(profile: ProfileName, on: bool, ontoggle: EventHandler<ProfileName>) -> Element {
    let name = profile.clone();
    let for_box = profile.clone();
    rsx! {
        div {
            class: "flex h-8 cursor-default items-center gap-2 rounded-md px-2 hover:bg-sidebar-accent",
            onclick: move |_| ontoggle.call(profile.clone()),
            // The row handles the click; the box only shows the state.
            Checkbox {
                checked: on,
                aria_label: "Use profile {for_box}",
                class: "pointer-events-none",
            }
            span { class: "truncate", title: "{name}", "{name}" }
        }
    }
}
