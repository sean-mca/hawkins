//! Local changes: `AlertDialogContent` takes `open` and `on_close` (see `dialog.rs`), and
//! `AlertDialogTrigger` is removed. Close and action buttons take an `onclick`.

use dioxus::prelude::*;

use crate::ui::dialog::{
    Dialog, DialogBody, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
};

#[component]
pub fn AlertDialog(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    rsx! { Dialog { class: class.unwrap_or_default(), {children} } }
}

#[component]
pub fn AlertDialogContent(
    #[props(into, optional)] class: Option<String>,
    open: bool,
    on_close: EventHandler<()>,
    children: Element,
) -> Element {
    rsx! {
        DialogContent { class: class.unwrap_or_default(), open, on_close, close_on_backdrop_click: false, {children} }
    }
}

#[component]
pub fn AlertDialogBody(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    rsx! { DialogBody { class: class.unwrap_or_default(), {children} } }
}

#[component]
pub fn AlertDialogHeader(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    rsx! { DialogHeader { class: class.unwrap_or_default(), {children} } }
}

#[component]
pub fn AlertDialogTitle(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    rsx! { DialogTitle { class: class.unwrap_or_default(), {children} } }
}

#[component]
pub fn AlertDialogDescription(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    rsx! { DialogDescription { class: class.unwrap_or_default(), {children} } }
}

#[component]
pub fn AlertDialogFooter(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    rsx! { DialogFooter { class: class.unwrap_or_default(), {children} } }
}

#[component]
pub fn AlertDialogClose(
    #[props(into, optional)] class: Option<String>,
    onclick: EventHandler<MouseEvent>,
    children: Element,
) -> Element {
    rsx! { DialogClose { class: class.unwrap_or_default(), onclick, {children} } }
}

#[component]
pub fn AlertDialogAction(
    #[props(into, optional)] class: Option<String>,
    onclick: EventHandler<MouseEvent>,
    children: Element,
) -> Element {
    use crate::ui::dialog::DialogAction;
    rsx! { DialogAction { class: class.unwrap_or_default(), onclick, {children} } }
}
