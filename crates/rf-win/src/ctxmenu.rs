//! Native Explorer context menu (IContextMenu), shown from the shell STA thread.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{E_NOINTERFACE, E_NOTIMPL, E_POINTER, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::{IDataObject, CoTaskMemFree, IServiceProvider, IServiceProvider_Impl};
use windows::Win32::System::Ole::IObjectWithSite;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    CMF_ASYNCVERBSTATE, CMF_CANRENAME, CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_PTINVOKE,
    CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, GCS_VERBW, IContextMenu, IContextMenu2, IContextMenu3, IFolderView, IFolderView_Impl, ILFindLastID,
    IShellFolder, IShellItem, IShellItemArray, SHBindToObject, SHCreateItemFromIDList, SHCreateShellItemArrayFromShellItem, SHParseDisplayName, SVGIO_SELECTION, SVGIO_TYPE_MASK, _SVGIO,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, InsertMenuW, MF_BYPOSITION, MF_GRAYED, MF_SEPARATOR, MF_STRING, PostMessageW, SW_SHOWNORMAL, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR, WM_NULL,
};
use windows::core::{GUID, IUnknown, IUnknownImpl, Interface, PCSTR, PCWSTR, PSTR, implement};

use crate::sta::MENU_HOOK;

const CMIC_MASK_UNICODE: u32 = 0x4000;
use crate::wide::wide;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuOutcome {
    Dismissed,
    /// User chose "Rename": the app should start inline rename.
    Rename,
    /// A shell verb ran (e.g. "delete", "copy", "properties", or a handler without a verb).
    Invoked(String),
    /// One of the app's own items (see `ExtraItem`) was chosen.
    Custom(u32),
    /// "Open file location" on a shortcut whose target is a file or folder on disk: the app shows that target in its own window.
    /// The shell's own command was NOT run: it opens File Explorer itself, which the Explorer catch then closes, so File Explorer
    /// flashed up for a moment before rustyfiles (Discord, 2026-12-07).
    OpenLocation(PathBuf),
    /// "New > Folder" of the shell's own New menu, chosen in a folder's menu that the app has its own rows for. The shell's command
    /// was NOT run: it makes the folder but has no list of ours to open a rename box in, so the app makes it (issue 2544: with the
    /// classic Windows menu, a new folder from the right-click New menu came without its name box).
    NewFolder,
    /// An item of the shell's own New menu that makes a file ("New > Text Document", a Word document...), chosen in a folder's menu
    /// that the app has its own rows for. Windows' command ran and made the file named here, but it has no list of ours to open a
    /// rename box in, so the app opens its own (issue 2544: New > Folder did, New > Text Document did not).
    NewFile(PathBuf),
}

/// App-provided entries shown above the shell's items. `id` is returned in `MenuOutcome::Custom`.
#[derive(Debug, Clone)]
pub struct ExtraItem {
    pub id: u32,
    pub label: String,
    pub enabled: bool,
}

const EXTRA_BASE: u32 = 0x9000;

struct Pidl(*mut ITEMIDLIST);
impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0 as *const _)) }
        }
    }
}

fn parse(path: &Path) -> anyhow::Result<Pidl> {
    let w = crate::wide::shell_name(path);
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    match unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None) } {
        Ok(()) => Ok(Pidl(pidl)),
        // a phone's item the shell does not parse back (issue 221): found by walking down to it
        Err(_) if crate::shellfolder::is_namespace_name(&path.to_string_lossy()) => Ok(Pidl(crate::shellfolder::id_list(&path.to_string_lossy())?)),
        Err(e) => Err(e.into()),
    }
}

fn folder(path: &Path) -> anyhow::Result<IShellFolder> {
    let pidl = parse(path)?;
    Ok(unsafe { SHBindToObject::<_, _, IShellFolder>(None, pidl.0, None)? })
}

fn menu_for_items(owner: HWND, items: &[PathBuf]) -> anyhow::Result<IContextMenu> {
    // A network share (`\\server\share`) or a drive root has no `Path::parent`, and through the folder there was then no menu at all
    // ("no parent"): the share's menu had no "Show more options" and no "Map network drive…" (issue 4689). One goes through its parent
    // in the shell (the server, This PC), several through the desktop with their full ID lists.
    let Some(parent) = items.first().and_then(|p| p.parent()) else {
        return if items.len() == 1 { menu_for_one(owner, &items[0]) } else { menu_across_folders(owner, items) };
    };
    if items.iter().all(|p| p.parent() == Some(parent)) {
        match ui_object_for_items(owner, items) {
            Ok(cm) => return Ok(cm),
            // The signed-in user's profile folder (C:\Users\<name>) is parsed into Windows' own "user files" namespace, not as a
            // child of C:\Users, and that folder refuses the foreign ID (E_INVALIDARG: no menu at all, issue 801). The item through
            // its real parent, or several through the desktop, as below.
            Err(e) if items.len() == 1 => {
                log::debug!("context menu through the folder: {e}; through the item's own parent");
                return menu_for_one(owner, &items[0]);
            }
            Err(e) => log::debug!("context menu through the folder: {e}; through the desktop"),
        }
    }
    // Items of several folders: the desktop's own menu for full ID lists knows no file type, so it had only the rows every file
    // gets (issue 743, 1.0.7: two PDFs from two folders lost WPS's "PDF merge"; two pictures lost Rotate and the editors). The
    // default menu is built here with the FIRST item's associations, as File Explorer's search results do; the handlers still get
    // every item, through the desktop's data object of the full ID lists.
    match menu_across_folders(owner, items) {
        Ok(cm) => Ok(cm),
        Err(e) => {
            log::debug!("context menu across folders with associations: {e}; the plain one");
            ui_object_for_items(owner, items)
        }
    }
}

fn menu_across_folders(owner: HWND, items: &[PathBuf]) -> anyhow::Result<IContextMenu> {
    use std::mem::ManuallyDrop;
    use windows::Win32::UI::Shell::{DEFCONTEXTMENU, IQueryAssociations, SHBindToParent, SHCreateDefaultContextMenu, SHGetDesktopFolder};
    let abs: Vec<Pidl> = items.iter().map(|p| parse(p)).collect::<anyhow::Result<_>>()?;
    let assoc: IQueryAssociations = unsafe {
        let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
        let sf: IShellFolder = SHBindToParent(abs[0].0, Some(&mut last))?;
        sf.GetUIObjectOf(owner, &[last as *const ITEMIDLIST], None)?
    };
    let desktop = unsafe { SHGetDesktopFolder()? };
    let mut full: Vec<*mut ITEMIDLIST> = abs.iter().map(|p| p.0).collect();
    let mut dcm = DEFCONTEXTMENU {
        hwnd: owner,
        pcmcb: ManuallyDrop::new(None),
        pidlFolder: std::ptr::null_mut(),
        psf: ManuallyDrop::new(Some(desktop)),
        cidl: full.len() as u32,
        apidl: full.as_mut_ptr(),
        punkAssociationInfo: ManuallyDrop::new(Some(assoc.cast()?)),
        cKeys: 0,
        aKeys: std::ptr::null(),
    };
    // SAFETY: `dcm` and the ID lists it points at (`abs`, `full`) live until the call returns; the menu keeps its own references.
    let cm = unsafe { SHCreateDefaultContextMenu::<IContextMenu>(&dcm) };
    unsafe {
        ManuallyDrop::drop(&mut dcm.psf);
        ManuallyDrop::drop(&mut dcm.punkAssociationInfo);
    }
    Ok(cm?)
}

/// The shell's object (`IContextMenu`, `IDataObject`, …) for `items`. Items of one folder go through that folder, with their own
/// names. Items of several folders (search and tag results) go through the desktop folder with their full ID lists, as File
/// Explorer's own search results do: through the first item's folder, each was taken by its NAME there, so two files of the same
/// name in two folders became that folder's one file twice, and the others were left out (issue 743: a PDF merge given two same-named
/// PDFs from two folders got only one).
fn ui_object_for_items<T: Interface>(owner: HWND, items: &[PathBuf]) -> anyhow::Result<T> {
    anyhow::ensure!(!items.is_empty(), "no items");
    let parent = items[0].parent().ok_or_else(|| anyhow::anyhow!("no parent"))?;
    let abs: Vec<Pidl> = items.iter().map(|p| parse(p)).collect::<anyhow::Result<_>>()?;
    if items.iter().all(|p| p.parent() == Some(parent)) {
        let sf = folder(parent)?;
        let children: Vec<*const ITEMIDLIST> = abs.iter().map(|p| unsafe { ILFindLastID(p.0) as *const _ }).collect();
        return Ok(unsafe { sf.GetUIObjectOf(owner, &children, None)? });
    }
    let desktop = unsafe { windows::Win32::UI::Shell::SHGetDesktopFolder()? };
    let full: Vec<*const ITEMIDLIST> = abs.iter().map(|p| p.0 as *const _).collect();
    Ok(unsafe { desktop.GetUIObjectOf(owner, &full, None)? })
}

/// The shell's data object for `items` (their `CF_HDROP`, the shell's own formats): what an
/// `IAssocHandler::Invoke` (see `crate::openwith`) and a context menu are built from. Call on a
/// shell STA thread.
pub fn data_object_for(items: &[PathBuf]) -> anyhow::Result<IDataObject> {
    ui_object_for_items(HWND::default(), items)
}

/// Bound through the item's real parent in the shell namespace, so drive roots (`C:\`,
/// parent = "This PC") work too.
fn menu_for_one(owner: HWND, item: &Path) -> anyhow::Result<IContextMenu> {
    let abs = parse(item)?;
    let mut last: *mut ITEMIDLIST = std::ptr::null_mut();
    let sf: IShellFolder = unsafe { windows::Win32::UI::Shell::SHBindToParent(abs.0, Some(&mut last))? };
    let children = [last as *const ITEMIDLIST];
    Ok(unsafe { sf.GetUIObjectOf(owner, &children, None)? })
}

/// Minimal site given to a folder background's `IContextMenu` (`menu_for_background`).
///
/// WHY (issue 837): when Windows initializes or invokes a cascading background verb (`SubCommands=""`
/// with a nested `shell` key, `ExtendedSubCommandsKey`, CommandStore lists, or "Give access to"),
/// `CRegistryVerbsContextMenu` asks its site for `IFolderView` and reads `Items(SVGIO_SELECTION,
/// IID_IShellItemArray)` to get the folder the command applies to. Without a site, `WM_INITMENUPOPUP`
/// leaves the submenu empty — the Fluent menu drops the parent entry and Shift+right-click cannot
/// expand it.
#[implement(IServiceProvider, IFolderView, Agile = false)]
struct BackgroundSite {
    folder: IShellFolder,
    item: IShellItem,
}

impl IServiceProvider_Impl for BackgroundSite_Impl {
    fn QueryService(&self, guidservice: *const GUID, riid: *const GUID, ppvobject: *mut *mut core::ffi::c_void) -> windows::core::Result<()> {
        if guidservice.is_null() || riid.is_null() || ppvobject.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *ppvobject = std::ptr::null_mut();
            if *guidservice == IFolderView::IID {
                if *riid == IFolderView::IID {
                    let fv: IFolderView = self.to_interface();
                    *ppvobject = fv.into_raw();
                    return Ok(());
                }
                if *riid == IUnknown::IID {
                    let unk: IUnknown = self.to_interface::<IFolderView>().cast()?;
                    *ppvobject = unk.into_raw();
                    return Ok(());
                }
            }
        }
        Err(E_NOINTERFACE.into())
    }
}

impl IFolderView_Impl for BackgroundSite_Impl {
    fn GetCurrentViewMode(&self) -> windows::core::Result<u32> { Err(E_NOTIMPL.into()) }
    fn SetCurrentViewMode(&self, _: u32) -> windows::core::Result<()> { Err(E_NOTIMPL.into()) }
    fn GetFolder(&self, riid: *const GUID, ppv: *mut *mut core::ffi::c_void) -> windows::core::Result<()> {
        if riid.is_null() || ppv.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *ppv = std::ptr::null_mut();
            if *riid == IShellItem::IID {
                return self.item.query(riid, ppv).ok();
            }
            self.folder.query(riid, ppv).ok()
        }
    }
    fn Item(&self, _: i32) -> windows::core::Result<*mut ITEMIDLIST> { Err(E_NOTIMPL.into()) }
    fn ItemCount(&self, _: &_SVGIO) -> windows::core::Result<i32> { Err(E_NOTIMPL.into()) }
    fn Items(&self, uflags: &_SVGIO, riid: *const GUID, ppv: *mut *mut core::ffi::c_void) -> windows::core::Result<()> {
        if riid.is_null() || ppv.is_null() {
            return Err(E_POINTER.into());
        }
        unsafe {
            *ppv = std::ptr::null_mut();
            if (uflags.0 & SVGIO_TYPE_MASK.0) == SVGIO_SELECTION.0 && *riid == IShellItemArray::IID {
                let arr: IShellItemArray = SHCreateShellItemArrayFromShellItem(&self.item)?;
                return arr.query(riid, ppv).ok();
            }
        }
        Err(E_NOTIMPL.into())
    }
    fn GetSelectionMarkedItem(&self) -> windows::core::Result<i32> { Err(E_NOTIMPL.into()) }
    fn GetFocusedItem(&self) -> windows::core::Result<i32> { Err(E_NOTIMPL.into()) }
    fn GetItemPosition(&self, _: *const ITEMIDLIST) -> windows::core::Result<POINT> { Err(E_NOTIMPL.into()) }
    fn GetSpacing(&self, _: *mut POINT) -> windows::core::Result<()> { Err(E_NOTIMPL.into()) }
    fn GetDefaultSpacing(&self) -> windows::core::Result<POINT> { Err(E_NOTIMPL.into()) }
    fn GetAutoArrange(&self) -> windows::core::Result<()> { Err(E_NOTIMPL.into()) }
    fn SelectItem(&self, _: i32, _: u32) -> windows::core::Result<()> { Err(E_NOTIMPL.into()) }
    fn SelectAndPositionItems(&self, _: u32, _: *const *const ITEMIDLIST, _: *const POINT, _: u32) -> windows::core::Result<()> { Err(E_NOTIMPL.into()) }
}

