import AppKit
import UniformTypeIdentifiers

// MARK: - settings

extension AppSettings {
    /// General › Startup › HyperSearch: the search panel and its shortcut, off until it is switched on.
    static var hyperSearch: Bool {
        get { UserDefaults.standard.bool(forKey: "hyperSearch") }
        set {
            UserDefaults.standard.set(newValue, forKey: "hyperSearch")
            GlobalHotKey.apply()
            if newValue { HyperSearchAccess.ask() }
            NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": "hyperSearch"])
        }
    }

    /// HyperSearch's shortcut (GlobalHotKey.searchChoices). ⌥Space to start with, the Mac's
    /// form of Alt+Space on Windows.
    static var hyperSearchHotKey: String {
        get {
            let saved = UserDefaults.standard.string(forKey: "hyperSearchHotKey") ?? "opt-space"
            // the shortcut that opens a window took that key since: the first free one
            return saved != globalHotKey ? saved : GlobalHotKey.searchChoices.first { $0.id != globalHotKey }?.id ?? saved
        }
        set {
            UserDefaults.standard.set(newValue, forKey: "hyperSearchHotKey")
            GlobalHotKey.apply()
            NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": "hyperSearchHotKey"])
        }
    }
}

// MARK: - a question to Spotlight's index

/// One question to the index macOS keeps (Spotlight, through NSMetadataQuery): a condition and
/// where to look. The paths found are handed over in batches as they arrive, on the query's own
/// queue, so nothing waits on the main thread; `stop()` ends it early. It knows nothing about
/// names or about HyperSearch, so a search in file contents can use it the same way.
final class SpotlightQuery: NSObject, @unchecked Sendable {
    private let query = NSMetadataQuery()
    private let queue = OperationQueue()
    private let limit: Int
    private let found: ([String], Bool) -> Void
    // both on the queue only
    private var taken = 0
    private var ended = false

    /// `found` gets the paths that are new and whether that was all, on the query's queue. The
    /// search ends by itself after `limit` paths. The scope to start with is the local disks;
    /// the "indexed" one (NSMetadataQueryIndexedLocalComputerScope) finds nothing on macOS 27.2.
    init(_ predicate: NSPredicate, scopes: [Any] = [NSMetadataQueryLocalComputerScope], limit: Int, found: @escaping ([String], Bool) -> Void) {
        self.limit = limit
        self.found = found
        super.init()
        queue.maxConcurrentOperationCount = 1
        query.predicate = predicate
        query.searchScopes = scopes
        query.operationQueue = queue
        // a tenth of a second between batches: the first names show while the rest is gathered
        query.notificationBatchingInterval = 0.1
        for name in [Notification.Name.NSMetadataQueryGatheringProgress, .NSMetadataQueryDidFinishGathering] {
            NotificationCenter.default.addObserver(self, selector: #selector(arrived(_:)), name: name, object: query)
        }
    }

    func start() {
        queue.addOperation { [self] in
            guard !ended, !query.start() else { return }
            ended = true
            found([], true)
        }
    }

    func stop() {
        queue.addOperation { [self] in
            guard !ended else { return }
            ended = true
            query.stop()
        }
    }

    @objc private func arrived(_ note: Notification) {
        guard !ended else { return }
        query.disableUpdates()
        let count = min(query.resultCount, limit)
        var paths: [String] = []
        if count > taken {
            paths.reserveCapacity(count - taken)
            for i in taken..<count {
                if let path = (query.result(at: i) as? NSMetadataItem)?.value(forAttribute: NSMetadataItemPathKey) as? String { paths.append(path) }
            }
            taken = count
        }
        query.enableUpdates()
        let done = note.name == .NSMetadataQueryDidFinishGathering || taken >= limit
        if done {
            ended = true
            query.stop()
        }
        if done || !paths.isEmpty { found(paths, done) }
    }
}

// MARK: - what is asked and what is kept

/// HyperSearch's rules, with no state of their own (the query's queue uses them): the condition
/// Spotlight gets for what was typed, which of its answers are kept, and their order.
enum HyperSearchMatch {
    /// The most answers a search takes from Spotlight ("do" is in 16,000 names on a developer's
    /// Mac), and how many of the best stay in the list.
    static let limit = 5_000
    static let kept = 50

