#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod ntfs;

use eframe::egui;
use egui_extras::{Column, TableBuilder};
use ntfs::{Index, Node, Volume};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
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
}

impl Default for Settings {
    fn default() -> Self {
        Self { dark: false, show_path: true, show_size: true, show_date: true, case: false,
            match_path: false, regex: false, hidden: true, max: 10_000,
            drives: String::new(), exclude: String::new() }
    }
}

#[derive(Clone, PartialEq, Default)]
struct Query {
    text: String,
    s: Settings,
    by_path: bool,
    desc: bool,
}

type Hits = Arc<Vec<(usize, u64)>>;

enum Term {
    Sub(String),
    Re(regex::Regex),
}

/// Boşluk = VE, !terim = hariç, * ve ? = joker.
fn compile(q: &Query) -> Option<Vec<(bool, Term)>> {
    let re = |p: &str| regex::RegexBuilder::new(p).case_insensitive(!q.s.case).build().ok().map(Term::Re);
    if q.s.regex && !q.text.is_empty() {
        return Some(vec![(false, re(&q.text)?)]);
    }
    q.text.split_whitespace().map(|t| {
        let (not, t) = match t.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, t),
        };
        let term = if t.contains(['*', '?']) {
            re(&format!("^{}$", regex::escape(t).replace(r"\*", ".*").replace(r"\?", ".")))?
        } else {
            Term::Sub(if q.s.case { t.into() } else { t.to_lowercase() })
        };
        Some((not, term))
    }).collect()
}

fn search(vols: &[Volume], q: &Query) -> Vec<(usize, u64)> {
    let Some(terms) = compile(q) else { return Vec::new() };
    let excluded: Vec<String> = q.s.exclude.lines().map(|l| l.trim().to_lowercase())
        .filter(|l| !l.is_empty()).collect();
    let match_path = q.s.match_path || (!q.s.regex && q.text.contains('\\'));
    let mut hits: Vec<(usize, u64, &Node)> = vols.iter().enumerate().flat_map(|(vi, v)| {
        let (terms, excluded) = (&terms, &excluded);
        v.nodes.par_iter().filter(move |&(&id, n)| {
            if !q.s.hidden && n.attrs & 0x6 != 0 {
                return false;
            }
            let full = if match_path { v.path(id) } else { String::new() };
            let low = if match_path { full.to_lowercase() } else { String::new() };
            let ok = terms.iter().all(|(not, t)| *not != match t {
                Term::Sub(s) => match (match_path, q.s.case) {
                    (true, true) => full.contains(s.as_str()),
                    (true, false) => low.contains(s.as_str()),
                    (false, true) => n.name.contains(s.as_str()),
                    (false, false) => n.lower().contains(s.as_str()),
                },
                Term::Re(r) => r.is_match(if match_path { &full } else { &n.name }),
            });
            ok && (excluded.is_empty() || {
                let p = v.path(id).to_lowercase();
                !excluded.iter().any(|x| p.contains(x.as_str()))
            })
        }).map(move |(&id, n)| (vi, id, n)).collect::<Vec<_>>()
    }).collect();

    let order = |a: &(usize, u64, &Node), b: &(usize, u64, &Node)| {
        let o = if q.by_path {
            (a.0, vols[a.0].path(a.2.parent)).cmp(&(b.0, vols[b.0].path(b.2.parent)))
        } else {
            a.2.lower().cmp(b.2.lower())
        };
        if q.desc { o.reverse() } else { o }
    };
    // Tümünü değil, yalnızca gösterilecek ilk `max` sonucu sırala.
    if hits.len() > q.s.max {
        hits.select_nth_unstable_by(q.s.max, order);
        hits.truncate(q.s.max);
    }
    hits.par_sort_by(order);
    hits.into_iter().map(|h| (h.0, h.1)).collect()
}