/// Clears a [`BackgroundSite`] we successfully attached via `SetSite` when the menu finishes.
struct AttachedSite(IObjectWithSite);
impl Drop for AttachedSite {
    fn drop(&mut self) {
        let _ = unsafe { self.0.SetSite(None) };
    }
}

fn menu_for_background(owner: HWND, dir: &Path) -> anyhow::Result<(IContextMenu, Option<AttachedSite>)> {
    let pidl = parse(dir)?;
    let sf: IShellFolder = unsafe { SHBindToObject(None, pidl.0, None)? };
    let cm: IContextMenu = unsafe { sf.CreateViewObject(owner)? };
    let mut attached = None;
    if let Ok(item) = unsafe { SHCreateItemFromIDList::<IShellItem>(pidl.0) }
        && let Ok(ows) = cm.cast::<IObjectWithSite>()
    {
        let site: IServiceProvider = BackgroundSite { folder: sf, item }.into();
        if unsafe { ows.SetSite(&site) }.is_ok() {
            attached = Some(AttachedSite(ows));
        }
    }
    Ok((cm, attached))
}

/// Must be called on the shell STA thread (see `sta::run`) with its owner window.
pub fn show_for_items(
    owner: HWND,
    items: &[PathBuf],
    screen: (i32, i32),
    extended: bool,
    extra: &[ExtraItem],
) -> anyhow::Result<MenuOutcome> {
    let cm = menu_for_items(owner, items)?;
    run_menu(owner, &cm, working_dir(&ShellTarget::Items(items.to_vec())).as_deref(), items, screen, extended, true, extra)
}

/// Menu for one item (used by the sidebar).
pub fn show_for_one(
    owner: HWND,
    item: &Path,
    screen: (i32, i32),
    extended: bool,
    extra: &[ExtraItem],
) -> anyhow::Result<MenuOutcome> {
    let cm = menu_for_one(owner, item)?;
    // no inline rename from the sidebar
    run_menu(owner, &cm, working_dir(&ShellTarget::One(item.to_path_buf())).as_deref(), &[item.to_path_buf()], screen, extended, false, extra)
}

/// Background (empty space) menu of a folder.
pub fn show_for_background(
    owner: HWND,
    dir: &Path,
    screen: (i32, i32),
    extended: bool,
    extra: &[ExtraItem],
) -> anyhow::Result<MenuOutcome> {
    let (cm, _site) = menu_for_background(owner, dir)?;
    run_menu(owner, &cm, Some(dir), &[], screen, extended, false, extra)
}

// ---------- the shell menu as data (rendered by the app's own Fluent menu) ----------

/// What a shell menu is built for.
#[derive(Debug, Clone)]
pub enum ShellTarget {
    /// Items of one folder (the selection).
    Items(Vec<PathBuf>),
    /// A single item through its real parent (sidebar entries, drive roots).
    One(PathBuf),
    /// The empty area of a folder.
    Background(PathBuf),
}

/// A menu bitmap as top-down BGRA rows (premultiplied, as the shell hands them out).
///
/// When `monochrome` is true (a 1-bit check-mark bitmap such as 7-Zip's `MenuLogo.bmp`), the
/// bitmap is returned as a mask: 0-bits (foreground ink) are opaque (`alpha = 255`) and 1-bits
/// (background) are transparent (`alpha = 0`), so the menu can tint it in its text colour.
#[derive(Debug, Clone)]
pub struct ShellIcon {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub monochrome: bool,
}

#[derive(Debug, Clone)]
pub struct ShellItem {
    /// Command id for [`invoke`]; 0 for separators and submenus.
    pub id: u32,
    pub label: String,
    /// Text after a tab in the label (shortcut hint), if any.
    pub hint: Option<String>,
    /// Lowercased access key from a single `&` in the raw label (issue 659).
    pub mnemonic: Option<char>,
    /// Canonical verb ("open", "properties", "Windows.ModernShare"…), empty if the handler has none.
    pub verb: String,
    pub icon: Option<ShellIcon>,
    pub enabled: bool,
    pub separator: bool,
    pub children: Vec<ShellItem>,
    /// A submenu [`build_deferring`] left unfilled (the shell fills it when it opens, and that is slow: "Open with" took 70–210 ms):
    /// its items come from [`fill_deferred`] under this number.
    pub deferred: Option<u8>,
}

/// At most this many submenus are left for later in one menu; any more are filled at once, as before.
pub const MAX_DEFERRED: usize = 4;

struct Session {
    id: u64,
    cm: IContextMenu,
    /// Site attached to a background `IContextMenu`, cleared on drop before `cm` releases.
    site: Option<AttachedSite>,
    /// The folder a command runs in (see [`working_dir`]).
    dir: Option<PathBuf>,
    hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    /// The submenus left unfilled, in [`ShellItem::deferred`]'s order: their position in the top level and their menu.
    deferred: Vec<(u32, windows::Win32::UI::WindowsAndMessaging::HMENU)>,
    /// The file type "Open with" lists apps for (see [`open_with_ext`]).
    ext: Option<String>,
    /// The items the menu is for (none for a folder's background): "Open file location" reads a shortcut among them.
    items: Vec<PathBuf>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.site = None;
        unsafe {
            let _ = DestroyMenu(self.hmenu);
        }
    }
}

thread_local! {
    /// The live shell menus, newest last (each kept until invoked or released; the oldest goes when there are more than
    /// `MAX_SESSIONS`). More than one: a menu built ahead of a right click (rustyfiles prepares one while the pointer rests on a file)
    /// must not be thrown away by the next one built.
    static SESSIONS: std::cell::RefCell<Vec<Session>> = const { std::cell::RefCell::new(Vec::new()) };
}
const MAX_SESSIONS: usize = 4;

fn keep_session(s: Session) {
    // Drop evicted sessions after releasing SESSIONS: COM teardown (SetSite(None) / Release)
    // can pump STA messages and re-enter build/release.
    let mut evicted = Vec::new();
    SESSIONS.with(|v| {
        let mut v = v.borrow_mut();
        v.push(s);
        while v.len() > MAX_SESSIONS {
            evicted.push(v.remove(0));
        }
    });
    drop(evicted);
}

fn take_session(id: u64) -> Option<Session> {
    SESSIONS.with(|v| {
        let mut v = v.borrow_mut();
        let i = v.iter().position(|s| s.id == id)?;
        Some(v.remove(i))
    })
}
static NEXT_SESSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The folder a command of `target`'s menu runs in, as Explorer gives it: the items' folder, or the folder itself for its empty area.
/// Without it a command line that works on the current folder ("Run with PowerShell", a script reading files beside it) ran in
/// rustyfiles' own working folder (issue 290).
///
/// A single selected folder is its own: a registry verb written for folder items takes the selected folder from `%V`
/// ("Open with Code", "Open with Zed"), and the shell can expand `%V` from this directory instead of from the item. With the
/// folder above it there, those verbs opened the folder being viewed rather than the selected one (issue 4387). Files, several
/// items and a folder's empty area keep the folder that contains them.
fn working_dir(target: &ShellTarget) -> Option<PathBuf> {
    // (the metadata is read only for a one-item selection: a single file's folder, or a folder itself. When it cannot be read
    // there is no directory to name — guessing the folder above it was the wrong folder of issue 4387.)
    let one = |p: &Path| match std::fs::metadata(p) {
        Ok(meta) if meta.is_dir() => Some(p.to_path_buf()),
        Ok(_) => p.parent().map(Path::to_path_buf),
        Err(e) => {
            log::debug!("working_dir: {p:?}: {e}; no directory");
            None
        }
    };
    match target {
        ShellTarget::Items(items) => match items.as_slice() {
            [item] => one(item),
            _ => items.first().and_then(|p| p.parent()).map(Path::to_path_buf),
        },
        // (a drive root has no parent and is its own folder: metadata says so, as for any folder)
        ShellTarget::One(item) => one(item),
        ShellTarget::Background(dir) => Some(dir.clone()),
    }
}

/// The extension (".jpg") the shell's "Open with" lists apps for: the items' own, when they all have the same one.
fn open_with_ext(target: &ShellTarget) -> Option<String> {
    let ext = |p: &Path| p.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase()));
    match target {
        ShellTarget::Items(items) => {
            let first = ext(items.first()?)?;
            items.iter().all(|p| ext(p).as_ref() == Some(&first)).then_some(first)
        }
        ShellTarget::One(item) => ext(item),
        ShellTarget::Background(_) => None,
    }
}

/// Whether a menu icon has no transparent pixel at all: what the shell's "Open with" gives for a packaged app, its logo on the
/// app's coloured plate (issue 1198).
fn is_opaque(icon: &ShellIcon) -> bool {
    !icon.monochrome && icon.bgra.chunks_exact(4).all(|p| p[3] == 255)
}

/// The package family and the logo file of an icon location as `IAssocHandler` gives it for a packaged app:
/// `@{Microsoft.Paint_11.2609.441.0_x64__8wekyb3d8bbwe?ms-resource://Microsoft.Paint/Files/Assets/PaintAppList.png}` gives
/// (`Microsoft.Paint_8wekyb3d8bbwe`, `Assets/PaintAppList.png`). `None` for a program's (`C:\...\krita.exe`).
fn package_icon_file(location: &str) -> Option<(String, String)> {
    let inner = location.strip_prefix("@{")?.strip_suffix('}')?;
    let (full_name, resource) = inner.split_once('?')?;
    // (a full name is Name_Version_Architecture_ResourceId_PublisherId, and a package name has no "_")
    let parts: Vec<&str> = full_name.split('_').collect();
    let [name, _, _, _, publisher] = parts[..] else { return None };
    let path = resource.strip_prefix("ms-resource://")?;
    let at = path.to_ascii_lowercase().find("/files/")?;
    let file = &path[at + "/files/".len()..];
    (!name.is_empty() && !publisher.is_empty() && !file.is_empty()).then(|| (format!("{name}_{publisher}"), file.to_string()))
}

/// The apps "Open with" lists for `ext`, by the name the menu shows: their icon location.
fn open_with_icon_locations(ext: &str) -> std::collections::HashMap<String, String> {
    use windows::Win32::UI::Shell::{ASSOC_FILTER_NONE, IAssocHandler, SHAssocEnumHandlers};
    let take = |p: windows::core::PWSTR| -> String {
        if p.is_null() {
            return String::new();
        }
        let s = unsafe { p.to_string() }.unwrap_or_default();
        unsafe { CoTaskMemFree(Some(p.0 as _)) };
        s
    };
    let mut out = std::collections::HashMap::new();
    let Ok(en) = (unsafe { SHAssocEnumHandlers(&windows::core::HSTRING::from(ext), ASSOC_FILTER_NONE) }) else {
        return out;
    };
    loop {
        let mut h: [Option<IAssocHandler>; 1] = [None];
        let mut n = 0u32;
        if unsafe { en.Next(&mut h, Some(&mut n)) }.is_err() || n == 0 {
            break;
        }
        let Some(h) = h[0].take() else { break };
        let name = unsafe { h.GetUIName() }.map(take).unwrap_or_default();
        let mut location = windows::core::PWSTR::null();
        let mut index = 0i32;
        if !name.is_empty() && unsafe { h.GetIconLocation(&mut location, &mut index) }.is_ok() {
            out.insert(name, take(location));
        }
    }
    out
}

/// Gives the packaged apps of "Open with" their transparent logo in place of the one on a coloured plate the shell draws
/// (issue 1198). "Open with" is the list that holds the shell's "openas" ("Choose another app"); in it, only an icon with no
/// transparent pixel is replaced, and only by the unplated file of the app of that name: a program's icon, or a package without
/// such a file, stays as the shell gave it. The apps are asked for (some 40 ms) only when there is such an icon.
fn unplate_app_icons(items: &mut [ShellItem], ext: &str) {
    if items.iter().any(|it| it.verb.eq_ignore_ascii_case("openas")) && items.iter().any(|it| it.icon.as_ref().is_some_and(is_opaque)) {
        let locations = open_with_icon_locations(ext);
        // (the menu draws its icons 16 px big: the file for the system's scale, so that it is not blown up from 16 px)
        let px = (16 * unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() }.max(96)).div_ceil(96);
        for it in items.iter_mut().filter(|it| it.icon.as_ref().is_some_and(is_opaque)) {
            let Some((family, file)) = locations.get(&it.label).and_then(|l| package_icon_file(l)) else { continue };
            // (straight alpha, as the PNG has it: what the menu's renderer blends)
            if let Some(b) = crate::dock::iconload::package_unplated_file(&family, &file, px) {
                it.icon = Some(ShellIcon { width: b.width, height: b.height, bgra: b.data, monochrome: false });
            }
        }
    }
    for it in items.iter_mut() {
        unplate_app_icons(&mut it.children, ext);
    }
}

fn context_menu_for(owner: HWND, target: &ShellTarget) -> anyhow::Result<(IContextMenu, bool, Option<AttachedSite>)> {
    Ok(match target {
        ShellTarget::Items(items) => (menu_for_items(owner, items)?, true, None),
        ShellTarget::One(item) => (menu_for_one(owner, item)?, false, None),
        ShellTarget::Background(dir) => {
            let (cm, site) = menu_for_background(owner, dir)?;
            (cm, false, site)
        }
    })
}