    static func words(_ typed: String) -> [String] {
        typed.split(whereSeparator: \.isWhitespace).map(String.init)
    }

    /// The condition: every typed word somewhere in the name, whatever its case and accents.
    /// nil when nothing is typed.
    static func predicate(_ typed: String) -> NSPredicate? {
        let each = words(typed).map { word -> NSPredicate in
            // a typed * or ? is that character, not a wildcard
            var plain = ""
            for c in word {
                if c == "\\" || c == "*" || c == "?" { plain.append("\\") }
                plain.append(c)
            }
            return NSPredicate(format: "kMDItemFSName LIKE[cd] %@", "*" + plain + "*")
        }
        // NSMetadataQuery throws on an AND of one condition
        return each.isEmpty ? nil : each.count == 1 ? each[0] : NSCompoundPredicate(andPredicateWithSubpredicates: each)
    }

    private static func fold(_ s: String) -> String { s.folding(options: [.caseInsensitive, .diacriticInsensitive], locale: nil) }

    /// How a name has a word, whatever its case and accents: 3 the name starts with it, 2 a
    /// word of the name starts with it, 1 it is inside, 0 it is not there.
    static func match(_ name: String, _ word: String) -> Int {
        let n = fold(name), w = fold(word)
        var best = 0
        var from = n.startIndex
        while let r = n.range(of: w, range: from..<n.endIndex) {
            if r.lowerBound == n.startIndex { return 3 }
            let before = n[n.index(before: r.lowerBound)]
            best = max(best, before.isLetter || before.isNumber ? 1 : 2)
            from = n.index(after: r.lowerBound)
        }
        return best
    }

    /// Whether the word is the whole name, with or without the extension.
    static func isName(_ name: String, _ word: String) -> Bool {
        let w = fold(word)
        return fold(name) == w || fold((name as NSString).deletingPathExtension) == w
    }

    /// Whether the name has every word. Spotlight splits a word at an apostrophe (and other
    /// signs) and then answers with names that only have the pieces: "it's" found 520 names
    /// with "it" and "s" in them.
    static func named(_ name: String, _ words: [String]) -> Bool {
        words.allSatisfy { match(name, $0) > 0 }
    }

    /// The folders at the top of the disk that are the system's own (Finder hides most of them).
    private static let systemFolders: Set<Substring> = ["System", "Library", "private", "usr", "bin", "sbin", "opt", "cores", "dev", "etc", "tmp", "var"]

    /// Folders of downloaded and generated code, which hold thousands of names and are rarely
    /// searched: the ones the Windows app's index skips (nameindex.rs, SKIP_NAMES) that are not
    /// hidden here anyway.
    private static let codeFolders: Set<Substring> = ["node_modules", "__pycache__"]

    /// Whether a found path is something a person looks for. Left out: the system's folders and
    /// the Library folders (615 of the 994 names with "report" on one Mac), hidden items, what
    /// is inside a package, folders of downloaded code, and apps, which get results of their
    /// own. `isPackage` says whether a folder with that name is a package.
    static func keeps(_ path: String, home: String, isPackage: (String) -> Bool) -> Bool {
        let library = home + "/Library/"
        if path + "/" == library { return false }
        if path.hasPrefix(library) {
            // iCloud Drive and the cloud disks (Dropbox, OneDrive…) are in the Library, and they
            // are the user's own files. An app's folder in iCloud shows what is in its
            // "Documents"; that folder itself is in every one of them and is not a result.
            let inside = path.dropFirst(library.count).split(separator: "/")
            switch inside.first {
            case "CloudStorage": break
            case "Mobile Documents":
                guard inside.count > 1, inside[1] == "com~apple~CloudDocs" || (inside.count > 3 && inside[2] == "Documents") else { return false }
            default: return false
            }
        }
        let parts = path.split(separator: "/")
        guard let first = parts.first, let last = parts.last, !systemFolders.contains(first) else { return false }
        if last.lowercased().hasSuffix(".app") { return false }
        for (i, part) in parts.enumerated() {
            if part.hasPrefix(".") || codeFolders.contains(part) { return false }
            if i < parts.count - 1, isPackage(String(part)) { return false }
        }
        return true
    }

