#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod actions;
mod extra;
mod shell;
mod lang;
mod query;
mod ntfs;
mod tray;

use eframe::egui;
use actions::Act;
use lang::t;
use egui_extras::{Column, TableBuilder};
use ntfs::{fold, fold_char, fold_into, Index, Volume};
use std::collections::{HashMap, HashSet};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::os::windows::process::CommandExt;
use std::sync::{atomic::Ordering, Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Serialize, Deserialize, Clone, PartialEq)]
#[serde(default)]
struct Settings {
    dark: bool,
    show_path: bool,
    show_size: bool,
    show_date: bool,
    case: bool,
    match_path: bool,
    regex: bool,
    hidden: bool,
    max: usize,
    drives: String,
    exclude: String,
    lang: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self { dark: false, show_path: true, show_size: true, show_date: true, case: false,
            match_path: false, regex: false, hidden: true, max: 10_000,
            drives: String::new(), exclude: String::new(), lang: String::new() }
    }
}

#[derive(Clone, PartialEq, Default)]
struct Query {
    text: String,
    filter: usize,
    s: Settings,
    sort: u8,
    desc: bool,
}

/// Arayüz indeksi kilitlemesin diye sonuçların kopyası.
#[derive(Clone)]
struct Row {
    name: String,
    folder: String,
    size_kb: u32,
    mtime: u32,
    attrs: u16,
}

type Hits = Arc<Vec<Row>>;
fn search(vols: &[Volume], q: &Query) -> Vec<Row> {
    let Some(groups) = query::compile(&q.text, q.s.case, q.s.regex, q.filter) else { return Vec::new() };
    let excluded: Vec<String> = q.s.exclude.lines().map(|l| fold(l.trim()))
        .filter(|l| !l.is_empty()).collect();
    let match_path = q.s.match_path || (!q.s.regex && q.text.contains('\\'));
    let folded = !q.s.case && !q.s.regex;
    let mut hits: Vec<(u32, u32)> = Vec::new();
    for (vi, v) in vols.iter().enumerate() {
        hits.par_extend((0..v.entries.len() as u32).into_par_iter().map_init(
            || (String::new(), String::new()),
            |(path, low), i| {
                let name = v.name(i);
                let e = &v.entries[i as usize];
                if name.is_empty() || (!q.s.hidden && e.attrs & 6 != 0) {
                    return None;
                }
                let mut target = name;
                if match_path {
                    v.path_into(i, path);
                    target = path.as_str();
                }
                if folded {
                    fold_into(target, low);
                    target = low.as_str();
                }
                if !groups.iter().all(|g| g.iter().any(|(not, term)| *not != term.matches(target, name, e))) {
                    return None;
                }
                if !excluded.is_empty() {
                    v.path_into(i, path);
                    fold_into(path, low);
                    if excluded.iter().any(|x| low.contains(x.as_str())) {
                        return None;
                    }
                }
                Some((vi as u32, i))
            },
        ).filter_map(|hit| hit));
    }

    // Yola göre sıralamada her klasör yolu yalnızca bir kez kurulur.
    let folders: HashMap<(u32, u32), String> = if q.sort == 1 {
        let keys: HashSet<(u32, u32)> = hits.iter()
            .map(|&(v, i)| (v, vols[v as usize].entries[i as usize].parent)).collect();
        keys.into_iter().map(|k| (k, fold(&vols[k.0 as usize].path(k.1)))).collect()
    } else {
        Default::default()
    };
    let order = |a: &(u32, u32), b: &(u32, u32)| {
        let (va, vb) = (&vols[a.0 as usize], &vols[b.0 as usize]);
        let (x, y) = (&va.entries[a.1 as usize], &vb.entries[b.1 as usize]);
        let o = match q.sort {
            1 => folders[&(a.0, x.parent)].cmp(&folders[&(b.0, y.parent)]),
            2 => x.size_kb.cmp(&y.size_kb),
            3 => x.mtime.cmp(&y.mtime),
            _ => va.name(a.1).chars().map(fold_char).cmp(vb.name(b.1).chars().map(fold_char)),
        };
        if q.desc { o.reverse() } else { o }
    };
    if hits.len() > q.s.max {
        hits.select_nth_unstable_by(q.s.max, order);
        hits.truncate(q.s.max);
    }
    hits.par_sort_by(order);
    hits.into_iter().map(|(vi, i)| {
        let v = &vols[vi as usize];
        let e = v.entries[i as usize];
        Row { name: v.name(i).to_string(), folder: v.path(e.parent), size_kb: e.size_kb, mtime: e.mtime, attrs: e.attrs }
    }).collect()
}

