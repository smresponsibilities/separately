use crate::{Failure, Recipe};
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use windows::core::{Interface, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, HANDLE};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE,
    KEY_WOW64_64KEY, REG_OPTION_NON_VOLATILE, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, InitPropVariantFromString, PropVariantClear, PROPERTYKEY, PROPVARIANT,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

const PKEY_APPUSERMODEL_RELAUNCH_COMMAND: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 2,
};
const PKEY_APPUSERMODEL_RELAUNCH_ICON: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 3,
};
const PKEY_APPUSERMODEL_RELAUNCH_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 4,
};
const PKEY_APPUSERMODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
    pid: 5,
};

pub struct JobState {
    handle: isize,
}

impl Drop for JobState {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(HANDLE(self.handle as *mut c_void));
        }
    }
}

pub fn job_new() -> Result<JobState, Failure> {
    unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).map_err(|e| Failure::EnvUnsupported {
            missing: format!("CreateJobObjectW failed: {e}"),
            fix: "check that the process can create job objects".into(),
        })?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .map_err(|e| Failure::EnvUnsupported {
            missing: format!("SetInformationJobObject failed: {e}"),
            fix: "check that the process can configure job objects".into(),
        })?;
        Ok(JobState {
            handle: job.0 as isize,
        })
    }
}

pub fn job_assign(state: &JobState, pid: u32) -> Result<(), Failure> {
    unsafe {
        let process =
            OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid).map_err(|e| {
                Failure::EnvUnsupported {
                    missing: format!("OpenProcess({pid}) failed: {e}"),
                    fix: "check that the launched process is still running".into(),
                }
            })?;
        let job = HANDLE(state.handle as *mut c_void);
        let r = AssignProcessToJobObject(job, process);
        let _ = CloseHandle(process);
        r.map_err(|e| Failure::EnvUnsupported {
            missing: format!("AssignProcessToJobObject failed: {e}"),
            fix: "the process may already belong to another job".into(),
        })
    }
}

pub fn job_wait(state: &JobState) {
    let job = HANDLE(state.handle as *mut c_void);
    loop {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let mut len = 0u32;
        let ok = unsafe {
            QueryInformationJobObject(
                Some(job),
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut c_void,
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                Some(&mut len),
            )
        }
        .is_ok();
        if !ok || info.ActiveProcesses == 0 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

pub fn doctor_checks(lines: &mut Vec<String>) -> bool {
    let mut missing = false;
    match std::env::var("ComSpec") {
        Ok(shell) if Path::new(&shell).is_file() => lines.push(format!("ok   shell: {shell}")),
        Ok(shell) => {
            missing = true;
            lines.push(format!("fail shell: {shell} does not exist"));
        }
        Err(_) => {
            missing = true;
            lines.push(
                "fail shell: ComSpec is not set (hint: cmd.exe is needed for .bat launchers)"
                    .to_string(),
            );
        }
    }
    if let Some(p) = find_on_path("powershell.exe") {
        lines.push(format!("ok   powershell: {}", p.display()));
    } else {
        lines.push("warn powershell: not found on PATH".to_string());
    }
    missing
}

fn reg_open(root: HKEY, path: &str) -> Option<HKEY> {
    let h = HSTRING::from(path);
    let mut key = HKEY::default();
    unsafe {
        RegOpenKeyExW(
            root,
            PCWSTR(h.as_ptr()),
            0,
            KEY_READ | KEY_WOW64_64KEY,
            &mut key,
        )
        .ok()?;
    }
    Some(key)
}

fn reg_string(key: HKEY, value: Option<&str>) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let name = value.map(HSTRING::from);
    let name_ptr = match &name {
        Some(h) => PCWSTR(h.as_ptr()),
        None => PCWSTR::null(),
    };
    let ok = unsafe {
        RegQueryValueExW(
            key,
            name_ptr,
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut size),
        )
    }
    .is_ok();
    if !ok {
        return None;
    }
    let len = (size as usize / 2).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..len]);
    Some(s.trim_end_matches('\0').trim().to_string())
}