/// Builds the shell menu for `target` and returns it as data plus a session id for
/// [`invoke`]. Submenus that fill themselves on demand (Send to, Open with…) are initialised
/// here. Call on the shell STA thread.
pub fn build(owner: HWND, target: &ShellTarget, extended: bool) -> anyhow::Result<(u64, Vec<ShellItem>)> {
    build_ex(owner, target, extended, false)
}

/// [`build`], leaving for later the first-level submenus the shell fills only when they open ("Open with", "Cast to device"): they
/// come back with [`ShellItem::deferred`] set and no items, and [`fill_deferred`] fills them. Call on the shell STA thread.
pub fn build_deferring(owner: HWND, target: &ShellTarget) -> anyhow::Result<(u64, Vec<ShellItem>)> {
    build_ex(owner, target, false, true)
}

/// Fills the submenus [`build_deferring`] left for later in session `session`: (their [`ShellItem::deferred`] number, their
/// items). Call on the shell STA thread, after `build_deferring`.
pub fn fill_deferred(session: u64) -> anyhow::Result<Vec<(u8, Vec<ShellItem>)>> {
    // The session's parts are copied out and SESSIONS is let go before any handler runs: a handler that pumps messages (the same
    // reason `keep_session` drops outside the borrow) can re-enter `build` and `keep_session`, and that borrow_mut panicked with
    // "already borrowed" while this one was held (issue 4630, right click on an app of shell:AppsFolder, "Show more options").
    let (cm, deferred, ext) = SESSIONS.with(|v| {
        let v = v.borrow();
        let s = v.iter().find(|s| s.id == session).ok_or_else(|| anyhow::anyhow!("menu session expired"))?;
        Ok::<_, anyhow::Error>((s.cm.clone(), s.deferred.clone(), s.ext.clone()))
    })?;
    let cm3: Option<IContextMenu3> = cm.cast().ok();
    let cm2: Option<IContextMenu2> = cm.cast().ok();
    let mut out = Vec::new();
    for (k, &(pos, sub)) in deferred.iter().enumerate() {
        unsafe {
            init_submenu(cm3.as_ref(), cm2.as_ref(), sub, pos);
            let mut children = read_menu(&cm, cm3.as_ref(), cm2.as_ref(), sub, 1, None);
            trim_separators(&mut children);
            if let Some(ext) = &ext {
                unplate_app_icons(&mut children, ext);
            }
            out.push((k as u8, children));
        }
    }
    // a submenu filled now may have loaded handlers of its own: kept loaded as well (issue 605)
    crate::extpin::pin_loaded();
    Ok(out)
}

/// Lets a submenu that fills itself when it opens (Send to, Open with…) do so.
unsafe fn init_submenu(
    cm3: Option<&IContextMenu3>,
    cm2: Option<&IContextMenu2>,
    sub: windows::Win32::UI::WindowsAndMessaging::HMENU,
    pos: u32,
) {
    let (wp, lp) = (WPARAM(sub.0 as usize), LPARAM(pos as isize));
    unsafe {
        if let Some(c3) = cm3 {
            let mut res = LRESULT(0);
            let _ = c3.HandleMenuMsg2(WM_INITMENUPOPUP, wp, lp, Some(&mut res));
        } else if let Some(c2) = cm2 {
            let _ = c2.HandleMenuMsg(WM_INITMENUPOPUP, wp, lp);
        }
    }
}

/// Verbs of the rows that are greyed out for a reason of their own (nothing to paste, read-only…), not because their state is
/// still to come: a menu with only those greyed rows is not waited for.
const PLAIN_GREY_VERBS: &[&str] = &["cut", "copy", "paste", "pastelink", "delete", "rename", "undelete", "link"];

/// Whether a greyed-out leaf row may be one whose state is still to come (see `build_ex`).
fn needs_state_wait(items: &[ShellItem]) -> bool {
    items.iter().any(|i| {
        if i.separator {
            return false;
        }
        if i.children.is_empty() && i.deferred.is_none() {
            i.id != 0 && !i.enabled && !PLAIN_GREY_VERBS.contains(&i.verb.to_ascii_lowercase().as_str())
        } else {
            needs_state_wait(&i.children)
        }
    })
}

/// Copies the `enabled` of the rows of `fresh` (same menu read again) onto `items`, by command id.
fn apply_states(items: &mut [ShellItem], fresh: &[ShellItem]) {
    for i in items.iter_mut() {
        if i.id != 0 {
            if let Some(f) = fresh.iter().find(|f| f.id == i.id) {
                i.enabled = f.enabled;
            }
        }
        if !i.children.is_empty() {
            let kids: Vec<&ShellItem> = fresh.iter().filter(|f| f.label == i.label).flat_map(|f| f.children.iter()).collect();
            let kids: Vec<ShellItem> = kids.into_iter().cloned().collect();
            apply_states(&mut i.children, &kids);
        }
    }
}

/// Lets the messages of this thread run for `ms` milliseconds, so handlers that post their work here can finish it.
fn pump_messages_for(ms: u64) {
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage};
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn trim_separators(items: &mut Vec<ShellItem>) {
    while items.first().is_some_and(|c| c.separator) {
        items.remove(0);
    }
    while items.last().is_some_and(|c| c.separator) {
        items.pop();
    }
}

/// Flags for `IContextMenu::QueryContextMenu`.
///
/// `CMF_ASYNCVERBSTATE` is only passed on Windows 11: Explorer asks for it so Windows omits commands registered for Windows 11's
/// new menu (e.g. Bandizip's "Bandizip >" over its own classic rows). On Windows 10 there is no new menu, so omitting the flag
/// lets `DefContextMenu` compute `IExplorerCommand` states synchronously without putting items in greyed out first.
fn query_flags(can_rename: bool, extended: bool, is_win11: bool) -> u32 {
    let mut flags = CMF_NORMAL | CMF_EXPLORE;
    if is_win11 {
        flags |= CMF_ASYNCVERBSTATE;
    }
    if can_rename {
        flags |= CMF_CANRENAME;
    }
    if extended {
        flags |= CMF_EXTENDEDVERBS;
    }
    flags
}

fn build_ex(owner: HWND, target: &ShellTarget, extended: bool, defer: bool) -> anyhow::Result<(u64, Vec<ShellItem>)> {
    let (cm, can_rename, site) = context_menu_for(owner, target)?;
    unsafe {
        let hmenu = CreatePopupMenu()?;
        let is_win11 = crate::osver::is_win11();
        let flags = query_flags(can_rename, extended, is_win11);
        if let Err(e) = cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, flags).ok() {
            let _ = DestroyMenu(hmenu);
            return Err(e.into());
        }
        let cm3: Option<IContextMenu3> = cm.cast().ok();
        let cm2: Option<IContextMenu2> = cm.cast().ok();
        // The menu itself is "opened" before it is read, as Windows does for Explorer's (TrackPopupMenu sends WM_INITMENUPOPUP for
        // the top menu too): asked for with CMF_ASYNCVERBSTATE, a command whose state comes later (Notepad++'s "Edit with
        // Notepad++", New+, WPS) is put in greyed out and only takes its real state then. Only the submenus got the message, so on
        // some PCs those rows stayed grey in rustyfiles while File Explorer's menu had them working (issues 1713, 1793).
        init_submenu(cm3.as_ref(), cm2.as_ref(), hmenu, 0);
        let mut deferred = Vec::new();
        let mut items = read_menu(&cm, cm3.as_ref(), cm2.as_ref(), hmenu, 0, defer.then_some(&mut deferred));
        // A command asked for with CMF_ASYNCVERBSTATE is put in greyed out and gets its real state a moment later, from the
        // handler's own thread, on the live menu: File Explorer shows the menu long enough to see it, a menu read once does not.
        // Notepad++'s "Edit with Notepad++" stayed grey this way on some PCs (issues 1713, 1793, 2599). Poll in short steps and
        // return as soon as all greyed-out async items have updated.
        if is_win11 && !items.is_empty() && needs_state_wait(&items) {
            const STEP_MS: u64 = 25;
            // (a row that never leaves grey holds the whole menu back this long)
            const MAX_WAIT_MS: u64 = 300;
            let mut waited = 0;
            while waited < MAX_WAIT_MS && needs_state_wait(&items) {
                pump_messages_for(STEP_MS);
                waited += STEP_MS;
                let fresh = read_menu(&cm, cm3.as_ref(), cm2.as_ref(), hmenu, 0, None);
                apply_states(&mut items, &fresh);
            }
        }
        let ext = open_with_ext(target);
        if let Some(ext) = &ext {
            unplate_app_icons(&mut items, ext);
        }
        // the handlers are loaded now: keep them loaded (a handler unloaded under its own objects ends the process, issue 605)
        crate::extpin::pin_loaded();
        let id = NEXT_SESSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        keep_session(Session { id, cm, site, dir: working_dir(target), hmenu, deferred, ext, items: target_items(target) });
        Ok((id, items))
    }
}

/// Runs command `id` of session `session` (from [`build`]). `screen` is where the menu was
/// opened (some handlers place their UI there). Call on the shell STA thread.
pub fn invoke(owner: HWND, session: u64, id: u32, screen: (i32, i32)) -> anyhow::Result<MenuOutcome> {
    let Some(s) = take_session(session) else {
        anyhow::bail!("menu session expired");
    };
    let r = invoke_offset(owner, &s.cm, s.dir.as_deref(), &s.items, id - 1, screen, false);
    drop(s);
    crate::extpin::pin_loaded();
    r
}

/// Drops the live session `session` (menu closed without choosing a shell command).
pub fn release(session: u64) {
    drop(take_session(session));
}

/// Invokes a canonical verb ("properties", "Windows.ModernShare", "openas"…) on `target`
/// without showing a menu. Call on the shell STA thread.
pub fn invoke_verb(owner: HWND, target: &ShellTarget, verb: &str, screen: (i32, i32)) -> anyhow::Result<()> {
    let (cm, _, _site) = context_menu_for(owner, target)?;
    unsafe {
        // handlers only answer verbs after QueryContextMenu
        let hmenu = CreatePopupMenu()?;
        let _ = cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_NORMAL | CMF_EXPLORE);
        let verb_a = std::ffi::CString::new(verb).unwrap_or_default();
        let verb_w = wide(verb);
        let dir = working_dir(target);
        let dir_a = dir.as_ref().filter(|d| d.to_string_lossy().is_ascii()).and_then(|d| std::ffi::CString::new(d.to_string_lossy().as_bytes()).ok());
        let dir_w = dir.as_ref().map(|d| wide(d));
        let info = CMINVOKECOMMANDINFOEX {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
            hwnd: owner,
            lpDirectory: dir_a.as_ref().map_or(PCSTR::null(), |d| PCSTR(d.as_ptr() as *const u8)),
            lpDirectoryW: dir_w.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
            lpVerb: PCSTR(verb_a.as_ptr() as *const u8),
            lpVerbW: PCWSTR(verb_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ptInvoke: POINT { x: screen.0, y: screen.1 },
            ..Default::default()
        };
        let r = cm.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO);
        let _ = DestroyMenu(hmenu);
        crate::extpin::pin_loaded();
        r.map_err(Into::into)
    }
}

/// Runs the default command of `target`'s shell menu (what a double click on it does), for all its items at once: File Explorer
/// hands a selection to the program this way, and a player that keeps one copy running gets every file of it (issue 1363). Call on
/// the shell STA thread.
pub fn invoke_default(owner: HWND, target: &ShellTarget) -> anyhow::Result<()> {
    use windows::Win32::UI::Shell::CMF_DEFAULTONLY;
    use windows::Win32::UI::WindowsAndMessaging::{GMDI_GOINTOPOPUPS, GetMenuDefaultItem};
    let (cm, _, _site) = context_menu_for(owner, target)?;
    let dir = working_dir(target);
    unsafe {
        let hmenu = CreatePopupMenu()?;
        let _ = cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_DEFAULTONLY);
        let id = GetMenuDefaultItem(hmenu, 0, GMDI_GOINTOPOPUPS);
        let r = if id == u32::MAX || id == 0 {
            Err(anyhow::anyhow!("the shell menu has no default command"))
        } else {
            invoke_offset(owner, &cm, dir.as_deref(), &[], id - 1, (0, 0), false).map(|_| ())
        };
        let _ = DestroyMenu(hmenu);
        crate::extpin::pin_loaded();
        r
    }
}

fn verb_of(cm: &IContextMenu, offset: usize) -> String {
    let mut buf = [0u16; 256];
    unsafe {
        cm.GetCommandString(offset, GCS_VERBW, None, PSTR(buf.as_mut_ptr() as *mut u8), buf.len() as u32)
            .ok()
            .map(|_| crate::wide::from_wide(&buf))
            .unwrap_or_default()
    }
}

/// The items a menu target is for (none for a background).
fn target_items(target: &ShellTarget) -> Vec<PathBuf> {
    match target {
        ShellTarget::Items(v) => v.clone(),
        ShellTarget::One(p) => vec![p.clone()],
        ShellTarget::Background(_) => Vec::new(),
    }
}

/// Where "Open file location" goes for the file at `path`: a shortcut's target when it is a file or folder that exists (that is what
/// Windows' own command shows), and `path` itself otherwise. Reads the .lnk, so it is COM: call it on the shell thread.
pub fn open_location(path: &Path) -> PathBuf {
    if !is_shortcut(path) {
        return path.to_path_buf();
    }
    match crate::shortcut::resolve(path) {
        Ok(info) if !info.target.as_os_str().is_empty() && info.target.exists() => info.target,
        _ => path.to_path_buf(),
    }
}

