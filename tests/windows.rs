#![cfg(target_os = "windows")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn tmp(name: &str) -> PathBuf {
    common::isolated_host_dirs();
    let d = std::env::temp_dir().join(format!("separately-windows-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn call(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_separately"))
        .args(args)
        .env("SEPARATELY_HOME", home)
        .env("XDG_DATA_HOME", home)
        .output()
        .unwrap()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn reg_query(key: &str, value: Option<&str>) -> Output {
    let mut c = Command::new("reg.exe");
    c.args(["query", key]);
    if let Some(v) = value {
        c.args(["/v", v]);
    }
    c.output().unwrap()
}

#[test]
fn app_user_model_id_key_is_registered_and_removed() {
    let h = tmp("aumid");
    let add = call(&h, &["add", "cursor", "p1"]);
    assert_eq!(code(&add), 0, "{}", stderr(&add));
    let key = registry_key(&app_id(&h, "p1"));
    let name = reg_query(&key, Some("DisplayName"));
    assert!(name.status.success(), "{}", stderr(&name));
    let out = String::from_utf8_lossy(&name.stdout).into_owned();
    assert!(out.contains("Cursor (p1)"), "{out}");
    let icon = reg_query(&key, Some("IconUri"));
    assert!(icon.status.success(), "{}", stderr(&icon));
    let out = String::from_utf8_lossy(&icon.stdout).into_owned();
    assert!(out.contains("icon.ico"), "{out}");

    let rm = call(&h, &["remove", "cursor", "p1", "--purge"]);
    assert_eq!(code(&rm), 0, "{}", stderr(&rm));
    let gone = reg_query(&key, None);
    assert!(!gone.status.success(), "the key is deleted");
}

