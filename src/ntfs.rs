use std::collections::HashSet;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::{thread, time::{Duration, Instant}};
use crate::extra;

#[link(name = "kernel32")]
extern "system" {
    fn DeviceIoControl(h: *mut c_void, code: u32, inp: *const c_void, in_len: u32,
        out: *mut c_void, out_len: u32, ret: *mut u32, ov: *mut c_void) -> i32;
    fn GetLogicalDrives() -> u32;
}

const ENUM_USN: u32 = 0x0009_00B3;
const READ_JOURNAL: u32 = 0x0009_00BB;
const CREATE_JOURNAL: u32 = 0x0009_00E7;
const QUERY_JOURNAL: u32 = 0x0009_00F4;

/// 20 baytlık kayıt; dizideki yeri MFT kayıt numarasıdır.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Default)]
pub struct Entry {
    pub parent: u32,
    off: u32,
    pub size_kb: u32,
    pub mtime: u32, // Unix saniyesi
    len: u16,
    pub attrs: u16,
}

pub struct Volume {
    pub letter: char,
    pub entries: Vec<Entry>,
    pub names: String, // tüm adlar tek tamponda
    pub count: usize,
    dead: usize,
}

impl Volume {
    pub fn new(letter: char, entries: Vec<Entry>, names: String) -> Self {
        let count = entries.iter().filter(|e| e.len > 0).count();
        let live: usize = entries.iter().map(|e| e.len as usize).sum();
        let dead = names.len().saturating_sub(live);
        Volume { letter, entries, names, count, dead }
    }

    pub fn name(&self, i: u32) -> &str {
        self.entries.get(i as usize)
            .and_then(|e| self.names.get(e.off as usize..e.off as usize + e.len as usize))
            .unwrap_or("")
    }

    pub fn path_into(&self, mut i: u32, out: &mut String) {
        let mut parts = [0u32; 128];
        let mut n = 0;
        while n < parts.len() && !self.name(i).is_empty() {
            parts[n] = i;
            n += 1;
            i = self.entries[i as usize].parent;
        }
        out.clear();
        out.push(self.letter);
        out.push(':');
        for &p in parts[..n].iter().rev() {
            out.push('\\');
            out.push_str(self.name(p));
        }
    }

    pub fn path(&self, i: u32) -> String {
        let mut out = String::new();
        self.path_into(i, &mut out);
        out
    }

    fn put(&mut self, i: u32, parent: u32, attrs: u16, name: &str) {
        let at = i as usize;
        if at >= self.entries.len() {
            self.entries.resize(at + 1, Entry::default());
        }
        if self.name(i) != name {
            let e = &mut self.entries[at];
            self.dead += e.len as usize;
            self.count += (e.len == 0) as usize;
            (e.off, e.len) = (self.names.len() as u32, name.len() as u16);
            self.names.push_str(name);
        }
        (self.entries[at].parent, self.entries[at].attrs) = (parent, attrs);
    }

    fn remove(&mut self, i: u32) {
        if let Some(e) = self.entries.get_mut(i as usize).filter(|e| e.len > 0) {
            self.dead += e.len as usize;
            self.count -= 1;
            *e = Entry::default();
        }
    }

    /// Silinen/yeniden adlandırılan adların yeri birikirse geri alınır.
    fn compact(&mut self) {
        if self.dead <= self.names.len() / 4 {
            return;
        }
        let mut names = String::with_capacity(self.names.len() - self.dead);
        for e in self.entries.iter_mut().filter(|e| e.len > 0) {
            let off = names.len() as u32;
            names.push_str(&self.names[e.off as usize..e.off as usize + e.len as usize]);
            e.off = off;
        }
        (self.names, self.dead) = (names, 0);
    }
}

#[derive(Default)]
pub struct Index {
    pub volumes: RwLock<Vec<Volume>>,
    pub generation: AtomicU64,
    pub total: AtomicUsize,
    pub error: Mutex<String>,
}