/// Where "Open file location" goes for `items`: the target of a single shortcut, when it is a file or folder that exists. Anything
/// else (several items, a shortcut to a Control Panel item, a target that is gone) is left to Windows' own command.
fn shortcut_location(items: &[PathBuf]) -> Option<PathBuf> {
    let [one] = items else { return None };
    let target = open_location(one);
    (target != *one).then_some(target)
}

fn is_shortcut(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
}

/// Whether the shell's own "New > Folder" is the app's to carry out: a folder's menu (no items) that the app added its own rows to.
fn new_folder_is_ours(verb: &str, items: &[PathBuf], own_rows: bool) -> bool {
    own_rows && items.is_empty() && verb.eq_ignore_ascii_case("NewFolder")
}

/// The extension of the file a command makes when it is an item of the shell's New menu that makes a file, chosen in a folder's menu
/// that the app added its own rows to (as [`new_folder_is_ours`]). Windows gives those items the extension as their verb (".txt",
/// ".docx"; the folder and the shortcut wizard are "NewFolder" and "NewLink"; measured on Windows 11 26300).
fn new_file_ext<'a>(verb: &'a str, items: &[PathBuf], own_rows: bool) -> Option<&'a str> {
    let ext = verb.strip_prefix('.')?;
    (own_rows && items.is_empty() && !ext.is_empty() && !ext.contains(['.', '/', '\\'])).then_some(ext)
}

/// The names of the files in `dir` that end in `.ext`, in any letter case (none when the folder cannot be read).
fn names_with_ext(dir: &Path, ext: &str) -> std::collections::HashSet<std::ffi::OsString> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Default::default() };
    rd.flatten()
        .map(|e| e.file_name())
        .filter(|n| Path::new(n).extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)))
        .collect()
}

/// The file a New item made: the one name `after` has that `before` did not. None when there is none, or more than one (another
/// program wrote into the folder meanwhile): no rename box then, rather than one on the wrong file.
fn made_file(before: &std::collections::HashSet<std::ffi::OsString>, after: std::collections::HashSet<std::ffi::OsString>) -> Option<std::ffi::OsString> {
    let mut new = after.into_iter().filter(|n| !before.contains(n));
    let one = new.next()?;
    new.next().is_none().then_some(one)
}

fn invoke_offset(owner: HWND, cm: &IContextMenu, dir: Option<&Path>, items: &[PathBuf], offset: u32, (x, y): (i32, i32), own_rows: bool) -> anyhow::Result<MenuOutcome> {
    let verb = verb_of(cm, offset as usize);
    if verb.eq_ignore_ascii_case("rename") {
        return Ok(MenuOutcome::Rename);
    }
    if dir.is_some() && new_folder_is_ours(&verb, items, own_rows) {
        return Ok(MenuOutcome::NewFolder);
    }
    // ("opencontaining" is the verb Windows gives a shortcut's "Open file location", measured on Windows 11 26300)
    if verb.eq_ignore_ascii_case("opencontaining")
        && let Some(target) = shortcut_location(items)
    {
        return Ok(MenuOutcome::OpenLocation(target));
    }
    // (the ANSI copy only for an ASCII path: other text would reach an ANSI handler as UTF-8 bytes; Unicode handlers read the W one)
    let dir_a = dir.filter(|d| d.to_string_lossy().is_ascii()).and_then(|d| std::ffi::CString::new(d.to_string_lossy().as_bytes()).ok());
    let dir_w = dir.map(|d| wide(d));
    let info = CMINVOKECOMMANDINFOEX {
        lpDirectory: dir_a.as_ref().map_or(PCSTR::null(), |d| PCSTR(d.as_ptr() as *const u8)),
        lpDirectoryW: dir_w.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
        hwnd: owner,
        lpVerb: PCSTR(offset as usize as *const u8),
        lpVerbW: PCWSTR(offset as usize as *const u16),
        nShow: SW_SHOWNORMAL.0,
        ptInvoke: POINT { x, y },
        ..Default::default()
    };
    // A New item that makes a file: the names before the command, to find the file it makes. Windows makes it before InvokeCommand
    // returns (measured), and names it in the user's language ("New Text Document.txt", "... (2).txt"), so it is found, not guessed.
    let new_file = dir.zip(new_file_ext(&verb, items, own_rows)).map(|(d, ext)| (d, ext.to_owned(), names_with_ext(d, ext)));
    unsafe { cm.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO) }?;
    if let Some((d, ext, before)) = new_file
        && let Some(name) = made_file(&before, names_with_ext(d, &ext))
    {
        return Ok(MenuOutcome::NewFile(d.join(name)));
    }
    Ok(MenuOutcome::Invoked(verb))
}

/// Parses a Win32 menu item label such as `"&Open\tCtrl+O"` or `"반디집(&G)"` into
/// `(cleaned_label, shortcut_hint, access_key)`. `"&&"` stays a literal ampersand.
pub fn parse_label(raw: &str) -> (String, Option<String>, Option<char>) {
    let (text, hint) = match raw.split_once('\t') {
        Some((t, h)) => (t, Some(h.trim().to_string()).filter(|h| !h.is_empty())),
        None => (raw, None),
    };
    let mut out = String::with_capacity(text.len());
    let mut mnemonic = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                out.push('&');
            } else if mnemonic.is_none()
                && let Some(&next) = chars.peek()
                && next.is_alphanumeric()
            {
                mnemonic = next.to_lowercase().next();
            }
            continue;
        }
        out.push(c);
    }
    (out.trim().to_string(), hint, mnemonic)
}

/// "&Open\tCtrl+O" → ("Open", Some("Ctrl+O")); "&&" stays a literal ampersand.
pub fn clean_label(raw: &str) -> (String, Option<String>) {
    let (label, hint, _) = parse_label(raw);
    (label, hint)
}

unsafe fn read_menu(
    cm: &IContextMenu,
    cm3: Option<&IContextMenu3>,
    cm2: Option<&IContextMenu2>,
    hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU,
    depth: u32,
    // (the top level only) where to leave for later the submenus the shell fills when they open: see `build_deferring`
    mut defer: Option<&mut Vec<(u32, windows::Win32::UI::WindowsAndMessaging::HMENU)>>,
) -> Vec<ShellItem> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMenuItemCount, GetMenuItemInfoW, MENUITEMINFOW, MFS_DISABLED, MFT_OWNERDRAW, MFT_SEPARATOR, MIIM_BITMAP,
        MIIM_CHECKMARKS, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MIIM_SUBMENU,
    };
    use windows::core::PWSTR;
    let mut out = Vec::new();
    let n = unsafe { GetMenuItemCount(Some(hmenu)) };
    for i in 0..n.max(0) {
        let mut buf = [0u16; 512];
        let mut mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_FTYPE | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_STRING | MIIM_BITMAP | MIIM_CHECKMARKS,
            dwTypeData: PWSTR(buf.as_mut_ptr()),
            cch: (buf.len() - 1) as u32,
            ..Default::default()
        };
        if unsafe { GetMenuItemInfoW(hmenu, i as u32, true, &mut mii) }.is_err() {
            continue;
        }
        if mii.fType.contains(MFT_SEPARATOR) {
            out.push(ShellItem {
                id: 0,
                label: String::new(),
                hint: None,
                mnemonic: None,
                verb: String::new(),
                icon: None,
                enabled: false,
                separator: true,
                children: Vec::new(),
                deferred: None,
            });
            continue;
        }
        let raw = String::from_utf16_lossy(&buf[..(mii.cch as usize).min(buf.len())]);
        let (label, hint, mnemonic) = parse_label(&raw);
        if label.is_empty() || mii.fType.contains(MFT_OWNERDRAW) && label.is_empty() {
            continue;
        }
        let mut children = Vec::new();
        if !mii.hSubMenu.is_invalid() {
            if depth >= 3 {
                continue;
            }
            // A submenu the shell fills only when it opens holds, until then, one item that repeats its own name ("Open with",
            // "Cast to device"). Filling it is what is slow: left for later (`fill_deferred`).
            if let Some(list) = defer.as_deref_mut()
                && list.len() < MAX_DEFERRED
                && unsafe { is_placeholder_submenu(mii.hSubMenu, &raw) }
            {
                let k = list.len() as u8;
                list.push((i as u32, mii.hSubMenu));
                let verb = if (1..=0x7FFF).contains(&mii.wID) { verb_of(cm, (mii.wID - 1) as usize) } else { String::new() };
                out.push(ShellItem {
                    id: 0,
                    label,
                    hint,
                    mnemonic,
                    verb,
                    icon: unsafe { item_icon(&mii) },
                    enabled: !mii.fState.contains(MFS_DISABLED),
                    separator: false,
                    children: Vec::new(),
                    deferred: Some(k),
                });
                continue;
            }
            // let lazily filled submenus (Send to, Open with…) populate themselves
            unsafe { init_submenu(cm3, cm2, mii.hSubMenu, i as u32) };
            children = unsafe { read_menu(cm, cm3, cm2, mii.hSubMenu, depth + 1, None) };
            // trim separators at the ends / empty submenus
            trim_separators(&mut children);
            if children.is_empty() {
                continue;
            }
        }
        let id = if mii.hSubMenu.is_invalid() && (1..=0x7FFF).contains(&mii.wID) { mii.wID } else { 0 };
        if id == 0 && children.is_empty() {
            continue;
        }
        let verb = if id > 0 { verb_of(cm, (id - 1) as usize) } else { String::new() };
        out.push(ShellItem {
            id,
            label,
            hint,
            mnemonic,
            verb,
            icon: unsafe { item_icon(&mii) },
            enabled: !mii.fState.contains(MFS_DISABLED),
            separator: false,
            children,
            deferred: None,
        });
    }
    out
}

/// Whether `sub`, not yet opened, holds only the one item the shell puts in a submenu it fills when it opens: an item with the
/// submenu's own name (`parent_raw`, the parent item's text as the menu has it).
unsafe fn is_placeholder_submenu(sub: windows::Win32::UI::WindowsAndMessaging::HMENU, parent_raw: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, GetMenuItemInfoW, MENUITEMINFOW, MIIM_STRING};
    unsafe {
        if GetMenuItemCount(Some(sub)) != 1 {
            return false;
        }
        let mut buf = [0u16; 512];
        let mut mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STRING,
            dwTypeData: windows::core::PWSTR(buf.as_mut_ptr()),
            cch: (buf.len() - 1) as u32,
            ..Default::default()
        };
        if GetMenuItemInfoW(sub, 0, true, &mut mii).is_err() {
            return false;
        }
        let text = String::from_utf16_lossy(&buf[..(mii.cch as usize).min(buf.len())]);
        !text.is_empty() && text == parent_raw
    }
}

/// An item's picture: its item bitmap, or else the check-mark bitmap that some handlers
/// (7-Zip, issue 397) set as their icon, which Explorer shows the same way. Standard Windows
/// check marks leave `hbmpChecked` and `hbmpUnchecked` null; a real bitmap placed there —
/// including 7-Zip's 1-bit `MenuLogo.bmp` — is an icon supplied by the handler.
unsafe fn item_icon(mii: &windows::Win32::UI::WindowsAndMessaging::MENUITEMINFOW) -> Option<ShellIcon> {
    use windows::Win32::UI::WindowsAndMessaging::MFS_CHECKED;
    let mark = if mii.fState.contains(MFS_CHECKED) { mii.hbmpChecked } else { mii.hbmpUnchecked };
    unsafe { bitmap_bgra(mii.hbmpItem).or_else(|| bitmap_bgra(mark)) }
}

/// Reads a menu item bitmap as BGRA. Special `HBMMENU_*` values (owner-drawn callbacks,
/// system glyphs) yield `None`.
unsafe fn bitmap_bgra(hbm: windows::Win32::Graphics::Gdi::HBITMAP) -> Option<ShellIcon> {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits, GetObjectW, HGDIOBJ, ReleaseDC,
    };
    let raw = hbm.0 as isize;
    if (-1..=11).contains(&raw) {
        return None;
    }
    let mut bm = BITMAP::default();
    if unsafe { GetObjectW(HGDIOBJ(hbm.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) } == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if bm.bmBitsPixel == 0 || w <= 0 || h <= 0 || w > 256 || h > 256 {
        return None;
    }
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let hdc = unsafe { GetDC(None) };
    let lines = unsafe { GetDIBits(hdc, hbm, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS) };
    unsafe {
        ReleaseDC(None, hdc);
    }
    if lines == 0 {
        return None;
    }
    let monochrome = bm.bmBitsPixel == 1;
    if monochrome {
        // Windows draws 1-bit check-mark bitmaps (7-Zip's MenuLogo.bmp) using the menu's own
        // colours: 0-bits (black) in the text colour and 1-bits (white) as the background.
        // Return a mask with transparent white pixels and opaque black pixels so both light and
        // dark menus can tint it cleanly in their text colour (issue 397).
        for p in buf.chunks_exact_mut(4) {
            if p[0] > 127 {
                p.copy_from_slice(&[0, 0, 0, 0]);
            } else {
                p.copy_from_slice(&[0, 0, 0, 255]);
            }
        }
    } else if bm.bmBitsPixel < 32 || buf.chunks_exact(4).all(|p| p[3] == 0) {
        // bitmaps without an alpha channel come back with alpha 0 everywhere
        for p in buf.chunks_exact_mut(4) {
            p[3] = 255;
        }
    }
    Some(ShellIcon { width: w as u32, height: h as u32, bgra: buf, monochrome })
}

