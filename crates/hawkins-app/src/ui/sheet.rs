//! Local changes: controlled by Rust state. `SheetContent` takes `open` and `on_close`; the
//! upstream JS trigger script, the sheet context and `SheetTrigger` are removed. The close
//! button, the backdrop and Escape call `on_close`. `SheetClose` takes an `onclick`.

use dioxus::prelude::*;
use icons::X;
use tw_merge::tw_merge;

use crate::ui::button::{ButtonSize, ButtonVariant};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum SheetDirection {
    Top,
    Bottom,
    Left,
    #[default]
    Right,
}

impl SheetDirection {
    // Position + size copied from leptos `initial_position()` (w-[400px] / h-[400px],
    // no border). The `data-[state=*]` translate pair is dioxus's attribute-driven
    // equivalent of leptos toggling `translate-*` classes from JS.
    const fn class(self) -> &'static str {
        match self {
            Self::Top => {
                "top-0 left-0 w-full h-[400px] data-[state=closed]:-translate-y-full data-[state=open]:translate-y-0"
            }
            Self::Bottom => {
                "bottom-0 left-0 w-full h-[400px] data-[state=closed]:translate-y-full data-[state=open]:translate-y-0"
            }
            Self::Left => {
                "top-0 left-0 h-full w-[400px] data-[state=closed]:-translate-x-full data-[state=open]:translate-x-0"
            }
            Self::Right => {
                "top-0 right-0 h-full w-[400px] data-[state=closed]:translate-x-full data-[state=open]:translate-x-0"
            }
        }
    }
}

#[component]
pub fn Sheet(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let c = tw_merge!("w-fit", class.as_deref().unwrap_or(""));
    rsx! { div { "data-name": "Sheet", class: "{c}", {children} } }
}

#[component]
pub fn SheetContent(
    #[props(into, optional)] class: Option<String>,
    open: bool,
    on_close: EventHandler<()>,
    #[props(default = SheetDirection::Right)] direction: SheetDirection,
    #[props(default = true)] close_on_backdrop_click: bool,
    #[props(default = true)] show_close_button: bool,
    children: Element,
) -> Element {
    let state = if open { "open" } else { "closed" };
    let events = if open { "auto" } else { "none" };

    let c = tw_merge!(
        "fixed z-100 bg-card shadow-lg p-6 transition-transform duration-300 overflow-y-auto overscroll-y-contain",
        direction.class(),
        class.as_deref().unwrap_or("")
    );

    let close_btn_class = format!(
        "absolute top-4 right-4 p-1 rounded-sm focus:ring-2 focus:ring-offset-2 focus:outline-none [&_svg:not([class*='size-'])]:size-4 focus:ring-ring{}",
        if show_close_button { "" } else { " hidden" }
    );

    rsx! {
        div {
            "data-name": "SheetBackdrop",
            class: "fixed inset-0 z-60 bg-black/50 opacity-0 transition-opacity duration-300 data-[state=open]:opacity-100",
            "data-state": "{state}",
            style: "pointer-events: {events};",
            onclick: move |_| {
                if close_on_backdrop_click {
                    on_close.call(());
                }
            },
        }
        div {
            "data-name": "SheetContent",
            class: "{c}",
            "data-state": "{state}",
            role: "dialog",
            tabindex: "-1",
            style: "pointer-events: {events};",
            onkeydown: move |e| {
                if e.key() == Key::Escape {
                    on_close.call(());
                }
            },
            button {
                r#type: "button",
                class: "{close_btn_class}",
                "aria-label": "Close sheet",
                onclick: move |_| on_close.call(()),
                span { class: "hidden", "Close Sheet" }
                X {}
            }
            {children}
        }
    }
}

#[component]
pub fn SheetClose(
    #[props(into, optional)] class: Option<String>,
    #[props(default = ButtonVariant::Outline)] variant: ButtonVariant,
    #[props(default = ButtonSize::Default)] size: ButtonSize,
    onclick: EventHandler<MouseEvent>,
    children: Element,
) -> Element {
    rsx! {
        button {
            r#type: "button",
            "data-name": "SheetClose",
            onclick: move |e| onclick.call(e),
            class: tw_merge!(
                "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-md text-sm font-medium transition-all disabled:pointer-events-none disabled:opacity-50 [&_svg]:pointer-events-none [&_svg:not([class*='size-'])]:size-4 shrink-0 outline-none focus-visible:border-ring focus-visible:ring-ring/50 focus-visible:ring-[3px] hover:cursor-pointer",
                variant.as_str(),
                size.as_str(),
                class.as_deref().unwrap_or("")
            ),
            {children}
        }
    }
}

#[component]
pub fn SheetHeader(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let c = tw_merge!("flex flex-col gap-0.5 p-4", class.as_deref().unwrap_or(""));
    rsx! { div { "data-name": "SheetHeader", class: "{c}", {children} } }
}

#[component]
pub fn SheetTitle(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let c = tw_merge!("font-bold text-2xl", class.as_deref().unwrap_or(""));
    rsx! { h2 { "data-name": "SheetTitle", class: "{c}", {children} } }
}

#[component]
pub fn SheetDescription(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let c = tw_merge!("text-muted-foreground", class.as_deref().unwrap_or(""));
    rsx! { p { "data-name": "SheetDescription", class: "{c}", {children} } }
}

#[component]
pub fn SheetBody(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let c = tw_merge!("flex flex-col gap-4", class.as_deref().unwrap_or(""));
    rsx! { div { "data-name": "SheetBody", class: "{c}", {children} } }
}

#[component]
pub fn SheetFooter(#[props(into, optional)] class: Option<String>, children: Element) -> Element {
    let c = tw_merge!("mt-auto flex flex-col gap-2 p-4", class.as_deref().unwrap_or(""));
    rsx! { footer { "data-name": "SheetFooter", class: "{c}", {children} } }
}