struct App {
    index: Arc<Index>,
    q: Query,
    request: Arc<Mutex<Query>>,
    results: Arc<Mutex<Hits>>,
    shown: Hits,
    selected: Option<usize>,
    marked: std::collections::BTreeSet<usize>,
    ops: actions::Ops,
    settings_open: bool,
    tab: usize,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let s: Settings = cc.storage.and_then(|st| eframe::get_value(st, eframe::APP_KEY)).unwrap_or_default();
        let index = Arc::new(Index::default());
        ntfs::start(index.clone(), &s.drives);
        extra::hotkey();
        lang::set(&s.lang);
        tray::start();
        let q = Query { s, ..Default::default() };
        let request = Arc::new(Mutex::new(q.clone()));
        let results: Arc<Mutex<Hits>> = Default::default();
        let (ix, rq, rs, ctx) = (index.clone(), request.clone(), results.clone(), cc.egui_ctx.clone());
        std::thread::spawn(move || {
            let (mut last, mut gen, mut at) = (None, 0, Instant::now());
            let mut wait = Duration::from_secs(2);
            loop {
                let q = rq.lock().unwrap().clone();
                let g = ix.generation.load(Ordering::SeqCst);
                // Sorgu değişince hemen, yalnız disk değişince en çok saniyede bir ara.
                if last.as_ref() != Some(&q) || (g != gen && at.elapsed() > wait && !extra::minimized()) {
                    let t = Instant::now();
                    let hits = {
                        let vols = ix.volumes.read().unwrap();
                        ix.total.store(vols.iter().map(|v| v.count).sum(), Ordering::Relaxed);
                        search(&vols, &q)
                    };
                    *rs.lock().unwrap() = Arc::new(hits);
                    (last, gen, at) = (Some(q), g, Instant::now());
                    // Pahalı aramalar arka planda daha seyrek yinelenir.
                    wait = (t.elapsed() * 20).max(Duration::from_secs(2));
                    ctx.request_repaint();
                }
                std::thread::sleep(Duration::from_millis(60));
            }
        });
        Self { index, q, request, results, shown: Default::default(),
            selected: None, marked: Default::default(), ops: actions::Ops::load(cc.storage), settings_open: false, tab: 0 }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let (s, tab) = (&mut self.q.s, &mut self.tab);
        egui::Window::new(t("Settings")).open(&mut self.settings_open).collapsible(false)
            .default_width(480.0).show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        for (i, name) in [t("View"), t("Search"), t("Index")].into_iter().enumerate() {
                            ui.selectable_value(tab, i, name);
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| match *tab {
                        0 => {
                            let before = s.lang.clone();
                            let current = if s.lang.is_empty() { "English".to_string() } else { s.lang.clone() };
                            egui::ComboBox::from_label(t("Language")).selected_text(current).show_ui(ui, |ui| {
                                ui.selectable_value(&mut s.lang, String::new(), "English");
                                for name in lang::available() {
                                    ui.selectable_value(&mut s.lang, name.clone(), name);
                                }
                            });
                            if s.lang != before {
                                lang::set(&s.lang);
                            }
                            ui.checkbox(&mut s.dark, t("Dark theme"));
                            ui.checkbox(&mut s.show_path, t("Path column"));
                            ui.checkbox(&mut s.show_size, t("Size column"));
                            ui.checkbox(&mut s.show_date, t("Date modified column"));
                        }
                        1 => {
                            ui.checkbox(&mut s.case, t("Match case"));
                            ui.checkbox(&mut s.match_path, t("Match path"));
                            ui.checkbox(&mut s.regex, t("Regular expression (regex)"));
                            ui.checkbox(&mut s.hidden, t("Show hidden and system files"));
                            ui.add(egui::Slider::new(&mut s.max, 100..=100_000).logarithmic(true).text(t("max results")));
                        }
                        _ => {
                            ui.label(t("Drives (e.g. CD, empty: all; applied after restart)"));
                            ui.text_edit_singleline(&mut s.drives);
                            ui.label(t("Excluded path fragments (one per line)"));
                            ui.text_edit_multiline(&mut s.exclude);
                        }
                    });
                });
            });
    }
}

/// Explorer üzerinden açılır; böylece dosyalar yönetici yetkisiyle çalışmaz.
fn explorer(arg: String) {
    let _ = std::process::Command::new("explorer.exe").raw_arg(arg).spawn();
}