fn run_menu(
    owner: HWND,
    cm: &IContextMenu,
    dir: Option<&Path>,
    items: &[PathBuf],
    (x, y): (i32, i32),
    extended: bool,
    can_rename: bool,
    extra: &[ExtraItem],
) -> anyhow::Result<MenuOutcome> {
    unsafe {
        let hmenu = CreatePopupMenu()?;
        let flags = query_flags(can_rename, extended, crate::osver::is_win11());
        if let Err(e) = cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, flags).ok() {
            let _ = DestroyMenu(hmenu);
            return Err(e.into());
        }
        insert_extras(hmenu, extra);
        crate::extpin::pin_loaded();

        let cm2: Option<IContextMenu2> = cm.cast().ok();
        let cm3: Option<IContextMenu3> = cm.cast().ok();
        MENU_HOOK.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |msg: u32, wp: WPARAM, lp: LPARAM| -> Option<LRESULT> {
                match msg {
                    WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR => {
                        if let Some(c3) = &cm3 {
                            let mut res = LRESULT(0);
                            if c3.HandleMenuMsg2(msg, wp, lp, Some(&mut res)).is_ok() {
                                return Some(res);
                            }
                        } else if let Some(c2) = &cm2 {
                            if c2.HandleMenuMsg(msg, wp, lp).is_ok() {
                                return Some(LRESULT(0));
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }));
        });

        let _ = SetForegroundWindow(owner);
        crate::menu_theme::apply();
        let cmd = TrackPopupMenuEx(hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, owner, None);
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        MENU_HOOK.with(|h| *h.borrow_mut() = None);

        let id = cmd.0 as u32;
        let result = if id == 0 {
            Ok(MenuOutcome::Dismissed)
        } else if id >= EXTRA_BASE {
            Ok(MenuOutcome::Custom(id - EXTRA_BASE))
        } else {
            invoke_offset(owner, cm, dir, items, id - 1, (x, y), !extra.is_empty())
        };
        let _ = DestroyMenu(hmenu);
        // (submenus filled while it was open and the command itself may have loaded more)
        crate::extpin::pin_loaded();
        result
    }
}

/// A menu row's words as people read them: no `&` accelerator mark, no `\t` shortcut, any letter case.
pub fn plain_label(s: &str) -> String {
    s.split('\t').next().unwrap_or("").replace('&', "").trim().to_lowercase()
}

/// The entries of `extra` that Windows' menu does not already have under the same words (`existing`, as [`plain_label`] gives
/// them). Issue 446: with Windows Terminal installed, its own "Open in Terminal" stood above ours, "Open in terminal".
pub fn extras_not_in(extra: &[ExtraItem], existing: &[String]) -> Vec<ExtraItem> {
    extra.iter().filter(|it| !existing.contains(&plain_label(&it.label))).cloned().collect()
}

/// The words of every row of a menu, as [`plain_label`] gives them.
fn labels_of(hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU) -> Vec<String> {
    use windows::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, GetMenuStringW, MF_BYPOSITION};
    let n = unsafe { GetMenuItemCount(Some(hmenu)) }.max(0);
    (0..n)
        .map(|i| {
            let mut buf = [0u16; 260];
            // SAFETY: a live menu of this thread, asked for one row's text into a buffer of the size given
            let len = unsafe { GetMenuStringW(hmenu, i as u32, Some(&mut buf), MF_BYPOSITION) }.max(0) as usize;
            plain_label(&String::from_utf16_lossy(&buf[..len.min(buf.len())]))
        })
        .collect()
}

