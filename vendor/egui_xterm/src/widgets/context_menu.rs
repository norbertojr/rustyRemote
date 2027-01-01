//! Context menu attachment for terminal actions.

use egui::Response;
use egui_xterm_core::Terminal;

use crate::widgets::WidgetAction;

/// Attaches a standard terminal right-click context menu to `response` when `allow_menu` is `true`,
/// returning any selected [`WidgetAction`]. Emits zero shapes when closed.
pub(crate) fn attach_context_menu(
    response: &Response,
    terminal: &Terminal,
    allow_menu: bool,
    extra: &[String],
) -> Option<WidgetAction> {
    if !allow_menu {
        return None;
    }

    let mut action = None;

    response.context_menu(|ui| {
        for (i, label) in extra.iter().enumerate() {
            if ui.button(label).clicked() {
                action = Some(WidgetAction::Extra(i));
                ui.close();
            }
        }
        if !extra.is_empty() {
            ui.separator();
        }
        let has_selection = terminal.has_non_empty_selection();
        if ui
            .add_enabled(has_selection, egui::Button::new(crate::t("Copy")))
            .clicked()
        {
            action = Some(WidgetAction::CopySelection);
            ui.close();
        }
        if ui.button(crate::t("Paste")).clicked() {
            action = Some(WidgetAction::PasteClipboard);
            ui.close();
        }
        ui.separator();
        #[cfg(feature = "search")]
        if ui.button(crate::t("Find...")).clicked() {
            action = Some(WidgetAction::OpenSearchBar);
            ui.close();
        }
        #[cfg(feature = "shell-integration")]
        {
            if ui.button(crate::t("Previous Prompt")).clicked() {
                action = Some(WidgetAction::JumpPrompt(-1));
                ui.close();
            }
            if ui.button(crate::t("Next Prompt")).clicked() {
                action = Some(WidgetAction::JumpPrompt(1));
                ui.close();
            }
        }
        if ui.button(crate::t("Clear Scrollback")).clicked() {
            action = Some(WidgetAction::ClearScrollback);
            ui.close();
        }
    });

    action
}