pub fn ioctl(f: &File, code: u32, input: &[u64], out: &mut [u8]) -> io::Result<usize> {
    let mut n = 0u32;
    // SAFETY: tamponlar çağrı boyunca geçerli, uzunlukları doğru veriliyor.
    let ok = unsafe {
        DeviceIoControl(f.as_raw_handle() as _, code, input.as_ptr().cast(), (input.len() * 8) as u32,
            out.as_mut_ptr().cast(), out.len() as u32, &mut n, std::ptr::null_mut())
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
}

pub fn le(b: &[u8], at: usize, len: usize) -> u64 {
    b[at..at + len].iter().rev().fold(0, |v, &x| (v << 8) | x as u64)
}

pub fn fold_char(c: char) -> char {
    match c {
        'İ' | 'ı' => 'i', 'Ş' | 'ş' => 's', 'Ğ' | 'ğ' => 'g',
        'Ü' | 'ü' => 'u', 'Ö' | 'ö' => 'o', 'Ç' | 'ç' => 'c',
        c if c.is_ascii() => c.to_ascii_lowercase(),
        c => c.to_lowercase().next().unwrap_or(c),
    }
}

/// Bellek ayırmadan (tampon yeniden kullanılır) sadeleştirir.
pub fn fold_into(s: &str, out: &mut String) {
    out.clear();
    if s.is_ascii() {
        out.push_str(s);
        out.make_ascii_lowercase();
    } else {
        out.extend(s.chars().map(fold_char));
    }
}

pub fn fold(s: &str) -> String {
    s.chars().map(fold_char).collect()
}

/// USN_RECORD_V2 dizisi: (kayıt no, üst no, neden, öznitelik, ad)
fn records(buf: &[u8], mut f: impl FnMut(u32, u32, u32, u16, &str)) {
    let mut o = 8;
    let mut name = String::new();
    while o + 60 <= buf.len() {
        let r = &buf[o..];
        let len = le(r, 0, 4) as usize;
        if len < 60 || len > r.len() {
            break;
        }
        let (size, start) = (le(r, 56, 2) as usize, le(r, 58, 2) as usize);
        if le(r, 4, 2) == 2 && start + size <= len {
            let wide = r[start..start + size].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]));
            name.clear();
            name.extend(char::decode_utf16(wide).map(|c| c.unwrap_or('\u{FFFD}')));
            f(le(r, 8, 6) as u32, le(r, 16, 6) as u32, le(r, 40, 4) as u32, le(r, 52, 2) as u16, &name);
        }
        o += len;
    }
}

fn with_volume<T>(index: &Index, letter: char, f: impl FnOnce(&mut Volume) -> T) -> Option<T> {
    index.volumes.write().unwrap().iter_mut().find(|v| v.letter == letter).map(f)
}

fn fill(f: &File, index: &Index, letter: char, ids: &[u32], buf: &mut [u8; 4112]) {
    let found: Vec<_> = ids.iter()
        .filter_map(|&i| extra::record(f, i as u64, buf).map(|m| (i, m))).collect();
    with_volume(index, letter, |v| {
        for (i, (size, time)) in found {
            let size = size.unwrap_or_else(|| std::fs::metadata(v.path(i)).map_or(0, |m| m.len()));
            if let Some(e) = v.entries.get_mut(i as usize).filter(|e| e.len > 0) {
                e.size_kb = size.div_ceil(1024).min(u32::MAX as u64) as u32;
                e.mtime = (time / 10_000_000).saturating_sub(11_644_473_600) as u32;
            }
        }
    });
    index.generation.fetch_add(1, Ordering::SeqCst);
}

fn scan(f: &File, letter: char, buf: &mut [u8]) -> io::Result<Volume> {
    let mut v = Volume::new(letter, Vec::new(), String::new());
    let mut next = 0u64;
    loop {
        match ioctl(f, ENUM_USN, &[next, 0, i64::MAX as u64], buf) {
            Ok(n) if n > 8 => {
                next = le(buf, 0, 8);
                records(&buf[..n], |i, parent, _, attrs, name| v.put(i, parent, attrs, name));
            }
            Ok(_) => break,
            Err(e) if e.raw_os_error() == Some(38) => break, // ERROR_HANDLE_EOF
            Err(e) => return Err(e),
        }
    }
    v.entries.shrink_to_fit();
    v.names.shrink_to_fit();
    Ok(v)
}

