use crate::tray::{execute_tray_action, tray_menu, TrayAction, TrayMenuItem};
use crate::Failure;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    NOTIFY_ICON_DATA_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW, PostMessageW, PostQuitMessage,
    RegisterClassW, SetForegroundWindow, TrackPopupMenu, TranslateMessage, HICON, HMENU,
    IDI_APPLICATION, MENU_ITEM_FLAGS, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TRACK_POPUP_MENU_FLAGS, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE,
    WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};

const TRAY_ICON_ID: u32 = 1;
const TRAY_CALLBACK: u32 = WM_APP + 1;
static TRAY_BASE: OnceLock<PathBuf> = OnceLock::new();

fn unavailable(missing: impl Into<String>, fix: impl Into<String>) -> Failure {
    Failure::EnvUnsupported {
        missing: missing.into(),
        fix: fix.into(),
    }
}

unsafe fn notify_icon_data(hwnd: HWND, icon: HICON) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NOTIFY_ICON_DATA_FLAGS(NIF_MESSAGE.0 | NIF_ICON.0 | NIF_TIP.0),
        uCallbackMessage: TRAY_CALLBACK,
        hIcon: icon,
        ..Default::default()
    };
    for (slot, unit) in nid.szTip.iter_mut().zip("Separately".encode_utf16()) {
        *slot = unit;
    }
    nid
}

fn spawn_action(base: PathBuf, action: TrayAction) {
    std::thread::spawn(move || {
        let _ = execute_tray_action(&base, &action);
    });
}

unsafe fn append_disabled(menu: HMENU, label: &str) {
    let text = HSTRING::from(label);
    let flags = MENU_ITEM_FLAGS(MF_STRING.0 | MF_GRAYED.0);
    let _ = AppendMenuW(menu, flags, 0, PCWSTR(text.as_ptr()));
}

unsafe fn show_menu(hwnd: HWND) {
    let Some(base) = TRAY_BASE.get().cloned() else {
        return;
    };
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let mut actions: Vec<TrayAction> = Vec::new();
    match tray_menu(&base) {
        Ok(tray) => {
            for item in tray.items {
                match item {
                    TrayMenuItem::Header(label) => append_disabled(menu, &label),
                    TrayMenuItem::Separator => {
                        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                    }
                    TrayMenuItem::Action {
                        label,
                        action,
                        enabled,
                    } => {
                        let id = actions.len() + 1;
                        actions.push(action);
                        let text = HSTRING::from(label);
                        let flags = if enabled {
                            MF_STRING
                        } else {
                            MENU_ITEM_FLAGS(MF_STRING.0 | MF_GRAYED.0)
                        };
                        let _ = AppendMenuW(menu, flags, id, PCWSTR(text.as_ptr()));
                    }
                }
            }
        }
        Err(f) => append_disabled(menu, &format!("Separately: {f}")),
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let quit_id = actions.len() + 1;
    let quit = HSTRING::from("Quit Separately");
    let _ = AppendMenuW(menu, MF_STRING, quit_id, PCWSTR(quit.as_ptr()));

    let mut point = POINT::default();
    let _ = GetCursorPos(&mut point);
    let _ = SetForegroundWindow(hwnd);
    let flags = TRACK_POPUP_MENU_FLAGS(TPM_RETURNCMD.0 | TPM_RIGHTBUTTON.0);
    let selected = TrackPopupMenu(menu, flags, point.x, point.y, 0, hwnd, None).0 as usize;
    // Post WM_NULL so the shell releases the foreground lock after the menu closes.
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
    if selected == 0 {
        return;
    }
    if selected == quit_id {
        let _ = DestroyWindow(hwnd);
        return;
    }
    if let Some(action) = actions.get(selected - 1).cloned() {
        spawn_action(base, action);
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == TRAY_CALLBACK {
        let event = lparam.0 as u32;
        if matches!(event, WM_RBUTTONUP | WM_LBUTTONUP | WM_CONTEXTMENU) {
            show_menu(hwnd);
        }
        return LRESULT(0);
    }
    match msg {
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let icon = LoadIconW(HINSTANCE::default(), IDI_APPLICATION).unwrap_or_default();
            let nid = notify_icon_data(hwnd, icon);
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run(base: &Path) -> Result<(), Failure> {
    let _ = TRAY_BASE.set(base.to_path_buf());
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).map_err(|e| {
            unavailable(
                format!("GetModuleHandleW failed: {e}"),
                "check that the tray process can read its own module",
            )
        })?;
        let instance = HINSTANCE::from(module);
        let class_name: Vec<u16> = "SeparatelyTrayWindow\0".encode_utf16().collect();
        let window_title: Vec<u16> = "Separately\0".encode_utf16().collect();
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        if RegisterClassW(&window_class) == 0 {
            return Err(unavailable(
                "could not register the tray window class",
                "check that the desktop session is available",
            ));
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(window_title.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            HWND::default(),
            HMENU::default(),
            instance,
            None,
        )
        .map_err(|e| {
            unavailable(
                format!("CreateWindowExW failed: {e}"),
                "check that the desktop session is available",
            )
        })?;
        let icon = LoadIconW(HINSTANCE::default(), IDI_APPLICATION).map_err(|e| {
            unavailable(
                format!("LoadIconW failed: {e}"),
                "check that Windows shell resources are available",
            )
        })?;
        let nid = notify_icon_data(hwnd, icon);
        if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
            let _ = DestroyWindow(hwnd);
            return Err(unavailable(
                "Shell_NotifyIconW could not add the tray icon",
                "check that the Windows shell (Explorer) is running",
            ));
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}
