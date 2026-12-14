//! UI components from rust-ui (<https://rust-ui.com>, <https://github.com/rust-ui/ui>, MIT license),
//! copied from commit `9fc58023ce469c49c5ef8d1c6690e351d8e35c90` of `app_crates/registry/src/ui/`.
//!
//! The rust-ui CLI cannot install Dioxus components yet (its Dioxus registry is not served),
//! so the files were copied by hand. Local changes are limited to what the workspace lint
//! rules require, plus a change callback on `Switch`, a value on `Textarea`, a few extra
//! `Input` props, and Rust-controlled `open` state on `Dialog` and `Sheet` (their upstream
//! JS triggers cannot be opened from Rust). Each file notes its own changes.

// Each component keeps its full rust-ui API (every variant and size), so the parts
// Hawkins does not use yet are dead code here.
#![expect(dead_code, reason = "copied rust-ui components keep their whole upstream API")]

pub mod alert;
pub mod alert_dialog;
pub mod badge;
pub mod breadcrumb;
pub mod button;
pub mod card;
pub mod checkbox;
pub mod collapsible;
pub mod dialog;
pub mod empty;
pub mod input;
pub mod label;
pub mod multi_select;
pub mod select;
pub mod separator;
pub mod sheet;
pub mod skeleton;
pub mod spinner;
pub mod switch;
pub mod table;
pub mod textarea;
pub mod toggle_group;