/// Puts our own entries into Windows' menu (see [`extras_place`] for where), less those it already has (see [`extras_not_in`]).
fn insert_extras(hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU, extra: &[ExtraItem]) {
    let extra = extras_not_in(extra, &labels_of(hmenu));
    if extra.is_empty() {
        return;
    }
    let (at, before, after) = extras_place(&separators_of(hmenu));
    let mut i = at as u32;
    // SAFETY: `hmenu` is a live menu of this thread, and every label is a zero-ended string that outlives its call
    unsafe {
        if before {
            let _ = InsertMenuW(hmenu, i, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
            i += 1;
        }
        for it in &extra {
            let label = crate::wide::wide(&it.label);
            let mut f = MF_BYPOSITION | MF_STRING;
            if !it.enabled {
                f |= MF_GRAYED;
            }
            let _ = InsertMenuW(hmenu, i, f, (EXTRA_BASE + it.id) as usize, PCWSTR(label.as_ptr()));
            i += 1;
        }
        if after {
            let _ = InsertMenuW(hmenu, i, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
        }
    }
}

/// Which rows of a menu are separators, top to bottom.
fn separators_of(hmenu: windows::Win32::UI::WindowsAndMessaging::HMENU) -> Vec<bool> {
    use windows::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, GetMenuItemInfoW, MENUITEMINFOW, MFT_SEPARATOR, MIIM_FTYPE};
    let n = unsafe { GetMenuItemCount(Some(hmenu)) }.max(0);
    (0..n)
        .map(|i| {
            let mut mii = MENUITEMINFOW { cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32, fMask: MIIM_FTYPE, ..Default::default() };
            // SAFETY: `mii` is a MENUITEMINFOW of the size it states, asked for its type only
            unsafe { GetMenuItemInfoW(hmenu, i as u32, true, &mut mii) }.is_ok() && mii.fType.contains(MFT_SEPARATOR)
        })
        .collect()
}

/// Where our own entries go in Windows' menu: the row they start at, and whether a separator goes before and after them.
///
/// WHY (issue 310): they were put at the very top, so the commands of the file's own type (Install, Mount, Open, Extract All: the
/// menu's first block, the ones people look for first) came second, below Copy path, Compress and Tag. They follow that block now.
fn extras_place(separators: &[bool]) -> (usize, bool, bool) {
    match separators.iter().position(|s| *s) {
        // (a menu that starts with a separator, or an empty one, has no first block to keep above them)
        Some(0) => (0, false, true),
        None if separators.is_empty() => (0, false, false),
        // below the first block: a separator of our own, and the menu's own one closes them
        Some(first) => (first, true, false),
        None => (separators.len(), true, false),
    }
}

/// A plain popup menu of app items at `screen` (no shell items). Returns the chosen id.
/// Call on the shell STA thread with its owner window.
pub fn show_simple(owner: HWND, screen: (i32, i32), items: &[ExtraItem]) -> Option<u32> {
    unsafe {
        let hmenu = CreatePopupMenu().ok()?;
        for (i, it) in items.iter().enumerate() {
            if it.label == "-" {
                let _ = InsertMenuW(hmenu, i as u32, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
                continue;
            }
            let label = crate::wide::wide(&it.label);
            let mut f = MF_BYPOSITION | MF_STRING;
            if !it.enabled {
                f |= MF_GRAYED;
            }
            let _ = InsertMenuW(hmenu, i as u32, f, (EXTRA_BASE + it.id) as usize, PCWSTR(label.as_ptr()));
        }
        let _ = SetForegroundWindow(owner);
        crate::menu_theme::apply();
        let cmd = TrackPopupMenuEx(hmenu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, screen.0, screen.1, owner, None);
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);
        let id = cmd.0 as u32;
        (id >= EXTRA_BASE).then(|| id - EXTRA_BASE)
    }
}

#[cfg(test)]
mod tests {

    /// Issue 2544: the shell's New > Folder is the app's only in a folder's menu (no items) where the app has rows of its own.
    #[test]
    fn the_shells_new_folder_is_ours_only_in_a_folders_own_menu() {
        let none: [std::path::PathBuf; 0] = [];
        assert!(super::new_folder_is_ours("NewFolder", &none, true));
        assert!(super::new_folder_is_ours("newfolder", &none, true));
        assert!(!super::new_folder_is_ours("NewFolder", &none, false), "a menu with no rows of the app's: the shell's stays");
        assert!(!super::new_folder_is_ours("NewFolder", &[std::path::PathBuf::from("C:/a")], true), "an item's menu has no New");
        assert!(!super::new_folder_is_ours("NewLink", &none, true));
    }

    /// Issue 2544: a New item that makes a file is known by its verb, the extension, in a folder's menu with the app's rows.
    #[test]
    fn a_new_file_item_is_known_by_its_extension_verb() {
        let none: [std::path::PathBuf; 0] = [];
        assert_eq!(super::new_file_ext(".txt", &none, true), Some("txt"));
        assert_eq!(super::new_file_ext(".docx", &none, true), Some("docx"));
        assert_eq!(super::new_file_ext(".txt", &none, false), None, "a menu with no rows of the app's");
        assert_eq!(super::new_file_ext(".txt", &[std::path::PathBuf::from("C:/a")], true), None, "an item's menu has no New");
        for verb in ["NewFolder", "NewLink", "open", "", ".", "..", ".tar.gz", "./x", ".\\x"] {
            assert_eq!(super::new_file_ext(verb, &none, true), None, "{verb:?}");
        }
    }

    /// The file a New item made is the one new name; none when nothing new came, or when two did (someone else wrote meanwhile).
    #[test]
    fn the_made_file_is_the_one_new_name() {
        let set = |names: &[&str]| names.iter().map(std::ffi::OsString::from).collect::<std::collections::HashSet<_>>();
        let before = set(&["New Text Document.txt", "notes.txt"]);
        assert_eq!(super::made_file(&before, set(&["New Text Document.txt", "notes.txt", "New Text Document (2).txt"])), Some("New Text Document (2).txt".into()));
        assert_eq!(super::made_file(&set(&[]), set(&["Nuevo documento de texto.txt"])), Some("Nuevo documento de texto.txt".into()));
        assert_eq!(super::made_file(&before, before.clone()), None);
        assert_eq!(super::made_file(&before, set(&["New Text Document.txt"])), None, "a file gone is not a file made");
        assert_eq!(super::made_file(&before, set(&["New Text Document.txt", "notes.txt", "a.txt", "b.txt"])), None);
    }

    fn leaf(id: u32, verb: &str, enabled: bool) -> ShellItem {
        ShellItem { id, label: format!("row{id}"), hint: None, mnemonic: None, verb: verb.into(), icon: None, enabled, separator: false, children: Vec::new(), deferred: None }
    }

    #[test]
    fn query_flags_uses_async_verb_state_only_on_win11() {
        let win10 = super::query_flags(false, false, false);
        assert_eq!(win10 & super::CMF_ASYNCVERBSTATE, 0);
        assert_ne!(win10 & super::CMF_EXPLORE, 0);

        let win11 = super::query_flags(true, true, true);
        assert_ne!(win11 & super::CMF_ASYNCVERBSTATE, 0);
        assert_ne!(win11 & super::CMF_CANRENAME, 0);
        assert_ne!(win11 & super::CMF_EXTENDEDVERBS, 0);
    }

    #[test]
    fn state_wait_only_for_unexplained_grey_rows() {
        assert!(!needs_state_wait(&[leaf(1, "open", true), leaf(2, "paste", false)]));
        assert!(needs_state_wait(&[leaf(1, "open", true), leaf(2, "", false)]));
    }

    #[test]
    fn fresh_states_are_applied_by_id() {
        let mut items = vec![leaf(1, "", false), leaf(2, "open", true)];
        assert!(needs_state_wait(&items));
        apply_states(&mut items, &[leaf(1, "", true), leaf(2, "open", true)]);
        assert!(items[0].enabled && items[1].enabled);
        assert!(!needs_state_wait(&items));
    }
    #[test]
    fn only_a_single_shortcut_is_looked_into_for_open_file_location() {
        assert!(super::is_shortcut(std::path::Path::new("C:/Users/a/Desktop/Tool.lnk")));
        assert!(super::is_shortcut(std::path::Path::new("C:/x/Upper.LNK")));
        assert!(!super::is_shortcut(std::path::Path::new("C:/x/notes.txt")));
        assert!(super::shortcut_location(&[]).is_none());
        assert!(super::shortcut_location(&["a.lnk".into(), "b.lnk".into()]).is_none(), "several items: Windows' own command");
        assert!(super::shortcut_location(&["C:/no/such/folder/gone.lnk".into()]).is_none(), "an unreadable shortcut: Windows' own");
    }

    #[test]
    fn open_file_location_goes_to_a_file_that_is_not_a_shortcut_itself() {
        // (the shortcut's half reads the .lnk, which is COM: the shell thread's)
        let p = std::path::Path::new("C:/Users/a/Desktop/notes.txt");
        assert_eq!(super::open_location(p), p);
        assert_eq!(super::open_location(std::path::Path::new("C:/Users/a/Desktop/Builds")), std::path::PathBuf::from("C:/Users/a/Desktop/Builds"));
    }

    use super::{ExtraItem, extras_not_in, plain_label};

    /// Issue 446: Windows Terminal's "Open in &Terminal" is already in the menu, so ours ("Open in terminal") is not added again;
    /// the other rows are.
    #[test]
    fn a_row_windows_already_has_is_not_added_twice() {
        let row = |id, label: &str| ExtraItem { id, label: label.into(), enabled: true };
        let ours = [row(1, "Open in terminal"), row(2, "Copy path	Ctrl+Shift+C")];
        let windows = vec![plain_label("Open in &Terminal"), plain_label("Properties")];
        let kept: Vec<u32> = extras_not_in(&ours, &windows).iter().map(|e| e.id).collect();
        assert_eq!(kept, vec![2]);
        assert_eq!(plain_label("Yolu kopyala	Ctrl+Shift+C"), "yolu kopyala");
    }

    use super::*;

    #[test]
    fn labels() {
        assert_eq!(clean_label("&Open"), ("Open".to_string(), None));
        assert_eq!(clean_label("Save && Close\tCtrl+S"), ("Save & Close".to_string(), Some("Ctrl+S".to_string())));
        assert_eq!(clean_label("  Gönder  "), ("Gönder".to_string(), None));
        assert_eq!(parse_label("반디집(&G)"), ("반디집(G)".to_string(), None, Some('g')));
        assert_eq!(parse_label("반디뷰로 보기(&1)"), ("반디뷰로 보기(1)".to_string(), None, Some('1')));
        assert_eq!(parse_label("새 폴더.7z로 압축(&7)"), ("새 폴더.7z로 압축(7)".to_string(), None, Some('7')));
        assert_eq!(parse_label("Save && &Close\tCtrl+S"), ("Save & Close".to_string(), Some("Ctrl+S".to_string()), Some('c')));
        assert_eq!(parse_label("Save && Close"), ("Save & Close".to_string(), None, None));
        assert_eq!(parse_label("Rock & Roll"), ("Rock  Roll".to_string(), None, None));
        assert_eq!(parse_label("Trailing&"), ("Trailing".to_string(), None, None));
    }

    #[test]
    fn our_entries_follow_the_first_block_of_windows_menu() {
        // Install, Repair, Uninstall | Open with... | Properties: ours start at the first separator, with one of their own before
        assert_eq!(extras_place(&[false, false, false, true, false, true, false]), (3, true, false));
        // one block only: they close the menu
        assert_eq!(extras_place(&[false, false]), (2, true, false));
        // nothing above them to keep: at the top, as before
        assert_eq!(extras_place(&[true, false, false]), (0, false, true));
        assert_eq!(extras_place(&[]), (0, false, false));
    }

    #[test]
    fn our_entries_land_below_the_first_block_of_a_real_menu() {
        // a menu shaped like an installer package's: Install, Repair, Uninstall | Open with | Properties
        let rows = |hmenu| -> Vec<String> {
            use windows::Win32::UI::WindowsAndMessaging::{GetMenuStringW, MF_BYPOSITION};
            let separators = separators_of(hmenu);
            (0..separators.len())
                .map(|i| {
                    let mut buf = [0u16; 64];
                    let n = unsafe { GetMenuStringW(hmenu, i as u32, Some(&mut buf), MF_BYPOSITION) }.max(0) as usize;
                    if separators[i] { "-".to_string() } else { String::from_utf16_lossy(&buf[..n]) }
                })
                .collect()
        };
        unsafe {
            let hmenu = CreatePopupMenu().unwrap();
            for (i, label) in ["Install", "Repair", "Uninstall", "", "Open with", "", "Properties"].iter().enumerate() {
                let w = crate::wide::wide(label);
                let f = if label.is_empty() { MF_BYPOSITION | MF_SEPARATOR } else { MF_BYPOSITION | MF_STRING };
                InsertMenuW(hmenu, i as u32, f, i + 1, PCWSTR(w.as_ptr())).unwrap();
            }
            let extra = [ExtraItem { id: 1, label: "Copy path".into(), enabled: true }, ExtraItem { id: 2, label: "Tag...".into(), enabled: true }];
            insert_extras(hmenu, &extra);
            assert_eq!(rows(hmenu), ["Install", "Repair", "Uninstall", "-", "Copy path", "Tag...", "-", "Open with", "-", "Properties"]);
            let _ = DestroyMenu(hmenu);
        }
    }

    #[test]
    fn an_icon_set_as_the_check_mark_bitmap_is_read() {
        use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP, HGDIOBJ};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetMenuItemInfoW, InsertMenuItemW, MENUITEMINFOW, MFS_CHECKED, MIIM_BITMAP, MIIM_CHECKMARKS, MIIM_ID, MIIM_STATE, MIIM_STRING,
        };
        unsafe {
            // 1) a 16x16 colour picture in hbmpUnchecked
            let px = vec![0x80u8; 16 * 16 * 4];
            let colour = CreateBitmap(16, 16, 1, 32, Some(px.as_ptr() as *const _));
            // 2) a 13x13 1-bit monochrome bitmap, as 7-Zip loads MenuLogo.bmp (issue 397), with alternating black/white bits
            let mono_bits: Vec<u16> = (0..13).map(|row| if row % 2 == 0 { 0xAAAA } else { 0x5555 }).collect();
            let mono = CreateBitmap(13, 13, 1, 1, Some(mono_bits.as_ptr() as *const _));
            let hmenu = CreatePopupMenu().unwrap();
            let insert = |pos: u32, checked: bool, unchecked_bm: HBITMAP, checked_bm: HBITMAP| {
                let mut label = crate::wide::wide("7-Zip");
                let mii = MENUITEMINFOW {
                    cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_ID | MIIM_STRING | MIIM_STATE | MIIM_CHECKMARKS,
                    fState: if checked { MFS_CHECKED } else { Default::default() },
                    wID: pos + 1,
                    dwTypeData: windows::core::PWSTR(label.as_mut_ptr()),
                    hbmpUnchecked: unchecked_bm,
                    hbmpChecked: checked_bm,
                    ..Default::default()
                };
                InsertMenuItemW(hmenu, pos, true, &mii).unwrap();
            };
            insert(0, false, colour, HBITMAP::default());
            insert(1, false, mono, HBITMAP::default());
            // 3) a standard Windows checked item leaves both checkmark handles null -> no icon
            insert(2, true, HBITMAP::default(), HBITMAP::default());
            // 4) a checked item with an explicit checked bitmap uses hbmpChecked
            insert(3, true, HBITMAP::default(), colour);

            let read = |i: u32| {
                let mut mii = MENUITEMINFOW {
                    cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_STATE | MIIM_BITMAP | MIIM_CHECKMARKS,
                    ..Default::default()
                };
                GetMenuItemInfoW(hmenu, i, true, &mut mii).unwrap();
                item_icon(&mii)
            };
            let icon = read(0).expect("the colour picture is the icon");
            assert_eq!((icon.width, icon.height), (16, 16));
            assert!(!icon.monochrome);

            let zip_icon = read(1).expect("7-Zip's 1-bit MenuLogo bitmap is read as an icon");
            assert_eq!((zip_icon.width, zip_icon.height), (13, 13));
            assert!(zip_icon.monochrome, "1-bit bitmap is flagged as monochrome mask");
            // Row 0 is 0xAAAA (MSB-first 1,0,1,0...): white (1-bit) pixels are transparent, black (0-bit) pixels are opaque
            assert_eq!(&zip_icon.bgra[0..4], &[0, 0, 0, 0], "1-bit white pixel is transparent");
            assert_eq!(&zip_icon.bgra[4..8], &[0, 0, 0, 255], "1-bit black pixel is opaque");
            assert!(zip_icon.bgra.chunks_exact(4).all(|p| p == [0, 0, 0, 0] || p == [0, 0, 0, 255]));

            assert!(read(2).is_none(), "a standard Windows check mark has null handles and yields no icon");
            let checked_icon = read(3).expect("checked item reads hbmpChecked");
            assert_eq!((checked_icon.width, checked_icon.height), (16, 16));
            assert!(!checked_icon.monochrome);

            let _ = DestroyMenu(hmenu);
            let _ = DeleteObject(HGDIOBJ(colour.0));
            let _ = DeleteObject(HGDIOBJ(mono.0));
        }
    }

    fn dump(items: &[ShellItem], depth: usize) {
        for i in items {
            if i.separator {
                println!("{}----", "  ".repeat(depth));
                continue;
            }
            println!(
                "{}[{}] {:?} verb={:?} icon={} enabled={}",
                "  ".repeat(depth),
                i.id,
                i.label,
                i.verb,
                i.icon.as_ref().map(|c| format!("{}x{}", c.width, c.height)).unwrap_or_default(),
                i.enabled
            );
            dump(&i.children, depth + 1);
        }
    }

    /// Manual: `RF_MENU_DUMP=<path> cargo test -p rf-win dump_shell_menu -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn dump_shell_menu() {
        let p = PathBuf::from(std::env::var("RF_MENU_DUMP").unwrap_or_else(|_| std::env::var("USERPROFILE").unwrap()));
        let (tx, rx) = std::sync::mpsc::channel();
        crate::sta::run(move |owner| {
            let t0 = std::time::Instant::now();
            let item = build(owner, &ShellTarget::Items(vec![p.clone()]), false).map(|(_, v)| v);
            let t1 = t0.elapsed();
            let bg = build(owner, &ShellTarget::Background(p.parent().unwrap().to_path_buf()), false).map(|(_, v)| v);
            let _ = tx.send((item.map_err(|e| e.to_string()), t1, bg.map_err(|e| e.to_string()), t0.elapsed()));
        });
        let (item, t1, bg, t2) = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
        println!("== item menu ({t1:?})");
        dump(&item.unwrap(), 0);
        println!("== background menu ({t2:?} total)");
        dump(&bg.unwrap(), 0);
    }

    /// Issue 1198: the icon location a packaged app's "Open with" entry has names its package and its logo file; a program's does not.
    #[test]
    fn a_packaged_apps_icon_location_names_its_family_and_logo_file() {
        use super::package_icon_file;
        let paint = "@{Microsoft.Paint_11.2609.441.0_x64__8wekyb3d8bbwe?ms-resource://Microsoft.Paint/Files/Assets/PaintAppList.png}";
        assert_eq!(package_icon_file(paint), Some(("Microsoft.Paint_8wekyb3d8bbwe".into(), "Assets/PaintAppList.png".into())));
        let photos = "@{Microsoft.Windows.Photos_2608.1401.21.0_x64__8wekyb3d8bbwe?ms-resource://Microsoft.Windows.Photos/Files/Assets/Retail/PhotosAppList.png}";
        assert_eq!(package_icon_file(photos).map(|(_, f)| f), Some("Assets/Retail/PhotosAppList.png".into()));
        assert_eq!(package_icon_file(r"C:\Program Files\Krita (x64)\bin\krita.exe"), None);
        assert_eq!(package_icon_file("@{Broken?ms-resource://X/Files/a.png}"), None, "not a package full name");
        assert_eq!(package_icon_file("@{A_1.0.0.0_x64__p?ms-resource://A/Strings/Name}"), None, "a text, not a file");
    }

    #[test]
    fn open_with_is_for_the_items_one_extension() {
        use super::{ShellTarget, open_with_ext};
        use std::path::PathBuf;
        let items = |v: &[&str]| ShellTarget::Items(v.iter().map(PathBuf::from).collect());
        assert_eq!(open_with_ext(&items(&[r"C:\a\x.JPG", r"C:\a\y.jpg"])), Some(".jpg".into()));
        assert_eq!(open_with_ext(&items(&[r"C:\a\x.jpg", r"C:\a\y.png"])), None);
        assert_eq!(open_with_ext(&items(&[r"C:\a\folder"])), None);
        assert_eq!(open_with_ext(&ShellTarget::Background(PathBuf::from(r"C:\a"))), None);
    }

    /// Issue 1198: only a picture without one transparent pixel is taken for a plated logo.
    #[test]
    fn only_an_icon_without_transparency_counts_as_plated() {
        use super::{ShellIcon, is_opaque};
        let icon = |alpha: &[u8], monochrome| ShellIcon {
            width: alpha.len() as u32,
            height: 1,
            bgra: alpha.iter().flat_map(|&a| [1, 2, 3, a]).collect(),
            monochrome,
        };
        assert!(is_opaque(&icon(&[255, 255], false)));
        assert!(!is_opaque(&icon(&[255, 0], false)));
        assert!(!is_opaque(&icon(&[255, 128], false)));
        assert!(!is_opaque(&icon(&[255, 255], true)), "a check-mark mask is tinted, not replaced");
    }

    /// Issue 4689: a network share (`\\server\share`) and a drive root have no `Path::parent`; their menu is built through their
    /// parent in the shell (the server, This PC), so they have Windows' rows ("Show more options", "Map network drive…") too.
    /// `\\localhost\C$` stands for a share: every PC has it, and the menu is built without opening it.
    #[test]
    fn a_share_and_a_drive_root_have_windows_menu() {
        use super::{ShellTarget, build};
        use std::path::PathBuf;
        for p in [r"\\localhost\C$", r"C:\"] {
            let p = PathBuf::from(p);
            assert!(p.parent().is_none(), "{} has no parent of its own", p.display());
            let (tx, rx) = std::sync::mpsc::channel();
            let item = p.clone();
            crate::sta::run(move |owner| {
                let _ = tx.send(build(owner, &ShellTarget::Items(vec![item]), false).map(|(_, v)| v.len()).map_err(|e| format!("{e:#}")));
            });
            let rows = rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
            assert!(rows.as_ref().is_ok_and(|n| *n > 0), "{}: {rows:?}", p.display());
        }
    }
}

#[cfg(test)]
mod items_of_several_folders {
    /// Issue 743: two files of the same name in two folders reach the shell as two files, each with its own folder.
    #[test]
    fn same_names_in_two_folders_stay_two_files() {
        use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL};
        use windows::Win32::System::Ole::{CF_HDROP, ReleaseStgMedium};
        use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
        crate::shell::ensure_com();
        let root = std::env::temp_dir().join(format!("rf-743-{}", std::process::id()));
        let (a, b) = (root.join("test1").join("same.pdf"), root.join("test2").join("same.pdf"));
        for p in [&a, &b] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"x").unwrap();
        }
        let obj: IDataObject = super::ui_object_for_items(windows::Win32::Foundation::HWND::default(), &[a.clone(), b.clone()]).unwrap();
        let fmt = FORMATETC { cfFormat: CF_HDROP.0, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        let mut medium = unsafe { obj.GetData(&fmt) }.unwrap();
        let drop = HDROP(unsafe { medium.u.hGlobal.0 });
        let n = unsafe { DragQueryFileW(drop, u32::MAX, None) };
        let mut got = Vec::new();
        for i in 0..n {
            let mut buf = [0u16; 520];
            let len = unsafe { DragQueryFileW(drop, i, Some(&mut buf)) } as usize;
            got.push(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len])));
        }
        unsafe { ReleaseStgMedium(&mut medium) };
        // (each side in its full long form: the temp folder can come as an 8.3 short path, `RUNNER~1`, on one side and long on the other)
        let canon = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase();
        let (got, want): (Vec<String>, Vec<String>) = (got.iter().map(|p| canon(p)).collect(), vec![canon(&a), canon(&b)]);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(got, want);
    }
}

