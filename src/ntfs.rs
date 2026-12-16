use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::{thread, time::Duration};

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

pub struct Node {
    pub parent: u64,
    pub name: Box<str>,
    lower: Option<Box<str>>, // yalnızca addan farklıysa tutulur
    pub attrs: u32,
}

impl Node {
    pub fn lower(&self) -> &str {
        self.lower.as_deref().unwrap_or(&self.name)
    }
}

pub struct Volume {
    pub letter: char,
    pub nodes: HashMap<u64, Node>,
}

impl Volume {
    pub fn path(&self, mut id: u64) -> String {
        let mut parts = Vec::new();
        while let Some(n) = self.nodes.get(&id) {
            parts.push(&*n.name);
            id = n.parent;
            if parts.len() > 256 {
                break;
            }
        }
        let mut p = format!("{}:", self.letter);
        for part in parts.iter().rev() {
            p.push('\\');
            p.push_str(part);
        }
        p
    }
}

#[derive(Default)]
pub struct Index {
    pub volumes: RwLock<Vec<Volume>>,
    pub generation: AtomicU64,
    pub error: Mutex<String>,
}

fn ioctl(f: &File, code: u32, input: &[u64], out: &mut [u8]) -> io::Result<usize> {
    let mut n = 0u32;
    // SAFETY: tamponlar çağrı boyunca geçerli, uzunlukları doğru veriliyor.
    let ok = unsafe {
        DeviceIoControl(f.as_raw_handle() as _, code, input.as_ptr().cast(), (input.len() * 8) as u32,
            out.as_mut_ptr().cast(), out.len() as u32, &mut n, std::ptr::null_mut())
    };
    if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(n as usize) }
}

fn le(b: &[u8], at: usize, len: usize) -> u64 {
    b[at..at + len].iter().rev().fold(0, |v, &x| (v << 8) | x as u64)
}

/// USN_RECORD_V2 dizisini çözer: (kimlik, neden, düğüm)
fn records(buf: &[u8], mut f: impl FnMut(u64, u32, Node)) {
    let mut o = 8;
    while o + 60 <= buf.len() {
        let r = &buf[o..];
        let len = le(r, 0, 4) as usize;
        if len < 60 || len > r.len() {
            break;
        }
        let (size, start) = (le(r, 56, 2) as usize, le(r, 58, 2) as usize);
        if le(r, 4, 2) == 2 && start + size <= len {
            let wide: Vec<u16> = r[start..start + size].chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let name = String::from_utf16_lossy(&wide);
            let low = name.to_lowercase();
            let lower = (low != name).then(|| low.into_boxed_str());
            let node = Node { parent: le(r, 16, 8), name: name.into(), lower, attrs: le(r, 52, 4) as u32 };
            f(le(r, 8, 8), le(r, 40, 4) as u32, node);
        }
        o += len;
    }
}

fn index_and_watch(letter: char, index: &Index) -> io::Result<()> {
    let f = OpenOptions::new().read(true).write(true).open(format!(r"\\.\{letter}:"))?;
    let mut info = [0u8; 56];
    if ioctl(&f, QUERY_JOURNAL, &[], &mut info).is_err() {
        ioctl(&f, CREATE_JOURNAL, &[32 << 20, 4 << 20], &mut [])?;
        ioctl(&f, QUERY_JOURNAL, &[], &mut info)?;
    }
    let journal = le(&info, 0, 8);
    let mut usn = le(&info, 16, 8); // taramadan önce alınır, değişiklik kaçmaz

    let mut buf = vec![0u8; 1 << 16];
    let mut nodes = HashMap::new();
    let mut next = 0u64;
    loop {
        match ioctl(&f, ENUM_USN, &[next, 0, i64::MAX as u64], &mut buf) {
            Ok(n) if n > 8 => {
                next = le(&buf, 0, 8);
                records(&buf[..n], |id, _, node| { nodes.insert(id, node); });
            }
            Ok(_) => break,
            Err(e) if e.raw_os_error() == Some(38) => break, // ERROR_HANDLE_EOF
            Err(e) => return Err(e),
        }
    }
    {
        let mut vols = index.volumes.write().unwrap();
        match vols.iter_mut().find(|v| v.letter == letter) {
            Some(v) => v.nodes = nodes,
            None => vols.push(Volume { letter, nodes }),
        }
    }
    index.generation.fetch_add(1, Ordering::SeqCst);

    loop {
        let n = ioctl(&f, READ_JOURNAL, &[usn, 0xFFFF_FFFF, 0, 0, journal], &mut buf)?;
        usn = le(&buf, 0, 8);
        if n <= 8 {
            thread::sleep(Duration::from_millis(500));
            continue;
        }
        let mut vols = index.volumes.write().unwrap();
        let Some(v) = vols.iter_mut().find(|v| v.letter == letter) else { return Ok(()) };
        records(&buf[..n], |id, reason, node| {
            if reason & 0x200 != 0 {
                v.nodes.remove(&id); // silindi
            } else if reason & 0x3000 != 0x1000 {
                v.nodes.insert(id, node); // eski ad kaydı atlanır
            }
        });
        index.generation.fetch_add(1, Ordering::SeqCst);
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
            if let Err(e) = index_and_watch(letter, &index) {
                *index.error.lock().unwrap() = format!("{letter}: {e}");
            }
            // Günlük taşarsa yeniden tara; hiç açılamayan (NTFS olmayan) sürücüyü bırak.
            if !index.volumes.read().unwrap().iter().any(|v| v.letter == letter) {
                return;
            }
            thread::sleep(Duration::from_secs(2));
        });
    }
}