    /// One kept answer with what its place in the list depends on.
    struct Ranked {
        let path: String
        /// `match` for each word, added up.
        let match: Int
        let depth: Int
        /// How many of the words are the whole name.
        let whole: Int
        /// The command palette's measure for each word, added up.
        let score: Int
    }

    /// Best first: how the name has the words, then the item nearer the top of the disk, then
    /// a word that is the whole name, then the palette's measure, then by path so that the
    /// order holds still from one batch to the next. Nearness comes before the finer measures:
    /// with "do" typed, Documents and Downloads in the home folder were behind every "DO.js"
    /// and "docs" deep inside the projects, and out of the list.
    static func before(_ a: Ranked, _ b: Ranked) -> Bool {
        if a.match != b.match { return a.match > b.match }
        if a.depth != b.depth { return a.depth < b.depth }
        if a.whole != b.whole { return a.whole > b.whole }
        if a.score != b.score { return a.score > b.score }
        return a.path.localizedStandardCompare(b.path) == .orderedAscending
    }

    /// The list after a batch: the batch's paths that are kept join the best so far, in order,
    /// and the list is cut to `kept`.
    static func merge(_ best: [Ranked], with paths: [String], words: [String], home: String, isPackage: (String) -> Bool) -> [Ranked] {
        var all = best
        for path in paths where keeps(path, home: home, isPackage: isPackage) {
            let name = (path as NSString).lastPathComponent
            guard named(name, words) else { continue }
            all.append(Ranked(
                path: path, match: words.reduce(0) { $0 + match(name, $1) }, depth: path.split(separator: "/").count,
                whole: words.filter { isName(name, $0) }.count,
                score: words.reduce(0) { $0 + (CommandPalette.score($1, name) ?? 0) }))
        }
        all.sort(by: before)
        return Array(all.prefix(kept))
    }
}

/// One row of HyperSearch's list.
struct HyperSearchRow {
    let url: URL
    /// A folder that opens as one (a package is one item).
    let isFolder: Bool
    let icon: NSImage

    /// nil when the item is gone.
    init?(_ path: String) {
        let url = URL(fileURLWithPath: path)
        guard let v = try? url.resourceValues(forKeys: [.isDirectoryKey, .isPackageKey]) else { return nil }
        self.url = url
        isFolder = v.isDirectory == true && v.isPackage != true
        icon = NSWorkspace.shared.icon(forFile: path)
    }
}

/// The search for one typed text: Spotlight's batches are filtered, put in order and made into
/// rows (is it a folder, its icon) on the query's queue, and `show` gets each finished list
/// there, with whether it is the last one.
private final class HyperSearchRun: @unchecked Sendable {
    private var query: SpotlightQuery?
    private let extra: Set<String>
    // the rest on the query's queue only
    private var best: [HyperSearchMatch.Ranked] = []
    private var rows: [String: HyperSearchRow?] = [:]
    private var packages: [String: Bool] = [:]
    private var shown: [String]?
    private var seen: Set<String> = []

