use crate::tray::{execute_tray_action, tray_menu, TrayAction, TrayMenuItem};
use crate::Failure;
use std::ffi::{c_char, c_void, CString};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[repr(C)]
struct MacMenuBuilder {
    ctx: *mut c_void,
    add_header: unsafe extern "C" fn(*mut c_void, *const c_char),
    add_separator: unsafe extern "C" fn(*mut c_void),
    add_action: unsafe extern "C" fn(*mut c_void, *const c_char, i32, i32),
}

type BuildMenuFn = unsafe extern "C" fn(*mut c_void, MacMenuBuilder);
type ActionFn = unsafe extern "C" fn(*mut c_void, i32) -> i32;

extern "C" {
    fn separately_tray_macos_run(
        title: *const c_char,
        ctx: *mut c_void,
        build: BuildMenuFn,
        action: ActionFn,
    ) -> i32;
}

struct MacTrayState {
    base: PathBuf,
    actions: Mutex<Vec<TrayAction>>,
}

unsafe extern "C" fn build_menu(ctx: *mut c_void, builder: MacMenuBuilder) {
    let state = &*(ctx as *const MacTrayState);
    let menu = match tray_menu(&state.base) {
        Ok(m) => m,
        Err(f) => {
            if let Ok(text) = CString::new(format!("Separately: {f}")) {
                (builder.add_header)(builder.ctx, text.as_ptr());
            }
            return;
        }
    };
    let mut actions = match state.actions.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    actions.clear();
    for item in &menu.items {
        match item {
            TrayMenuItem::Header(label) => {
                if let Ok(text) = CString::new(label.as_str()) {
                    (builder.add_header)(builder.ctx, text.as_ptr());
                }
            }
            TrayMenuItem::Separator => (builder.add_separator)(builder.ctx),
            TrayMenuItem::Action {
                label,
                action,
                enabled,
            } => {
                let index = actions.len() as i32;
                actions.push(action.clone());
                if let Ok(text) = CString::new(label.as_str()) {
                    (builder.add_action)(
                        builder.ctx,
                        text.as_ptr(),
                        if *enabled { 1 } else { 0 },
                        index,
                    );
                }
            }
        }
    }
}

unsafe extern "C" fn run_action(ctx: *mut c_void, index: i32) -> i32 {
    let state = &*(ctx as *const MacTrayState);
    let action = {
        let actions = match state.actions.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if index < 0 || index as usize >= actions.len() {
            return 0;
        }
        actions[index as usize].clone()
    };
    let base = state.base.clone();
    std::thread::spawn(move || {
        let _ = execute_tray_action(&base, &action);
    });
    0
}

pub fn run(base: &Path) -> Result<(), Failure> {
    let state = MacTrayState {
        base: base.to_path_buf(),
        actions: Mutex::new(Vec::new()),
    };
    let status = unsafe {
        separately_tray_macos_run(
            b"Separately\0".as_ptr() as *const c_char,
            &state as *const MacTrayState as *mut c_void,
            build_menu,
            run_action,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(Failure::EnvUnsupported {
            missing: "macOS menu bar status item is unavailable".into(),
            fix: "check that a graphical login session is running".into(),
        })
    }
}
