use dirsync::paths::is_system_critical;
use std::path::Path;

#[cfg(windows)]
#[test]
fn a_parent_of_a_system_directory_is_critical_too() {
    // Mirroring into C:\Users deletes every profile, C:\Users\Default included.
    assert!(is_system_critical(Path::new(r"C:\Users")));
    assert!(!is_system_critical(Path::new(r"C:\Users\someone\Backup")));
}

#[cfg(not(windows))]
#[test]
fn a_parent_of_a_system_directory_is_critical_too() {
    // A DST of /usr mirror-deletes /usr/bin, which is itself blocked.
    assert!(is_system_critical(Path::new("/usr")));
    assert!(is_system_critical(Path::new("/var")));
    assert!(!is_system_critical(Path::new("/home/someone/backup")));
}

#[cfg(not(windows))]
#[test]
fn canonical_macos_and_usrmerge_forms_are_critical() {
    // canonicalize() turns /etc into /private/etc on macOS, and /lib64 into
    // /usr/lib64 on usrmerge Linux: the guard runs on canonical paths.
    for p in [
        "/private/etc",
        "/private/var/db",
        "/usr/lib64",
        "/System/Library",
    ] {
        assert!(is_system_critical(Path::new(p)), "{p}");
    }
}

// --- The per-user config directory (what `dirs::config_dir` used to give) ---

#[test]
fn xdg_config_home_wins_when_absolute() {
    let xdg = std::env::temp_dir().join("xdg-config");
    let got = dirsync::paths::xdg_config_dir(Some(xdg.clone().into()), Some("/home/u".into()));
    assert_eq!(got, Some(xdg));
}

#[test]
fn a_relative_or_missing_xdg_config_home_falls_back_to_dot_config() {
    // The XDG spec says a relative value is invalid and must be ignored.
    let home = std::path::PathBuf::from("/home/u");
    for xdg in [Some("relative/dir".into()), Some("".into()), None] {
        assert_eq!(
            dirsync::paths::xdg_config_dir(xdg, Some(home.clone())),
            Some(home.join(".config"))
        );
    }
    assert_eq!(dirsync::paths::xdg_config_dir(None, None), None);
}

/// The roaming AppData folder, where the config has always lived on Windows.
#[cfg(windows)]
#[test]
fn the_windows_config_dir_is_roaming_appdata() {
    let got = dirsync::paths::user_config_dir().expect("no config dir");
    if let Some(appdata) = std::env::var_os("APPDATA") {
        assert_eq!(got, std::path::PathBuf::from(appdata));
    }
    assert!(got.is_absolute());
}