    /// nil when nothing is typed. `packageExtensions` is Settings' list of package extensions.
    init?(_ typed: String, packageExtensions: Set<String>, show: @escaping ([HyperSearchRow], Bool) -> Void) {
        guard let predicate = HyperSearchMatch.predicate(typed) else { return nil }
        extra = packageExtensions
        let words = HyperSearchMatch.words(typed)
        let home = NSHomeDirectory()
        query = SpotlightQuery(predicate, limit: HyperSearchMatch.limit) { [weak self] paths, done in
            guard let self else { return }
            var paths = paths
            // The home folder's own items come from the disk as well, with the first batch.
            // Spotlight leaves Desktop, Documents and Downloads out for an app that macOS
            // has not let into them, and after the user allows it, an app that is already
            // running still does not get those three folders themselves until it starts again
            // (measured on macOS 27.2.1: what is inside them arrives a few seconds later).
            if seen.isEmpty {
                paths += ((try? FileManager.default.contentsOfDirectory(atPath: home)) ?? []).map { home + "/" + $0 }
            }
            paths = paths.filter { self.seen.insert($0).inserted }
            best = HyperSearchMatch.merge(best, with: paths, words: words, home: home) { self.isPackage($0) }
            // a batch that changed nothing in the list is not drawn again
            let now = best.map(\.path)
            guard done || now != shown else { return }
            shown = now
            show(now.compactMap { self.row($0) }, done)
        }
    }

    func start() { query?.start() }
    func stop() { query?.stop() }

    private func row(_ path: String) -> HyperSearchRow? {
        if let known = rows[path] { return known }
        let row = HyperSearchRow(path)
        rows[path] = row
        return row
    }

    /// ItemDisplay.isPackageDirectory's rule, with a memory of this queue's own (that one's is
    /// the main thread's).
    private func isPackage(_ name: String) -> Bool {
        let ext = (name as NSString).pathExtension.lowercased()
        guard !ext.isEmpty else { return false }
        if extra.contains(ext) { return true }
        if let known = packages[ext] { return known }
        let type = UTType(filenameExtension: ext)
        let package = type.map { $0.conforms(to: .package) || $0.conforms(to: .application) || $0.conforms(to: .bundle) } ?? false
        packages[ext] = package
        return package
    }
}

// MARK: - the folders macOS guards

/// macOS leaves Desktop, Documents, Downloads and iCloud Drive out of Spotlight's answers for an
/// app it has not let into them: a search then has nothing from inside them, and nothing says
/// so. An app is let in when it opens the folder and the user allows it. So each of them is
/// opened and closed when HyperSearch is switched on: where the user has not decided yet,
/// macOS asks them at that moment. It is not done when the panel opens, because macOS'
/// question takes the keyboard, and the panel closes when it loses the keyboard. An open can
/// wait for the answer, so it is done off the main thread.
enum HyperSearchAccess {
    /// Nothing is opened in the self-test, which must not put macOS' questions on the screen.
    static func ask() {
        guard ProcessInfo.processInfo.environment["RF_SELFTEST"] == nil else { return }
        let home = NSHomeDirectory()
        DispatchQueue.global(qos: .userInitiated).async {
            for folder in ["Desktop", "Documents", "Downloads", "Library/Mobile Documents/com~apple~CloudDocs"] {
                let fd = open(home + "/" + folder, O_RDONLY | O_DIRECTORY)
                let problem = errno
                if fd >= 0 {
                    close(fd)
                } else if problem != ENOENT {
                    // ENOENT: the folder is not on this Mac (no iCloud Drive)
                    Log.write("HyperSearch: macOS does not let rustyfiles into ~/\(folder) (\(problem)), so Spotlight leaves what is inside it out of the results")
                }
            }
        }
    }
}

// MARK: - the panel

/// HyperSearch (the Windows app's quick search, Alt+Space there): a field and a list over
/// whatever app is in front, opened by a shortcut of its own (Settings › General › Startup). It finds
/// files and folders by name in the index macOS keeps. Return opens: a folder in rustyfiles,
/// anything else with its app; ⌘Return shows the item in its folder, in rustyfiles. Esc, the
/// shortcut again or a click elsewhere closes it. The panel takes the keyboard without bringing
/// rustyfiles forward, so the app in front stays in front and has the keyboard back after Esc
/// (discussion 3314).
@MainActor
final class HyperSearch: NSObject, NSTextFieldDelegate, NSTableViewDataSource, NSTableViewDelegate {
    private static var current: HyperSearch?

