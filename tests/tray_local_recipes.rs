mod common;

use separately::{execute_tray_action, profile_dir, tray_menu, TrayAction, TrayMenuItem};
use std::fs;

#[test]
fn tray_uses_the_effective_local_recipe_for_create_and_reopen() {
    // A separate integration test process keeps local recipe overrides from
    // changing any concurrent tests or using the developer's real settings.
    let host = common::isolated_host_dirs();
    let recipes = host.join("recipes");
    let base = host.join("profile-store");
    fs::create_dir(&base).unwrap();
    fs::write(
        recipes.join("pocket-editor.yaml"),
        "schema: 1\nid: pocket-editor\nname: Pocket Editor\nstatus: untested\noauth_mode: none\n\
         detect:\n  linux: [/usr/bin/mktemp]\nexecutables:\n  linux: [/usr/bin/mktemp]\n\
         env:\n  TMPDIR: \"{profile_dir}/session temp\"\n\
         verification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n",
    )
    .unwrap();

    let create = TrayAction::Create {
        app: "pocket-editor".into(),
        profile: "work".into(),
    };
    let enabled = |action: &TrayAction, item: &TrayMenuItem| matches!(item, TrayMenuItem::Action { action: actual, enabled: true, .. } if actual == action);
    assert!(
        tray_menu(&base)
            .unwrap()
            .items
            .iter()
            .any(|item| enabled(&create, item)),
        "valid local recipe should be offered in Quick Create"
    );
    execute_tray_action(&base, &create).unwrap();
    let launch = TrayAction::Launch {
        app: "pocket-editor".into(),
        profile: "work".into(),
    };
    let purge = TrayAction::Purge {
        app: "pocket-editor".into(),
        profile: "work".into(),
    };
    let menu = tray_menu(&base).unwrap();
    assert!(menu.items.iter().any(|item| matches!(
        item, TrayMenuItem::Header(label) if label.starts_with("Pocket Editor / work")
    )));
    assert!(menu.items.iter().any(|item| enabled(&launch, item)));
    assert!(menu.items.iter().any(|item| enabled(&purge, item)));

    #[cfg(target_os = "linux")]
    {
        // The real core tray action reopens the registered test profile twice.
        execute_tray_action(&base, &launch).unwrap();
        execute_tray_action(&base, &launch).unwrap();
        let dir = profile_dir(&base, "pocket-editor", "work").join("data/session temp");
        assert_eq!(fs::read_dir(dir).unwrap().count(), 2);
    }

    let saved = profile_dir(&base, "pocket-editor", "work");
    fs::remove_file(recipes.join("pocket-editor.yaml")).unwrap();
    let unavailable = tray_menu(&base).unwrap();
    assert!(!unavailable.items.iter().any(|item| enabled(&launch, item)));
    assert!(!unavailable.items.iter().any(|item| enabled(&purge, item)));
    assert!(
        saved.is_dir(),
        "removing a recipe must not remove profile state"
    );

    execute_tray_action(
        &base,
        &TrayAction::Create {
            app: "cursor".into(),
            profile: "work".into(),
        },
    )
    .unwrap();
    fs::write(
        recipes.join("cursor.yaml"),
        "schema: 1\nid: cursor\nname: Cursor temporarily unavailable\nstatus: unsupported\noauth_mode: none\n\
         reason: This local install is offline\n\
         verification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n",
    )
    .unwrap();
    let override_menu = tray_menu(&base).unwrap();
    assert!(!override_menu.items.iter().any(|item| matches!(
        item, TrayMenuItem::Action { action: TrayAction::Create { app, .. }, .. } if app == "cursor"
    )));
    assert!(override_menu.items.iter().any(|item| matches!(
        item, TrayMenuItem::Action { action: TrayAction::Launch { app, .. }, enabled: false, .. } if app == "cursor"
    )));
    assert!(override_menu.items.iter().any(|item| matches!(
        item, TrayMenuItem::Action { action: TrayAction::Purge { app, .. }, enabled: true, .. } if app == "cursor"
    )));
}
