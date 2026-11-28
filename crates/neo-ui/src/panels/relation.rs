//! 关系管理窗口：左侧关系列表，右侧编辑关系标签与成员。

use egui::{Color32, RichText};
use egui_phosphor::regular as ph;
use neo_core::{ObjectId, ObjectKind};
use neo_i18n::t;
use neo_store::DataSet;

use super::side::{relation_members_editor, relation_name};
use super::{TagsEditor, UiActions};

/// 关系管理窗口的状态。
#[derive(Default)]
pub struct RelationEditorState {
    /// 当前编辑的关系。
    pub relation: Option<ObjectId>,
    /// 标签草稿（应用前只改这里，不写数据）。
    tags: Vec<(String, String)>,
    /// 草稿对应的关系；切换对象或应用后置空以触发重新载入。
    synced: Option<ObjectId>,
}

impl RelationEditorState {
    /// 打开窗口并定位到指定关系。
    pub fn open_at(&mut self, relation: ObjectId) {
        self.relation = Some(relation);
        self.synced = None;
    }

    /// 关系被删除后清掉窗口内的选择。
    pub fn forget(&mut self, relation: ObjectId) {
        if self.relation == Some(relation) {
            self.relation = None;
        }
        self.synced = None;
    }

    fn load_tags(&mut self, data: &DataSet, relation: ObjectId) {
        self.tags = data
            .relation_handle(relation)
            .and_then(|handle| data.relation_view(handle))
            .map(|view| {
                view.tag_pairs
                    .iter()
                    .map(|(key, value)| (data.resolve(*key).to_owned(), data.resolve(*value).to_owned()))
                    .collect()
            })
            .unwrap_or_default();
        self.synced = Some(relation);
    }
}

/// 关系管理窗口：列表 + 标签 + 成员。
pub fn relation_window(
    ctx: &egui::Context,
    actions: &mut UiActions,
    open: &mut bool,
    state: &mut RelationEditorState,
    data: &DataSet,
    selection_list: &[(ObjectKind, ObjectId)],
    tags_editor: &mut TagsEditor,
) {
    if !*open {
        return;
    }
    let mut window_open = *open;
    egui::Window::new(t("relation.title"))
        .open(&mut window_open)
        .default_width(560.0)
        .default_height(440.0)
        .resizable(true)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if ui.button(format!("{} {}", ph::PLUS, t("relation.new"))).clicked() {
                    actions.relation_new = true;
                }
                let selected = state.relation;
                if ui
                    .add_enabled(
                        selected.is_some(),
                        egui::Button::new(format!("{} {}", ph::TRASH, t("relation.delete"))),
                    )
                    .clicked()
                    && let Some(relation) = selected
                {
                    actions.relation_delete = Some(relation);
                    state.forget(relation);
                }
            });
            ui.separator();

            let relations: Vec<_> = data.iter_relations().collect();
            if relations.is_empty() {
                ui.label(RichText::new(t("relation.empty")).size(11.5));
                return;
            }

            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(190.0);
                    egui::ScrollArea::vertical()
                        .id_salt("neo-relation-window-list")
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for relation in &relations {
                                let name = relation_name(data, relation.handle);
                                let label = match name {
                                    Some(name) if !name.is_empty() => {
                                        format!("{}  ({name})", relation.id)
                                    }
                                    _ => format!("{}", relation.id),
                                };
                                let selected = state.relation == Some(relation.id);
                                if ui
                                    .selectable_label(selected, RichText::new(label).size(12.0).monospace())
                                    .clicked()
                                {
                                    state.relation = Some(relation.id);
                                    state.synced = None;
                                    actions.select_objects = Some(vec![(ObjectKind::Relation, relation.id)]);
                                }
                            }
                        });
                });
                ui.separator();
                ui.vertical(|ui| {
                    let Some(relation) = state.relation else {
                        ui.label(RichText::new(t("relation.pick")).size(11.5));
                        return;
                    };
                    if data.relation_handle(relation).is_none() {
                        state.relation = None;
                        return;
                    }
                    if state.synced != Some(relation) {
                        state.load_tags(data, relation);
                    }

                    ui.label(RichText::new(t("relation.tags")).strong().size(12.0));
                    let mut remove: Option<usize> = None;
                    for (index, (key, value)) in state.tags.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(key).desired_width(110.0));
                            ui.add(egui::TextEdit::singleline(value).desired_width(150.0));
                            if ui.small_button(ph::X).clicked() {
                                remove = Some(index);
                            }
                        });
                    }
                    if let Some(index) = remove {
                        state.tags.remove(index);
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .small_button(format!("{} {}", ph::PLUS, t("relation.add_tag")))
                            .clicked()
                        {
                            state.tags.push((String::new(), String::new()));
                        }
                        if ui.button(t("relation.apply_tags")).clicked() {
                            let cleaned: Vec<(String, String)> = state
                                .tags
                                .iter()
                                .filter(|(key, _)| !key.trim().is_empty())
                                .map(|(key, value)| (key.trim().to_owned(), value.clone()))
                                .collect();
                            actions.relation_apply_tags = Some((relation, cleaned));
                            // 应用后从数据重新载入，保证显示的是落库后的结果。
                            state.synced = None;
                        }
                    });

                    ui.separator();
                    ui.label(RichText::new(t("relation.members")).strong().size(12.0));
                    relation_members_editor(ui, actions, data, relation, selection_list, tags_editor);
                    if let Some(view) = data.relation_handle(relation).and_then(|h| data.relation_view(h))
                        && view.members.is_empty()
                    {
                        ui.label(
                            RichText::new(t("relation.no_members"))
                                .size(11.0)
                                .color(Color32::from_rgb(140, 150, 165)),
                        );
                    }
                });
            });
        });
    *open = window_open;
}
