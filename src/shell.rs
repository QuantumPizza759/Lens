//! Small Win32 shell helpers: icons, CF_HDROP clipboard, Recycle Bin.
use eframe::egui::ColorImage;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

type H = *mut c_void;

#[repr(C)]
struct FileInfo { icon: H, index: i32, attrs: u32, name: [u16; 260], kind: [u16; 80] }
#[repr(C)]
struct IconInfo { is_icon: i32, x: u32, y: u32, mask: H, color: H }
#[repr(C)]
struct BitmapHeader { size: u32, w: i32, h: i32, planes: u16, bits: u16, rest: [u32; 6] }
#[repr(C)]
struct FileOp { hwnd: H, func: u32, from: *const u16, to: *const u16, flags: u16, aborted: i32, maps: H, title: *const u16 }

#[link(name = "shell32")]
extern "system" {
    fn SHGetFileInfoW(path: *const u16, attrs: u32, info: *mut FileInfo, size: u32, flags: u32) -> usize;
    fn SHFileOperationW(op: *mut FileOp) -> i32;
}
#[link(name = "user32")]
extern "system" {
    fn GetIconInfo(icon: H, info: *mut IconInfo) -> i32;
    fn DestroyIcon(icon: H) -> i32;
    fn GetDC(w: H) -> H;
    fn ReleaseDC(w: H, dc: H) -> i32;
    fn GetSystemMetrics(i: i32) -> i32;
    fn OpenClipboard(w: H) -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(format: u32, mem: H) -> H;
    fn CloseClipboard() -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn GetDIBits(dc: H, bmp: H, start: u32, lines: u32, bits: *mut c_void, info: *mut BitmapHeader, usage: u32) -> i32;
    fn DeleteObject(o: H) -> i32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GlobalAlloc(flags: u32, size: usize) -> H;
    fn GlobalLock(mem: H) -> *mut u16;
    fn GlobalUnlock(mem: H) -> i32;
    fn GlobalFree(mem: H) -> H;
}

/// Type icon from the extension alone; the file itself is never opened.
pub fn icon(key: &str, dir: bool) -> Option<ColorImage> {
    let path: Vec<u16> = key.encode_utf16().chain([0]).collect();
    // SAFETY: plain C structs that are valid when zeroed; buffers match the sizes passed.
    unsafe {
        let mut info: FileInfo = std::mem::zeroed();
        let attrs = if dir { 0x10 } else { 0x80 };
        if SHGetFileInfoW(path.as_ptr(), attrs, &mut info, std::mem::size_of::<FileInfo>() as u32, 0x111) == 0 {
            return None;
        }
        let mut parts: IconInfo = std::mem::zeroed();
        let ok = GetIconInfo(info.icon, &mut parts) != 0;
        DestroyIcon(info.icon);
        if !ok {
            return None;
        }
        let n = GetSystemMetrics(49).max(16);
        let mut header = BitmapHeader { size: 40, w: n, h: -n, planes: 1, bits: 32, rest: [0; 6] };
        let mut px = vec![0u8; (n * n * 4) as usize];
        let dc = GetDC(null_mut());
        let lines = GetDIBits(dc, parts.color, 0, n as u32, px.as_mut_ptr().cast(), &mut header, 0);
        ReleaseDC(null_mut(), dc);
        DeleteObject(parts.color);
        DeleteObject(parts.mask);
        let opaque = px.chunks_exact(4).all(|p| p[3] == 0);
        for p in px.chunks_exact_mut(4) {
            p.swap(0, 2);
            if opaque {
                p[3] = 255;
            }
        }
        (lines != 0).then(|| ColorImage::from_rgba_unmultiplied([n as usize; 2], &px))
    }
}

fn list(paths: &[String]) -> Vec<u16> {
    paths.iter().flat_map(|p| p.encode_utf16().chain([0])).chain([0]).collect()
}

/// Puts the files on the clipboard so Explorer can paste them.
pub fn copy_files(owner: H, paths: &[String]) -> bool {
    let mut data = vec![0u16; 10]; // DROPFILES header, 20 bytes
    (data[0], data[8]) = (20, 1);
    data.extend(list(paths));
    unsafe {
        let mem = GlobalAlloc(2, data.len() * 2);
        if mem.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), GlobalLock(mem), data.len());
        GlobalUnlock(mem);
        let ok = OpenClipboard(owner) != 0 && EmptyClipboard() != 0 && !SetClipboardData(15, mem).is_null();
        CloseClipboard();
        if !ok {
            GlobalFree(mem);
        }
        ok
    }
}

/// Recycle Bin; Windows still warns if something would be deleted permanently.
pub fn recycle(owner: H, paths: &[String]) -> bool {
    let from = list(paths);
    let mut op = FileOp { hwnd: owner, func: 3, from: from.as_ptr(), to: null(), flags: 0x4050,
        aborted: 0, maps: null_mut(), title: null() };
    unsafe { SHFileOperationW(&mut op) == 0 && op.aborted == 0 }
}
