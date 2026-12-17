//! Selection, file operations, search history and icons.
use crate::lang::t;
use crate::{explorer, extra, shell, App, Hits, Row};
use eframe::egui;
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Copy)]
pub enum Act { Open, Show, CopyFiles, CopyPath, Rename, Delete }

#[derive(Default)]
pub struct Ops {
    history: Vec<String>,
    opened: HashMap<String, u32>,
    pub last: Hits,
    pub action: Option<Act>,
    delete: Vec<String>,
    rename: Option<(String, String, String)>,
    pub note: String,
    icons: HashMap<String, Option<egui::TextureHandle>>,
}

fn path(r: &Row) -> String {
    format!("{}\\{}", r.folder, r.name)
}

fn rename(folder: &str, old: &str, new: &str) -> Result<(), String> {
    if new.is_empty() || new.contains(['\\', '/', ':']) {
        return Err(t("Invalid name"));
    }
    let to = format!("{folder}\\{new}");
    // std::fs::rename would silently replace an existing file.
    if old.to_lowercase() != new.to_lowercase() && std::path::Path::new(&to).exists() {
        return Err(t("A file with that name already exists"));
    }
    std::fs::rename(format!("{folder}\\{old}"), to).map_err(|e| e.to_string())
}

pub fn click(r: &egui::Response, i: usize, cursor: &mut Option<usize>, marked: &mut BTreeSet<usize>) {
    let m = r.ctx.input(|x| x.modifiers);
    if r.clicked() && m.command {
        if !marked.remove(&i) {
            marked.insert(i);
        }
    } else if r.clicked() && m.shift {
        let a = cursor.unwrap_or(i);
        marked.clear();
        marked.extend(a.min(i)..=a.max(i));
        return;
    } else if r.clicked() || (r.secondary_clicked() && !marked.contains(&i)) {
        marked.clear();
        marked.insert(i);
    } else {
        return;
    }
    *cursor = Some(i);
}

impl Ops {
    pub fn load(storage: Option<&dyn eframe::Storage>) -> Self {
        let (history, opened) = storage.and_then(|s| eframe::get_value(s, "history")).unwrap_or_default();
        Ops { history, opened, ..Default::default() }
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "history", &(&self.history, &self.opened));
    }

    pub fn history_menu(&mut self, ui: &mut egui::Ui, text: &mut String) {
        ui.menu_button(t("History"), |ui| {
            for h in &self.history {
                if ui.button(h).clicked() {
                    *text = h.clone();
                    ui.close_menu();
                }
            }
            if ui.button(t("Clear history")).clicked() {
                self.history.clear();
                self.opened.clear();
                ui.close_menu();
            }
        });
    }

    pub fn icon(&mut self, ui: &mut egui::Ui, name: &str, dir: bool) {
        let key = match name.rsplit_once('.') {
            _ if dir => "folder".to_string(),
            Some((_, x)) => format!(".{}", x.to_lowercase()),
            None => "file".to_string(),
        };
        let texture = self.icons.entry(key.clone()).or_insert_with(|| {
            shell::icon(&key, dir).map(|img| ui.ctx().load_texture(key.clone(), img, Default::default()))
        });
        if let Some(texture) = texture {
            ui.add(egui::Image::new((texture.id(), egui::vec2(16.0, 16.0))));
        }
    }

    pub fn menu(&mut self, ui: &mut egui::Ui) {
        for (label, act) in [("Open", Act::Open), ("Show in folder", Act::Show), ("Copy", Act::CopyFiles),
            ("Copy full path", Act::CopyPath), ("Rename", Act::Rename), ("Delete", Act::Delete)] {
            if ui.button(t(label)).clicked() {
                self.action = Some(act);
                ui.close_menu();
            }
        }
    }
}

impl App {
    /// New results: frequently opened files go first, the selection is kept.
    pub fn receive(&mut self, mut new: Hits) {
        self.ops.last = new.clone();
        if self.q.sort == 0 && !self.q.desc && !self.ops.opened.is_empty() {
            let opened = &self.ops.opened;
            Arc::make_mut(&mut new).sort_by_cached_key(|r| Reverse(opened.get(&path(r)).copied().unwrap_or(0)));
        }
        let keep: HashSet<String> = self.marked.iter().filter_map(|&i| self.shown.get(i)).map(path).collect();
        let cursor = self.selected.and_then(|i| self.shown.get(i)).map(path);
        self.selected = cursor.and_then(|c| new.iter().position(|r| path(r) == c));
        self.marked = if keep.is_empty() {
            BTreeSet::new()
        } else {
            new.iter().enumerate().filter(|(_, r)| keep.contains(&path(r))).map(|(i, _)| i).collect()
        };
        self.shown = new;
    }

