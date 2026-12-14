//! Audit view: what each of the user's rules found, per profile.

use dioxus::prelude::*;
use hawkins_aws::{Session, fetch_audit};
use hawkins_core::export::audit_csv;
use hawkins_core::{AuditConfig, AuditReport, Date, ProfileName};

use crate::shared::{use_publish_csv, Loaded, Problem, Stat, Stats, card};
use crate::ui::badge::{Badge, BadgeVariant};
use crate::ui::button::Button;
use crate::ui::card::{Card, CardContent};
use crate::ui::collapsible::{Collapsible, CollapsibleContent, CollapsibleTrigger};
use crate::ui::empty::{Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyTitle};
use crate::ui::table::{Table, TableBody, TableCell, TableHead, TableHeader, TableRow, TableWrapper};
use crate::{AppState, Tab};

async fn load_audit(profile: ProfileName, config: AuditConfig) -> Result<Loaded<AuditReport>, Problem> {
    let session = Session::connect(profile).await?;
    let value = fetch_audit(&session, Date::today_utc()?, &config).await?;
    let csv = audit_csv(session.profile(), session.account(), &value);
    Ok(Loaded { account: session.account().clone(), value, csv })
}

#[component]
pub(crate) fn AuditCard(profile: ProfileName) -> Element {
    let mut state = use_context::<AppState>();
    let has_rules = state.audit_config.read().enabled().next().is_some();
    let name = profile.clone();
    let data = use_resource(move || {
        let profile = profile.clone();
        let _generation = (state.generation)();
        // Reading the signal here re-runs the audit when rules are saved.
        let config = (state.audit_config)();
        async move {
            if config.enabled().next().is_none() {
                return Err(Problem::input("No rules are on."));
            }
            load_audit(profile, config).await
        }
    });
    use_publish_csv(Tab::Audit.slug(), name.clone(), data);

    if !has_rules {
        return rsx! {
            Card {
                CardContent {
                    Empty {
                        EmptyHeader {
                            EmptyTitle { "No audit rules are on" }
                            EmptyDescription {
                                "Hawkins checks only what you ask for. Write rules for any AWS resource type, "
                                "or start from the examples, in Audit rules."
                            }
                        }
                        EmptyContent {
                            Button { onclick: move |_| state.tab.set(Tab::Rules), "Open Audit rules" }
                        }
                    }
                }
            }
        };
    }
    let guard = data.read();
    card(&name, Tab::Audit.slug(), (*guard).as_ref(), audit_body)
}

fn audit_body(report: &AuditReport) -> Element {
    let counts = report.count_by_rule();
    let total = report.findings().len();
    let clean: Vec<_> = report.rules_run().iter().filter(|r| !counts.contains_key(*r)).collect();
    rsx! {
        Stats {
            Stat { label: "Findings".to_owned(), value: total.to_string(), note: None }
            Stat { label: "Rules run".to_owned(), value: report.rules_run().len().to_string(), note: None }
            Stat { label: "Resources checked".to_owned(), value: report.resources_checked().to_string(), note: None }
            Stat { label: "Errors".to_owned(), value: report.errors().len().to_string(), note: None }
        }
        if total == 0 {
            p { class: "text-success", "No rule matched anything." }
        }
        for (rule, count) in &counts {
            {
                let mut findings = report.of_rule(rule).peekable();
                let (title, kind) = findings
                    .peek()
                    .map(|f| (f.rule_name().to_owned(), f.resource_type().to_string()))
                    .unwrap_or_default();
                rsx! {
                    section { key: "{rule}", class: "flex flex-col gap-2",
                        div { class: "flex items-center gap-2",
                            h3 { class: "text-sm font-semibold", "{title}" }
                            Badge { variant: BadgeVariant::Warning, "{count}" }
                            Badge { variant: BadgeVariant::Outline, class: "font-mono", "{kind}" }
                        }
                        TableWrapper {
                            Table {
                                TableHeader {
                                    TableRow {
                                        TableHead { class: "w-32", "Region" }
                                        TableHead { "Resource" }
                                        TableHead { "Details" }
                                    }
                                }
                                TableBody {
                                    for finding in findings {
                                        TableRow {
                                            TableCell { class: "font-mono text-xs", "{finding.region()}" }
                                            TableCell { class: "max-w-[320px] truncate font-mono text-xs", "{finding.resource_id()}" }
                                            TableCell { class: "text-muted-foreground", "{finding.detail()}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if !clean.is_empty() {
            div { class: "flex flex-wrap items-center gap-1.5",
                span { class: "text-xs text-muted-foreground", "Nothing found by:" }
                for rule in clean {
                    Badge { key: "{rule}", variant: BadgeVariant::Success, class: "font-mono", "{rule}" }
                }
            }
        }
        if !report.errors().is_empty() {
            Collapsible {
                CollapsibleTrigger { class: "text-sm text-warning hover:underline",
                    "{report.errors().len()} parts of the audit failed (show)"
                }
                CollapsibleContent {
                    div { class: "flex flex-col gap-1 pt-1",
                        for error in report.errors() {
                            p { class: "text-xs selectable",
                                span { class: "font-mono",
                                    if let Some(rule) = error.rule() { "{rule}" }
                                    if let Some(region) = error.region() { " · {region}" }
                                    ": "
                                }
                                span { class: "text-destructive", "{error.message()}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
