//! NeoApp::session methods. Same behavior as before the app.rs split.

use anyhow::Result;
use neo_core::{ObjectId, ObjectKind};
use neo_editor::{Editor, FileJournal};
use neo_i18n::{t, tf};
use neo_io::{XmlWriteMode, write_osm_xml_file};
use neo_persist::{SessionSelection, SnapshotStore};
use std::time::Instant;

use super::{
    AUTOSAVE_KEEP, NeoApp, autosave_dir, data_dir, kind_from_name, load_dataset_file, load_initial_data,
};

impl NeoApp {
    /// Read-only state snapshot needed by the panel
    /// Periodically copies the journal into
    /// `out/autosave/` (keeping the most
    /// recent N generations)
    ///
    /// The journal already persists every command; autosave is a
    /// **snapshot copy**, so after disk corruption /
    /// accidental deletion the most recent editing records
    /// can still be recovered (stage
    /// 4: autosave and retention generations)
    pub(super) fn maybe_autosave(&mut self) {
        if self.last_autosave.elapsed().as_secs() < self.settings.autosave_secs.max(10) {
            return;
        }
        self.last_autosave = Instant::now();
        if !self.journal_path.exists() {
            return;
        }
        use std::sync::atomic::Ordering;
        if self.autosave_busy.swap(true, Ordering::AcqRel) {
            return;
        }
        let journal = self.journal_path.clone();
        let dir = autosave_dir();
        let counts = (
            self.editor.data().node_count(),
            self.editor.data().way_count(),
            self.editor.data().relation_count(),
        );
        let busy = self.autosave_busy.clone();
        // Copy/read of the whole journal + the SQLite write go to the background, avoiding IO on the UI thread
        // that would slow down as the journal grows.
        std::thread::spawn(move || {
            if let Err(err) = std::fs::create_dir_all(&dir) {
                // 自动保存目录建不出来 = 这份工作副本不会被备份，必须留痕。
                tracing::warn!(dir = %dir.display(), error = %err, "自动保存目录创建失败，备份不可用");
            }
            let mut entries: Vec<String> = std::fs::read_dir(&dir)
                .map(|iter| {
                    iter.flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .filter(|name| name.starts_with("neo-") && name.ends_with(".jsonl"))
                        .collect()
                })
                .unwrap_or_default();
            entries.sort();
            let next = entries
                .last()
                .and_then(|name| {
                    name.trim_start_matches("neo-")
                        .trim_end_matches(".jsonl")
                        .parse::<u32>()
                        .ok()
                })
                .unwrap_or(0)
                + 1;
            let target = dir.join(format!("neo-{next:04}.jsonl"));
            match std::fs::copy(&journal, &target) {
                Ok(_) => {
                    entries.push(format!("neo-{next:04}.jsonl"));
                    while entries.len() > AUTOSAVE_KEEP {
                        let oldest = entries.remove(0);
                        if let Err(err) = std::fs::remove_file(dir.join(oldest)) {
                            tracing::warn!(error = %err, "旧自动保存删除失败");
                        }
                    }
                    if let Ok(bytes) = std::fs::read(&journal) {
                        let db = dir.join("neo-snapshots.sqlite");
                        match SnapshotStore::open(&db) {
                            Ok(store) => {
                                if let Err(err) = store.record(
                                    &format!("autosave #{next}"),
                                    &bytes,
                                    counts.0,
                                    counts.1,
                                    counts.2,
                                ) {
                                    tracing::warn!(error = %err, "自动保存快照写入失败");
                                }
                                if let Err(err) = store.prune(10) {
                                    tracing::warn!(error = %err, "自动保存快照清理失败");
                                }
                            }
                            Err(err) => {
                                tracing::warn!(db = %db.display(), error = %err, "快照库打开失败，仅保留日志副本");
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        journal = %journal.display(),
                        target = %target.display(),
                        error = %err,
                        "自动保存拷贝失败，本次未备份"
                    );
                }
            }
            busy.store(false, Ordering::Release);
        });
    }

    pub(super) fn selection_items(&self) -> Vec<SessionSelection> {
        let selection = self.editor.selection();
        let mut items = Vec::with_capacity(selection.len());
        for id in selection.nodes() {
            items.push(SessionSelection {
                kind: "node",
                id: id.0,
            });
        }
        for id in selection.ways() {
            items.push(SessionSelection {
                kind: "way",
                id: id.0,
            });
        }
        for id in selection.relations() {
            items.push(SessionSelection {
                kind: "relation",
                id: id.0,
            });
        }
        items
    }

    pub(super) fn restore_selection(&mut self, items: &[SessionSelection]) {
        self.editor.selection_mut().clear();
        for item in items {
            let Some(kind) = kind_from_name(item.kind) else {
                continue;
            };
            let id = ObjectId(item.id);
            let exists = match kind {
                ObjectKind::Node => self.editor.data().node_handle(id).is_some(),
                ObjectKind::Way => self.editor.data().way_handle(id).is_some(),
                ObjectKind::Relation => self.editor.data().relation_handle(id).is_some(),
                ObjectKind::Changeset => false,
            };
            if exists {
                self.editor.selection_mut().insert(kind, id);
            }
        }
    }

    pub(super) fn reopen_journal(&mut self) {
        match FileJournal::open(&self.journal_path) {
            Ok(sink) => self.editor.set_journal_sink(Box::new(sink)),
            Err(err) => self.status = tf("app.error.journal_open", &[("err", &err.to_string())]),
        }
    }

    pub(super) fn recover_from_journal(&mut self) -> Result<()> {
        if !self.journal_path.exists() {
            self.status = t("app.error.journal_missing").into();
            return Ok(());
        }
        if self.editor.history().is_dirty() {
            // Never silently discard the current unsaved edits
            self.status = t("app.error.recover_dirty").into();
            return Ok(());
        }
        let (frames, _bad) = neo_editor::read_journal_report(&self.journal_path)?;
        let (base, label) = match &self.data_path {
            Some(path) if path.exists() => load_dataset_file(path)?,
            _ => load_initial_data()?,
        };
        match Editor::recover_with_report(base, &frames) {
            Ok((editor, report)) => {
                let recovered_path = data_dir().join("neo-recovered.osm");
                if let Err(err) = write_osm_xml_file(editor.data(), &recovered_path, XmlWriteMode::Josm) {
                    self.status = tf("app.error.recover", &[("err", &err.to_string())]);
                    return Ok(());
                }
                self.data_path = Some(recovered_path);
                self.set_editor(editor, format!("{label} (recovered)"));
                self.reopen_journal();
                self.status = tf(
                    "app.status.recovered_report",
                    &[
                        ("frames", &report.frames.to_string()),
                        ("applied", &report.applied.to_string()),
                        ("skipped", &report.skipped.to_string()),
                    ],
                );
            }
            Err(err) => self.status = tf("app.error.recover", &[("err", &err.to_string())]),
        }
        Ok(())
    }
}