fn reg_subkeys(key: HKEY) -> Vec<String> {
    let mut names = vec![];
    let mut index = 0u32;
    loop {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            RegEnumKeyExW(
                key,
                index,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
                None,
                windows::core::PWSTR::null(),
                None,
                None,
            )
        }
        .is_ok();
        if !ok {
            break;
        }
        names.push(String::from_utf16_lossy(&buf[..len as usize]));
        index += 1;
        if index > 4096 {
            break;
        }
    }
    names
}

const UNINSTALL: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
const APP_PATHS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths";

fn strip_icon_suffix(s: &str) -> String {
    let t = s.trim().trim_matches('"');
    match t.rfind(',') {
        Some(i) if t[i + 1..].trim().chars().all(|c| c.is_ascii_digit()) => {
            t[..i].trim_matches('"').to_string()
        }
        _ => t.to_string(),
    }
}

fn expand(path: &str) -> PathBuf {
    let mut s = path.replace('/', "\\");
    while let Some(start) = s.find('%') {
        let Some(end_rel) = s[start + 1..].find('%') else {
            break;
        };
        let end = start + 1 + end_rel;
        let var = s[start + 1..end].to_string();
        let value = std::env::var(&var).unwrap_or_default();
        s = format!("{}{}{}", &s[..start], value, &s[end + 1..]);
    }
    PathBuf::from(s)
}

fn semver4(s: &str) -> Option<(u64, u64, u64, u64)> {
    let core = s.split('-').next().unwrap_or(s);
    let mut it = core.split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let c = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let d = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    Some((a, b, c, d))
}

fn highest_squirrel_app(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<((u64, u64, u64, u64), PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(version) = name.strip_prefix("app-") else {
            continue;
        };
        let Some(ver) = semver4(version) else {
            continue;
        };
        let path = entry.path();
        if path.is_dir() && best.as_ref().map(|(v, _)| *v < ver).unwrap_or(true) {
            best = Some((ver, path));
        }
    }
    best.map(|(_, p)| p)
}

fn msix_install_location(name: &str) -> Option<PathBuf> {
    let safe: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-')
        .collect();
    if safe.trim().is_empty() {
        return None;
    }
    let script =
        format!("(Get-AppxPackage -Name '*{safe}*' | Select-Object -First 1).InstallLocation");
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .ok()?;
    let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if dir.is_empty() {
        None
    } else {
        Some(PathBuf::from(dir))
    }
}

