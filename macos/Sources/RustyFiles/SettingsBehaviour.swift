import AppKit

/// The behaviour settings of the General and Files pages (settings.rs), kept with the others in
/// the app's defaults.
extension AppSettings {
    private static var d: UserDefaults { .standard }

    private static func flag(_ key: String, _ fallback: Bool) -> Bool {
        d.object(forKey: key) == nil ? fallback : d.bool(forKey: key)
    }

    private static func store(_ value: Any?, _ key: String) {
        if let value { d.set(value, forKey: key) } else { d.removeObject(forKey: key) }
        NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": key])
    }

    // MARK: General › Startup

    enum Startup: String, CaseIterable { case resume, home, pages }

    /// What a new start opens: the windows and tabs that were open, Home, or chosen pages.
    static var startup: Startup {
        get { d.string(forKey: "startup").flatMap(Startup.init(rawValue:)) ?? .home }
        set { store(newValue.rawValue, "startup") }
    }

    /// "Open specific pages": the folders (or "rustyfiles:home") opened as tabs.
    static var startupPages: [String] {
        get { d.stringArray(forKey: "startupPages") ?? [] }
        set { store(newValue, "startupPages") }
    }

    /// What a new tab shows: "home" (the Home page) or "current" (the folder of the tab it opens from).
    /// Ctrl+T on Windows, ⌘T here: a new tab starts with its address bar open for typing.
    static var newTabAddress: Bool {
        get { flag("newTabAddress", false) }
        set { store(newValue, "newTabAddress") }
    }

    /// Tabs have their × (off: ⌘W and a middle click close them; Windows' tab_close_buttons).
    static var tabCloseButtons: Bool {
        get { flag("tabCloseButtons", true) }
        set { store(newValue, "tabCloseButtons") }
    }

    /// A folder's tab has a button that opens Terminal in that folder (Windows' tab_terminal_button).
    static var tabTerminal: Bool {
        get { flag("tabTerminal", false) }
        set { store(newValue, "tabTerminal") }
    }

    /// Each tab as wide as its name, 72 to 220 points, instead of all alike (Windows' tab_fit_names).
    static var tabsFitNames: Bool {
        get { flag("tabsFitNames", false) }
        set { store(newValue, "tabsFitNames") }
    }

    /// Tabs show the folder's whole path in smaller text instead of its name.
    static var tabPath: Bool {
        get { flag("tabPath", false) }
        set { store(newValue, "tabPath") }
    }

    static var newTabOpens: String {
        get { d.string(forKey: "newTabOpens") ?? "home" }
        set { store(newValue, "newTabOpens") }
    }

    /// Dual pane: each pane shows its own folder's path above it.
    static var dualPanePaths: Bool {
        get { flag("dualPanePaths", true) }
        set { store(newValue, "dualPanePaths") }
    }

    /// A click on the name of the item already selected renames it once the double-click time is
    /// over, as in Finder and Explorer.
    static var slowClickRename: Bool {
        get { flag("slowClickRename", true) }
        set { store(newValue, "slowClickRename") }
    }

    /// Letters typed in a folder go to the filter box instead of selecting the item they start (Windows' type_to_filter).
    static var typeToFilter: Bool {
        get { flag("typeToFilter", false) }
        set { store(newValue, "typeToFilter") }
    }

    /// Dual pane: the two panes one above the other instead of side by side (Windows' dual_pane_vertical).
    static var dualStacked: Bool {
        get { flag("dualStacked", false) }
        set { store(newValue, "dualStacked") }
    }

    /// Closing the window's only tab: "window" closes the window, "home" keeps it and goes Home
    /// (Windows' last_tab_close, issue 456).
    static var lastTabClose: String {
        get { d.string(forKey: "lastTabClose") ?? "window" }
        set { store(newValue, "lastTabClose") }
    }

    /// A tab opened from a menu ("Open in new tab") becomes the active one.
    static var switchToNewTab: Bool {
        get { flag("switchToNewTab", true) }
        set { store(newValue, "switchToNewTab") }
    }

    /// Folders opened from other apps (Dock, `open`, Finder's "Open With") get a window of their
    /// own; off: a tab in the front window.
    static var externalInNewWindow: Bool {
        get { flag("externalInNewWindow", true) }
        set { store(newValue, "externalInNewWindow") }
    }

    // MARK: General › Right-click menu

    /// The item menu's optional commands (settings.rs `ctx_*`), each on unless turned off.
    enum MenuCommand: String, CaseIterable {
        case open, newTab, backgroundTab, newWindow, copyPath, alias, pin, archive, tags, select, ferry, terminal, refresh, properties

        var title: String {
            switch self {
            case .open: String(localized: "Open")
            case .newTab: String(localized: "Open in new tab")
            case .backgroundTab: String(localized: "Open in new tab in background")
            case .newWindow: String(localized: "Open in new window")
            case .copyPath: String(localized: "Copy item path")
            case .alias: String(localized: "Make alias")
            case .pin: String(localized: "Pin to sidebar")
            case .archive: String(localized: "Compress / Extract")
            case .tags: String(localized: "Tags")
            case .ferry: String(localized: "Send with Ferry")
            case .terminal: String(localized: "Open in Terminal")
            case .select: String(localized: "Select")
            case .refresh: String(localized: "Refresh")
            case .properties: String(localized: "Properties")
            }
        }
    }