fn index_and_watch(letter: char, index: &Index) -> io::Result<()> {
    let f = OpenOptions::new().read(true).write(true).open(format!(r"\\.\{letter}:"))?;
    let mut info = [0u8; 56];
    if ioctl(&f, QUERY_JOURNAL, &[], &mut info).is_err() {
        ioctl(&f, CREATE_JOURNAL, &[32 << 20, 4 << 20], &mut [])?;
        ioctl(&f, QUERY_JOURNAL, &[], &mut info)?;
    }
    let (journal, first, end) = (le(&info, 0, 8), le(&info, 8, 8), le(&info, 16, 8));
    let mut buf = vec![0u8; 1 << 16];
    let mut rec = [0u8; 4112];
    let cached = extra::load(letter).filter(|c| c.0 == journal && c.1 >= first && c.1 <= end);
    let fresh = cached.is_none();
    let (mut usn, volume) = match cached {
        Some((_, usn, entries, names)) => (usn, Volume::new(letter, entries, names)),
        None => (end, scan(&f, letter, &mut buf)?),
    };
    let len = if fresh { volume.entries.len() as u32 } else { 0 };
    {
        let mut vols = index.volumes.write().unwrap();
        match vols.iter_mut().find(|v| v.letter == letter) {
            Some(old) => *old = volume,
            None => vols.push(volume),
        }
    }
    {
        let mut error = index.error.lock().unwrap();
        if error.starts_with(letter) {
            error.clear();
        }
    }
    index.generation.fetch_add(1, Ordering::SeqCst);
    for start in (0..len).step_by(4096) {
        let ids: Vec<u32> = (start..len.min(start + 4096)).collect();
        fill(&f, index, letter, &ids, &mut rec); // boş kayıtlar zaten atlanır
    }

    let mut dirty = true;
    let mut saved: Option<Instant> = None;
    loop {
        if dirty && saved.map_or(true, |t| t.elapsed() > Duration::from_secs(600)) {
            with_volume(index, letter, Volume::compact);
            let vols = index.volumes.read().unwrap();
            if let Some(v) = vols.iter().find(|v| v.letter == letter) {
                let _ = extra::save(letter, journal, usn, &v.entries, &v.names);
            }
            (dirty, saved) = (false, Some(Instant::now()));
        }
        let n = ioctl(&f, READ_JOURNAL, &[usn, 0xFFFF_FFFF, 0, 0, journal], &mut buf)?;
        usn = le(&buf, 0, 8);
        if n > 8 {
            let mut changed = HashSet::new();
            with_volume(index, letter, |v| {
                records(&buf[..n], |i, parent, reason, attrs, name| {
                    if reason & 0x200 != 0 {
                        v.remove(i);
                        changed.remove(&i);
                    } else if reason & 0x3000 != 0x1000 {
                        v.put(i, parent, attrs, name);
                        changed.insert(i);
                    }
                });
            });
            let changed: Vec<u32> = changed.into_iter().collect();
            fill(&f, index, letter, &changed, &mut rec);
            dirty = true;
        }
        if n < buf.len() / 2 {
            thread::sleep(Duration::from_secs(1)); // değişiklikleri toplu işle
        }
    }
}

/// `wanted` boşsa tüm NTFS sürücüleri indekslenir.
pub fn start(index: Arc<Index>, wanted: &str) {
    let mask = unsafe { GetLogicalDrives() };
    let wanted = wanted.to_uppercase();
    for letter in ('A'..='Z').enumerate().filter(|(i, _)| mask & (1 << i) != 0).map(|(_, c)| c) {
        if !wanted.trim().is_empty() && !wanted.contains(letter) {
            continue;
        }
        let index = index.clone();
        thread::spawn(move || loop {
            let known = || index.volumes.read().unwrap().iter().any(|v| v.letter == letter);
            if let Err(e) = index_and_watch(letter, &index) {
                // NTFS olmayan sürücüler için kalıcı hata gösterme.
                if known() || e.raw_os_error() == Some(5) {
                    *index.error.lock().unwrap() = format!("{letter}: {e}");
                }
            }
            // Günlük taşarsa yeniden tara; hiç açılamayan (NTFS olmayan) sürücüyü bırak.
            if !index.volumes.read().unwrap().iter().any(|v| v.letter == letter) {
                return;
            }
            thread::sleep(Duration::from_secs(2));
        });
    }
}
