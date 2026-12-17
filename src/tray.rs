use crate::extra;
use crate::lang::t;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

static ACTIVE: AtomicBool = AtomicBool::new(false);
static QUIT: AtomicBool = AtomicBool::new(false);

#[link(name = "user32")]
extern "system" {
    fn GetMessageW(msg: *mut [u64; 6], h: *mut c_void, min: u32, max: u32) -> i32;
    fn DispatchMessageW(msg: *const [u64; 6]) -> isize;
    fn PostMessageW(h: *mut c_void, msg: u32, w: usize, l: isize) -> i32;
}

/// True while closing the window should only hide it.
pub fn hides_on_close() -> bool {
    ACTIVE.load(SeqCst) && !QUIT.load(SeqCst)
}

fn quit() {
    QUIT.store(true, SeqCst);
    extra::show_window(); // a hidden window would not process the close
    unsafe { PostMessageW(extra::window(), 0x0010 /* WM_CLOSE */, 0, 0) };
}

pub fn start() {
    std::thread::spawn(|| {
        let menu = Menu::new();
        let open = MenuItem::with_id("open", t("Open"), true, None);
        let exit = MenuItem::with_id("exit", t("Exit"), true, None);
        let _ = menu.append_items(&[&open, &exit]);
        MenuEvent::set_event_handler(Some(|e: MenuEvent| {
            if e.id.0 == "exit" { quit() } else { extra::show_window() }
        }));
        TrayIconEvent::set_event_handler(Some(|e: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                extra::show_window();
            }
        }));
        let Ok(icon) = Icon::from_resource(1, None) else { return };
        let Ok(_tray) = TrayIconBuilder::new().with_icon(icon).with_tooltip("Mercek")
            .with_menu(Box::new(menu)).with_menu_on_left_click(false).build() else { return };
        ACTIVE.store(true, SeqCst);
        let mut msg = [0u64; 6];
        unsafe {
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&msg);
            }
        }
    });
}
