use crate::Failure;
use std::collections::BTreeSet;
use std::ffi::c_void;
use windows::core::{GUID, HSTRING, PCWSTR, PROPVARIANT, PWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE, HWND, LPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicProcessIdList,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WOW64_64KEY,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, SHGetPropertyStoreForWindow, PROPERTYKEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
};

const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

pub fn preflight() -> Result<(), Failure> {
    Ok(())
}

pub struct ProbeJob {
    handle: isize,
}

impl ProbeJob {
    pub fn new() -> Option<ProbeJob> {
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .ok()?;
            Some(ProbeJob {
                handle: job.0 as isize,
            })
        }
    }

    pub fn assign(&self, pid: u32) -> bool {
        unsafe {
            let Ok(process) = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid) else {
                return false;
            };
            let job = HANDLE(self.handle as *mut c_void);
            let result = AssignProcessToJobObject(job, process).is_ok();
            let _ = CloseHandle(process);
            result
        }
    }

    pub fn pids(&self) -> Vec<u32> {
        const CAP: usize = 256;
        let mut buf = [0usize; 2 + CAP];
        let mut len = 0u32;
        let job = HANDLE(self.handle as *mut c_void);
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicProcessIdList,
                buf.as_mut_ptr() as *mut c_void,
                (std::mem::size_of::<usize>() * buf.len()) as u32,
                Some(&mut len),
            )
        }
        .is_ok();
        if !ok {
            return vec![];
        }
        unsafe {
            let header = buf.as_ptr() as *const JOBOBJECT_BASIC_PROCESS_ID_LIST;
            let count = ((*header).NumberOfProcessIdsInList as usize).min(CAP);
            let offset = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
            let list = (buf.as_ptr() as *const u8).add(offset) as *const usize;
            std::slice::from_raw_parts(list, count)
                .iter()
                .map(|pid| *pid as u32)
                .collect()
        }
    }

    pub fn contains(&self, pid: u32) -> bool {
        self.pids().contains(&pid)
    }

    pub fn terminate(&self) {
        unsafe {
            let job = HANDLE(self.handle as *mut c_void);
            let _ = TerminateJobObject(job, 1);
        }
    }
}

impl Drop for ProbeJob {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(HANDLE(self.handle as *mut c_void));
        }
    }
}

pub fn doctor_probe_env(lines: &mut Vec<String>) -> bool {
    match ProbeJob::new() {
        Some(_) => {
            lines.push("ok   probe job-object: Win32 Job Object ready".into());
            false
        }
        None => {
            lines.push("fail probe job-object: could not create Win32 Job Object".to_string());
            true
        }
    }
}

pub fn registry_subkeys() -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    unsafe {
        let path = HSTRING::from("Software");
        let mut key = HKEY::default();
        let opened = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut key,
        )
        .ok()
        .is_ok();
        if !opened {
            return names;
        }
        let mut index = 0u32;
        loop {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let ok = RegEnumKeyExW(
                key,
                index,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
                None,
                PWSTR::null(),
                None,
                None,
            )
            .is_ok();
            if !ok {
                break;
            }
            names.insert(String::from_utf16_lossy(&buf[..len as usize]));
            index += 1;
            if index > 4096 {
                break;
            }
        }
        let _ = RegCloseKey(key);
    }
    names
}

struct WindowCtx {
    pids: Vec<u32>,
    windows: Vec<isize>,
}

unsafe extern "system" fn collect_pid_windows(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut WindowCtx);
    if IsWindowVisible(hwnd).as_bool() {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if ctx.pids.contains(&pid) {
            ctx.windows.push(hwnd.0 as isize);
        }
    }
    BOOL(1)
}

pub fn find_stampable_window(pids: &[u32]) -> Option<bool> {
    if pids.is_empty() {
        return None;
    }
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let initialized = hr.is_ok();
    let mut ctx = WindowCtx {
        pids: pids.to_vec(),
        windows: vec![],
    };
    unsafe {
        let _ = EnumWindows(
            Some(collect_pid_windows),
            LPARAM(&mut ctx as *mut _ as isize),
        );
    }
    let result = ctx.windows.into_iter().next().map(|raw| {
        let hwnd = HWND(raw as *mut c_void);
        match unsafe { SHGetPropertyStoreForWindow::<HWND, IPropertyStore>(hwnd) } {
            Ok(store) => {
                let pv = PROPVARIANT::from("Separately.Probe.Verification");
                unsafe {
                    store.SetValue(&PKEY_APPUSERMODEL_ID, &pv).is_ok() && store.Commit().is_ok()
                }
            }
            Err(_) => false,
        }
    });
    if initialized {
        unsafe {
            CoUninitialize();
        }
    }
    result
}