    static var isOpen: Bool { current != nil }

    /// The panel when it is open (RF_SNAPSHOT draws it).
    static var window: NSWindow? { current?.panel }

    /// What the shortcut does: opens the panel, or closes the open one.
    static func toggle() {
        if let current { current.close() } else { show() }
    }

    static func show() {
        current?.close()
        let s = HyperSearch()
        current = s
        s.present()
    }

    /// Development (RF_DEMO_HYPERSEARCH): types `text` into the open panel.
    static func demoType(_ text: String) {
        guard let s = current else { return }
        s.field.stringValue = text
        s.field.currentEditor()?.selectedRange = NSRange(location: (text as NSString).length, length: 0)
        s.search()
    }

    /// The self-test: rows without a search (Spotlight does not index its scratch folder), and
    /// a key the way the field hands it on; `reveal` is ⌘Return.
    static func demoRows(_ urls: [URL]) {
        current?.show(urls.compactMap { HyperSearchRow($0.path) }, done: true)
    }

    @discardableResult
    static func demoKey(_ command: Selector, reveal: Bool = false) -> Bool {
        guard let s = current else { return false }
        if reveal {
            s.runSelected(reveal: true)
            return true
        }
        return s.key(command)
    }

    private let panel: HyperSearchPanel
    private let field = NSTextField()
    private let table = NSTableView()
    private let scroll = NSScrollView()
    private let nothing = NSTextField(labelWithString: String(localized: "No files or folders found"))
    private let width: CGFloat = 680
    private let rowHeight: CGFloat = 44
    private let maxRows = 10

    private var rows: [HyperSearchRow] = []
    private var run: HyperSearchRun?
    /// Counts the searches: a list that arrives for an older text is dropped.
    private var asked = 0
    /// The last search ended and found nothing.
    private var empty = false
    /// The selection was moved by hand since the text changed: it stays on its item.
    private var moved = false

    private override init() {
        panel = HyperSearchPanel(
            contentRect: NSRect(x: 0, y: 0, width: width, height: 56), styleMask: [.borderless, .nonactivatingPanel, .fullSizeContentView],
            backing: .buffered, defer: false)
        super.init()
        build()
    }

    // MARK: view

    private func build() {
        let root = PaletteBackground()
        panel.contentView = root
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = true
        panel.level = .floating
        // over a full-screen app too, on whatever desktop is in front
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        // rustyfiles is not the app in front while the panel is open
        panel.hidesOnDeactivate = false
        panel.onResign = { [weak self] in self?.close() }
        panel.onReveal = { [weak self] in self?.runSelected(reveal: true) }

        field.isBordered = false
        field.drawsBackground = false
        field.focusRingType = .none
        field.font = .systemFont(ofSize: 17)
        field.placeholderString = String(localized: "Search files and folders")
        field.delegate = self
        field.cell?.isScrollable = true
        field.cell?.wraps = false
        root.addSubview(field)

        let col = NSTableColumn(identifier: .init("c"))
        table.addTableColumn(col)
        table.headerView = nil
        table.rowHeight = rowHeight
        table.intercellSpacing = .zero
        table.backgroundColor = .clear
        table.style = .plain
        table.selectionHighlightStyle = .regular
        // the field keeps the keyboard when a row is clicked
        table.refusesFirstResponder = true
        table.dataSource = self
        table.delegate = self
        table.target = self
        table.action = #selector(clicked)
        scroll.documentView = table
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        root.addSubview(scroll)

        nothing.font = .systemFont(ofSize: 13)
        nothing.textColor = .secondaryLabelColor
        nothing.alignment = .center
        nothing.isHidden = true
        root.addSubview(nothing)
    }

