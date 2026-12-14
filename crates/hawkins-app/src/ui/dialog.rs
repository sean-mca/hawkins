//! Local changes: controlled by Rust state. `DialogContent` takes `open` and `on_close`; the
//! upstream JS trigger script, the dialog context and `DialogTrigger` are removed. The close
//! button, the backdrop and Escape call `on_close`. `DialogClose` and `DialogAction` take an
//! `onclick`; the caller closes the dialog there.

use dioxus::prelude::*;
use icons::X;
use tw_merge::tw_merge;

// ---------------------------------------------------------------------------
// Dialog (root)
// ---------------------------------------------------------------------------

#[component]
pub fn Dialog(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let merged = tw_merge!("w-fit", class.as_deref().unwrap_or(""));
    rsx! {
        div { class: "{merged}", "data-name": "__Dialog", {children} }
    }
}

// ---------------------------------------------------------------------------
// DialogContent
// ---------------------------------------------------------------------------

#[component]
pub fn DialogContent(
    #[props(into, optional)] class: Option<String>,
    open: bool,
    on_close: EventHandler<()>,
    #[props(default = true)] show_close_button: bool,
    #[props(default = true)] close_on_backdrop_click: bool,
    children: Element,
) -> Element {
    let state = if open { "open" } else { "closed" };
    let events = if open { "auto" } else { "none" };

    let merged = tw_merge!(
        "relative bg-background border rounded-2xl shadow-lg p-6 w-full max-w-[calc(100%-2rem)] max-h-[85vh] fixed top-[50%] left-[50%] translate-x-[-50%] translate-y-[-50%] z-100 transition-all duration-200 data-[state=closed]:opacity-0 data-[state=closed]:scale-95 data-[state=open]:opacity-100 data-[state=open]:scale-100",
        class.as_deref().unwrap_or("")
    );

    let close_button_class = format!(
        "absolute top-4 right-4 p-1 rounded-sm focus:ring-2 focus:ring-offset-2 focus:outline-none [&_svg:not([class*='size-'])]:size-4 focus:ring-ring{}",
        if show_close_button { "" } else { " hidden" }
    );

    rsx! {
        // Backdrop
        div {
            "data-name": "DialogBackdrop",
            class: "fixed inset-0 transition-opacity duration-200 z-60 bg-black/50 data-[state=closed]:opacity-0 data-[state=open]:opacity-100",
            "data-state": "{state}",
            style: "pointer-events: {events};",
            onclick: move |_| {
                if close_on_backdrop_click {
                    on_close.call(());
                }
            },
        }
        // Panel
        div {
            "data-name": "DialogContent",
            class: "{merged}",
            "data-state": "{state}",
            role: "dialog",
            "aria-modal": "true",
            tabindex: "-1",
            style: "pointer-events: {events};",
            onkeydown: move |e| {
                if e.key() == Key::Escape {
                    on_close.call(());
                }
            },
            button {
                r#type: "button",
                class: "{close_button_class}",
                aria_label: "Close dialog",
                onclick: move |_| on_close.call(()),
                span { class: "hidden", "Close Dialog" }
                X {}
            }
            {children}
        }
    }
}

// ---------------------------------------------------------------------------
// DialogClose / DialogAction
// ---------------------------------------------------------------------------

#[component]
pub fn DialogClose(
    #[props(into, optional)] class: Option<String>,
    onclick: EventHandler<MouseEvent>,
    children: Element,
) -> Element {
    let merged = tw_merge!(
        "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-md text-sm font-medium border bg-background shadow-xs hover:bg-accent hover:text-accent-foreground h-9 px-4 py-2 cursor-pointer",
        class.as_deref().unwrap_or("")
    );
    rsx! {
        button {
            r#type: "button",
            class: "{merged}",
            onclick: move |e| onclick.call(e),
            {children}
        }
    }
}

#[component]
pub fn DialogAction(
    #[props(into, optional)] class: Option<String>,
    onclick: EventHandler<MouseEvent>,
    children: Element,
) -> Element {
    let merged = tw_merge!(
        "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-md text-sm font-medium bg-primary text-primary-foreground shadow-xs hover:bg-primary/90 h-9 px-4 py-2 cursor-pointer",
        class.as_deref().unwrap_or("")
    );
    rsx! {
        button {
            r#type: "button",
            class: "{merged}",
            onclick: move |e| onclick.call(e),
            {children}
        }
    }
}

// ---------------------------------------------------------------------------
// Layout helpers
// ---------------------------------------------------------------------------

#[component]
pub fn DialogHeader(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let merged = tw_merge!("flex flex-col gap-2 text-center sm:text-left", class.as_deref().unwrap_or(""));
    rsx! { div { class: "{merged}", {children} } }
}

#[component]
pub fn DialogTitle(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let merged = tw_merge!("text-lg leading-none font-semibold", class.as_deref().unwrap_or(""));
    rsx! { h3 { class: "{merged}", {children} } }
}

#[component]
pub fn DialogDescription(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let merged = tw_merge!("text-muted-foreground text-sm", class.as_deref().unwrap_or(""));
    rsx! { p { class: "{merged}", {children} } }
}

#[component]
pub fn DialogBody(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let merged = tw_merge!("flex flex-col gap-4", class.as_deref().unwrap_or(""));
    rsx! { div { class: "{merged}", {children} } }
}

#[component]
pub fn DialogFooter(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let merged = tw_merge!("flex flex-col-reverse gap-2 sm:flex-row sm:justify-end", class.as_deref().unwrap_or(""));
    rsx! { footer { class: "{merged}", {children} } }
}