#[cfg(test)]
mod background_cascading_menus {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static UNIQUE: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard(PathBuf);
    impl TempDirGuard {
        fn new(tag: &str) -> Self {
            let pid = std::process::id();
            loop {
                let n = UNIQUE.fetch_add(1, Ordering::Relaxed);
                let dir = std::env::temp_dir().join(format!("rf-837-{tag}-{pid}-{n}"));
                match std::fs::create_dir(&dir) {
                    Ok(()) => return Self(dir),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("create temp dir {}: {e}", dir.display()),
                }
            }
        }
    }
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Removes only the uniquely named test subkey tree created by the test.
    struct RegTreeGuard(String);
    impl Drop for RegTreeGuard {
        fn drop(&mut self) {
            let _ = windows_registry::CURRENT_USER.remove_tree(&self.0);
        }
    }

    struct SessionGuard(Option<u64>);
    impl SessionGuard {
        fn take(&mut self) -> u64 {
            self.0.take().expect("session already taken")
        }
    }
    impl Drop for SessionGuard {
        fn drop(&mut self) {
            if let Some(id) = self.0.take() {
                super::release(id);
            }
        }
    }

    struct MenuGuard(windows::Win32::UI::WindowsAndMessaging::HMENU);
    impl Drop for MenuGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyMenu(self.0);
            }
        }
    }

    fn canon(p: &Path) -> anyhow::Result<String> {
        Ok(std::fs::canonicalize(p)?.to_string_lossy().to_lowercase())
    }

    fn item_path(item: &windows::Win32::UI::Shell::IShellItem) -> anyhow::Result<PathBuf> {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::SIGDN_FILESYSPATH;
        unsafe {
            let raw = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let s = raw.to_string();
            CoTaskMemFree(Some(raw.0 as *const _));
            Ok(PathBuf::from(s?))
        }
    }

    /// Issue 837: `BackgroundSite` answers `QueryService(IFolderView)`, `GetFolder`, and
    /// `Items(SVGIO_SELECTION, IID_IShellItemArray)` with the target folder, while rejecting
    /// unsupported services/IIDs and null pointers cleanly without touching the registry.
    #[test]
    fn background_site_serves_folder_view_and_enforces_com_contract() {
        use windows::Win32::Foundation::{E_NOINTERFACE, E_NOTIMPL, E_POINTER};
        use windows::Win32::System::Com::IServiceProvider;
        use windows::Win32::UI::Shell::{
            IFolderView, IShellFolder, IShellItem, IShellItemArray, SHBindToObject, SHCreateItemFromIDList,
            SVGIO_ALLVIEW, SVGIO_FLAG_VIEWORDER, SVGIO_SELECTION, _SVGIO,
        };
        use windows::core::{GUID, IUnknown, Interface};

        let dir_guard = TempDirGuard::new("site");
        let dir = dir_guard.0.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        crate::sta::run(move |_| {
            let res = (|| -> anyhow::Result<()> {
                let pidl = super::parse(&dir)?;
                let sf: IShellFolder = unsafe { SHBindToObject(None, pidl.0, None)? };
                let item: IShellItem = unsafe { SHCreateItemFromIDList(pidl.0)? };
                let sp: IServiceProvider = super::BackgroundSite { folder: sf, item }.into();

                let fv: IFolderView = unsafe { sp.QueryService(&IFolderView::IID)? };
                let unk: IUnknown = unsafe { sp.QueryService(&IFolderView::IID)? };
                anyhow::ensure!(unk.cast::<IFolderView>().is_ok());

                let bogus = GUID::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
                anyhow::ensure!(unsafe { sp.QueryService::<IFolderView>(&bogus) }.is_err_and(|e| e.code() == E_NOINTERFACE));
                let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
                anyhow::ensure!(unsafe { (Interface::vtable(&sp).QueryService)(sp.as_raw(), &IFolderView::IID, &bogus, &mut raw) } == E_NOINTERFACE);
                anyhow::ensure!(raw.is_null());
                anyhow::ensure!(unsafe { (Interface::vtable(&sp).QueryService)(sp.as_raw(), std::ptr::null(), &IFolderView::IID, &mut raw) } == E_POINTER);

                let folder_item: IShellItem = unsafe { fv.GetFolder()? };
                anyhow::ensure!(canon(&item_path(&folder_item)?)? == canon(&dir)?);
                let _folder_sf: IShellFolder = unsafe { fv.GetFolder()? };

                let flags = _SVGIO(SVGIO_SELECTION.0 | SVGIO_FLAG_VIEWORDER.0);
                let arr: IShellItemArray = unsafe { fv.Items(flags)? };
                anyhow::ensure!(unsafe { arr.GetCount()? } == 1);
                let got_item = unsafe { arr.GetItemAt(0)? };
                anyhow::ensure!(canon(&item_path(&got_item)?)? == canon(&dir)?);

                anyhow::ensure!(unsafe { fv.Items::<IShellItemArray>(SVGIO_ALLVIEW) }.is_err_and(|e| e.code() == E_NOTIMPL));
                anyhow::ensure!(unsafe { fv.ItemCount(flags) }.is_err_and(|e| e.code() == E_NOTIMPL));
                Ok(())
            })();
            let _ = tx.send(res.map_err(|e| format!("{e:#}")));
        });
        rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap();
    }

    /// Issue 837: `menu_for_background` attaches a site that clears on drop, non-background targets
    /// never attach or clear a site, and session eviction beyond `MAX_SESSIONS` tears down cleanly.
    #[test]
    fn background_menu_attaches_and_clears_site_without_touching_item_menus() {
        use windows::Win32::System::Com::IServiceProvider;
        use windows::Win32::System::Ole::IObjectWithSite;
        use windows::Win32::UI::Shell::{IFolderView, IShellItemArray, SVGIO_FLAG_VIEWORDER, SVGIO_SELECTION, _SVGIO};
        use windows::core::Interface;

        let dir_guard = TempDirGuard::new("attach");
        let dir = dir_guard.0.clone();
        let file = dir.join("sample.txt");
        std::fs::write(&file, b"ok").unwrap();

        let (tx, rx) = std::sync::mpsc::channel();
        crate::sta::run(move |owner| {
            let res = (|| -> anyhow::Result<()> {
                // 1) Background menu attaches our site and clears it when AttachedSite drops.
                let (cm, site) = super::menu_for_background(owner, &dir)?;
                anyhow::ensure!(site.is_some(), "menu_for_background should attach BackgroundSite");
                let ows: IObjectWithSite = cm.cast()?;
                let sp: IServiceProvider = unsafe { ows.GetSite()? };
                let fv: IFolderView = unsafe { sp.QueryService(&IFolderView::IID)? };
                let arr: IShellItemArray = unsafe { fv.Items(_SVGIO(SVGIO_SELECTION.0 | SVGIO_FLAG_VIEWORDER.0))? };
                anyhow::ensure!(canon(&item_path(&unsafe { arr.GetItemAt(0)? })?)? == canon(&dir)?);
                drop(fv);
                drop(sp);
                drop(site);
                anyhow::ensure!(unsafe { ows.GetSite::<IServiceProvider>() }.is_err(), "site should be cleared on drop");

                // 2) Items and One targets do not attach a site (so invoke_verb/build never clear theirs).
                let (_, _, items_site) = super::context_menu_for(owner, &super::ShellTarget::Items(vec![file.clone()]))?;
                anyhow::ensure!(items_site.is_none());
                let (_, _, one_site) = super::context_menu_for(owner, &super::ShellTarget::One(file))?;
                anyhow::ensure!(one_site.is_none());

                // 3) Building more than MAX_SESSIONS background menus evicts older sessions outside SESSIONS borrow.
                let mut ids = Vec::new();
                for _ in 0..=super::MAX_SESSIONS {
                    let (sid, _) = super::build(owner, &super::ShellTarget::Background(dir.clone()), false)?;
                    ids.push(sid);
                }
                for sid in ids {
                    super::release(sid);
                }
                Ok(())
            })();
            let _ = tx.send(res.map_err(|e| format!("{e:#}")));
        });
        rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap();
    }

    /// Manual HKCU end-to-end test (writes a temporary entry under
    /// `HKCU\Software\Classes\Directory\Background\shell` and removes it on exit):
    /// `cargo test -p rf-win subcommands_nested_shell_populates_and_invokes -- --ignored`
    #[test]
    #[ignore]
    fn subcommands_nested_shell_populates_and_invokes() {
        let pid = std::process::id();
        let n = UNIQUE.fetch_add(1, Ordering::Relaxed);
        let verb = format!("RustyFilesTest837Build{pid}_{n}");
        let label = format!("WinTerminalTest837Build{pid}_{n}");
        let base = format!(r"Software\Classes\Directory\Background\shell\{verb}");
        let _reg = RegTreeGuard(base.clone());

        let dir_guard = TempDirGuard::new("build");
        let dir = dir_guard.0.clone();
        let script = dir.join("record.ps1");
        std::fs::write(
            &script,
            "param([string]$d)\r\n[IO.File]::WriteAllText((Join-Path $d 'invoked.txt'), $d, [Text.UTF8Encoding]::new($false))\r\n",
        )
        .unwrap();
        let marker = dir.join("invoked.txt");

        let root_key = windows_registry::CURRENT_USER.create(&base).unwrap();
        root_key.set_string("MUIVerb", &label).unwrap();
        root_key.set_string("SubCommands", "").unwrap();
        let write_cmd = format!(
            "powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File \"{}\" \"%V\"",
            script.display()
        );
        for (sub, title, cmd) in [
            ("01_open", "Open Terminal", "cmd.exe /d /c exit 0"),
            ("02_here", "Open Here", write_cmd.as_str()),
            ("03_admin", "Open As Admin", "cmd.exe /d /c exit 0"),
        ] {
            let sub_key = windows_registry::CURRENT_USER.create(&format!(r"{base}\shell\{sub}")).unwrap();
            sub_key.set_string("MUIVerb", title).unwrap();
            let cmd_key = windows_registry::CURRENT_USER.create(&format!(r"{base}\shell\{sub}\command")).unwrap();
            cmd_key.set_string("", cmd).unwrap();
        }

        let dir_for_sta = dir.clone();
        let label_for_sta = label.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        crate::sta::run(move |owner| {
            let res = (|| -> anyhow::Result<Vec<String>> {
                let (session, items) = super::build(owner, &super::ShellTarget::Background(dir_for_sta), false)?;
                let mut guard = SessionGuard(Some(session));
                let parent = items
                    .iter()
                    .find(|it| it.label == label_for_sta)
                    .ok_or_else(|| anyhow::anyhow!("cascading parent {label_for_sta:?} missing from background menu"))?;
                let names: Vec<String> = parent.children.iter().map(|c| c.label.clone()).collect();
                let here_id = parent
                    .children
                    .iter()
                    .find(|c| c.label == "Open Here")
                    .map(|c| c.id)
                    .ok_or_else(|| anyhow::anyhow!("child 'Open Here' missing"))?;
                super::invoke(owner, guard.take(), here_id, (0, 0))?;
                Ok(names)
            })();
            let _ = tx.send(res.map_err(|e| format!("{e:#}")));
        });
        let child_names = rx.recv().unwrap().unwrap();
        assert_eq!(child_names, vec!["Open Terminal", "Open Here", "Open As Admin"]);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let written = loop {
            if let Ok(text) = std::fs::read_to_string(&marker)
                && !text.trim().is_empty()
            {
                break text;
            }
            if std::time::Instant::now() >= deadline {
                panic!("invoked child command did not write {}", marker.display());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert_eq!(canon(Path::new(written.trim())).unwrap(), canon(&dir).unwrap());
    }

    /// Manual HKCU end-to-end test for classic Shift+right-click `WM_INITMENUPOPUP`:
    /// `cargo test -p rf-win classic_initmenupopup_populates_subcommands_and_extended_key -- --ignored`
    #[test]
    #[ignore]
    fn classic_initmenupopup_populates_subcommands_and_extended_key() {
        use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
        use windows::Win32::UI::Shell::{CMF_EXPLORE, CMF_EXTENDEDVERBS, CMF_NORMAL, IContextMenu2, IContextMenu3};
        use windows::Win32::UI::WindowsAndMessaging::{
            CreatePopupMenu, GetMenuItemCount, GetMenuItemInfoW, HMENU, MENUITEMINFOW, MIIM_STRING, MIIM_SUBMENU, WM_INITMENUPOPUP,
        };
        use windows::core::{Interface, PWSTR};

        let pid = std::process::id();
        let n = UNIQUE.fetch_add(1, Ordering::Relaxed);
        let nested_verb = format!("RustyFilesTest837Classic{pid}_{n}");
        let nested_label = format!("WinTerminalTest837Classic{pid}_{n}");
        let nested_base = format!(r"Software\Classes\Directory\Background\shell\{nested_verb}");
        let _reg_nested = RegTreeGuard(nested_base.clone());

        let k = windows_registry::CURRENT_USER.create(&nested_base).unwrap();
        k.set_string("MUIVerb", &nested_label).unwrap();
        k.set_string("SubCommands", "").unwrap();
        let sk = windows_registry::CURRENT_USER.create(&format!(r"{nested_base}\shell\01_one")).unwrap();
        sk.set_string("MUIVerb", "Classic Child One").unwrap();
        windows_registry::CURRENT_USER.create(&format!(r"{nested_base}\shell\01_one\command")).unwrap().set_string("", "cmd.exe /d /c exit 0").unwrap();

        let ext_verb = format!("RustyFilesTest837Ext{pid}_{n}");
        let ext_label = format!("WinTerminalTest837Ext{pid}_{n}");
        let ext_base = format!(r"Software\Classes\Directory\Background\shell\{ext_verb}");
        let ext_target = format!("RustyFilesTest837SubTarget{pid}_{n}");
        let ext_target_path = format!(r"Software\Classes\{ext_target}");
        let _reg_ext = RegTreeGuard(ext_base.clone());
        let _reg_target = RegTreeGuard(ext_target_path.clone());

        let ek = windows_registry::CURRENT_USER.create(&ext_base).unwrap();
        ek.set_string("MUIVerb", &ext_label).unwrap();
        ek.set_string("ExtendedSubCommandsKey", &ext_target).unwrap();
        let esk = windows_registry::CURRENT_USER.create(&format!(r"{ext_target_path}\shell\01_ext")).unwrap();
        esk.set_string("MUIVerb", "Extended Child One").unwrap();
        windows_registry::CURRENT_USER.create(&format!(r"{ext_target_path}\shell\01_ext\command")).unwrap().set_string("", "cmd.exe /d /c exit 0").unwrap();

        let dir_guard = TempDirGuard::new("classic");
        let dir = dir_guard.0.clone();

        let (nl, el) = (nested_label.clone(), ext_label.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        crate::sta::run(move |owner| {
            let res = (|| -> anyhow::Result<(Vec<String>, Vec<String>)> {
                let (cm, _site) = super::menu_for_background(owner, &dir)?;
                unsafe {
                    let hmenu = MenuGuard(CreatePopupMenu()?);
                    cm.QueryContextMenu(hmenu.0, 0, 1, 0x7FFF, CMF_NORMAL | CMF_EXPLORE | CMF_EXTENDEDVERBS).ok()?;
                    let cm3: Option<IContextMenu3> = cm.cast().ok();
                    let cm2: Option<IContextMenu2> = cm.cast().ok();
                    let read_sub = |sub: HMENU| -> Vec<String> {
                        let mut out = Vec::new();
                        let n = GetMenuItemCount(Some(sub)).max(0);
                        for j in 0..n {
                            let mut buf = [0u16; 256];
                            let mut mii = MENUITEMINFOW {
                                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                                fMask: MIIM_STRING,
                                dwTypeData: PWSTR(buf.as_mut_ptr()),
                                cch: 255,
                                ..Default::default()
                            };
                            if GetMenuItemInfoW(sub, j as u32, true, &mut mii).is_ok() {
                                out.push(String::from_utf16_lossy(&buf[..(mii.cch as usize).min(buf.len())]));
                            }
                        }
                        out
                    };
                    let mut nested_children = Vec::new();
                    let mut ext_children = Vec::new();
                    let n = GetMenuItemCount(Some(hmenu.0)).max(0);
                    for i in 0..n {
                        let mut buf = [0u16; 256];
                        let mut mii = MENUITEMINFOW {
                            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                            fMask: MIIM_STRING | MIIM_SUBMENU,
                            dwTypeData: PWSTR(buf.as_mut_ptr()),
                            cch: 255,
                            ..Default::default()
                        };
                        if GetMenuItemInfoW(hmenu.0, i as u32, true, &mut mii).is_err() || mii.hSubMenu.is_invalid() {
                            continue;
                        }
                        let text = String::from_utf16_lossy(&buf[..(mii.cch as usize).min(buf.len())]);
                        if text == nl || text == el {
                            let (wp, lp) = (WPARAM(mii.hSubMenu.0 as usize), LPARAM(i as isize));
                            if let Some(c3) = &cm3 {
                                let mut r = LRESULT(0);
                                let _ = c3.HandleMenuMsg2(WM_INITMENUPOPUP, wp, lp, Some(&mut r));
                            } else if let Some(c2) = &cm2 {
                                let _ = c2.HandleMenuMsg(WM_INITMENUPOPUP, wp, lp);
                            }
                            let got = read_sub(mii.hSubMenu);
                            if text == nl {
                                nested_children = got;
                            } else {
                                ext_children = got;
                            }
                        }
                    }
                    Ok((nested_children, ext_children))
                }
            })();
            let _ = tx.send(res.map_err(|e| format!("{e:#}")));
        });
        let (nested_children, ext_children) = rx.recv().unwrap().unwrap();
        assert_eq!(nested_children, vec!["Classic Child One"]);
        assert_eq!(ext_children, vec!["Extended Child One"]);
    }

    /// Issue 4387 (pure): a folder selected on its own is the command's working directory, so a folder verb's `%V` gets that
    /// folder. A file, several items and a folder's empty area keep the folder that contains them.
    #[test]
    fn a_single_selected_folder_is_the_commands_working_directory() {
        use super::{ShellTarget, working_dir};
        let dir_guard = TempDirGuard::new("working-dir");
        let parent = dir_guard.0.join("parent");
        let folder = parent.join("my app");
        let other = parent.join("other");
        let file = parent.join("notes.txt");
        for d in [&folder, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(working_dir(&ShellTarget::Items(vec![folder.clone()])), Some(folder.clone()), "a single folder is its own");
        assert_eq!(working_dir(&ShellTarget::One(folder.clone())), Some(folder.clone()), "a single folder is its own");
        assert_eq!(working_dir(&ShellTarget::Items(vec![file.clone()])), Some(parent.clone()), "a file's folder holds it");
        assert_eq!(working_dir(&ShellTarget::One(file.clone())), Some(parent.clone()), "a file's folder holds it");
        assert_eq!(working_dir(&ShellTarget::Items(vec![file.clone(), folder.clone()])), Some(parent.clone()), "several items keep the folder");
        assert_eq!(working_dir(&ShellTarget::Items(vec![folder.clone(), other])), Some(parent.clone()), "several folders keep the folder");
        assert_eq!(working_dir(&ShellTarget::Background(folder.clone())), Some(folder.clone()), "the empty area is its folder");
        assert_eq!(working_dir(&ShellTarget::Items(Vec::new())), None);
        let missing = parent.join("gone");
        assert_eq!(working_dir(&ShellTarget::Items(vec![missing.clone()])), None, "an unreadable item names no directory");
        assert_eq!(working_dir(&ShellTarget::One(missing)), None, "an unreadable item names no directory");
    }

    /// Manual HKCU end-to-end test for issue 4387: a folder item's shell verb ("Open with Code", "Open with Zed": a
    /// `Directory\shell` command that uses `%V`) gets the selected folder itself — in `%V`, in `%1` and as its working directory
    /// — instead of the folder being viewed. Writes a uniquely named HKCU verb and removes it, with its script, at the end.
    /// `cargo test -p rf-win a_folder_items_shell_verb_gets_the_selected_folder -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn a_folder_items_shell_verb_gets_the_selected_folder() {
        let pid = std::process::id();
        let n = UNIQUE.fetch_add(1, Ordering::Relaxed);
        let verb = format!("RustyFilesTest4387{pid}_{n}");
        let label = format!("RustyFiles 4387 test {pid}_{n}");
        let base = format!(r"Software\Classes\Directory\shell\{verb}");
        let _reg = RegTreeGuard(base.clone());

        let dir_guard = TempDirGuard::new("4387");
        let parent = dir_guard.0.clone();
        // (a long name, so that this folder has no 8.3 short name to be handed around in its place on CI's temp folder)
        let selected = parent.join("a fairly long folder name my app 子 dépôt");
        std::fs::create_dir_all(&selected).unwrap();
        let script = parent.join("record.ps1");
        // (a UTF-8 BOM: Windows PowerShell 5.1 reads a script without one in the ANSI code page; the paths used here are non-ASCII)
        let body = [
            "\u{feff}",
            concat!(
                "param([string]$v, [string]$one)\r\n",
                "$text = $v + \"`n\" + $one + \"`n\" + (Get-Location).Path\r\n",
                "[IO.File]::WriteAllText((Join-Path $PSScriptRoot 'invoked.txt'), $text, [Text.UTF8Encoding]::new($false))\r\n",
            ),
        ]
        .concat();
        std::fs::write(&script, body).unwrap();
        let marker = parent.join("invoked.txt");
        let cmd = format!(
            "powershell.exe -NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File \"{}\" \"%V\" \"%1\"",
            script.display()
        );
        let k = windows_registry::CURRENT_USER.create(&base).unwrap();
        k.set_string("MUIVerb", &label).unwrap();
        windows_registry::CURRENT_USER.create(&format!(r"{base}\command")).unwrap().set_string("", &cmd).unwrap();

        let label_for_sta = label.clone();
        let selected_for_sta = selected.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        crate::sta::run(move |owner| {
            let res = (|| -> anyhow::Result<()> {
                let (session, items) = super::build(owner, &super::ShellTarget::Items(vec![selected_for_sta]), false)?;
                let mut guard = SessionGuard(Some(session));
                let row = items
                    .iter()
                    .find(|it| it.label == label_for_sta)
                    .ok_or_else(|| anyhow::anyhow!("{label_for_sta:?} is not in the folder's menu: {:?}", items.iter().map(|i| i.label.clone()).collect::<Vec<_>>()))?;
                anyhow::ensure!(row.id != 0, "the test verb has no command id");
                let id = row.id;
                super::invoke(owner, guard.take(), id, (0, 0))?;
                Ok(())
            })();
            let _ = tx.send(res.map_err(|e| format!("{e:#}")));
        });
        rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let text = loop {
            if let Ok(text) = std::fs::read_to_string(&marker)
                && text.lines().count() >= 3
            {
                break text;
            }
            if std::time::Instant::now() >= deadline {
                panic!("the folder verb's command did not write {}", marker.display());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let lines: Vec<&str> = text.lines().collect();
        // (%V is what a folder verb's command asks for, %1 is the item itself. On this Windows 11 build %V was the selected folder
        // with the old working directory too; there it is the working-directory line that failed before this change.)
        let got = |i: usize| canon(Path::new(lines[i].trim_end_matches(['\\', '/']))).unwrap();
        let want = canon(&selected).unwrap();
        assert_eq!(got(0), want, "%V is the selected folder; the command wrote {text:?}");
        assert_eq!(got(1), want, "%1 is the selected folder; the command wrote {text:?}");
        assert_eq!(got(2), want, "the command's working directory is the selected folder; the command wrote {text:?}");
    }

    /// Issue 2544: the shell's New > Text Document, run from a folder's own menu as the classic menu runs it, makes its file and
    /// reports that file, so the app can open its rename box on it. Skipped where Windows' New menu has no Text Document.
    #[test]
    fn the_shells_new_text_document_reports_the_file_it_made() {
        use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
        use windows::Win32::UI::Shell::{CMF_NORMAL, IContextMenu3};
        use windows::Win32::UI::WindowsAndMessaging::{CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemID, GetSubMenu, WM_INITMENUPOPUP};
        use windows::core::Interface;

        let dir_guard = TempDirGuard::new("newtxt");
        let dir = dir_guard.0.clone();
        std::fs::write(dir.join("New Text Document.txt"), b"").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        crate::sta::run(move |owner| {
            let res = (|| -> anyhow::Result<Option<super::MenuOutcome>> {
                let (cm, _site) = super::menu_for_background(owner, &dir)?;
                unsafe {
                    let hmenu = CreatePopupMenu()?;
                    cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_NORMAL).ok()?;
                    let cm3: IContextMenu3 = cm.cast()?;
                    // (the New menu is filled when it opens, as Windows fills it)
                    let mut txt = None;
                    for i in 0..GetMenuItemCount(Some(hmenu)) {
                        let sub = GetSubMenu(hmenu, i);
                        if sub.is_invalid() {
                            continue;
                        }
                        let mut r = LRESULT(0);
                        let _ = cm3.HandleMenuMsg2(WM_INITMENUPOPUP, WPARAM(sub.0 as usize), LPARAM(i as isize), Some(&mut r));
                        for j in 0..GetMenuItemCount(Some(sub)) {
                            let id = GetMenuItemID(sub, j);
                            if id != u32::MAX && id > 0 && super::verb_of(&cm, (id - 1) as usize) == ".txt" {
                                txt = Some(id);
                            }
                        }
                    }
                    let out = match txt {
                        Some(id) => Some(super::invoke_offset(owner, &cm, Some(&dir), &[], id - 1, (0, 0), true)?),
                        None => None,
                    };
                    let _ = DestroyMenu(hmenu);
                    Ok(out)
                }
            })();
            let _ = tx.send(res.map_err(|e| format!("{e:#}")));
        });
        let Some(outcome) = rx.recv().unwrap().unwrap() else {
            eprintln!("this Windows has no New > Text Document: skipped");
            return;
        };
        let super::MenuOutcome::NewFile(made) = outcome else { panic!("{outcome:?}") };
        assert!(made.is_file(), "{}", made.display());
        assert_eq!(made.parent(), Some(dir_guard.0.as_path()));
        assert_ne!(made.file_name().unwrap(), "New Text Document.txt", "the file that was there before is not the new one");
        assert!(made.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt")));
    }
}