fn details(n: &Row) -> (String, String) {
    let size = if n.attrs & 0x10 != 0 { String::new() } else { format!("{} KB", n.size_kb) };
    let date = chrono::DateTime::from_timestamp(n.mtime as i64, 0)
        .filter(|_| n.mtime > 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%d.%m.%Y %H:%M").to_string())
        .unwrap_or_default();
    (size, date)
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.q.s);
        self.ops.save(storage);
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.set_visuals(if self.q.s.dark { egui::Visuals::dark() } else { egui::Visuals::light() });
        let new = self.results.lock().unwrap().clone();
        if !Arc::ptr_eq(&new, &self.ops.last) {
            self.receive(new);
        }

        if ctx.input(|i| i.viewport().close_requested()) && tray::hides_on_close() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            extra::hide_window();
        }

        let moved = self.keys(ctx);

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                if ui.button(t("Settings")).clicked() {
                    self.settings_open = true;
                }
                self.ops.history_menu(ui, &mut self.q.text);
                ui.toggle_value(&mut self.q.s.case, "Aa");
                ui.toggle_value(&mut self.q.s.match_path, t("Path"));
                ui.toggle_value(&mut self.q.s.regex, "Regex");
            });
            ui.horizontal(|ui| {
                for (i, (name, _)) in query::FILTERS.iter().enumerate() {
                    ui.selectable_value(&mut self.q.filter, i, t(name));
                }
            });
            let search_box = ui.add(egui::TextEdit::singleline(&mut self.q.text)
                .hint_text(t("Search files and folders")).desired_width(f32::INFINITY));
            if ctx.input(|i| i.key_pressed(egui::Key::Escape) || (i.modifiers.ctrl && i.key_pressed(egui::Key::F))) {
                search_box.request_focus();
            }
        });

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            let total = self.index.total.load(Ordering::Relaxed);
            ui.label(format!("{} {}, {total} {}  {} {}",
                self.shown.len(), t("results"), t("items indexed"), self.index.error.lock().unwrap(), self.ops.note));
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.style_mut().interaction.selectable_labels = false;
            let s = self.q.s.clone();
            let col = |w: f32| Column::initial(w).clip(true).resizable(true);
            let mut table = TableBuilder::new(ui).striped(true).sense(egui::Sense::click()).column(col(280.0));
            if s.show_path { table = table.column(col(420.0)); }
            if s.show_size { table = table.column(col(90.0)); }
            if s.show_date { table = table.column(col(130.0)); }
            if let Some(i) = self.selected.filter(|_| moved) {
                table = table.scroll_to_row(i, None);
            }
            let (q, shown, selected, marked, ops) = (&mut self.q, &self.shown, &mut self.selected, &mut self.marked, &mut self.ops);
            table.header(20.0, |mut h| {
                let mut sort = |ui: &mut egui::Ui, label: &str, key: u8| {
                    if ui.button(label).clicked() {
                        q.desc = q.sort == key && !q.desc;
                        q.sort = key;
                    }
                };
                h.col(|ui| sort(ui, &t("Name"), 0));
                if s.show_path { h.col(|ui| sort(ui, &t("Path"), 1)); }
                if s.show_size { h.col(|ui| sort(ui, &t("Size"), 2)); }
                if s.show_date { h.col(|ui| sort(ui, &t("Date modified"), 3)); }
            }).body(|body| body.rows(19.0, shown.len(), |mut row| {
                let i = row.index();
                let node = &shown[i];
                let folder = node.folder.clone();
                let (size, date) = details(node);
                row.set_selected(marked.contains(&i));
                row.col(|ui| {
                    ops.icon(ui, &node.name, node.attrs & 0x10 != 0);
                    ui.label(&node.name);
                });
                if s.show_path { row.col(|ui| { ui.label(&folder); }); }
                if s.show_size { row.col(|ui| { ui.label(size); }); }
                if s.show_date { row.col(|ui| { ui.label(date); }); }
                let r = row.response();
                actions::click(&r, i, selected, marked);
                if r.double_clicked() {
                    ops.action = Some(Act::Open);
                }
                r.context_menu(|ui| ops.menu(ui));
            }));
        });

        self.settings_window(ctx);
        self.run_actions(ctx);
        let mut request = self.request.lock().unwrap();
        if *request != self.q {
            *request = self.q.clone();
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([980.0, 640.0])
            .with_icon(egui::IconData::default()), // use the exe icon,
        ..Default::default()
    };
    eframe::run_native("Mercek", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