#[test]
fn purge_sharing_violation_preserves_native_profile_registration() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    let home = tmp("purge-retains-registered-shortcut");
    let added = call(&home, &["add", "cursor", "work"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let dir = home.join("profiles/cursor/work");
    let shortcut = dir.join("cursor-work.lnk");
    let original_link = fs::read(&shortcut).unwrap();
    let data = dir.join("data/account-state");
    fs::write(&data, b"original account state").unwrap();
    let original_catalog = fs::read(home.join("profiles.json")).unwrap();
    let id = app_id(&home, "work");
    let key = registry_key(&id);
    let original_key = reg_query(&key, Some("SeparatelyOwnerV1"));
    assert!(original_key.status.success());

    // A normal Windows handle without FILE_SHARE_DELETE makes moving this
    // disposable directory fail. It does not prevent reading its receipt or
    // removing its shortcut, so an incorrect early cleanup is observable.
    let pin = fs::OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(&dir)
        .unwrap();
    let failed = call(&home, &["remove", "cursor", "work", "--purge"]);
    drop(pin);
    assert_eq!(code(&failed), 31, "{}", stderr(&failed));
    assert!(stderr(&failed).contains("purge quarantine move"));
    assert_eq!(
        fs::read(home.join("profiles.json")).unwrap(),
        original_catalog
    );
    assert_eq!(fs::read(&data).unwrap(), b"original account state");
    assert_eq!(fs::read(&shortcut).unwrap(), original_link);
    assert_eq!(inspect_shortcut(&shortcut).0, id);
    let restored_key = reg_query(&key, Some("SeparatelyOwnerV1"));
    assert!(restored_key.status.success());
    assert_eq!(restored_key.stdout, original_key.stdout);

    let retry = call(&home, &["remove", "cursor", "work", "--purge"]);
    assert_eq!(code(&retry), 0, "{}", stderr(&retry));
    assert!(!dir.exists());
    assert!(!reg_query(&key, None).status.success());
    assert!(separately::load_store(&home).unwrap().is_empty());
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn stamp_windows_exits_cleanly_with_the_profile() {
    let h = tmp("stamp");
    let added = call(&h, &["add", "cursor", "stamp"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let data = h.join("profiles").join("cursor").join("stamp").join("data");
    let token = data.join("token.txt");
    let canary_bin = common::canary_app().to_string_lossy().into_owned();
    let mut run = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args([
            "run",
            "cursor",
            "stamp",
            "--binary-path",
            canary_bin.as_str(),
            "--stamp-windows",
        ])
        .env("SEPARATELY_HOME", &h)
        .env("CANARY_TOKEN", "stamped")
        .env("CANARY_HOLD_MS", "250")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !token.exists() {
        assert!(
            Instant::now() < deadline,
            "the canary never wrote its token"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read_to_string(&token).unwrap().trim(), "stamped");
    let deadline = Instant::now() + Duration::from_secs(2);
    let status = loop {
        if let Some(s) = run.try_wait().unwrap() {
            break s;
        }
        assert!(
            Instant::now() < deadline,
            "the run did not exit after the canary finished"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(0));
    assert_eq!(
        code(&call(&h, &["remove", "cursor", "stamp", "--purge"])),
        0
    );
}

fn app_id(root: &Path, profile: &str) -> String {
    let id = fs::read_to_string(
        root.join("profiles/cursor")
            .join(profile)
            .join("windows-aumid.txt"),
    )
    .unwrap();
    assert!(id.starts_with("Separately.StoreV1.cursor."), "{id}");
    id
}
fn registry_key(id: &str) -> String {
    format!(r"HKCU\Software\Classes\AppUserModelId\{id}")
}

fn inspect_shortcut(path: &Path) -> (String, String, String) {
    use windows::core::{Interface, GUID, HSTRING, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, STGM_READ,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    const FMTID: GUID = GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3);
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let _com = Apartment;
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
        let file: IPersistFile = link.cast().unwrap();
        let path = HSTRING::from(path.to_string_lossy().into_owned());
        file.Load(PCWSTR(path.as_ptr()), STGM_READ).unwrap();
        let mut args = vec![0u16; 32768];
        link.GetArguments(&mut args).unwrap();
        let end = args.iter().position(|ch| *ch == 0).unwrap();
        let store: IPropertyStore = link.cast().unwrap();
        let id = store
            .GetValue(&PROPERTYKEY {
                fmtid: FMTID,
                pid: 5,
            })
            .unwrap()
            .to_string();
        let relaunch = store
            .GetValue(&PROPERTYKEY {
                fmtid: FMTID,
                pid: 2,
            })
            .unwrap()
            .to_string();
        (id, String::from_utf16(&args[..end]).unwrap(), relaunch)
    }
}

#[test]
fn two_temp_stores_have_distinct_owned_keys_and_shortcuts_ignore_the_ambient_store() {
    use std::os::windows::process::CommandExt;
    let lab = tmp("cross-store");
    let a = lab.join("First Store %TEMP% €");
    let b = lab.join("Second Store & user's");
    let recipes = lab.join("recipes");
    let wrong_recipes = lab.join("wrong recipes");
    fs::create_dir(&recipes).unwrap();
    fs::create_dir(&wrong_recipes).unwrap();
    fs::write(
        wrong_recipes.join("invalid.yaml"),
        "this recipe is not valid",
    )
    .unwrap();
    let profile = format!("owned-{}", std::process::id());
    let call = |root: &Path, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_separately"))
            .args(args)
            .env("SEPARATELY_HOME", root)
            .env("SEPARATELY_RECIPES_DIR", &recipes)
            .output()
            .unwrap()
    };
    for store in [&a, &b] {
        let added = call(store, &["add", "cursor", &profile]);
        assert_eq!(code(&added), 0, "{}", stderr(&added));
        fs::write(
            store
                .join("profiles/cursor")
                .join(&profile)
                .join("data/keep.txt"),
            "retained",
        )
        .unwrap();
    }
    let left = app_id(&a, &profile);
    let right = app_id(&b, &profile);
    assert_ne!(left, right);
    for (store, ambient, id) in [(&a, &b, &left), (&b, &a, &right)] {
        assert!(reg_query(&registry_key(id), Some("SeparatelyOwnerV1"))
            .status
            .success());
        let root = store.join("profiles/cursor").join(&profile);
        let path = root.join(format!("cursor-{profile}.lnk"));
        let (shell_id, arguments, relaunch) = inspect_shortcut(&path);
        assert_eq!(&shell_id, id);
        let target = relaunch
            .strip_suffix(&format!(" {arguments}"))
            .unwrap()
            .strip_prefix('"')
            .unwrap()
            .strip_suffix('"')
            .unwrap();
        assert_eq!(
            fs::canonicalize(target).unwrap(),
            fs::canonicalize(env!("CARGO_BIN_EXE_separately")).unwrap()
        );
        let mut launch = Command::new(target);
        let launched = launch
            .raw_arg(&arguments)
            .args(["--dry-run", "--json"])
            .env("SEPARATELY_HOME", ambient)
            .env("SEPARATELY_RECIPES_DIR", &wrong_recipes)
            .output()
            .unwrap();
        assert_eq!(code(&launched), 0, "{}", stderr(&launched));
        let plan = String::from_utf8(launched.stdout).unwrap();
        assert!(
            plan.contains(store.file_name().unwrap().to_str().unwrap()),
            "{plan}"
        );
        assert!(
            !plan.contains(ambient.file_name().unwrap().to_str().unwrap()),
            "{plan}"
        );
    }
    let b_catalog = fs::read(b.join("profiles.json")).unwrap();
    let removed = call(&a, &["remove", "cursor", &profile, "--purge"]);
    assert_eq!(code(&removed), 0, "{}", stderr(&removed));
    assert!(!reg_query(&registry_key(&left), None).status.success());
    assert!(reg_query(&registry_key(&right), Some("DisplayName"))
        .status
        .success());
    assert_eq!(fs::read(b.join("profiles.json")).unwrap(), b_catalog);
    assert_eq!(
        fs::read(
            b.join("profiles/cursor")
                .join(&profile)
                .join("data/keep.txt")
        )
        .unwrap(),
        b"retained"
    );
    let removed = call(&b, &["remove", "cursor", &profile, "--purge"]);
    assert_eq!(code(&removed), 0, "{}", stderr(&removed));
    assert!(!reg_query(&registry_key(&right), None).status.success());
}
