//! "Set as default file manager" (Files' Advanced setting), per-user (HKCU only, no admin):
//! folders and Win+E and the Recycle Bin and This PC open in rustyfiles. Same keys as Files' SetFilesAsDefault.reg. Archives
//! are offered as an app registration (see `register_app`): the user picks rustyfiles for them
//! in Windows' Default apps.
//!
//! The app must hand non-folder arguments (e.g. `::{CLSID}` shell namespaces like Control Panel)
//! back to explorer.exe — see `rf-app` main.

use windows_registry::{CURRENT_USER, Key};

pub use crate::default_fm_undo::*;


fn set_command(base: &Key, sub: &str, command: &str) -> anyhow::Result<()> {
    let k = base.create(sub)?;
    k.set_string("", command)?;
    k.set_string("DelegateExecute", "")?;
    Ok(())
}

fn set_shell_class_verb(base: &Key, exe: &str, clsid: &str, shell_name: &str) -> anyhow::Result<()> {
    set_command(base, &format!(r"{clsid}\shell\open\command"), &format!("\"{exe}\" \"{shell_name}\""))
}

/// Registers `exe` under `classes_root` (normally `CLASSES`; tests pass a scratch key).
pub fn enable(exe: &str, classes_root: &str) -> anyhow::Result<()> {
    let base = CURRENT_USER.create(classes_root)?;
    let cmd = format!("\"{exe}\" \"%1\"");
    set_command(&base, r"Folder\shell\open\command", &cmd)?;
    set_command(&base, r"Folder\shell\explore\command", &cmd)?;
    set_command(&base, &format!(r"{WIN_E_CLSID}\shell\opennewwindow\command"), &format!("\"{exe}\""))?;
    for (clsid, shell_name) in SHELL_CLASS_VERBS {
        set_shell_class_verb(&base, exe, clsid, shell_name)?;
    }
    remove_archive_verbs(classes_root);
    register_app(exe, classes_root)
}



/// Registers rustyfiles as an app that opens archives (Default Programs capabilities): it
/// can then be picked in Settings → Default apps or "Open with → Always". Changes no default.
pub fn register_app(exe: &str, classes_root: &str) -> anyhow::Result<()> {
    let base = CURRENT_USER.create(classes_root)?;
    let p = base.create(PROGID)?;
    // (Windows shows this as the archives' type, in Explorer's Type column: in the interface's language, issue 1450's search)
    p.set_string("", type_name())?;
    // the zip folder icon, not ours: archives must still look like archives
    base.create(format!(r"{PROGID}\DefaultIcon"))?.set_expand_string("", r"%SystemRoot%\system32\zipfldr.dll")?;
    // a plain command: `DelegateExecute` (needed above to beat HKLM's) would make Windows list
    // this handler as File Explorer
    let _ = base.remove_tree(format!(r"{PROGID}\shell"));
    base.create(format!(r"{PROGID}\shell\open\command"))?.set_string("", format!("\"{exe}\" \"%1\""))?;
    // the name and icon "Open with" / Default apps show for this handler
    let app = base.create(format!(r"{PROGID}\Application"))?;
    app.set_string("ApplicationName", "rustyfiles")?;
    app.set_string("ApplicationIcon", format!("\"{exe}\",0"))?;
    app.set_string("ApplicationCompany", "rustyfiles")?;
    for e in ARCHIVE_EXTS {
        base.create(format!(r"{e}\OpenWithProgids"))?.set_string(PROGID, "")?;
    }
    let root = software_root(classes_root);
    let caps_path = format!(r"{root}\rustyfiles\Capabilities");
    let caps = CURRENT_USER.create(&caps_path)?;
    caps.set_string("ApplicationName", "rustyfiles")?;
    caps.set_string("ApplicationDescription", crate::tr::tr("Hızlı dosya yöneticisi"))?;
    let fa = caps.create("FileAssociations")?;
    for e in ARCHIVE_EXTS {
        fa.set_string(e, PROGID)?;
    }
    CURRENT_USER.create(format!(r"{root}\RegisteredApplications"))?.set_string(APP_NAME, &caps_path)?;
    Ok(())
}


/// True when the archive app registration points at `exe`.
/// The archives' type name as Windows shows it, in the interface's language.
fn type_name() -> &'static str {
    crate::tr::tr("Sıkıştırılmış arşiv")
}