    pub fn keys(&mut self, ctx: &egui::Context) -> bool {
        if self.settings_open || !self.ops.delete.is_empty() || self.ops.rename.is_some() || self.shown.is_empty() {
            return false;
        }
        // Delete, F2 and Ctrl+C/A belong to the text box while typing.
        let typing = ctx.memory(|m| m.focused().is_some());
        use egui::Key;
        let (up, down, enter, del, f2, all, copy) = ctx.input(|i| (
            i.key_pressed(Key::ArrowUp), i.key_pressed(Key::ArrowDown), i.key_pressed(Key::Enter),
            i.key_pressed(Key::Delete), i.key_pressed(Key::F2), i.modifiers.command && i.key_pressed(Key::A),
            i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
        ));
        let last = self.shown.len() - 1;
        if up || down {
            let i = self.selected.map_or(0, |i| if down { (i + 1).min(last) } else { i.saturating_sub(1) });
            self.selected = Some(i);
            self.marked = BTreeSet::from([i]);
        }
        if enter {
            self.ops.action = Some(Act::Open);
        }
        if !typing {
            if del { self.ops.action = Some(Act::Delete); }
            if f2 { self.ops.action = Some(Act::Rename); }
            if copy { self.ops.action = Some(Act::CopyFiles); }
            if all { self.marked = (0..=last).collect(); }
        }
        up || down
    }

    pub fn run_actions(&mut self, ctx: &egui::Context) {
        if let Some(act) = self.ops.action.take() {
            let paths: Vec<String> = self.marked.iter().filter_map(|&i| self.shown.get(i)).map(path).collect();
            self.ops.note.clear();
            match act {
                _ if paths.is_empty() => {}
                Act::Open => {
                    for p in paths.iter().take(10) {
                        explorer(format!("\"{p}\""));
                        *self.ops.opened.entry(p.clone()).or_default() += 1;
                    }
                    let q = self.q.text.clone();
                    if !q.is_empty() {
                        self.ops.history.retain(|h| *h != q);
                        self.ops.history.insert(0, q);
                        self.ops.history.truncate(20);
                    }
                }
                Act::Show => explorer(format!("/select,\"{}\"", paths[0])),
                Act::CopyFiles => {
                    if !shell::copy_files(extra::window(), &paths) {
                        self.ops.note = t("Operation failed");
                    }
                }
                Act::CopyPath => ctx.output_mut(|o| o.copied_text = paths.join("\r\n")),
                Act::Rename => {
                    self.ops.rename = self.selected.and_then(|i| self.shown.get(i))
                        .map(|r| (r.folder.clone(), r.name.clone(), r.name.clone()));
                }
                Act::Delete => self.ops.delete = paths,
            }
        }
        self.dialogs(ctx);
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let dialog = |title: String| egui::Window::new(title).collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]);
        if !self.ops.delete.is_empty() {
            let mut answer = None;
            dialog(t("Move to Recycle Bin?")).show(ctx, |ui| {
                for p in self.ops.delete.iter().take(8) {
                    ui.label(p);
                }
                ui.label(format!("{}: {}", t("Items"), self.ops.delete.len()));
                ui.horizontal(|ui| {
                    if ui.button(t("Delete")).clicked() { answer = Some(true); }
                    if ui.button(t("Cancel")).clicked() { answer = Some(false); }
                });
            });
            if let Some(yes) = answer {
                if yes && !shell::recycle(extra::window(), &self.ops.delete) {
                    self.ops.note = t("Operation failed");
                }
                self.ops.delete.clear();
            }
        }
        if let Some((folder, old, mut new)) = self.ops.rename.take() {
            let mut answer = None;
            dialog(t("Rename")).show(ctx, |ui| {
                let edit = ui.text_edit_singleline(&mut new);
                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) { answer = Some(true); }
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() { answer = Some(true); }
                    if ui.button(t("Cancel")).clicked() { answer = Some(false); }
                });
            });
            match answer {
                Some(true) => self.ops.note = rename(&folder, &old, &new).err().unwrap_or_default(),
                Some(false) => {}
                None => self.ops.rename = Some((folder, old, new)),
            }
        }
    }
}