    /// Commands a menu leaves out until they are turned on (Windows' defaults).
    static let menuOffByDefault: Set<MenuCommand> = [.backgroundTab]

    static func shows(_ c: MenuCommand) -> Bool {
        if menuOffByDefault.contains(c) { return (d.stringArray(forKey: "menuShown") ?? []).contains(c.rawValue) }
        return !(d.stringArray(forKey: "menuHidden") ?? []).contains(c.rawValue)
    }

    static func setShows(_ c: MenuCommand, _ on: Bool) {
        if menuOffByDefault.contains(c) {
            var shown = Set(d.stringArray(forKey: "menuShown") ?? [])
            if on { shown.insert(c.rawValue) } else { shown.remove(c.rawValue) }
            store(Array(shown).sorted(), "menuShown")
            return
        }
        var hidden = Set(d.stringArray(forKey: "menuHidden") ?? [])
        if on { hidden.remove(c.rawValue) } else { hidden.insert(c.rawValue) }
        store(Array(hidden).sorted(), "menuHidden")
    }

    // MARK: Files › View

    /// A check box before each name that adds the item to the selection or takes it away.
    static var selectionBoxes: Bool {
        get { flag("selectionBoxes", false) }
        set { store(newValue, "selectionBoxes") }
    }

    /// Resting the pointer on a row selects it.
    /// The details shown when the pointer rests on an item (size, dates, a picture's size).
    static var hoverDetails: Bool {
        get { flag("hoverDetails", true) }
        set { store(newValue, "hoverDetails") }
    }

    static var selectOnHover: Bool {
        get { flag("selectOnHover", false) }
        set { store(newValue, "selectOnHover") }
    }

    static var showExtensions: Bool {
        get { flag("showExtensions", true) }
        set { store(newValue, "showExtensions") }
    }

    // MARK: Files › Behaviours

    enum SingleClick: String, CaseIterable { case never, folders, always }

    /// Open with one click instead of two.
    static var singleClick: SingleClick {
        get { d.string(forKey: "singleClick").flatMap(SingleClick.init(rawValue:)) ?? .never }
        set { store(newValue.rawValue, "singleClick") }
    }

    /// A folder opened from the list opens in a new tab.
    static var foldersInNewTab: Bool {
        get { flag("foldersInNewTab", false) }
        set { store(newValue, "foldersInNewTab") }
    }

    enum ConfirmDelete: String, CaseIterable { case never, permanent, always }

    /// Ask before deleting: never, only when it is for good (the default), or also before the Trash.
    static var confirmDelete: ConfirmDelete {
        get { d.string(forKey: "confirmDelete").flatMap(ConfirmDelete.init(rawValue:)) ?? .permanent }
        set { store(newValue.rawValue, "confirmDelete") }
    }

    static var warnExtensionChange: Bool {
        get { flag("warnExtensionChange", true) }
        set { store(newValue, "warnExtensionChange") }
    }

    static var doubleClickEmptyGoesUp: Bool {
        get { flag("doubleClickEmptyGoesUp", true) }
        set { store(newValue, "doubleClickEmptyGoesUp") }
    }

    static var upSelectsPrevious: Bool {
        get { flag("upSelectsPrevious", true) }
        set { store(newValue, "upSelectsPrevious") }
    }

    static var addressCommands: Bool {
        get { flag("addressCommands", false) }
        set { store(newValue, "addressCommands") }
    }

    static var archivesAsFolders: Bool {
        get { flag("archivesAsFolders", true) }
        set { store(newValue, "archivesAsFolders") }
    }

    /// Where an archive opened like a folder goes: "here" (this tab), "tab" or "window".
    static var archivesOpenIn: String {
        get { d.string(forKey: "archivesOpenIn") ?? "here" }
        set { store(newValue, "archivesOpenIn") }
    }

    /// Disk images (.dmg) are handed to macOS, which mounts them and has Finder show them as it
    /// does on a double-click there; off, they are mounted here and open like a folder.
    static var diskImagesLikeFinder: Bool {
        get { flag("diskImagesLikeFinder", false) }
        set { store(newValue, "diskImagesLikeFinder") }
    }

    static var openAfterExtract: Bool {
        get { flag("openAfterExtract", false) }
        set { store(newValue, "openAfterExtract") }
    }

    /// Whether horizontal swipes navigate back and forward by default.
    static var swipeNavigation: Bool {
        get { flag("swipeNavigation", true) }
        set { store(newValue, "swipeNavigation") }
    }

    /// The Size column shows folders' sizes by itself, worked out in the background.
    /// Folder sizes are worked out at the top of a drive too (/, a USB disk's root), as on
    /// Windows; off, they are there only on "Calculate size" (issue 324, 963).
    static var folderSizesAtDriveTop: Bool {
        get { flag("folderSizesAtDriveTop", false) }
        set { store(newValue, "folderSizesAtDriveTop") }
    }