    /// On the screen the pointer is on, a fifth of the way down, where the eye already is.
    private func present() {
        let screen = NSScreen.screens.first { $0.frame.contains(NSEvent.mouseLocation) } ?? NSScreen.main
        let area = screen?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1280, height: 800)
        let h = panel.frame.height
        panel.setFrame(NSRect(x: area.midX - width / 2, y: area.maxY - area.height * 0.2 - h, width: width, height: h), display: true)
        resize()
        // in front of the other app's windows, and key, without rustyfiles becoming the app in front
        panel.orderFrontRegardless()
        panel.makeKey()
        panel.makeFirstResponder(field)
    }

    /// The panel grows downwards from its top edge: the field alone, or with the list (or the
    /// line that says nothing was found) under it.
    private func resize() {
        let listH = !rows.isEmpty ? CGFloat(min(rows.count, maxRows)) * rowHeight + 8 : empty ? rowHeight + 8 : 0
        let h = 56 + listH
        var f = panel.frame
        let top = f.maxY
        f.size.height = h
        f.origin.y = top - h
        panel.setFrame(f, display: true)
        field.frame = NSRect(x: 18, y: h - 44, width: width - 36, height: 26)
        scroll.frame = NSRect(x: 6, y: 6, width: width - 12, height: max(listH - 4, 0))
        scroll.isHidden = rows.isEmpty
        nothing.frame = NSRect(x: 18, y: 6 + (rowHeight - 18) / 2, width: width - 36, height: 18)
        nothing.isHidden = !(rows.isEmpty && empty)
        table.tableColumns.first?.width = scroll.frame.width
    }

    func close() {
        guard Self.current === self else { return }
        Self.current = nil
        run?.stop()
        run = nil
        panel.onResign = nil
        panel.orderOut(nil)
    }

    // MARK: searching

    /// The text changed: a new question to Spotlight. The list of the text before stays until
    /// the first batch of this one arrives (a few hundredths of a second), so it does not blink.
    private func search() {
        run?.stop()
        run = nil
        asked += 1
        moved = false
        let id = asked
        run = HyperSearchRun(field.stringValue, packageExtensions: AppSettings.packageExtensionSet) { [weak self] rows, done in
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard let self, self.asked == id else { return }
                    self.show(rows, done: done)
                }
            }
        }
        // nothing typed: nothing listed
        guard let run else { return show([], done: false) }
        run.start()
    }

    private func show(_ list: [HyperSearchRow], done: Bool) {
        let selected = moved && rows.indices.contains(table.selectedRow) ? rows[table.selectedRow].url : nil
        rows = list
        empty = done && list.isEmpty
        table.reloadData()
        if !rows.isEmpty {
            // the best match, or the item the selection was moved to while it is still listed
            let row = selected.flatMap { url in rows.firstIndex { $0.url == url } } ?? 0
            table.selectRowIndexes([row], byExtendingSelection: false)
            table.scrollRowToVisible(row)
        }
        resize()
    }

    // MARK: keys

    /// Return opens the selected item: a folder in rustyfiles (the way `open -a rustyfiles
    /// <folder>` does, so "in a new window or a tab" holds), anything else with its app.
    /// `reveal` (⌘Return): its folder in rustyfiles, with the item selected.
    private func runSelected(reveal: Bool) {
        let row = table.selectedRow
        guard rows.indices.contains(row) else { return }
        let item = rows[row]
        close()
        if reveal {
            NSApp.activate()
            AppDelegate.shared.openWindow(at: item.url.deletingLastPathComponent(), selecting: item.url.lastPathComponent)
        } else if item.isFolder {
            NSApp.activate()
            AppDelegate.shared.application(NSApp, open: [item.url])
        } else {
            NSWorkspace.shared.open(item.url)
        }
    }

    @objc private func clicked() {
        runSelected(reveal: NSApp.currentEvent?.modifierFlags.contains(.command) == true)
    }

    func controlTextDidChange(_ obj: Notification) { search() }

    func control(_ control: NSControl, textView: NSTextView, doCommandBy sel: Selector) -> Bool { key(sel) }

    /// A key the field does not keep for itself; false: the field's own.
    private func key(_ sel: Selector) -> Bool {
        switch sel {
        case #selector(NSResponder.moveDown(_:)): move(1)
        case #selector(NSResponder.moveUp(_:)): move(-1)
        case #selector(NSResponder.pageDown(_:)), #selector(NSResponder.scrollPageDown(_:)): move(maxRows)
        case #selector(NSResponder.pageUp(_:)), #selector(NSResponder.scrollPageUp(_:)): move(-maxRows)
        case #selector(NSResponder.insertNewline(_:)): runSelected(reveal: false)
        case #selector(NSResponder.cancelOperation(_:)): close()
        default: return false
        }
        return true
    }

    private func move(_ by: Int) {
        guard !rows.isEmpty else { return }
        let row = min(max(table.selectedRow + by, 0), rows.count - 1)
        table.selectRowIndexes([row], byExtendingSelection: false)
        table.scrollRowToVisible(row)
        moved = true
    }

    func numberOfRows(in tableView: NSTableView) -> Int { rows.count }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let cell = (tableView.makeView(withIdentifier: HyperSearchRowView.id, owner: nil) as? HyperSearchRowView) ?? HyperSearchRowView()
        cell.row = rows[row]
        return cell
    }
}