pub fn resolve(recipe: &Recipe) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut checked: Vec<PathBuf> = vec![];
    let exes: Vec<String> = recipe
        .executables
        .get("windows")
        .cloned()
        .unwrap_or_default();
    let mut probe = |candidate: &Path| -> Option<PathBuf> {
        checked.push(candidate.to_path_buf());
        if candidate.is_file() {
            Some(candidate.to_path_buf())
        } else {
            None
        }
    };
    // 1. Registry App Paths, HKCU then HKLM.
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for exe in &exes {
            let subkey = format!("{APP_PATHS}\\{exe}");
            if let Some(key) = reg_open(root, &subkey) {
                let value = reg_string(key, None);
                unsafe {
                    let _ = RegCloseKey(key);
                }
                if let Some(value) = value {
                    if let Some(found) = probe(Path::new(&value)) {
                        return (Some(found), checked);
                    }
                }
            }
        }
    }
    // 2. Registry Uninstall entries whose DisplayName names this app.
    let needle = recipe.name.to_ascii_lowercase();
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let Some(parent) = reg_open(root, UNINSTALL) else {
            continue;
        };
        let subkeys = reg_subkeys(parent);
        for sub in subkeys {
            let Some(key) = reg_open(root, &format!("{UNINSTALL}\\{sub}")) else {
                continue;
            };
            let name = reg_string(key, Some("DisplayName")).unwrap_or_default();
            let mut found = None;
            if name.to_ascii_lowercase().contains(&needle) {
                if let Some(icon) = reg_string(key, Some("DisplayIcon")) {
                    let icon = strip_icon_suffix(&icon);
                    if let Some(hit) = probe(Path::new(&icon)) {
                        found = Some(hit);
                    }
                }
                if found.is_none() {
                    if let Some(loc) = reg_string(key, Some("InstallLocation")) {
                        for exe in &exes {
                            if let Some(hit) = probe(&Path::new(&loc).join(exe)) {
                                found = Some(hit);
                                break;
                            }
                        }
                    }
                }
            }
            unsafe {
                let _ = RegCloseKey(key);
            }
            if let Some(hit) = found {
                unsafe {
                    let _ = RegCloseKey(parent);
                }
                return (Some(hit), checked);
            }
        }
        unsafe {
            let _ = RegCloseKey(parent);
        }
    }
    // 3. Recipe detect and executables paths under %LOCALAPPDATA% / %ProgramFiles%,
    //    including versioned Squirrel app-* directories (highest semver wins).
    for pattern in recipe.detect.get("windows").into_iter().flatten() {
        let base = expand(pattern);
        if let Some(app) = highest_squirrel_app(&base) {
            for exe in &exes {
                if let Some(hit) = probe(&app.join(exe)) {
                    return (Some(hit), checked);
                }
            }
        }
        for exe in &exes {
            if let Some(hit) = probe(&base.join(exe)) {
                return (Some(hit), checked);
            }
        }
    }
    for dir in ["LOCALAPPDATA", "ProgramFiles"] {
        if let Ok(root) = std::env::var(dir) {
            for exe in &exes {
                let direct = PathBuf::from(&root).join(exe);
                if let Some(hit) = probe(&direct) {
                    return (Some(hit), checked);
                }
                if let Some(app) =
                    highest_squirrel_app(&PathBuf::from(&root).join(exe.trim_end_matches(".exe")))
                {
                    if let Some(hit) = probe(&app.join(exe)) {
                        return (Some(hit), checked);
                    }
                }
            }
        }
    }
    // 4. MSIX package InstallLocation.
    if let Some(dir) = msix_install_location(&recipe.name) {
        for exe in &exes {
            if let Some(hit) = probe(&dir.join(exe)) {
                return (Some(hit), checked);
            }
        }
    }
    // 5. PATH.
    if let Some(paths) = std::env::var_os("PATH") {
        for exe in &exes {
            for dir in std::env::split_paths(&paths) {
                if let Some(hit) = probe(&dir.join(exe)) {
                    return (Some(hit), checked);
                }
            }
        }
    }
    (None, checked)
}

pub fn launcher_path(dir: &Path, recipe: &Recipe, profile: &str) -> PathBuf {
    dir.join(format!("{}-{}.lnk", recipe.id, profile))
}

pub fn write_launcher(
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
    icon: &Path,
) -> std::io::Result<PathBuf> {
    let lnk = launcher_path(dir, recipe, profile);
    let target = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("separately.exe"));
    let args = format!("run {} {}", recipe.id, profile);
    let aumid = format!("Separately.{}.{}", recipe.id, profile);
    let display = format!("{} ({})", recipe.name, profile);
    write_lnk(&lnk, &target, &args, icon, &aumid, &display).map_err(std::io::Error::other)?;
    Ok(lnk)
}

unsafe fn set_prop(store: &IPropertyStore, key: &PROPERTYKEY, value: &str) -> Result<(), String> {
    let h = HSTRING::from(value);
    let mut pv = PROPVARIANT::default();
    InitPropVariantFromString(PCWSTR(h.as_ptr()), &mut pv)
        .map_err(|e| format!("InitPropVariantFromString: {e}"))?;
    let r = store
        .SetValue(key, &pv)
        .map_err(|e| format!("SetValue: {e}"));
    let _ = PropVariantClear(&mut pv);
    r
}