fn app_registered(exe: &str, classes_root: &str) -> bool {
    verb_command(classes_root, &format!(r"{PROGID}\shell\open")).is_some_and(|c| c == format!("\"{exe}\" \"%1\""))
        && CURRENT_USER.open(format!(r"{}\RegisteredApplications", software_root(classes_root))).and_then(|k| k.get_string(APP_NAME)).is_ok()
        // registrations before the name fix had DelegateExecute and no Application key
        && CURRENT_USER.open(format!(r"{classes_root}\{PROGID}\Application")).and_then(|k| k.get_string("ApplicationName")).is_ok()
        && CURRENT_USER.open(format!(r"{classes_root}\{PROGID}\shell\open\command")).and_then(|k| k.get_string("DelegateExecute")).is_err()
        // written in another language (before the type name was translated, or the interface's language changed since): written again
        && CURRENT_USER.open(format!(r"{classes_root}\{PROGID}")).and_then(|k| k.get_string("")).is_ok_and(|d| d == type_name())
        // written before a type was added to `ARCHIVE_EXTS`: written again
        && CURRENT_USER
            .open(format!(r"{}\rustyfiles\Capabilities\FileAssociations", software_root(classes_root)))
            .is_ok_and(|k| ARCHIVE_EXTS.iter().all(|e| k.get_string(e).is_ok_and(|p| p == PROGID)))
}


/// Brings an older registration up to date. The archive app registration is added and the old
/// archive verb overrides go and a missing shell class verb is written (issue 2577). A verb
/// that another program wrote stays. True when it changed something.
pub fn add_archives(exe: &str, classes_root: &str) -> bool {
    if !is_enabled(classes_root) {
        return false;
    }
    let removed = remove_archive_verbs(classes_root);
    let added = !app_registered(exe, classes_root) && register_app(exe, classes_root).is_ok();
    let mut class_verbs = false;
    if let Ok(base) = CURRENT_USER.create(classes_root) {
        for (clsid, shell_name) in SHELL_CLASS_VERBS {
            if verb_command(classes_root, &format!(r"{clsid}\shell\open")).is_none_or(|c| c.trim().is_empty()) {
                class_verbs |= set_shell_class_verb(&base, exe, clsid, shell_name).is_ok();
            }
        }
    }
    removed || added || class_verbs
}

/// Another program's folder handler (Discord, 2026-11-29: File Pilot's `Directory\shell\open`, left pointing at an exe that was
/// gone, made Windows answer every folder with "Application not found", and it also beat our `Folder\shell\open`, which is the less
/// specific key). `Directory` is what a folder on disk is; its verb wins over `Folder`'s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherHandler {
    /// The command it runs (`"E:\apps\fpilot\FPilot.exe" "%1"`).
    pub command: String,
    /// Its program, when the command names one.
    pub program: Option<std::path::PathBuf>,
    /// Whether that program is still on the disk.
    pub program_exists: bool,
}


/// The verb `<class>\shell` opens with for this user (its default value, else `open`) and that verb's command, when the user's own
/// classes have one that is not ours.
fn other_handler_of(classes_root: &str, class: &str) -> Option<OtherHandler> {
    let verb = CURRENT_USER
        .open(format!(r"{classes_root}\{class}\shell"))
        .and_then(|k| k.get_string(""))
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "open".into());
    let command = verb_command(classes_root, &format!(r"{class}\shell\{verb}"))?;
    if command.to_lowercase().contains("rustyfiles") {
        return None;
    }
    let program = program_of(&command);
    let program_exists = program.as_ref().is_some_and(|p| p.exists());
    Some(OtherHandler { command, program, program_exists })
}

/// Another program's handler for folders or for drives (see [`HANDLER_CLASSES`]): the folders' one when both are there.
pub fn other_folder_handler(classes_root: &str) -> Option<OtherHandler> {
    HANDLER_CLASSES.iter().find_map(|(class, ..)| other_handler_of(classes_root, class))
}