/// A panel that takes the keyboard while another app stays in front.
private final class HyperSearchPanel: NSPanel {
    var onResign: (() -> Void)?
    var onReveal: (() -> Void)?

    override var canBecomeKey: Bool { true }

    override func resignKey() {
        super.resignKey()
        onResign?()
    }

    /// ⌘Return (and ⌘Enter): the field does not hand a key with ⌘ on as a command.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if event.type == .keyDown, event.keyCode == 36 || event.keyCode == 76,
            event.modifierFlags.intersection([.command, .option, .control, .shift]) == .command {
            onReveal?()
            return true
        }
        return super.performKeyEquivalent(with: event)
    }
}

/// A found item: its icon, its name, and the folder it is in under the name.
private final class HyperSearchRowView: NSTableCellView {
    static let id = NSUserInterfaceItemIdentifier("hyperSearchRow")

    var row: HyperSearchRow? { didSet { needsDisplay = true } }

    init() {
        super.init(frame: .zero)
        identifier = Self.id
    }

    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ dirtyRect: NSRect) {
        guard let row else { return }
        let p = Palette.of(self)
        let h = bounds.height
        row.icon.draw(in: NSRect(x: 10, y: (h - 26) / 2, width: 26, height: 26))
        let para = NSMutableParagraphStyle()
        para.lineBreakMode = .byTruncatingMiddle
        let textW = bounds.width - 48 - 12
        (row.url.lastPathComponent as NSString).draw(
            in: NSRect(x: 48, y: h / 2 - 1, width: textW, height: 18),
            withAttributes: [.font: NSFont.systemFont(ofSize: 13.5), .foregroundColor: p.text, .paragraphStyle: para])
        // the folder, with ~ for the home folder
        let folder = row.url.deletingLastPathComponent().path
        let home = NSHomeDirectory()
        let place = folder == home ? "~" : folder.hasPrefix(home + "/") ? "~" + folder.dropFirst(home.count) : folder
        (place as NSString).draw(
            in: NSRect(x: 48, y: h / 2 - 16, width: textW, height: 15),
            withAttributes: [.font: NSFont.systemFont(ofSize: 11.5), .foregroundColor: p.textSecondary, .paragraphStyle: para])
    }
}