pub fn write_lnk(
    lnk: &Path,
    target: &Path,
    args: &str,
    icon: &Path,
    aumid: &str,
    display: &str,
) -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("CoCreateInstance(ShellLink): {e}"))?;
        let t = HSTRING::from(target.to_string_lossy().to_string());
        link.SetPath(PCWSTR(t.as_ptr()))
            .map_err(|e| format!("SetPath: {e}"))?;
        let a = HSTRING::from(args);
        link.SetArguments(PCWSTR(a.as_ptr()))
            .map_err(|e| format!("SetArguments: {e}"))?;
        let i = HSTRING::from(icon.to_string_lossy().to_string());
        link.SetIconLocation(PCWSTR(i.as_ptr()), 0)
            .map_err(|e| format!("SetIconLocation: {e}"))?;
        let store: IPropertyStore = link.cast().map_err(|e| format!("IPropertyStore: {e}"))?;
        set_prop(&store, &PKEY_APPUSERMODEL_ID, aumid)?;
        set_prop(
            &store,
            &PKEY_APPUSERMODEL_RELAUNCH_COMMAND,
            &format!("\"{}\" {}", target.display(), args),
        )?;
        set_prop(&store, &PKEY_APPUSERMODEL_RELAUNCH_NAME, display)?;
        set_prop(
            &store,
            &PKEY_APPUSERMODEL_RELAUNCH_ICON,
            &format!("{},0", icon.display()),
        )?;
        store.Commit().map_err(|e| format!("Commit: {e}"))?;
        let file: IPersistFile = link.cast().map_err(|e| format!("IPersistFile: {e}"))?;
        let l = HSTRING::from(lnk.to_string_lossy().to_string());
        file.Save(PCWSTR(l.as_ptr()), BOOL(1))
            .map_err(|e| format!("Save: {e}"))?;
        CoUninitialize();
        Ok(())
    }
}

pub fn remove_launcher(dir: &Path, recipe: &Recipe, profile: &str) {
    let _ = fs::remove_file(launcher_path(dir, recipe, profile));
    let sub = aumid_key(recipe, profile);
    if let Some(key) = reg_open(HKEY_CURRENT_USER, &sub) {
        unsafe {
            let _ = RegCloseKey(key);
        }
    }
    unsafe {
        let name = HSTRING::from(sub);
        let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(name.as_ptr()));
    }
}

fn aumid_key(recipe: &Recipe, profile: &str) -> String {
    format!(
        "Software\\Classes\\AppUserModelId\\Separately.{}.{}",
        recipe.id, profile
    )
}

/// Registers HKCU\Software\Classes\AppUserModelId\Separately.<app>.<profile>
/// with the profile's display name and badged icon.
pub fn after_commit(dir: &Path, recipe: &Recipe, profile: &str) -> Result<(), Failure> {
    let sub = aumid_key(recipe, profile);
    let icon = dir.join("icon.ico");
    let display = format!("{} ({})", recipe.name, profile);
    unsafe {
        let mut key = HKEY::default();
        let name = HSTRING::from(sub.as_str());
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(name.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
        .map_err(|e| Failure::PartialSetupRolledBack {
            step: "aumid".into(),
            source: e.to_string(),
        })?;
        let mut set = |value: &str, data: &str| -> Result<(), String> {
            let v = HSTRING::from(value);
            let d = HSTRING::from(data);
            let bytes: Vec<u8> = d
                .as_wide()
                .iter()
                .flat_map(|c| c.to_le_bytes())
                .chain([0u8, 0u8])
                .collect();
            RegSetValueExW(
                key,
                PCWSTR(v.as_ptr()),
                0,
                REG_VALUE_TYPE(1),
                Some(&bytes),
            )
            .map_err(|e| format!("SetValue({value}): {e}"))
        };
        let icon_s = icon.to_string_lossy().into_owned();
        let res = set("DisplayName", &display).and_then(|_| set("IconUri", &icon_s));
        let _ = RegCloseKey(key);
        res.map_err(|source| Failure::PartialSetupRolledBack {
            step: "aumid".into(),
            source,
        })
    }
}

pub fn check_supported(_target: &Path) -> Result<(), Failure> {
    Ok(())
}

pub fn preflight() -> Result<(), Failure> {
    Ok(())
}

pub fn bwrap_plan(
    _recipe: &Recipe,
    _data_dir: &Path,
    _home: &Path,
    _exe: &str,
    _args: Vec<String>,
) -> Vec<String> {
    Vec::new()
}