/// Puts our command in the place of another program's folder handler (`Directory\shell`), keeping its values to be put back by
/// [`disable`]. This is what the "use rustyfiles anyway" choice does.
pub fn take_over_folders(exe: &str, classes_root: &str) -> anyhow::Result<()> {
    let base = CURRENT_USER.create(classes_root)?;
    let backup = CURRENT_USER.create(backup_key(classes_root))?;
    for (class, default_name, open_name, saved_name) in HANDLER_CLASSES {
        // `Directory` always, as before. `Drive` only where another program stands: with no key of the user's there, a drive opens
        // through `Folder`, which is ours already, and a key made here would only be one more thing to undo.
        if class != "Directory" && other_handler_of(classes_root, class).is_none() {
            continue;
        }
        let shell = base.create(format!(r"{class}\shell"))?;
        // (only the first time: a second take-over must not back up our own values)
        if backup.get_string(saved_name).is_err() {
            backup.set_string(default_name, shell.get_string("").unwrap_or_default())?;
            backup.set_string(open_name, verb_command(classes_root, &format!(r"{class}\shell\open")).unwrap_or_default())?;
            backup.set_string(saved_name, "1")?;
        }
        shell.set_string("", "open")?;
        set_command(&base, &format!(r"{class}\shell\open\command"), &format!("\"{exe}\" \"%1\""))?;
    }
    Ok(())
}



/// The exe our `Folder\shell\open` command points at (None when not enabled).
pub fn registered_exe(classes_root: &str) -> Option<std::path::PathBuf> {
    let v = CURRENT_USER.open(format!(r"{classes_root}\Folder\shell\open\command")).and_then(|k| k.get_string("")).ok()?;
    let v = v.trim();
    let exe = match v.strip_prefix('"') {
        Some(rest) => rest.split('"').next()?,
        None => v.split(' ').next()?,
    };
    exe.to_lowercase().contains("rustyfiles").then(|| exe.into())
}

/// While we are the default, a registered exe that no longer exists (moved, rebuilt elsewhere,
/// its folder cleaned) would leave Windows unable to open any folder: point it at `current`.
/// Returns true when it re-registered.
///
/// Also a registration that lost its `open` verb while its `explore` verb is still ours (issue 97: on a reporter's PC `Folder\shell\open`
/// was an empty key, so "Show in folder" from a browser went to Explorer, or to nothing, while every other folder opened here): it is
/// written again whole.
pub fn heal(current: &str, classes_root: &str) -> bool {
    if !std::path::Path::new(current).exists() {
        return false;
    }
    match registered_exe(classes_root) {
        Some(old) if !old.exists() => enable(current, classes_root).is_ok(),
        Some(_) => false,
        None if verb_command(classes_root, r"Folder\shell\explore").is_some_and(|c| c.to_lowercase().contains("rustyfiles")) => {
            enable(current, classes_root).is_ok()
        }
        None => false,
    }
}

/// True when the argument should be handed back to Explorer (shell namespaces, non-folders).
pub fn should_forward_to_explorer(arg: &str) -> bool {
    let a = arg.trim().trim_matches('"');
    !a.is_empty() && (a.starts_with("::") || a.starts_with("shell:") || !std::path::Path::new(a).is_dir())
}

/// Opens a place of the shell (`::{CLSID}`, `shell:...`: Control Panel, Fonts, Credential Manager) in File Explorer through
/// Explorer's own "open in new window" verb, whose handler is Explorer's and never ours. True when Windows took it.
///
/// WHY (issue 2273: with rustyfiles as the default file manager, Control Panel and its pages opened only every other time). They
/// were handed back as `explorer.exe ::{CLSID}`; with Explorer as the shell that comes back through `Folder\shell\open`, which
/// is ours, and the loop guard then dropped it. Measured here: three opens of Control Panel through this verb, three windows, and
/// rustyfiles never called.
pub fn open_place_in_explorer(arg: &str) -> bool {
    use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::core::{PCWSTR, w};
    let file = crate::wide::wide(arg.trim().trim_matches('"'));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("opennewwindow"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL.0,
        ..Default::default()
    };
    crate::shell::ensure_com();
    // This process is windowless and ends at once. Without the handover Explorer cannot take the foreground and Control Panel
    // opens behind the window in front (issue 4557). The value is ASFW_ANY so whichever process shows the window may come forward.
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(u32::MAX) };
    // SAFETY: the strings outlive the call; `info` is set up as the API asks.
    unsafe { ShellExecuteExW(&mut info) }.is_ok()
}