    /// Folder sizes are worked out on network shares too (Windows' folder_sizes_on_network); off: only on this Mac's disks.
    static var folderSizesOnNetwork: Bool {
        get { flag("folderSizesOnNetwork", false) }
        set { store(newValue, "folderSizesOnNetwork") }
    }

    static var autoFolderSizes: Bool {
        get { flag("autoFolderSizes", false) }
        set { store(newValue, "autoFolderSizes") }
    }

    /// Folder sizes count what they take on the disk instead of their bytes.
    static var folderSizeOnDisk: Bool {
        get { flag("folderSizeOnDisk", false) }
        set { store(newValue, "folderSizeOnDisk") }
    }

    // MARK: Files › Folder aliases

    /// "@name" in the address bar goes to the folder (settings.rs `folder_aliases`).
    static var folderAliases: [String: String] {
        get { d.dictionary(forKey: "folderAliases") as? [String: String] ?? [:] }
        set { store(newValue, "folderAliases") }
    }
}

// MARK: - sessions (Startup › Continue where you left off)

/// Named sessions (workspace.rs `save_named_session`): a window's tabs saved under a name,
/// opened again from the tab menu.
@MainActor
enum NamedSessions {
    struct Saved: Codable {
        var name: String
        var tabs: [String]
        var active: Int
    }

    private static let key = "namedSessions"

    static var all: [Saved] {
        get {
            guard let data = UserDefaults.standard.data(forKey: key) else { return [] }
            return (try? JSONDecoder().decode([Saved].self, from: data)) ?? []
        }
        set {
            if let data = try? JSONEncoder().encode(newValue) { UserDefaults.standard.set(data, forKey: key) }
        }
    }

    /// Saves (or replaces) a session of this name.
    static func save(_ s: Saved) {
        var list = all.filter { $0.name != s.name }
        list.append(s)
        all = list
    }

    static func delete(_ name: String) { all = all.filter { $0.name != name } }
}

extension AppSettings {
    /// A session opened from the tab menu takes this window's tabs instead of a new window.
    static var sessionsInThisWindow: Bool {
        get { UserDefaults.standard.bool(forKey: "sessionsInThisWindow") }
        set {
            UserDefaults.standard.set(newValue, forKey: "sessionsInThisWindow")
            NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": "sessionsInThisWindow"])
        }
    }
}

/// The windows and their tabs, saved as they change and read at the next start.
@MainActor
enum Sessions {
    struct Window: Codable {
        var tabs: [String]
        var active: Int
    }

    private static let key = "lastSession"

    static func save(_ windows: [Window]) {
        if let data = try? JSONEncoder().encode(windows) { UserDefaults.standard.set(data, forKey: key) }
    }

    static func last() -> [Window] {
        guard let data = UserDefaults.standard.data(forKey: key) else { return [] }
        return (try? JSONDecoder().decode([Window].self, from: data)) ?? []
    }

    /// A tab's address as it is stored: a path, or "rustyfiles:home" / "rustyfiles:settings".
    static func url(_ s: String) -> URL? {
        if s.hasPrefix("rustyfiles:") { return URL(string: s) }
        var isDir: ObjCBool = false
        guard FileManager.default.fileExists(atPath: s, isDirectory: &isDir), isDir.boolValue else { return nil }
        return URL(fileURLWithPath: s)
    }

    static func string(_ u: URL) -> String { u.isFileURL ? u.path : u.absoluteString }
}

// MARK: - the address bar runs programs (Files › Run commands from the address bar)

enum AddressCommand {
    /// Text that is not a place: an app ("terminal", "code", "Visual Studio Code") opens the
    /// folder; a program on the PATH ("code", "open", "make") runs in it. False: nothing found.
    @MainActor
    static func run(_ text: String, in folder: URL) -> Bool {
        let parts = text.trimmingCharacters(in: .whitespaces).split(separator: " ", maxSplits: 1).map(String.init)
        guard let name = parts.first, !name.contains("/") else { return false }
        // an app by its name
        let dirs = ["/Applications", "/Applications/Utilities", "/System/Applications", "/System/Applications/Utilities",
                    FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Applications").path]
        let whole = text.trimmingCharacters(in: .whitespaces).lowercased()
        for dir in dirs {
            let apps = (try? FileManager.default.contentsOfDirectory(atPath: dir)) ?? []
            if let app = apps.first(where: { $0.lowercased() == whole + ".app" }) {
                NSWorkspace.shared.open([folder], withApplicationAt: URL(fileURLWithPath: dir).appendingPathComponent(app), configuration: NSWorkspace.OpenConfiguration())
                return true
            }
        }
        // a program on the PATH, run in the folder, out of sight
        let path = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"]
        guard let exe = path.map({ $0 + "/" + name }).first(where: { FileManager.default.isExecutableFile(atPath: $0) }) else { return false }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/zsh")
        p.arguments = ["-lc", ([exe] + parts.dropFirst()).joined(separator: " ")]
        p.currentDirectoryURL = folder
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        return (try? p.run()) != nil
    }
}