struct App {
    index: Arc<Index>,
    q: Query,
    request: Arc<Mutex<Query>>,
    results: Arc<Mutex<Hits>>,
    shown: Hits,
    meta: HashMap<String, (String, String)>,
    selected: Option<usize>,
    settings_open: bool,
    tab: usize,
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let s: Settings = cc.storage.and_then(|st| eframe::get_value(st, eframe::APP_KEY)).unwrap_or_default();
        let index = Arc::new(Index::default());
        ntfs::start(index.clone(), &s.drives);
        let q = Query { s, ..Default::default() };
        let request = Arc::new(Mutex::new(q.clone()));
        let results: Arc<Mutex<Hits>> = Default::default();
        let (ix, rq, rs, ctx) = (index.clone(), request.clone(), results.clone(), cc.egui_ctx.clone());
        std::thread::spawn(move || {
            let (mut last, mut gen, mut at) = (None, 0, Instant::now());
            loop {
                let q = rq.lock().unwrap().clone();
                let g = ix.generation.load(Ordering::SeqCst);
                // Sorgu değişince hemen, yalnız disk değişince en çok saniyede bir ara.
                if last.as_ref() != Some(&q) || (g != gen && at.elapsed() > Duration::from_secs(1)) {
                    let hits = search(&ix.volumes.read().unwrap(), &q);
                    *rs.lock().unwrap() = Arc::new(hits);
                    (last, gen, at) = (Some(q), g, Instant::now());
                    ctx.request_repaint();
                }
                std::thread::sleep(Duration::from_millis(30));
            }
        });
        Self { index, q, request, results, shown: Default::default(), meta: Default::default(),
            selected: None, settings_open: false, tab: 0 }
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        let (s, tab) = (&mut self.q.s, &mut self.tab);
        egui::Window::new("Ayarlar").open(&mut self.settings_open).collapsible(false)
            .default_width(480.0).show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        for (i, name) in ["Görünüm", "Arama", "İndeks"].iter().enumerate() {
                            ui.selectable_value(tab, i, *name);
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| match *tab {
                        0 => {
                            ui.checkbox(&mut s.dark, "Koyu tema");
                            ui.checkbox(&mut s.show_path, "Yol sütunu");
                            ui.checkbox(&mut s.show_size, "Boyut sütunu");
                            ui.checkbox(&mut s.show_date, "Değiştirilme sütunu");
                        }
                        1 => {
                            ui.checkbox(&mut s.case, "Büyük/küçük harf duyarlı");
                            ui.checkbox(&mut s.match_path, "Tam yolda ara");
                            ui.checkbox(&mut s.regex, "Düzenli ifade (regex)");
                            ui.checkbox(&mut s.hidden, "Gizli ve sistem dosyalarını göster");
                            ui.add(egui::Slider::new(&mut s.max, 100..=100_000).logarithmic(true).text("en çok sonuç"));
                        }
                        _ => {
                            ui.label("Sürücüler (örn. CD, boş = tümü; yeniden başlatınca uygulanır)");
                            ui.text_edit_singleline(&mut s.drives);
                            ui.label("Hariç tutulacak yol parçaları (her satıra bir tane)");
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

fn file_meta(path: &str) -> (String, String) {
    let Ok(m) = std::fs::metadata(path) else { return Default::default() };
    let size = if m.is_dir() { String::new() } else { format!("{} KB", m.len().div_ceil(1024)) };
    let date = m.modified().map(|t| chrono::DateTime::<chrono::Local>::from(t)
        .format("%d.%m.%Y %H:%M").to_string()).unwrap_or_default();
    (size, date)
}

impl eframe::App for App {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.q.s);
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.set_visuals(if self.q.s.dark { egui::Visuals::dark() } else { egui::Visuals::light() });
        let new = self.results.lock().unwrap().clone();
        if !Arc::ptr_eq(&new, &self.shown) {
            (self.shown, self.selected) = (new, None);
            self.meta.clear();
        }

        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                if ui.button("Ayarlar").clicked() {
                    self.settings_open = true;
                }
                ui.toggle_value(&mut self.q.s.case, "Aa");
                ui.toggle_value(&mut self.q.s.match_path, "Yol");
                ui.toggle_value(&mut self.q.s.regex, "Regex");
            });
            let search_box = ui.add(egui::TextEdit::singleline(&mut self.q.text)
                .hint_text("Dosya veya klasör ara").desired_width(f32::INFINITY));
            if ctx.input(|i| i.key_pressed(egui::Key::Escape) || (i.modifiers.ctrl && i.key_pressed(egui::Key::F))) {
                search_box.request_focus();
            }
        });

        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            let vols = self.index.volumes.try_read();
            let total = vols.map(|v| v.iter().map(|v| v.nodes.len()).sum::<usize>()).unwrap_or(0);
            ui.label(format!("{} sonuç, {total} öğe indekslendi  {}",
                self.shown.len(), self.index.error.lock().unwrap()));
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            let Ok(vols) = self.index.volumes.try_read() else {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            };
            ui.style_mut().interaction.selectable_labels = false;
            let s = self.q.s.clone();
            let col = |w: f32| Column::initial(w).clip(true).resizable(true);
            let mut table = TableBuilder::new(ui).striped(true).sense(egui::Sense::click()).column(col(280.0));
            if s.show_path { table = table.column(col(420.0)); }
            if s.show_size { table = table.column(col(90.0)); }
            if s.show_date { table = table.column(col(130.0)); }
            let (q, shown, meta, selected) = (&mut self.q, &self.shown, &mut self.meta, &mut self.selected);
            table.header(20.0, |mut h| {
                let mut sort = |ui: &mut egui::Ui, label: &str, path: bool| {
                    if ui.button(label).clicked() {
                        q.desc = q.by_path == path && !q.desc;
                        q.by_path = path;
                    }
                };
                h.col(|ui| sort(ui, "Ad", false));
                if s.show_path { h.col(|ui| sort(ui, "Yol", true)); }
                if s.show_size { h.col(|ui| { ui.strong("Boyut"); }); }
                if s.show_date { h.col(|ui| { ui.strong("Değiştirilme"); }); }
            }).body(|body| body.rows(19.0, shown.len(), |mut row| {
                let i = row.index();
                let (vi, id) = shown[i];
                let Some(node) = vols[vi].nodes.get(&id) else { return };
                let path = vols[vi].path(id);
                let folder = vols[vi].path(node.parent);
                let (size, date) = if s.show_size || s.show_date {
                    meta.entry(path.clone()).or_insert_with(|| file_meta(&path)).clone()
                } else {
                    Default::default()
                };
                row.set_selected(*selected == Some(i));
                let icon = if node.attrs & 0x10 != 0 { "📁" } else { "📄" };
                row.col(|ui| { ui.label(format!("{icon} {}", node.name)); });
                if s.show_path { row.col(|ui| { ui.label(&folder); }); }
                if s.show_size { row.col(|ui| { ui.label(size); }); }
                if s.show_date { row.col(|ui| { ui.label(date); }); }
                let r = row.response();
                if r.clicked() || r.secondary_clicked() { *selected = Some(i); }
                if r.double_clicked() { explorer(format!("\"{path}\"")); }
                r.context_menu(|ui| {
                    if ui.button("Aç").clicked() {
                        explorer(format!("\"{path}\""));
                        ui.close_menu();
                    }
                    if ui.button("Klasörde göster").clicked() {
                        explorer(format!("/select,\"{path}\""));
                        ui.close_menu();
                    }
                    if ui.button("Tam yolu kopyala").clicked() {
                        ui.output_mut(|o| o.copied_text = path.clone());
                        ui.close_menu();
                    }
                });
            }));
        });

        self.settings_window(ctx);
        let mut request = self.request.lock().unwrap();
        if *request != self.q {
            *request = self.q.clone();
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([980.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native("Mercek", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