/// Whether `arg` names a place of the shell rather than a path (`::{CLSID}...`, `shell:...`).
pub fn is_shell_place(arg: &str) -> bool {
    let a = arg.trim().trim_matches('"');
    a.starts_with("::") || a.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("shell:"))
}

/// Explorer opens folders through the same `Folder\shell\open` verb we take over, so an
/// argument we hand to it can come straight back (a server root like `\\nas`, a folder that
/// looked like a file). Forwards are remembered for a few seconds to break such a loop.
fn forward_log() -> std::path::PathBuf {
    std::env::temp_dir().join("rustyfiles-forward.txt")
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis())
}

/// True when `arg` was handed to Explorer within the last few seconds.
pub fn forwarded_recently(arg: &str) -> bool {
    forwarded_within(&forward_log(), arg, now_ms(), 5_000)
}

/// Remembers that `arg` is being handed to Explorer.
pub fn note_forward(arg: &str) {
    note_in(&forward_log(), arg, now_ms());
}

fn forwarded_within(log: &std::path::Path, arg: &str, now: u128, window_ms: u128) -> bool {
    let Ok(text) = std::fs::read_to_string(log) else { return false };
    text.lines().filter_map(|l| l.split_once('\t')).any(|(t, a)| a == arg && t.parse::<u128>().is_ok_and(|t| now.saturating_sub(t) <= window_ms))
}

fn note_in(log: &std::path::Path, arg: &str, now: u128) {
    let old = std::fs::read_to_string(log).unwrap_or_default();
    let mut lines: Vec<&str> = old.lines().filter(|l| !l.is_empty()).collect();
    let keep = lines.len().saturating_sub(7);
    lines.drain(..keep);
    let mut out: String = lines.iter().map(|l| format!("{l}\n")).collect();
    out.push_str(&format!("{now}\t{arg}\n"));
    let _ = std::fs::write(log, out);
}

