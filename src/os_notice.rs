//! Fire-and-forget OS notification. `show` returns immediately and never fails:
//! every error is dropped after a log line (the first one per process at warn).

/// Show a desktop notification; an empty `body` shows the title only. A
/// process about to exit joins the returned thread, or the notice is lost.
pub fn show(title: &str, body: &str) -> Option<std::thread::JoinHandle<()>> {
    let title = title.to_owned();
    let body = body.to_owned();
    let spawned = std::thread::Builder::new()
        .name("os-notice".into())
        .spawn(move || {
            if let Err(err) = platform::show(&title, &body) {
                static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
                if WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    tracing::debug!("os notification failed: {err}");
                } else {
                    tracing::warn!("os notification failed: {err}");
                }
            }
        });
    spawned.inspect_err(|err| tracing::debug!("os notification thread failed: {err}")).ok()
}

/// The app's identity for the toast platform: the Start-menu shortcut and the installer carry it too.
pub const APP_ID: &str = "HyperOx.Desktop";

/// Make sure the Start-menu `HyperOx.lnk` carries the app id, so toasts show the HyperOx name and
/// icon. It runs on its own thread (COM) and never stops startup: a failure is logged once.
#[cfg(windows)]
pub fn ensure_start_menu_shortcut() {
    if shortcut::isolated(std::env::var_os("H0X_ADE_HOME").as_deref()) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let spawned = std::thread::Builder::new().name("start-menu-shortcut".into()).spawn(move || {
        if let Err(err) = shortcut::ensure(&exe) {
            tracing::warn!("start menu shortcut not updated: {err}");
        }
    });
    if let Err(err) = spawned {
        tracing::warn!("start menu shortcut thread failed: {err}");
    }
}

/// The Start-menu shortcut that names this app to the toast platform.
#[cfg(windows)]
mod shortcut {
    use std::io;
    use std::path::{Path, PathBuf};

