//! A drop-down list drawn by the page itself. A native `select` opens a
//! menu drawn by the desktop toolkit (GTK on Linux), which ignores the app's
//! CSS, so the open list could never match the table's colors.

use dioxus::prelude::*;

/// `options` are `(value, label)` pairs; `value` is the one shown as chosen.
/// `on_change` gets the value of the option the player clicks.
#[component]
pub fn Dropdown(
    value: String,
    options: Vec<(String, String)>,
    on_change: EventHandler<String>,
    #[props(default)] class: String,
) -> Element {
    let mut open = use_signal(|| false);
    let current = options
        .iter()
        .find(|(option, _)| *option == value)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();

    rsx! {
        div {
            class: if open() { "dropdown dropdown-open {class}" } else { "dropdown {class}" },
            onkeydown: move |event: KeyboardEvent| {
                if event.key() == Key::Escape {
                    open.set(false);
                }
            },
            button {
                class: "dropdown-toggle",
                r#type: "button",
                aria_haspopup: "listbox",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                "{current}"
            }
            if open() {
                // Catches clicks anywhere outside the list to close it.
                div { class: "dropdown-backdrop", onclick: move |_| open.set(false) }
                ul { class: "dropdown-list", role: "listbox",
                    for (option, label) in options {
                        li {
                            key: "{option}",
                            role: "option",
                            aria_selected: "{option == value}",
                            class: if option == value { "dropdown-option dropdown-current" } else { "dropdown-option" },
                            onclick: move |_| {
                                open.set(false);
                                on_change.call(option.clone());
                            },
                            "{label}"
                        }
                    }
                }
            }
        }
    }
}
