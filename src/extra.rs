use crate::ntfs::{ioctl, le, Entry};
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Write};
use std::path::PathBuf;

const FILE_RECORD: u32 = 0x0009_0068; // FSCTL_GET_NTFS_FILE_RECORD

/// Ham MFT kaydından (boyut, değiştirilme). Boyut ek kayıttaysa None.
pub fn record(f: &File, id: u64, buf: &mut [u8; 4112]) -> Option<(Option<u64>, u64)> {
    let n = ioctl(f, FILE_RECORD, &[id], buf).ok()?;
    let mask = 0xFFFF_FFFF_FFFF;
    if n < 68 || le(buf, 0, 8) & mask != id & mask {
        return None;
    }
    let r = &buf[12..n];
    let (mut at, mut size, mut time, mut list) = (le(r, 20, 2) as usize, None, 0, false);
    while at + 24 <= r.len() {
        let a = &r[at..];
        let (kind, len) = (le(a, 0, 4), le(a, 4, 4) as usize);
        if kind == 0xFFFF_FFFF || len < 24 || len > a.len() {
            break;
        }
        let resident = a[8] == 0;
        let value = le(a, 20, 2) as usize;
        match kind {
            0x10 if resident && value + 16 <= len => time = le(a, value + 8, 8),
            0x20 => list = true,
            0x80 if a[9] == 0 => {
                if resident {
                    size = Some(le(a, 16, 4));
                } else if len >= 56 && le(a, 16, 8) == 0 {
                    size = Some(le(a, 48, 8));
                }
            }
            _ => {}
        }
        at += len;
    }
    if size.is_none() && !list {
        size = Some(0);
    }
    Some((size, time))
}

/// (günlük kimliği, son USN, kayıtlar, adlar)
pub type Saved = (u64, u64, Vec<Entry>, String);

fn cache_path(letter: char) -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    Some(base.join("Mercek").join(format!("{letter}.v3.idx")))
}

pub fn load(letter: char) -> Option<Saved> {
    let file = File::open(cache_path(letter)?).ok()?;
    bincode::deserialize_from(BufReader::new(file)).ok()
}

pub fn save(letter: char, journal: u64, usn: u64, entries: &[Entry], names: &str) -> Option<()> {
    let path = cache_path(letter)?;
    fs::create_dir_all(path.parent()?).ok()?;
    let tmp = path.with_extension("tmp");
    let mut w = BufWriter::new(File::create(&tmp).ok()?);
    bincode::serialize_into(&mut w, &(journal, usn, entries, names)).ok()?;
    w.flush().ok()?;
    drop(w);
    fs::rename(tmp, path).ok() // yarım yazılmış indeks kalmaz
}

#[link(name = "user32")]
extern "system" {
    fn RegisterHotKey(h: *mut c_void, id: i32, mods: u32, vk: u32) -> i32;
    fn GetMessageW(msg: *mut [u64; 6], h: *mut c_void, min: u32, max: u32) -> i32;
    fn FindWindowW(class: *const u16, title: *const u16) -> *mut c_void;
    fn IsWindowVisible(h: *mut c_void) -> i32;
    fn IsIconic(h: *mut c_void) -> i32;
    fn ShowWindow(h: *mut c_void, cmd: i32) -> i32;
    fn SetForegroundWindow(h: *mut c_void) -> i32;
}

pub fn window() -> *mut c_void {
    let title: Vec<u16> = "Mercek\0".encode_utf16().collect();
    unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) }
}

pub fn show_window() {
    let w = window();
    if !w.is_null() {
        unsafe {
            ShowWindow(w, if IsIconic(w) != 0 { 9 } else { 5 });
            SetForegroundWindow(w);
        }
    }
}

pub fn hide_window() {
    let w = window();
    if !w.is_null() {
        unsafe { ShowWindow(w, 0) };
    }
}

/// Minimized or hidden in the tray.
pub fn minimized() -> bool {
    let w = window();
    !w.is_null() && unsafe { IsIconic(w) != 0 || IsWindowVisible(w) == 0 }
}

/// Ctrl+Alt+Boşluk pencereyi öne getirir.
pub fn hotkey() {
    std::thread::spawn(|| unsafe {
        let none = std::ptr::null_mut();
        if RegisterHotKey(none, 1, 0x4003, 0x20) == 0 {
            return;
        }
        let mut msg = [0u64; 6];
        while GetMessageW(&mut msg, none, 0, 0) > 0 {
            show_window();
        }
    });
}
