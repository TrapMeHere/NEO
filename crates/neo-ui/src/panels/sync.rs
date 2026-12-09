//! Upload panel (formerly the "Sync" window): only responsible for uploading local changes to OSM.
//!
//! Download is a separate feature (the download window in `download.rs`); this panel no longer offers any bbox
//! download entry, avoiding the mixed semantics of "Sync" doing both download and upload. Conflict handling keeps
//! only the actions that resolve upload 409s.

use egui::{Color32, RichText};
use egui_phosphor::regular as ph;
use egui_table::{CellInfo, Column, HeaderCellInfo, Table, TableDelegate};
use modern_egui::theme::{InputWidth, StyledButton, UiInputs};
use neo_core::{ObjectId, ObjectKind};
use neo_i18n::{t, tf};

use super::UiActions;

/// Sync conflict (from a 409).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncConflict {
    /// Object kind.
    pub kind: ObjectKind,
    /// Object id.
    pub id: ObjectId,
    /// Server version.
    pub version: Option<i32>,
}

/// Upload window.
#[allow(clippy::too_many_arguments)]
pub fn sync_window(
    ctx: &egui::Context,
    actions: &mut UiActions,
    open: &mut bool,
    account: Option<&str>,
    comment: &mut String,
    status: &str,
    changeset: Option<(i64, &str)>,
    busy: bool,
    has_pending_changes: bool,
    conflicts: &[SyncConflict],
) {
    egui::Window::new(format!("{} {}", ph::CLOUD_ARROW_UP, t("sync.title")))
        .open(open)
        .collapsible(false)
        .resizable(false)
        .default_width(520.0)
        .show(ctx, |ui| {
            if let Some(name) = account {
                ui.label(name);
            } else {
                ui.label(RichText::new(t("sync.no_account")).color(Color32::from_rgb(235, 170, 100)));
            }
            ui.add_space(4.0);
            ui.text_input_hint_with_width(comment, t("sync.comment"), InputWidth::Fill);
            let can_upload = account.is_some() && !busy && has_pending_changes;
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        can_upload,
                        StyledButton::primary(format!("{} {}", ph::CLOUD_ARROW_UP, t("sync.upload"))),
                    )
                    .clicked()
                {
                    actions.sync_upload = true;
                }
                if ui
                    .add_enabled(
                        can_upload,
                        StyledButton::secondary(format!("{} {}", ph::SELECTION, t("sync.upload_selected"))),
                    )
                    .clicked()
                {
                    actions.sync_upload_selected = true;
                }
            });
            if busy {
                ui.label(
                    RichText::new(t("sync.busy"))
                        .size(11.5)
                        .color(Color32::from_rgb(150, 190, 240)),
                );
            }
            if !status.is_empty() {
                ui.label(
                    RichText::new(status)
                        .size(11.5)
                        .color(Color32::from_rgb(190, 220, 180)),
                );
            }
            if let Some((id, url)) = changeset {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tf("sync.changeset", &[("id", &id.to_string())]))
                            .size(11.5)
                            .color(Color32::from_rgb(190, 220, 180)),
                    );
                    ui.hyperlink_to(RichText::new(url).size(11.5), url);
                });
            }
            if !conflicts.is_empty() {
                ui.separator();
                ui.label(
                    RichText::new(tf("sync.conflicts", &[("n", &conflicts.len().to_string())]))
                        .color(Color32::from_rgb(235, 130, 110)),
                );
                let rows = conflicts.len().min(100) as u64;
                ui.allocate_ui(egui::vec2(ui.available_width(), 140.0), |ui| {
                    let mut table = ConflictTable { conflicts, actions };
                    Table::new()
                        .id_salt("neo-sync-conflicts")
                        .num_rows(rows)
                        .columns(vec![Column::new(160.0).resizable(false), Column::new(280.0)])
                        .headers(vec![])
                        .show(ui, &mut table);
                });
                ui.horizontal(|ui| {
                    if ui
                        .button(format!("{} {}", ph::CHECK, t("sync.keep_local")))
                        .clicked()
                    {
                        actions.sync_keep_local = true;
                    }
                });
            }
            ui.add_space(4.0);
        });
}

struct ConflictTable<'a> {
    conflicts: &'a [SyncConflict],
    actions: &'a mut UiActions,
}

impl TableDelegate for ConflictTable<'_> {
    fn header_cell_ui(&mut self, _ui: &mut egui::Ui, _cell: &HeaderCellInfo) {}

    fn cell_ui(&mut self, ui: &mut egui::Ui, cell: &CellInfo) {
        let Some(conflict) = self.conflicts.get(cell.row_nr as usize) else {
            return;
        };
        if cell.col_nr == 0 {
            let version = conflict.version.map(|v| format!(" v{v}")).unwrap_or_default();
            ui.monospace(format!("{:?} {}{version}", conflict.kind, conflict.id));
            return;
        }
        ui.horizontal(|ui| {
            if ui.small_button(t("sync.take_remote")).clicked() {
                self.actions.sync_take_remote = Some((conflict.kind, conflict.id));
            }
            if ui.small_button(t("sync.merge_remote")).clicked() {
                self.actions.sync_merge_remote = Some((conflict.kind, conflict.id));
            }
            if ui.small_button(t("sync.merge_geometry")).clicked() {
                self.actions.sync_merge_geometry = Some((conflict.kind, conflict.id));
            }
        });
    }

    fn default_row_height(&self) -> f32 {
        28.0
    }
}