    use windows::{
        Win32::{
            Storage::{EnhancedStorage::PKEY_AppUserModel_ID, FileSystem::WIN32_FIND_DATAW},
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile,
                STGM_READWRITE, StructuredStorage::PROPVARIANT,
            },
            UI::Shell::{IShellLinkW, PropertiesSystem::IPropertyStore, SLGP_RAWPATH, ShellLink},
        },
        core::{BSTR, HSTRING, Interface},
    };

    use super::APP_ID;

    /// What an existing `HyperOx.lnk` says.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct ShortcutInfo {
        target: PathBuf,
        target_exists: bool,
        app_id: Option<String>,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ShortcutAction {
        /// Right id, and the target is this exe or another one that still exists.
        Keep,
        Create,
        SetId,
        /// The target is gone and is not this exe: point it here (the id is set too).
        Retarget,
    }

    /// A run with its own home (dev, tests) must not touch the person's real Start menu
    /// or the toast's registry key.
    pub fn isolated(home: Option<&std::ffi::OsStr>) -> bool {
        home.is_some_and(|h| !h.is_empty())
    }

    fn shortcut_action(current: Option<&ShortcutInfo>, exe: &Path) -> ShortcutAction {
        let Some(link) = current else { return ShortcutAction::Create };
        if !link.target_exists && !same_path(&link.target, exe) {
            ShortcutAction::Retarget
        } else if link.app_id.as_deref() != Some(APP_ID) {
            ShortcutAction::SetId
        } else {
            ShortcutAction::Keep
        }
    }

    /// Windows paths ignore case, slash direction, a trailing separator and the `\\?\` prefix.
    fn same_path(a: &Path, b: &Path) -> bool {
        fn key(p: &Path) -> String {
            let s = p.to_string_lossy().replace('/', "\\");
            // `\\?\UNC\server\share` is `\\server\share`; any other `\\?\` prefix just goes.
            let s = match s.strip_prefix(r"\\?\UNC\") {
                Some(unc) => format!(r"\\{unc}"),
                None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned(),
            };
            s.trim_end_matches('\\').to_lowercase()
        }
        key(a) == key(b)
    }

    fn com(result: windows::core::Result<()>) -> io::Result<()> {
        result.map_err(io::Error::other)
    }

    fn read(link: &IShellLinkW, store: &IPropertyStore) -> io::Result<ShortcutInfo> {
        let mut buf = vec![0u16; 4096];
        let mut find = WIN32_FIND_DATAW::default();
        com(unsafe { link.GetPath(&mut buf, &mut find, SLGP_RAWPATH.0 as u32) })?;
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let target = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
        let id = unsafe { store.GetValue(&PKEY_AppUserModel_ID) }.map_err(io::Error::other)?;
        let app_id = BSTR::try_from(&id).ok().map(|s| s.to_string()).filter(|s| !s.is_empty());
        Ok(ShortcutInfo { target_exists: target.exists(), target, app_id })
    }

    pub fn ensure(exe: &Path) -> io::Result<()> {
        let appdata = std::env::var_os("APPDATA").ok_or_else(|| io::Error::other("APPDATA is not set"))?;
        let path = Path::new(&appdata).join(r"Microsoft\Windows\Start Menu\Programs\HyperOx.lnk");
        // Never uninitialized: the thread ends right after.
        com(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() })?;
        let result = update(&path, exe);
        unsafe { CoUninitialize() };
        result
    }

    fn update(path: &Path, exe: &Path) -> io::Result<()> {
        let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.map_err(io::Error::other)?;
        let file: IPersistFile = link.cast().map_err(io::Error::other)?;
        let store: IPropertyStore = link.cast().map_err(io::Error::other)?;
        let path_w = HSTRING::from(path.as_os_str());
        let current = if path.exists() {
            com(unsafe { file.Load(&path_w, STGM_READWRITE) })?;
            Some(read(&link, &store)?)
        } else {
            None
        };
        let action = shortcut_action(current.as_ref(), exe);
        if action == ShortcutAction::Keep {
            return Ok(());
        }
        let exe_w = HSTRING::from(exe.as_os_str());
        unsafe {
            if matches!(action, ShortcutAction::Create | ShortcutAction::Retarget) {
                com(link.SetPath(&exe_w))?;
            }
            if action == ShortcutAction::Create {
                let dir = exe.parent().unwrap_or(exe);
                com(link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())))?;
                com(link.SetIconLocation(&exe_w, 0))?;
            }
            com(store.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(APP_ID)))?;
            com(store.Commit())?;
            com(file.Save(&path_w, true))
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::Com::STGM_READ;

        const EXE: &str = "C:\\Users\\Zoë 日本\\AppData\\Local\\Programs\\HyperOx App\\h0x-ade.exe";

        fn info(target: &str, exists: bool, id: Option<&str>) -> ShortcutInfo {
            ShortcutInfo { target: PathBuf::from(target), target_exists: exists, app_id: id.map(str::to_owned) }
        }

        #[test]
        fn an_isolated_home_leaves_the_start_menu_alone() {
            use std::ffi::OsStr;
            assert!(isolated(Some(OsStr::new(r"G:\scratch\n 1"))));
            assert!(!isolated(Some(OsStr::new(""))));
            assert!(!isolated(None));
        }

        #[test]
        fn a_missing_shortcut_is_created() {
            assert_eq!(shortcut_action(None, Path::new(EXE)), ShortcutAction::Create);
        }

        #[test]
        fn the_right_id_on_this_exe_is_left_alone() {
            let exe = Path::new(EXE);
            assert_eq!(shortcut_action(Some(&info(EXE, true, Some(APP_ID))), exe), ShortcutAction::Keep);
            // Path spelling does not matter: case, slashes, a trailing slash, the long-path prefix.
            for spelled in [EXE.to_uppercase(), EXE.replace('\\', "/"), format!("{EXE}\\"), format!(r"\\?\{EXE}")] {
                assert_eq!(shortcut_action(Some(&info(&spelled, false, Some(APP_ID))), exe), ShortcutAction::Keep, "{spelled}");
            }
            // Another exe that still exists is the person's choice.
            assert_eq!(shortcut_action(Some(&info(r"D:\Apps\h0x-ade.exe", true, Some(APP_ID))), exe), ShortcutAction::Keep);
        }

        #[test]
        fn a_wrong_or_missing_id_is_set_and_the_target_kept() {
            let exe = Path::new(EXE);
            for id in [Some("Herdr.Desktop"), Some(""), Some("hyperox.desktop"), None] {
                assert_eq!(shortcut_action(Some(&info(EXE, true, id)), exe), ShortcutAction::SetId, "{id:?}");
                assert_eq!(shortcut_action(Some(&info(r"D:\Apps\h0x-ade.exe", true, id)), exe), ShortcutAction::SetId, "{id:?}");
            }
        }

        #[test]
        fn a_target_that_is_gone_is_pointed_at_this_exe() {
            let exe = Path::new(EXE);
            assert_eq!(shortcut_action(Some(&info(r"D:\Old Apps\h0x-ade.exe", false, Some(APP_ID))), exe), ShortcutAction::Retarget);
            assert_eq!(shortcut_action(Some(&info(r"D:\Old Apps\h0x-ade.exe", false, None)), exe), ShortcutAction::Retarget);
            assert_eq!(shortcut_action(Some(&info("", false, None)), exe), ShortcutAction::Retarget);
        }

        #[test]
        fn this_exe_counts_as_present_even_when_the_check_says_otherwise() {
            let exe = Path::new(EXE);
            assert_eq!(shortcut_action(Some(&info(EXE, false, None)), exe), ShortcutAction::SetId);
        }

        #[test]
        fn a_unc_exe_spelled_with_the_long_path_prefix_is_still_this_exe() {
            let exe = Path::new(r"\\Server\Share\HyperOx App\h0x-ade.exe");
            for spelled in [r"\\server\share\hyperox app\H0X-ADE.EXE\", r"//server/share/HyperOx App/h0x-ade.exe", r"\\?\UNC\Server\Share\HyperOx App\h0x-ade.exe"] {
                assert_eq!(shortcut_action(Some(&info(spelled, false, Some(APP_ID))), exe), ShortcutAction::Keep, "{spelled}");
            }
        }

        #[test]
        fn a_lookalike_path_that_is_gone_is_not_this_exe() {
            let exe = Path::new(EXE);
            let dir = EXE.strip_suffix(r"\h0x-ade.exe").unwrap();
            for gone in [format!("{EXE}.old"), format!(r"{dir}\h0x-ade"), format!(r"{dir}\h0x-ade.ex"), format!(r"{dir} 2\h0x-ade.exe"), format!(r"\\?\{dir}\x\h0x-ade.exe")] {
                assert_eq!(shortcut_action(Some(&info(&gone, false, Some(APP_ID))), exe), ShortcutAction::Retarget, "{gone}");
            }
        }

        /// A fresh folder with a space, an ampersand, a quote and non-ASCII letters in its name, on a COM thread.
        fn scratch(name: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("h0x shortcut & 'Zoë' 日本 {name} {}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            dir
        }

        /// An executable stand-in at `dir/<folder>/h0x-ade.exe`.
        fn fake_exe(dir: &Path, folder: &str) -> PathBuf {
            let exe = dir.join(folder).join("h0x-ade.exe");
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::write(&exe, b"MZ").unwrap();
            exe
        }

        fn write_link(path: &Path, target: &Path, args: &str, id: Option<&str>) {
            let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.unwrap();
            unsafe {
                link.SetPath(&HSTRING::from(target.as_os_str())).unwrap();
                link.SetArguments(&HSTRING::from(args)).unwrap();
                if let Some(id) = id {
                    let store: IPropertyStore = link.cast().unwrap();
                    store.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(id)).unwrap();
                    store.Commit().unwrap();
                }
                link.cast::<IPersistFile>().unwrap().Save(&HSTRING::from(path.as_os_str()), true).unwrap();
            }
        }

        /// The same file on disk: a CI temp folder can come back from the shell in its long (not 8.3) spelling.
        fn same_file(a: &Path, b: &Path) -> bool {
            same_path(&std::fs::canonicalize(a).unwrap(), &std::fs::canonicalize(b).unwrap())
        }

        /// What a saved shortcut says, and its arguments.
        fn read_link(path: &Path) -> (ShortcutInfo, String) {
            let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.unwrap();
            let store: IPropertyStore = link.cast().unwrap();
            unsafe { link.cast::<IPersistFile>().unwrap().Load(&HSTRING::from(path.as_os_str()), STGM_READ) }.unwrap();
            let mut args = vec![0u16; 4096];
            unsafe { link.GetArguments(&mut args) }.unwrap();
            let len = args.iter().position(|&c| c == 0).unwrap_or(args.len());
            (read(&link, &store).unwrap(), String::from_utf16_lossy(&args[..len]))
        }

        #[test]
        fn a_missing_shortcut_is_written_at_this_exe_with_the_app_id_and_other_shortcuts_are_untouched() {
            let dir = scratch("create");
            let exe = fake_exe(&dir, "HyperOx App");
            let other = dir.join("Other.lnk");
            write_link(&other, &exe, "--other", Some("Other.App"));
            let before = std::fs::read(&other).unwrap();
            let link = dir.join("HyperOx.lnk");
            update(&link, &exe).unwrap();
            let (info, args) = read_link(&link);
            assert!(same_file(&info.target, &exe), "{info:?}");
            assert_eq!(info.app_id.as_deref(), Some(APP_ID));
            assert_eq!(args, "");
            assert_eq!(std::fs::read(&other).unwrap(), before);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_wrong_or_missing_id_is_set_and_the_target_and_arguments_are_kept() {
            let dir = scratch("set id");
            let exe = fake_exe(&dir, "HyperOx App");
            let mine = fake_exe(&dir, "D Apps");
            let args = r#"--folder "C:\a & b\<x>" 'y' 日本"#;
            for id in [Some("Herdr.Desktop"), Some("hyperox.desktop"), None] {
                let link = dir.join("HyperOx.lnk");
                write_link(&link, &mine, args, id);
                update(&link, &exe).unwrap();
                let (info, kept) = read_link(&link);
                assert!(same_file(&info.target, &mine), "{id:?}: {info:?}");
                assert_eq!(info.app_id.as_deref(), Some(APP_ID), "{id:?}");
                assert_eq!(kept, args, "{id:?}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_shortcut_to_an_exe_that_is_gone_is_pointed_here_and_keeps_its_arguments() {
            let dir = scratch("retarget");
            let exe = fake_exe(&dir, "HyperOx App");
            let link = dir.join("HyperOx.lnk");
            write_link(&link, &dir.join(r"Old Apps\h0x-ade.exe"), "--x", Some(APP_ID));
            update(&link, &exe).unwrap();
            let (info, args) = read_link(&link);
            assert!(same_file(&info.target, &exe), "{info:?}");
            assert_eq!(info.app_id.as_deref(), Some(APP_ID));
            assert_eq!(args, "--x");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_correct_shortcut_is_not_written_again() {
            let dir = scratch("keep");
            let exe = fake_exe(&dir, "HyperOx App");
            let link = dir.join("HyperOx.lnk");
            update(&link, &exe).unwrap();
            let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
            std::fs::OpenOptions::new().write(true).open(&link).unwrap().set_modified(old).unwrap();
            let bytes = std::fs::read(&link).unwrap();
            update(&link, &exe).unwrap();
            assert_eq!(std::fs::metadata(&link).unwrap().modified().unwrap(), old);
            assert_eq!(std::fs::read(&link).unwrap(), bytes);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_shortcut_that_cannot_be_saved_or_read_is_an_error_and_nothing_is_written() {
            let dir = scratch("fail");
            let exe = fake_exe(&dir, "HyperOx App");
            let nowhere = dir.join(r"no such folder\HyperOx.lnk");
            assert!(update(&nowhere, &exe).is_err());
            assert!(!nowhere.exists());
            let broken = dir.join("HyperOx.lnk");
            std::fs::write(&broken, b"not a shortcut").unwrap();
            assert!(update(&broken, &exe).is_err());
            assert_eq!(std::fs::read(&broken).unwrap(), b"not a shortcut");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn args_for_osascript(title: &str, body: &str) -> Vec<String> {
    vec![
        "-e".into(),
        "display notification (item 2 of argv) with title (item 1 of argv)".into(),
        "--".into(),
        title.into(),
        body.into(),
    ]
}

#[cfg_attr(any(windows, target_os = "macos", not(unix)), allow(dead_code))]
fn args_for_notify_send(title: &str, body: &str) -> Vec<String> {
    let mut args = vec!["--app-name=Hyper-0x ADE".to_owned(), "--".to_owned(), title.to_owned()];
    if !body.is_empty() {
        args.push(body.to_owned());
    }
    args
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};

    use super::APP_ID;
    use windows::{
        Data::Xml::Dom::XmlDocument,
        UI::Notifications::{ToastNotification, ToastNotificationManager},
        Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
        core::HSTRING,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };

    fn winrt<T>(result: windows::core::Result<T>) -> io::Result<T> {
        result.map_err(io::Error::other)
    }

    fn wide_null(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// The toast icon: `h0x-ade.ico` beside the executable when it exists, else the executable.
    fn icon_path(exe: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
        let ico = exe.with_file_name("h0x-ade.ico");
        if exists(&ico) { ico } else { exe.to_path_buf() }
    }

    fn set_reg_string(key: HKEY, name: &str, value: &str) -> io::Result<()> {
        let value = wide_null(value);
        let status = unsafe {
            RegSetValueExW(key, wide_null(name).as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32)
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        Ok(())
    }

    /// Give the toast source a friendly name and icon (`DisplayName`, `IconUri`).
    fn register_display_name() -> io::Result<()> {
        let path = wide_null(&format!(r"Software\Classes\AppUserModelId\{APP_ID}"));
        let mut key: HKEY = null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                null(),
                &mut key,
                null_mut(),
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let written = set_reg_string(key, "DisplayName", "Hyper-0x ADE").and_then(|()| {
            match std::env::current_exe() {
                Ok(exe) => set_reg_string(key, "IconUri", &icon_path(&exe, Path::exists).to_string_lossy()),
                Err(_) => Ok(()),
            }
        });
        unsafe {
            RegCloseKey(key);
        }
        written
    }

    fn notification_xml(title: &str, body: &str) -> io::Result<XmlDocument> {
        let xml = winrt(XmlDocument::new())?;
        winrt(xml.LoadXml(&HSTRING::from(
            r#"<toast><visual><binding template="ToastGeneric"/></visual><audio silent="true"/></toast>"#,
        )))?;
        let binding = winrt(winrt(xml.GetElementsByTagName(&HSTRING::from("binding")))?.Item(0))?;
        let texts = std::iter::once(title).chain((!body.is_empty()).then_some(body));
        for text in texts {
            let element = winrt(xml.CreateElement(&HSTRING::from("text")))?;
            let node = winrt(xml.CreateTextNode(&HSTRING::from(text)))?;
            winrt(element.AppendChild(&node))?;
            winrt(binding.AppendChild(&element))?;
        }
        Ok(xml)
    }

    /// The toast's XML only: no toast is shown and the registry is not touched.
    #[cfg(test)]
    mod tests {
        use super::*;

        fn texts(xml: &XmlDocument) -> Vec<String> {
            let list = xml.GetElementsByTagName(&HSTRING::from("text")).unwrap();
            (0..list.Length().unwrap()).map(|i| list.Item(i).unwrap().InnerText().unwrap().to_string()).collect()
        }

        #[test]
        fn the_logo_uri_is_a_file_uri_with_everything_unsafe_encoded() {
            for (path, uri) in [
                (r"C:\Users\a b\x.png", "file:///C:/Users/a%20b/x.png"),
                (r"\\?\C:\Apps\HyperOx\h0x-ade-notify.png", "file:///C:/Apps/HyperOx/h0x-ade-notify.png"),
                (r"\\server\share\HyperOx App\x.png", "file://server/share/HyperOx%20App/x.png"),
                (r"\\?\UNC\server\share\x.png", "file://server/share/x.png"),
                (r"D:\100% #1 ?\x.png", "file:///D:/100%25%20%231%20%3F/x.png"),
                ("C:\\Zo\u{eb} \u{65e5}\\x.png", "file:///C:/Zo%C3%AB%20%E6%97%A5/x.png"),
            ] {
                assert_eq!(gpui_windows::file_uri(path), uri, "{path}");
            }
        }

        #[test]
        fn the_icon_is_the_ico_beside_the_exe_else_the_exe() {
            let exe = Path::new(r"C:\Users\a b\AppData\Local\Programs\HyperOx App\h0x-ade.exe");
            let ico = Path::new(r"C:\Users\a b\AppData\Local\Programs\HyperOx App\h0x-ade.ico");
            assert_eq!(icon_path(exe, |p| p == ico), ico);
            assert_eq!(icon_path(exe, |_| false), exe);
        }

        #[test]
        fn the_icon_sits_beside_a_unc_non_ascii_or_bare_exe_and_only_that_path_is_checked() {
            for (exe, ico) in [
                (r"\\server\share\HyperOx\h0x-ade.exe", r"\\server\share\HyperOx\h0x-ade.ico"),
                (r"\\?\C:\Programs\HyperOx\h0x-ade.exe", r"\\?\C:\Programs\HyperOx\h0x-ade.ico"),
                ("C:\\Users\\Zo\u{eb} \u{65e5}\u{672c}\\HyperOx\\h0x-ade.exe", "C:\\Users\\Zo\u{eb} \u{65e5}\u{672c}\\HyperOx\\h0x-ade.ico"),
                ("h0x-ade.exe", "h0x-ade.ico"),
                // A renamed executable still looks for the shipped icon's name.
                (r"C:\Programs\HyperOx\HyperOx (1).exe", r"C:\Programs\HyperOx\h0x-ade.ico"),
            ] {
                let (exe, ico) = (Path::new(exe), Path::new(ico));
                let asked = std::cell::RefCell::new(Vec::new());
                let found = icon_path(exe, |p| {
                    asked.borrow_mut().push(p.to_path_buf());
                    true
                });
                assert_eq!(found, ico, "{exe:?}");
                assert_eq!(*asked.borrow(), [ico.to_path_buf()], "{exe:?}: only the icon is looked for");
                assert_eq!(icon_path(exe, |_| false), exe, "{exe:?}");
            }
        }

        #[test]
        fn the_installer_shortcut_names_the_same_app_id_the_process_sets() {
            let iss = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/distribution/windows/h0x-ade.iss")).unwrap();
            let shortcut = iss
                .lines()
                .find(|l| l.starts_with(r#"Name: "{userprograms}\HyperOx";"#))
                .unwrap_or_else(|| panic!("no Start menu shortcut:\n{iss}"));
            assert!(shortcut.contains(r#"Filename: "{app}\h0x-ade.exe""#), "{shortcut}");
            assert!(shortcut.contains(&format!(r#"AppUserModelID: "{APP_ID}";"#)), "{shortcut}");
            assert_eq!(iss.matches("AppUserModelID:").count(), 1, "one shortcut carries it:\n{iss}");
        }

        // One test thread for all WinRT use: the windows crate caches its factories
        // process-wide, and two test threads each joining COM crashed the run.
        #[test]
        fn the_toast_xml_keeps_its_text_literal() {
            winrt(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }).unwrap();
            the_toast_text_is_escaped_and_reads_back_literally();
            an_empty_body_gives_a_title_only_toast();
            hostile_long_or_multiline_names_stay_two_literal_texts();
        }

        // An agent named by its program or by the person, and a space or tab name: whatever they hold,
        // the toast has its one binding, its silent audio, and the title and place as text.
        fn hostile_long_or_multiline_names_stay_two_literal_texts() {
            let long = "\u{65e5}<&>\"'".repeat(2_000);
            for (title, body) in [
                ("\"quoted\" & <b>bold</b> needs you", "it's a \"space\" / <tab> & more"),
                ("line one\nline two\tfinished", "space\n/ tab"),
                ("]]> <![CDATA[x]]> needs you", "<!-- c --> <?pi x?> <!DOCTYPE t>"),
                ("&amp; &lt;b&gt; &#65; finished", "&nbsp; &unknown;"),
                (r#"</text></binding><binding template="ToastGeneric"><text>x"#, r#"<audio silent="false"/>"#),
                (long.as_str(), long.as_str()),
                ("", "only a place"),
            ] {
                let xml = notification_xml(title, body).unwrap_or_else(|e| panic!("{title:?}: {e}"));
                let out = xml.GetXml().unwrap().to_string();
                assert_eq!(texts(&xml), [title, body], "{out}");
                let again = XmlDocument::new().unwrap();
                again.LoadXml(&HSTRING::from(out.as_str())).unwrap_or_else(|e| panic!("{title:?}: {e}\n{out}"));
                assert_eq!(texts(&again), [title, body], "{out}");
                assert_eq!(again.GetElementsByTagName(&HSTRING::from("binding")).unwrap().Length().unwrap(), 1, "{out}");
                let audio = again.GetElementsByTagName(&HSTRING::from("audio")).unwrap();
                assert_eq!(audio.Length().unwrap(), 1, "{out}");
                assert!(out.contains(r#"<audio silent="true"/>"#) || out.contains(r#"<audio silent="true" />"#), "{out}");
                assert_eq!(again.GetElementsByTagName(&HSTRING::from("toast")).unwrap().Length().unwrap(), 1, "{out}");
            }
        }

        fn the_toast_text_is_escaped_and_reads_back_literally() {
            let title = "Hyper-0x ADE has been launched";
            let body = r#"D:\a <b> & "c" 'd' </text><text>x</text>"#;
            let xml = notification_xml(title, body).unwrap();
            let out = xml.GetXml().unwrap().to_string();
            // Markup in the folder stays text: escaped, never an element of its own.
            assert!(out.contains("&lt;b"), "{out}");
            assert!(out.contains("&amp;"), "{out}");
            assert!(!out.contains("<b>"), "{out}");
            assert!(!out.contains("<text>x</text>"), "{out}");
            assert!(out.contains(r#"<binding template="ToastGeneric">"#), "{out}");
            assert!(out.contains(r#"<audio silent="true"/>"#) || out.contains(r#"<audio silent="true" />"#), "{out}");
            assert_eq!(texts(&xml), [title, body]);
            // Parsed again, as the toast platform does, it is the same text.
            let again = XmlDocument::new().unwrap();
            again.LoadXml(&HSTRING::from(out.as_str())).unwrap();
            assert_eq!(texts(&again), [title, body]);
        }

        fn an_empty_body_gives_a_title_only_toast() {
            assert_eq!(texts(&notification_xml("Hyper-0x ADE has been launched", "").unwrap()), ["Hyper-0x ADE has been launched"]);
            // A unicode or UNC folder is kept as it is.
            let body = "\\\\server\\share\\caf\u{e9} \u{65e5}\u{672c}";
            assert_eq!(texts(&notification_xml("t", body).unwrap()), ["t", body]);
        }
    }

    pub fn show(title: &str, body: &str) -> io::Result<()> {
        // Never uninitialized: the windows crate caches activation factories across calls.
        winrt(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() })?;
        // The window's own notifications still create the key, with no path in it.
        if !super::shortcut::isolated(std::env::var_os("H0X_ADE_HOME").as_deref()) {
            register_display_name()?;
        }
        let xml = notification_xml(title, body)?;
        let notification = winrt(ToastNotification::CreateToastNotification(&xml))?;
        let notifier = winrt(ToastNotificationManager::CreateToastNotifierWithId(
            &HSTRING::from(APP_ID),
        ))?;
        winrt(notifier.Show(&notification))
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::io;
    use std::process::{Command, Stdio};

    pub fn show(title: &str, body: &str) -> io::Result<()> {
        Command::new("/usr/bin/osascript")
            .args(super::args_for_osascript(title, body))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|_| ())
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::io;
    use std::process::{Command, Stdio};

    pub fn show(title: &str, body: &str) -> io::Result<()> {
        match Command::new("notify-send")
            .args(super::args_for_notify_send(title, body))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other.map(|_| ()),
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    pub fn show(_title: &str, _body: &str) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{args_for_notify_send, args_for_osascript};

    const ODD: &str = "/tmp/it's \"quoted\" & <x> $(rm -rf ~) `id` \u{65e5}";

    /// Showing a toast or writing the key would touch the person's desktop, so the guard is read
    /// here; `an_isolated_home_leaves_the_start_menu_alone` checks what counts as set.
    #[test]
    fn a_toast_from_an_isolated_home_does_not_write_the_registry_key() {
        let source = include_str!("os_notice.rs").split_whitespace().collect::<Vec<_>>().join(" ");
        let windows = &source[..source.find("#[cfg(target_os = \"macos\")] mod platform {").unwrap()];
        assert!(windows.contains("if !super::shortcut::isolated(std::env::var_os(\"H0X_ADE_HOME\").as_deref()) { register_display_name()?; }"));
        assert_eq!(windows.matches("register_display_name()").count(), 2, "its definition and the guarded call only");
    }

    #[test]
    fn osascript_gets_the_title_and_body_as_arguments_never_in_its_script() {
        let args = args_for_osascript("Hyper-0x ADE has been launched", ODD);
        assert_eq!(args.len(), 5);
        assert_eq!(args[0], "-e");
        assert_eq!(args[1], "display notification (item 2 of argv) with title (item 1 of argv)");
        assert_eq!(args[2], "--");
        assert_eq!(args[3], "Hyper-0x ADE has been launched");
        assert_eq!(args[4], ODD);
        assert!(!args[1].contains("Hyper-0x") && !args[1].contains(ODD));
        // An empty body is still `item 2`, so the script never fails on a missing item.
        let args = args_for_osascript("t", "");
        assert_eq!(args.len(), 5);
        assert_eq!(args[4], "");
        // A title that looks like AppleScript stays a value.
        let args = args_for_osascript("\" & (do shell script \"id\") & \"", "b");
        assert_eq!(args[1], "display notification (item 2 of argv) with title (item 1 of argv)");
        assert_eq!(args[3], "\" & (do shell script \"id\") & \"");
        // osascript reads options up to `--`, so a title like `-x` stays a value.
        assert_eq!(
            args_for_osascript("-x", "-l"),
            ["-e", "display notification (item 2 of argv) with title (item 1 of argv)", "--", "-x", "-l"]
        );
    }

    #[test]
    fn notify_send_names_the_app_and_leaves_out_an_empty_body() {
        assert_eq!(args_for_notify_send("Hyper-0x ADE has been launched", ""), ["--app-name=Hyper-0x ADE", "--", "Hyper-0x ADE has been launched"]);
        assert_eq!(args_for_notify_send("Hyper-0x ADE has been launched", ODD), ["--app-name=Hyper-0x ADE", "--", "Hyper-0x ADE has been launched", ODD]);
        // A body that looks like an option is still the body, after the title.
        let args = args_for_notify_send("t", "--urgency=critical");
        assert_eq!(args, ["--app-name=Hyper-0x ADE", "--", "t", "--urgency=critical"]);
    }

    // notify-send parses options anywhere on its line (GLib), so an agent, space or tab name
    // that starts with `-` reaches it as an option unless `--` ends the options first.
    #[test]
    fn notify_send_ends_its_options_before_a_title_or_body_that_starts_with_a_dash() {
        for (title, body) in [("--help needs you", ""), ("-u critical", "--expire-time=1"), ("t", "-h")] {
            let args = args_for_notify_send(title, body);
            let end = args.iter().position(|a| a == "--").unwrap_or_else(|| panic!("no `--` in {args:?}"));
            let at = args.iter().position(|a| a == title).unwrap();
            assert!(end < at, "{args:?}");
            assert!(args[..end].iter().all(|a| a.starts_with("--app-name=")), "only our own options come first: {args:?}");
        }
    }

    // The toast icon is h0x-ade.ico beside h0x-ade.exe: the installer and the Windows tarball both ship it.
    #[test]
    fn the_windows_installer_and_tarball_ship_the_ico_beside_the_exe() {
        let root = env!("CARGO_MANIFEST_DIR");
        let ico = std::fs::read(format!("{root}/assets/icons/h0x-ade.ico")).unwrap();
        assert!(ico.len() > 6 && ico[..4] == [0, 0, 1, 0], "an .ico file (reserved 0, type 1)");
        let iss = std::fs::read_to_string(format!("{root}/distribution/windows/h0x-ade.iss")).unwrap();
        let shipped: Vec<&str> = iss.lines().filter(|l| l.starts_with("Source:") && l.contains("h0x-ade.ico")).collect();
        assert_eq!(shipped, [r#"Source: "{#SourceDir}\h0x-ade.ico"; DestDir: "{app}"; Flags: ignoreversion"#], "{iss}");
        let exe = iss.lines().find(|l| l.starts_with(r#"Source: "{#SourceDir}\h0x-ade.exe";"#)).unwrap();
        assert!(exe.contains(r#"DestDir: "{app}";"#), "the .ico lands where the exe does: {exe}");
        let package = std::fs::read_to_string(format!("{root}/scripts/package")).unwrap();
        let windows = package
            .lines()
            .find(|l| l.contains("if [[ $os == windows ]]; then cp \"$bin/h0x-ade.exe\""))
            .unwrap_or_else(|| panic!("no Windows copy line:\n{package}"));
        let (copy, linux) = windows.split_once("; else ").unwrap();
        assert!(copy.contains("assets/icons/h0x-ade.ico") && copy.contains("\"$dir/\""), "{windows}");
        assert!(!linux.contains(".ico"), "only the Windows tarball carries it: {windows}");
    }

    // The toast logo is h0x-ade-notify.png beside the exe, in the installer and the Windows tarball.
    #[test]
    fn the_windows_installer_and_tarball_ship_the_toast_logo_beside_the_exe() {
        let root = env!("CARGO_MANIFEST_DIR");
        let png = std::fs::read(format!("{root}/assets/icons/h0x-ade-notify.png")).unwrap();
        assert_eq!(png[..8], [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        let (width, height) = (u32::from_be_bytes(png[16..20].try_into().unwrap()), u32::from_be_bytes(png[20..24].try_into().unwrap()));
        assert_eq!(width, height);
        assert!((48..=256).contains(&width), "{width}");
        let iss = std::fs::read_to_string(format!("{root}/distribution/windows/h0x-ade.iss")).unwrap();
        assert!(iss.contains(r#"Source: "{#SourceDir}\h0x-ade-notify.png"; DestDir: "{app}"; Flags: ignoreversion"#), "{iss}");
        let package = std::fs::read_to_string(format!("{root}/scripts/package")).unwrap();
        let windows = package.lines().find(|l| l.contains("if [[ $os == windows ]]; then cp")).unwrap();
        assert!(windows.split_once("; else ").unwrap().0.contains("assets/icons/h0x-ade-notify.png"), "{windows}");
    }
}