#[cfg(test)]
mod tests {
    /// Issue (Discord, 2026-11-29): another file manager's `Directory\shell\open` is seen, taken over with a backup, and given back.
    #[test]
    fn another_programs_folder_handler_is_seen_taken_over_and_given_back() {
        let root = format!(r"Software\rustyfiles-test-handler-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        assert_eq!(other_folder_handler(&root), None, "nothing there");
        base.create(r"Directory\shell").unwrap().set_string("", "open").unwrap();
        // (a program that is on the disk; one that is gone is not given back, see the test after these)
        // (not this test's own exe: its path holds "rustyfiles", which counts as ours)
        let exe = std::path::PathBuf::from(std::env::var("WINDIR").unwrap()).join(r"System32\cmd.exe");
        let theirs = format!(r#""{}" "%1""#, exe.display());
        base.create(r"Directory\shell\open\command").unwrap().set_string("", &theirs).unwrap();
        let h = other_folder_handler(&root).unwrap();
        assert_eq!(h.program, Some(exe.clone()));
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert_eq!(other_folder_handler(&root), None, "ours now");
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        disable(&root).unwrap();
        assert_eq!(other_folder_handler(&root).map(|h| h.command), Some(theirs), "the first program's own command back");
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    /// Discord, 2026-12-18: the same program's `Drive\shell\open`, left behind after `Directory` was ours, is seen, taken over and given
    /// back too; and with no such key of the user's, none is made.
    #[test]
    fn another_programs_drive_handler_is_seen_taken_over_and_given_back() {
        let root = format!(r"Software\rustyfiles-test-drive-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        // no Drive key of the user's: taking over the folders makes none
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert!(verb_command(&root, r"Drive\shell\open").is_none(), "no Drive key is made where there was none");
        disable(&root).unwrap();
        // the leftover: Directory is ours already, Drive still names the other program
        base.create(r"Drive\shell").unwrap().set_string("", "open").unwrap();
        // (not this test's own exe: its path holds "rustyfiles", which counts as ours)
        let exe = std::path::PathBuf::from(std::env::var("WINDIR").unwrap()).join(r"System32\cmd.exe");
        let theirs = format!(r#""{}" "%1""#, exe.display());
        base.create(r"Drive\shell\open\command").unwrap().set_string("", &theirs).unwrap();
        base.create(r"Directory\shell\open\command").unwrap().set_string("", r#""C:\x\rustyfiles.exe" "%1""#).unwrap();
        let h = other_folder_handler(&root).expect("the drive's handler is seen");
        assert_eq!(h.program, Some(exe.clone()));
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert_eq!(other_folder_handler(&root), None, "ours now");
        assert_eq!(verb_command(&root, r"Drive\shell\open").as_deref(), Some(r#""C:\x\rustyfiles.exe" "%1""#));
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        disable(&root).unwrap();
        assert_eq!(verb_command(&root, r"Drive\shell\open").as_deref(), Some(theirs.as_str()), "the other program's own command back");
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    /// Issue 4454: the other file manager was uninstalled while ours stood in its place. Its saved command names a program that is
    /// gone; putting it back made every folder start that program, so nothing is put back and Windows' own handling takes over.
    #[test]
    fn a_folder_handler_whose_program_is_gone_is_not_given_back() {
        let root = format!(r"Software\rustyfiles-test-gone-{}\Classes", std::process::id());
        let base = CURRENT_USER.create(&root).unwrap();
        base.create(r"Directory\shell").unwrap().set_string("", "openinfp").unwrap();
        base.create(r"Directory\shell\openinfp\command").unwrap().set_string("", r#""Z:\uninstalled\FPilot.exe" "%1""#).unwrap();
        base.create(r"Directory\shell\open\command").unwrap().set_string("", r#""Z:\uninstalled\FPilot.exe" "%1""#).unwrap();
        take_over_folders(r"C:\x\rustyfiles.exe", &root).unwrap();
        disable(&root).unwrap();
        assert!(verb_command(&root, r"Directory\shell\open").is_none(), "no command naming the removed program");
        let default = CURRENT_USER.open(format!(r"{root}\Directory\shell")).and_then(|k| k.get_string("")).unwrap_or_default();
        assert!(default.is_empty(), "nor its default verb: {default:?}");
        let _ = CURRENT_USER.remove_tree(root.trim_end_matches(r"\Classes"));
    }

    #[test]
    fn a_saved_command_works_only_while_its_program_is_there() {
        let exe = std::env::current_exe().unwrap();
        assert!(command_still_works(&format!(r#""{}" "%1""#, exe.display())));
        assert!(!command_still_works(r#""Z:\uninstalled\FPilot.exe" "%1""#));
        assert!(!command_still_works(r"Z:\uninstalled\FPilot.exe %1"));
        assert!(command_still_works("explorer.exe %1"), "not a full path: cannot be told, kept");
        assert!(!command_still_works(""));
        // %VARIABLES% are expanded first
        let windir = std::env::var("WINDIR").unwrap();
        assert!(command_still_works(r#""%WINDIR%\explorer.exe" "%1""#), "{windir}");
    }

    use super::*;

    #[test]
    fn enable_disable_in_scratch_key() {
        let root = format!(r"Software\rustyfiles-test-{}\Classes", std::process::id());
        enable(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert!(is_enabled(&root));
        let k = CURRENT_USER.open(format!(r"{root}\{WIN_E_CLSID}\shell\opennewwindow\command")).unwrap();
        assert_eq!(k.get_string("").unwrap(), "\"C:\\x\\rustyfiles.exe\"");
        // the desktop Recycle Bin runs this verb (issue 2577)
        assert_eq!(verb_command(&root, &format!(r"{RECYCLE_BIN_CLSID}\shell\open")).as_deref(), Some(r#""C:\x\rustyfiles.exe" "shell:RecycleBinFolder""#));
        // the desktop This PC icon runs this verb too (issue 2577)
        assert_eq!(verb_command(&root, &format!(r"{THIS_PC_CLSID}\shell\open")).as_deref(), Some(r#""C:\x\rustyfiles.exe" "shell:MyComputerFolder""#));
        // Windows' own archive handlers stay Explorer's
        assert!(!ARCHIVE_VERBS.iter().any(|v| ours(&root, v)));
        assert!(app_registered(r"C:\x\rustyfiles.exe", &root));
        let fa = CURRENT_USER.open(format!(r"Software\rustyfiles-test-{}\rustyfiles\Capabilities\FileAssociations", std::process::id())).unwrap();
        assert_eq!(fa.get_string(".zip").unwrap(), PROGID);
        // an older registration: its archive verb overrides go
        let base = CURRENT_USER.create(&root).unwrap();
        set_command(&base, &format!(r"{}\command", ARCHIVE_VERBS[1]), r#""C:\x\rustyfiles.exe" "%1""#).unwrap();
        assert!(add_archives(r"C:\x\rustyfiles.exe", &root));
        assert!(!ours(&root, ARCHIVE_VERBS[1]));
        assert!(!add_archives(r"C:\x\rustyfiles.exe", &root)); // nothing left to do
        // an older registration with no shell class verbs gains them (issue 2577)
        let _ = base.remove_tree(format!(r"{RECYCLE_BIN_CLSID}\shell\open"));
        let _ = base.remove_tree(format!(r"{THIS_PC_CLSID}\shell\open"));
        assert!(add_archives(r"C:\x\rustyfiles.exe", &root));
        assert!(ours(&root, &format!(r"{RECYCLE_BIN_CLSID}\shell\open")));
        assert!(ours(&root, &format!(r"{THIS_PC_CLSID}\shell\open")));
        assert!(!add_archives(r"C:\x\rustyfiles.exe", &root)); // nothing left to do
        // the open verb lost while the explore verb is ours: written again whole (issue 97)
        let _ = base.remove_tree(r"Folder\shell\open\command");
        assert!(!is_enabled(&root));
        assert!(heal(&std::env::current_exe().unwrap().display().to_string(), &root));
        assert!(is_enabled(&root));
        disable(&root).unwrap();
        assert!(!is_enabled(&root));
        assert_eq!(verb_command(&root, &format!(r"{RECYCLE_BIN_CLSID}\shell\open")), None);
        assert_eq!(verb_command(&root, &format!(r"{THIS_PC_CLSID}\shell\open")), None);
        assert!(!ARCHIVE_VERBS.iter().any(|v| ours(&root, v)));
        assert!(!app_registered(r"C:\x\rustyfiles.exe", &root));
        assert!(CURRENT_USER.open(format!(r"{root}\{PROGID}")).is_err());
        // another app's archive verb survives
        set_command(&base, &format!(r"{}\command", ARCHIVE_VERBS[0]), r"C:\7z\7zFM.exe %1").unwrap();
        // another app's shell class verbs survive too
        set_command(&base, &format!(r"{RECYCLE_BIN_CLSID}\shell\open\command"), r"C:\other\other.exe").unwrap();
        set_command(&base, &format!(r"{THIS_PC_CLSID}\shell\open\command"), r"C:\other\other.exe").unwrap();
        disable(&root).unwrap();
        assert!(CURRENT_USER.open(format!(r"{root}\{}\command", ARCHIVE_VERBS[0])).is_ok());
        assert_eq!(verb_command(&root, &format!(r"{RECYCLE_BIN_CLSID}\shell\open")).as_deref(), Some(r"C:\other\other.exe"));
        assert_eq!(verb_command(&root, &format!(r"{THIS_PC_CLSID}\shell\open")).as_deref(), Some(r"C:\other\other.exe"));
        let _ = CURRENT_USER.remove_tree(format!(r"Software\rustyfiles-test-{}", std::process::id()));
        assert!(should_forward_to_explorer("::{26EE0668-A00A-44D7-9371-BEB064C98683}"));
        assert!(is_shell_place("::{26EE0668-A00A-44D7-9371-BEB064C98683}"));
        assert!(is_shell_place("\"shell:::{26EE0668-A00A-44D7-9371-BEB064C98683}\""));
        assert!(is_shell_place("Shell:Fonts"));
        assert!(!is_shell_place(r"C:\Users"));
        assert!(!is_shell_place(r"\\nas\share"));
        assert!(!should_forward_to_explorer(r"C:\Windows"));
    }

    #[test]
    fn a_registration_from_before_an_archive_type_was_added_gains_it() {
        let root = format!(r"Software\rustyfiles-types-{}\Classes", std::process::id());
        let fa = format!(r"Software\rustyfiles-types-{}\rustyfiles\Capabilities\FileAssociations", std::process::id());
        let progids = format!(r"{root}\.gz\OpenWithProgids");
        enable(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert_eq!(CURRENT_USER.open(&fa).unwrap().get_string(".gz").unwrap(), PROGID);
        assert!(CURRENT_USER.open(&progids).unwrap().get_string(PROGID).is_ok());
        // as a version that did not offer itself for .gz left it
        CURRENT_USER.options().read().write().open(&fa).unwrap().remove_value(".gz").unwrap();
        CURRENT_USER.options().read().write().open(&progids).unwrap().remove_value(PROGID).unwrap();
        assert!(!app_registered(r"C:\x\rustyfiles.exe", &root));
        assert!(add_archives(r"C:\x\rustyfiles.exe", &root));
        assert_eq!(CURRENT_USER.open(&fa).unwrap().get_string(".gz").unwrap(), PROGID);
        assert!(CURRENT_USER.open(&progids).unwrap().get_string(PROGID).is_ok());
        assert!(!add_archives(r"C:\x\rustyfiles.exe", &root), "nothing left to do");
        disable(&root).unwrap();
        let _ = CURRENT_USER.remove_tree(format!(r"Software\rustyfiles-types-{}", std::process::id()));
    }

    #[test]
    fn heals_a_missing_exe() {
        let root = format!(r"Software\rustyfiles-heal-{}\Classes", std::process::id());
        let me = std::env::current_exe().unwrap().display().to_string();
        enable(r"C:\yok\rustyfiles.exe", &root).unwrap();
        assert_eq!(registered_exe(&root), Some(std::path::PathBuf::from(r"C:\yok\rustyfiles.exe")));
        // current_exe is a test binary: name it like the app for the "is it ours" check
        let fake = std::env::temp_dir().join(format!("rustyfiles-heal-{}.exe", std::process::id()));
        std::fs::copy(&me, &fake).unwrap();
        assert!(heal(&fake.display().to_string(), &root));
        assert_eq!(registered_exe(&root), Some(fake.clone()));
        assert!(!heal(&fake.display().to_string(), &root)); // already fine
        let _ = CURRENT_USER.remove_tree(format!(r"Software\rustyfiles-heal-{}", std::process::id()));
        let _ = std::fs::remove_file(&fake);
    }

    #[test]
    fn forward_loop_guard() {
        let log = std::env::temp_dir().join(format!("rf-fwd-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&log);
        assert!(!forwarded_within(&log, r"\\nas", 1_000, 5_000));
        note_in(&log, r"\\nas", 1_000);
        assert!(forwarded_within(&log, r"\\nas", 4_000, 5_000));
        assert!(!forwarded_within(&log, r"\\nas", 9_000, 5_000)); // long ago: forward again
        assert!(!forwarded_within(&log, r"\\other", 2_000, 5_000));
        for i in 0..20 {
            note_in(&log, &format!("x{i}"), 2_000 + i);
        }
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 8); // bounded
        let _ = std::fs::remove_file(&log);
    }

    /// Issue 2194: turning the registration off removes what registration wrote outside the
    /// PROGID tree too: each extension's `OpenWithProgids` value and the `RegisteredApplications`
    /// entry. (`Key::open` is read-only in windows-registry, so removing through it failed silently.)
    #[test]
    fn disable_removes_the_archive_registration_values() {
        let root = format!(r"Software\rustyfiles-test-unreg-{}\Classes", std::process::id());
        let software = format!(r"Software\rustyfiles-test-unreg-{}", std::process::id());
        enable(r"C:\x\rustyfiles.exe", &root).unwrap();
        assert!(CURRENT_USER.open(format!(r"{root}\.zip\OpenWithProgids")).and_then(|k| k.get_string(PROGID)).is_ok());
        assert!(CURRENT_USER.open(format!(r"{software}\RegisteredApplications")).and_then(|k| k.get_string(APP_NAME)).is_ok());
        disable(&root).unwrap();
        assert!(CURRENT_USER.open(format!(r"{root}\.zip\OpenWithProgids")).and_then(|k| k.get_string(PROGID)).is_err(), "the .zip OpenWithProgids value stays");
        assert!(CURRENT_USER.open(format!(r"{software}\RegisteredApplications")).and_then(|k| k.get_string(APP_NAME)).is_err(), "the RegisteredApplications entry stays");
        let _ = CURRENT_USER.remove_tree(software);
    }
}
