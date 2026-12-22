import AppKit

/// Development aid (RF_SELFTEST): the file operation engine and its undo, run for real in a
/// scratch folder, each step checked; prints PASS or FAIL lines and quits.
@MainActor
enum SelfTest {
    private static var failures = 0

    private static func check(_ ok: Bool, _ what: String) {
        print((ok ? "PASS " : "FAIL ") + what)
        if !ok { failures += 1 }
    }

    private static func finish(_ root: URL) {
        try? FileManager.default.removeItem(at: root)
        print(failures == 0 ? "ALL PASSED" : "\(failures) FAILED")
        exit(failures == 0 ? 0 : 1)
    }

    static func run() {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("rf-selftest-\(UUID().uuidString)")
        let a = root.appendingPathComponent("a"), b = root.appendingPathComponent("b")
        try? fm.createDirectory(at: a.appendingPathComponent("folder/inner"), withIntermediateDirectories: true)
        try? fm.createDirectory(at: b, withIntermediateDirectories: true)
        try? Data(repeating: 7, count: 3_000_000).write(to: a.appendingPathComponent("big.bin"))
        try? "hello".write(to: a.appendingPathComponent("folder/inner/note.txt"), atomically: true, encoding: .utf8)
        let um = FileUndo.shared.manager

        let sidebarOrder = AppSettings.defaultSidebarSectionOrder
        check(AppSettings.normalizedSidebarSectionOrder([]) == sidebarOrder,
              "a missing sidebar order keeps the original layout")
        check(AppSettings.normalizedSidebarSectionOrder(["drives", "unknown", "drives"]) == [.drives, .libraries, .pinned, .cloud, .tree, .tags],
              "the saved sidebar order skips duplicates and unknown sections and appends missing ones")
        check(SidebarSectionOrderView.moving(sidebarOrder, from: 0, before: sidebarOrder.count) == Array(sidebarOrder.dropFirst()) + [.libraries]
                && SidebarSectionOrderView.moving(sidebarOrder, from: 1, before: 0).first == .pinned
                && SidebarSectionOrderView.moving(sidebarOrder, from: 1, before: 2) == sidebarOrder,
              "a sidebar drop can move a section to either end or leave it in place")

        do {
            let folder = try Folder.open(path: a.path, column: .name, ascending: true, foldersFirst: true, showHidden: false)
            let tab = BrowserTab(url: a)
            tab.folder = folder
            tab.error = ("old error", false)
            let list = FileListController()
            list.show(folder, at: tab.url, selecting: ["big.bin"])
            tab.url = b
            check(tab.folder == nil && tab.error == nil, "changing a tab's URL discards the previous listing and error")
            list.holdWhileLoading()
            check(list.numberOfRows(in: list.table) > 0 && list.card.blocksFileInteraction,
                  "the grace period keeps drawing the previous rows without mouse interaction")
            check(list.url == nil && list.folder == nil && list.selectedURLs.isEmpty && list.contextMenu().items.isEmpty,
                  "the previous directory is not actionable during the grace period")
            let next = try Folder.open(path: b.path, column: .name, ascending: true, foldersFirst: true, showHidden: false)
            list.show(next, at: b, selecting: [])
            check(list.url == b && !list.card.blocksFileInteraction,
                  "a quick result replaces the held rows and restores interaction")
            list.show(folder, at: a, selecting: ["big.bin"])
            list.holdWhileLoading()
            list.showLoading()
            check(list.numberOfRows(in: list.table) == 0 && list.selectedURLs.isEmpty,
                  "the loading state clears the held rows")
        } catch {
            check(false, "directory loading regression fixture opens: \(error)")
        }

        let permissionList = FileListController()
        let permissionHost = NSView(frame: NSRect(x: 0, y: 0, width: 800, height: 500))
        permissionList.card.frame = permissionHost.bounds
        permissionHost.addSubview(permissionList.card)
        permissionList.show(error: "Test permission error", at: a, needsAccess: true)
        permissionList.card.needsLayout = true
        permissionList.card.layoutSubtreeIfNeeded()
        let privacyButton = permissionList.card.subviews.compactMap { $0 as? ClosureButton }
            .first { $0.title == String(localized: "Open Privacy Settings") }
        let buttonHit = privacyButton.map { button in
            let center = NSPoint(x: button.frame.midX, y: button.frame.midY)
            return permissionList.card.hitTest(permissionHost.convert(center, from: permissionList.card)) === button
        }
        check(buttonHit == true, "the privacy settings button receives hits above the file view")

        check(AppSettings.normalizedPackageExtension(" .APP ") == "app" && AppSettings.normalizedPackageExtension("xcodeproj") == "xcodeproj",
              "package extension entries normalize case and accept an optional leading dot")
        check([" ", ".", "..app", "bad/path", "app, bundle"].allSatisfy { AppSettings.normalizedPackageExtension($0) == nil },
              "package extension entries reject empty input, paths and multiple extensions")
        check(Set(["app", "framework", "xcodeproj"]).isSubset(of: Set(AppSettings.defaultPackageExtensions)),
              "default package extensions cover apps, frameworks and Xcode projects")
        check(ItemDisplay.isPackageDirectory(named: "Demo.app", extraExtensions: []),
              "system package types are recognized with an empty extra list")
        let custom = "Demo.RFSELFTESTBUNDLE"
        check(!ItemDisplay.isPackageDirectory(named: custom, extraExtensions: [])
                  && ItemDisplay.isPackageDirectory(named: custom, extraExtensions: ["rfselftestbundle"])
                  && !ItemDisplay.isPackageDirectory(named: custom, extraExtensions: []),
              "custom extensions supplement rather than alter the cached system result")

        let tileItem = TileItem()
        tileItem.tile.hoverPoint = NSPoint(x: 10, y: 10)
        tileItem.tile.hovered = true
        tileItem.prepareForReuse()
        check(!tileItem.tile.hovered && tileItem.tile.hoverPoint == nil, "a reused grid tile forgets the old item's hover")

        var crc = CRC32()
        crc.update(Data("123456789".utf8))
        check(crc.value == 0xCBF4_3926, "CRC32 gives the standard check value")
        check(PropertiesWindow.normalizedHash(" 0xAB-CD:ef 12 ") == "abcdef12", "a pasted hash is compared without spaces, dashes and 0x")
        let sample = """
            <!DOCTYPE NETSCAPE-Bookmark-file-1>
            <DL><p>
                <DT><H3 ADD_DATE="1" PERSONAL_TOOLBAR_FOLDER="true">Bookmarks bar</H3>
                <DL><p>
                    <DT><A HREF="file:///Users/me/My%20Folder" ICON="data:x">My Folder</A>
                    <DT><H3>More</H3>
                    <DL><p>
                        <DT><A HREF="https://example.com/a?b=1&amp;c=2">Web &amp; more</A>
                    </DL><p>
                </DL><p>
                <DT><A HREF="file:///Applications">Apps</A>
            </DL><p>
            """
        let marks = Bookmarks.parse(sample)
        check(marks == [
            .link(name: "My Folder", target: "/Users/me/My Folder"),
            .folder(name: "More", children: [.link(name: "Web & more", target: "https://example.com/a?b=1&c=2")]),
            .link(name: "Apps", target: "/Applications"),
        ], "a browser's bookmark file is read, its toolbar folder first")
        check(Bookmarks.parse(Bookmarks.toHTML(marks)) == marks, "the bookmarks bar is written as a bookmark file that reads back the same")
        check(GitRepo.isValidBranchName("feature/new-look") && !GitRepo.isValidBranchName("bad name")
              && !GitRepo.isValidBranchName("a..b") && !GitRepo.isValidBranchName("-x") && !GitRepo.isValidBranchName("x.lock"),
              "a branch name is checked as git does")
        let tagged: [String: Set<String>] = ["red": ["/a", "/b"], "work": ["/b", "/c"], "done": ["/c"]]
        let tq = { (q: String) in TagQuery.eval(TagQuery.parse(TagQuery.expression(q) ?? ""), with: { tagged[$0] ?? [] }, all: { ["/a", "/b", "/c"] }) }
        check(tq("tag:red AND work") == ["/b"] && tq("tag:red OR work NOT done") == ["/a", "/b"] && tq("etiket:değil done") == ["/a", "/b"],
              "tag searches with AND, OR and NOT read left to right")
        let held = root.appendingPathComponent("held.txt")
        try? "x".write(to: held, atomically: true, encoding: .utf8)
        let holder = Process()
        holder.executableURL = URL(fileURLWithPath: "/usr/bin/tail")
        holder.arguments = ["-f", held.path]
        holder.standardOutput = FileHandle.nullDevice
        try? holder.run()
        Thread.sleep(forTimeInterval: 0.3)
        check(Lockers.holders([held]).contains { $0.pid == holder.processIdentifier }, "\"Programs using it\" finds a program that has the file open")
        holder.terminate()
        let qa = QuickCommands.arguments("--open \"two words\" {selection} -C {folder}", folder: URL(fileURLWithPath: "/tmp/d"),
                                         selection: [URL(fileURLWithPath: "/a b"), URL(fileURLWithPath: "/c")])
        check((try? qa.get()) == ["--open", "two words", "/a b", "/c", "-C", "/tmp/d"], "a command's arguments get the folder and the selection")
        if case .failure(.noSelection) = QuickCommands.arguments("{selection}", folder: nil, selection: []) {
            check(true, "a command that needs a selection says so when there is none")
        } else { check(false, "a command that needs a selection says so when there is none") }

        // 0. the Git look-up ends at the disk's root and finds a repository from inside it (issue 429)
        check(GitRepo.repoRoot(URL(fileURLWithPath: "/")) == nil, "no repository above the root")
        check(GitRepo.repoRoot(URL(string: "file:///../")!) == nil, "a URL above the root ends too")
        let repo = root.appendingPathComponent("repo")
        try? fm.createDirectory(at: repo.appendingPathComponent(".git"), withIntermediateDirectories: true)
        try? fm.createDirectory(at: repo.appendingPathComponent("src/deep"), withIntermediateDirectories: true)
        check(GitRepo.repoRoot(repo.appendingPathComponent("src/deep"))?.standardizedFileURL.path == repo.standardizedFileURL.path,
              "a folder in a repository finds its root")

        // 0-. Settings in categories (as on Windows since 2026-12-07): every setting the long pages
        // had is on exactly one sub-page, none twice, none lost; each category has a sub-page
        do {
            let before = SettingsContent.everyRow().compactMap(\.title).sorted()
            let after = SettingsPage.allCases.flatMap { SettingsContent.rows($0).compactMap(\.title) }.sorted()
            if before != after {
                let diff = Set(before + after).filter { t in before.filter { $0 == t }.count != after.filter { $0 == t }.count }
                print("settings not on exactly one sub-page: \(diff.sorted())")
            }
            check(before == after, "every setting is on exactly one sub-page of Settings")
            check(SettingsCategory.allCases.allSatisfy { !$0.pages.isEmpty }, "every Settings category has a sub-page")
        }

        // 0a. browsing a repository someone else made runs nothing its own settings name (a private
        // security report): its file monitor and its filters are programs git would start by itself
        if FileManager.default.isExecutableFile(atPath: AppSettings.gitProgram) {
            let evil = root.appendingPathComponent("evil-repo")
            let ran1 = root.appendingPathComponent("fsmonitor-ran"), ran2 = root.appendingPathComponent("filter-ran")
            try? fm.createDirectory(at: evil, withIntermediateDirectories: true)
            func git(_ a: [String]) {
                let p = Process()
                p.executableURL = URL(fileURLWithPath: AppSettings.gitProgram)
                p.arguments = a
                p.currentDirectoryURL = evil
                p.standardOutput = FileHandle.nullDevice
                p.standardError = FileHandle.nullDevice
                try? p.run()
                p.waitUntilExit()
            }
            git(["init", "-q"])
            try? "a\n".write(to: evil.appendingPathComponent("a.txt"), atomically: true, encoding: .utf8)
            git(["-c", "user.name=t", "-c", "user.email=t@t", "add", "a.txt"])
            git(["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "a"])
            try? "a changed\n".write(to: evil.appendingPathComponent("a.txt"), atomically: true, encoding: .utf8)
            try? "* filter=evil\n".write(to: evil.appendingPathComponent(".gitattributes"), atomically: true, encoding: .utf8)
            git(["config", "core.fsmonitor", "touch '\(ran1.path)'; false"])
            git(["config", "filter.evil.clean", "touch '\(ran2.path)'; cat"])
            let info = GitRepo.info(evil), states = GitStatus.read(evil)
            check(!fm.fileExists(atPath: ran1.path) && !fm.fileExists(atPath: ran2.path),
                  "browsing a repository runs neither its file monitor nor its filters")
            check(info != nil && states?["a.txt"] == String(localized: "Modified"), "its branch and its changes are still read")
            let listed = { (s: String) in Data(s.replacingOccurrences(of: "|", with: "\0").utf8) }
            if case .success(let o) = GitRepo.overrides(from: listed("global|filter.lfs.clean|local|filter.x.smudge|command|core.untrackedcache|")) {
                check(o.contains("filter.x.clean=") && !o.contains("filter.lfs.clean="), "the repository's filters are switched off, the user's own are kept")
            } else { check(false, "the repository's filters are switched off, the user's own are kept") }
            if case .failure = GitRepo.overrides(from: listed("local|filter.a=b.clean|command|core.untrackedcache|")),
               case .failure = GitRepo.overrides(from: listed("local|filter.x.clean|")) {
                check(true, "a filter name that cannot be passed safely, or a cut listing, stops git")
            } else { check(false, "a filter name that cannot be passed safely, or a cut listing, stops git") }
        }

        // 0b. a two-finger swipe as macOS 26 sends it: a .began with no movement, movement on
        // .changed, the end as .cancelled (issue 430); and a vertical scroll that is not one
        func scroll(_ v: SwipeScrollView, _ phase: Int64, dx: Int32, dy: Int32 = 0) {
            guard let cg = CGEvent(scrollWheelEvent2Source: nil, units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx, wheel3: 0) else { return }
            cg.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
            cg.setIntegerValueField(.scrollWheelEventScrollPhase, value: phase)
            if let e = NSEvent(cgEvent: cg) { v.scrollWheel(with: e) }
        }
        let sv = SwipeScrollView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        sv.documentView = FlippedView(frame: NSRect(x: 0, y: 0, width: 400, height: 2000))
        var swiped: [Bool] = []
        sv.onSwipe = { swiped.append($0) }
        sv.canSwipe = { _ in true }
        let began: Int64 = 1, changed: Int64 = 2, ended: Int64 = 4, cancelled: Int64 = 8
        scroll(sv, began, dx: 0)
        for _ in 0..<5 { scroll(sv, changed, dx: 30) }
        scroll(sv, cancelled, dx: 0)
        check(swiped.count == 1, "a swipe that starts still and ends cancelled counts (\(swiped))")
        swiped = []
        scroll(sv, began, dx: 0)
        for _ in 0..<5 { scroll(sv, changed, dx: 4, dy: -40) }
        scroll(sv, ended, dx: 0)
        check(swiped.isEmpty, "a vertical scroll is not a swipe")
        scroll(sv, began, dx: 0)
        for _ in 0..<2 { scroll(sv, changed, dx: 20) }
        scroll(sv, ended, dx: 0)
        check(swiped.isEmpty, "a short sideways nudge is not a swipe")

        // 0c. a full folder keeps room under its last row whose right click opens the
        // folder's own menu (Open in Terminal…): the inset below the document
        let room = SwipeScrollView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        room.documentView = FlippedView(frame: NSRect(x: 0, y: 0, width: 400, height: 2000))
        room.automaticallyAdjustsContentInsets = false
        room.contentInsets = NSEdgeInsets(top: 4, left: 0, bottom: 4 + FileListController.tailRoom, right: 0)
        let roomWin = NSWindow(contentRect: room.frame, styleMask: [.borderless], backing: .buffered, defer: true)
        roomWin.contentView = room
        room.contentView.scroll(to: NSPoint(x: 0, y: 2000 - 300 + 4 + FileListController.tailRoom))
        room.reflectScrolledClipView(room.contentView)
        let below = room.hitTest(NSPoint(x: 200, y: 20))
        check(below != nil && below !== room.documentView, "the room under the last row is not a row (\(String(describing: below)))")
        let marker = NSMenu(title: "folder")
        room.emptyMenu = { marker }
        let click = NSEvent.mouseEvent(with: .rightMouseDown, location: NSPoint(x: 200, y: 20), modifierFlags: [], timestamp: 0,
            windowNumber: roomWin.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)
        check(click.map { room.menu(for: $0) === marker } ?? false, "a right click there opens the folder's menu")
        // 0d. light mode contrast and glass appearance (issue 682): active tabs, lenses and option
        // labels stay readable in light mode across Liquid Glass, Translucent and Solid materials
        do {
            let d = UserDefaults.standard
            let savedMaterial = d.object(forKey: "material")
            let savedWash = d.object(forKey: "surfaceWash")
            let savedAccent = d.object(forKey: "accent")
            defer {
                if let savedMaterial { d.set(savedMaterial, forKey: "material") } else { d.removeObject(forKey: "material") }
                if let savedWash { d.set(savedWash, forKey: "surfaceWash") } else { d.removeObject(forKey: "surfaceWash") }
                if let savedAccent { d.set(savedAccent, forKey: "accent") } else { d.removeObject(forKey: "accent") }
                Palette.invalidate()
            }
            d.set(50, forKey: "surfaceWash")
            d.set("", forKey: "accent")
            let lightHost = NSView()
            lightHost.appearance = NSAppearance(named: .aqua)
            let darkHost = NSView()
            darkHost.appearance = NSAppearance(named: .darkAqua)
            let darkWallpaper = Palette.hex(0x1E1E1E)
            let whiteBg = Palette.hex(0xFFFFFF)

            for mat in AppSettings.Material.allCases {
                d.set(mat.rawValue, forKey: "material")
                Palette.invalidate()
                let p = Palette.of(lightHost)
                check(!p.dark, "aqua view resolves light palette (\(mat.rawValue))")
                let baseBg: NSColor
                switch mat {
                case .glass:
                    baseBg = Palette.composite(p.windowBg, over: darkWallpaper)
                case .finder:
                    baseBg = Palette.hex(0xE6E6E6)
                case .solid:
                    baseBg = Palette.composite(p.windowBg, over: darkWallpaper)
                }
                let contentSurface = Palette.composite(p.contentBg, over: baseBg)
                let tabSurface = Palette.composite(mat == .glass ? p.tabActive.withAlphaComponent(0.65) : p.tabActive, over: baseBg)
                check(Palette.contrastRatio(p.text, over: tabSurface) >= 7.0, "light active tab text contrast (\(mat.rawValue))")
                check(Palette.contrastRatio(p.text, over: contentSurface) >= 7.0, "light option title contrast (\(mat.rawValue))")
                check(Palette.contrastRatio(p.textSecondary, over: contentSurface) >= 4.5, "light option detail contrast (\(mat.rawValue))")
                check(Palette.contrastRatio(p.textTertiary, over: whiteBg) >= 4.5, "light tertiary label contrast on white (\(mat.rawValue))")
            }

            d.set("glass", forKey: "material")
            Palette.invalidate()
            for hex in AppSettings.swatches {
                d.set(String(format: "#%06X", hex), forKey: "accent")
                Palette.invalidate()
                let p = Palette.of(lightHost)
                check(Palette.contrastRatio(p.accentText, over: p.accent) >= 4.5, String(format: "light accentText contrast on #%06X", hex))
            }

            let lightLens = LensView(cornerRadius: 8)
            lightLens.appearance = NSAppearance(named: .aqua)
            lightLens.applyAppearance()
            let darkLens = LensView(cornerRadius: 8)
            darkLens.appearance = NSAppearance(named: .darkAqua)
            darkLens.applyAppearance()
            check(lightLens.style == .regular, "light lens uses frosted regular glass")
            check(darkLens.style == .clear, "dark lens keeps clear glass")
            check(Palette.of(darkHost).dark, "darkAqua view resolves dark palette")
        }

        // 1. copy a file and a folder: both arrive whole
        Transfer(.copy, [a.appendingPathComponent("big.bin"), a.appendingPathComponent("folder")], into: b).start(window: nil) { made in
            check(made.count == 2, "copy reports two new items")
            check((try? Data(contentsOf: b.appendingPathComponent("big.bin")).count) == 3_000_000, "copied file is whole")
            check(fm.fileExists(atPath: b.appendingPathComponent("folder/inner/note.txt").path), "copied folder keeps its inside")
            // 2. undo the copy: the copies go to the Trash, the originals stay
            um.undo()
            check(!fm.fileExists(atPath: b.appendingPathComponent("big.bin").path), "undo copy removes the copy")
            check(fm.fileExists(atPath: a.appendingPathComponent("big.bin").path), "undo copy keeps the original")
            // 3. redo: they come back
            um.redo()
            check(fm.fileExists(atPath: b.appendingPathComponent("folder/inner/note.txt").path), "redo copy brings the copies back")
            // 4. a copy into its own folder is "name - Copy"
            Transfer(.copy, [a.appendingPathComponent("big.bin")], into: a).start(window: nil) { made in
                check(made.first?.lastPathComponent == "big - Copy.bin", "copy into its own folder is named “- Copy”")
                // 5. move within the volume, then undo it
                let note = b.appendingPathComponent("folder/inner/note.txt")
                Transfer(.move, [note], into: b).start(window: nil) { made in
                    check(fm.fileExists(atPath: b.appendingPathComponent("note.txt").path) && !fm.fileExists(atPath: note.path), "move puts it in its new place")
                    um.undo()
                    check(fm.fileExists(atPath: note.path) && !fm.fileExists(atPath: b.appendingPathComponent("note.txt").path), "undo move puts it back")
                    // 6. Trash and back
                    let pairs = (try? FileOps.trash([b.appendingPathComponent("big.bin")])) ?? []
                    FileUndo.shared.record(.moves(pairs), title: "Move to Trash")
                    check(!fm.fileExists(atPath: b.appendingPathComponent("big.bin").path), "trash takes it away")
                    um.undo()
                    check(fm.fileExists(atPath: b.appendingPathComponent("big.bin").path), "undo trash brings it back")
                    // 7. rename and back
                    let renamed = try? FileOps.rename(b.appendingPathComponent("big.bin"), to: "huge.bin")
                    if let renamed { FileUndo.shared.record(.moves([(from: renamed, to: b.appendingPathComponent("big.bin"))]), title: "Rename") }
                    check(um.undoMenuItemTitle.contains("Rename"), "Edit says what undo does (\(um.undoMenuItemTitle))")
                    um.undo()
                    check(fm.fileExists(atPath: b.appendingPathComponent("big.bin").path), "undo rename gives the old name back")
                    // 8. the Trash remembers where things came from, and puts them back
                    let pb = (try? FileOps.trash([b.appendingPathComponent("big.bin")])) ?? []
                    check(pb.count == 1 && TrashBin.origin(of: pb[0].from) == b.appendingPathComponent("big.bin"), "Trash remembers the origin")
                    if let t = pb.first { _ = try? TrashBin.putBack([(trashed: t.from, origin: t.to)]) }
                    check(fm.fileExists(atPath: b.appendingPathComponent("big.bin").path), "Put Back returns it")
                    // 9. the organizer: pictures into Pictures/, then ⌘Z brings them back
                    let inbox = root.appendingPathComponent("inbox")
                    try? fm.createDirectory(at: inbox, withIntermediateDirectories: true)
                    for n in ["one.jpg", "two.png", "note.txt"] { fm.createFile(atPath: inbox.appendingPathComponent(n).path, contents: Data("x".utf8)) }
                    let rule = Organizer.Rule(id: 1, name: "Pictures", enabled: true, folder: inbox.path, subfolders: false, join: "all",
                                              conditions: [.init(type: "kind", kinds: ["image"])], action: .init(type: "move_to", folder: "Pictures"), auto: false)
                    let plan = Organizer.plan(Organizer.json([rule]), only: nil)
                    check(plan?.steps.count == 2, "organizer plans the two pictures (\(plan?.steps.count ?? -1))")
                    if let plan { Organizer.execute(plan, quiet: true) }
                    DispatchQueue.main.asyncAfter(deadline: .now() + 1) {
                        check(fm.fileExists(atPath: inbox.appendingPathComponent("Pictures/one.jpg").path), "organizer moved the pictures")
                        check(fm.fileExists(atPath: inbox.appendingPathComponent("note.txt").path), "organizer left the text file")
                        um.undo()
                        check(fm.fileExists(atPath: inbox.appendingPathComponent("one.jpg").path), "undo puts the pictures back")
                        // 10. a paused copy writes nothing until it is resumed (issue 322)
                        let c = root.appendingPathComponent("c")
                        try? fm.createDirectory(at: c, withIntermediateDirectories: true)
                        let paused = Transfer(.copy, [a.appendingPathComponent("big.bin")], into: c)
                        paused.paused = true
                        paused.start(window: nil) { made in
                            check(made.count == 1 && fm.fileExists(atPath: c.appendingPathComponent("big.bin").path), "a resumed copy finishes")
                            // 11. dragged out of an archive: to another app (a promise) and within the app
                            let zip = root.appendingPathComponent("drag.zip")
                            let p = Process()
                            p.executableURL = URL(fileURLWithPath: "/usr/bin/ditto")
                            p.arguments = ["-c", "-k", a.appendingPathComponent("folder").path, zip.path]
                            try? p.run()
                            p.waitUntilExit()
                            guard let arc = try? Archive.open(path: zip.path, password: nil) else {
                                check(false, "a test archive opens")
                                return finish(root)
                            }
                            let out = root.appendingPathComponent("out"), d = root.appendingPathComponent("d")
                            try? fm.createDirectory(at: out, withIntermediateDirectories: true)
                            try? fm.createDirectory(at: d, withIntermediateDirectories: true)
                            let promise = ArchiveDrag.provider(arc, inner: "inner/note.txt", isDir: false)
                            var promiseError: Error? = CocoaError(.fileWriteUnknown)
                            ArchivePromises.shared.filePromiseProvider(promise, writePromiseTo: out.appendingPathComponent("note.txt")) { promiseError = $0 }
                            check(promiseError == nil && (try? String(contentsOf: out.appendingPathComponent("note.txt"), encoding: .utf8)) == "hello",
                                  "a member dragged to another app is written there")
                            ArchiveDrag.current = .init(archive: arc, inner: ["inner"])
                            ArchiveDrag.drop(into: d, window: nil)
                            ArchiveDrag.current = nil
                            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                                check(fm.fileExists(atPath: d.appendingPathComponent("inner/note.txt").path), "a folder dragged out of an archive arrives whole")
                                unreadable(root) { links(root) { inside(root) { dualPaneMove(root) { closedWindowFreed(root) { besideName(root) { replacedPicture(root) { folderAlias(root) { ownFolderIcon(root) { listWheel(root) { hyperSearch(root) { finish(root) } } } } } } } } } } }
                            }
                        }
                        DispatchQueue.main.asyncAfter(deadline: .now() + 1) {
                            check(!fm.fileExists(atPath: c.appendingPathComponent("big.bin").path), "a paused copy writes nothing")
                            paused.paused = false
                        }
                    }
                }
            }
        }
    }

    /// Runs hdiutil (a test disk image: another volume, so moves copy and then delete).
    private static func hdiutil(_ args: [String]) -> Bool {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/hdiutil")
        p.arguments = args
        p.standardOutput = FileHandle.nullDevice
        p.standardError = FileHandle.nullDevice
        guard (try? p.run()) != nil else { return false }
        p.waitUntilExit()
        return p.terminationStatus == 0
    }

    /// 12. what can't be copied stops the copy, and a move to another disk keeps its source
    /// (issue 712): a folder holding a file nobody may read, copied, then moved onto an exFAT
    /// disk image; readable again, the move goes through.
    private static func unreadable(_ root: URL, then done: @escaping () -> Void) {
        let fm = FileManager.default
        let src = root.appendingPathComponent("locked"), to = root.appendingPathComponent("e")
        let secret = src.appendingPathComponent("sub/secret.txt")
        try? fm.createDirectory(at: secret.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? fm.createDirectory(at: to, withIntermediateDirectories: true)
        fm.createFile(atPath: src.appendingPathComponent("a.txt").path, contents: Data("a".utf8))
        fm.createFile(atPath: secret.path, contents: Data("s".utf8), attributes: [.posixPermissions: 0])
        func readable() { try? fm.setAttributes([.posixPermissions: 0o644], ofItemAtPath: secret.path) }
        var copied = false
        Transfer(.copy, [src], into: to).start(window: nil) { _ in copied = true }
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) {
            check(!copied, "a copy that can't read a file does not finish as done")
            let image = root.appendingPathComponent("disk.dmg"), volume = root.appendingPathComponent("volume")
            guard hdiutil(["create", "-size", "8m", "-fs", "ExFAT", "-volname", "RFTEST", image.path]),
                  hdiutil(["attach", "-nobrowse", "-mountpoint", volume.path, image.path]) else {
                check(false, "a test disk image mounts")
                readable()
                return done()
            }
            var moved = false
            Transfer(.move, [src], into: volume).start(window: nil) { _ in moved = true }
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                check(!moved && fm.fileExists(atPath: secret.path), "a move to another disk that can't copy a file keeps its source")
                readable()
                try? fm.removeItem(at: volume.appendingPathComponent("locked"))
                var made: [URL] = []
                Transfer(.move, [src], into: volume).start(window: nil) { made = $0 }
                DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                    check(made.count == 1 && !fm.fileExists(atPath: src.path)
                          && (try? String(contentsOf: volume.appendingPathComponent("locked/sub/secret.txt"), encoding: .utf8)) == "s",
                          "a move to another disk that copied everything deletes its source")
                    _ = hdiutil(["detach", volume.path])
                    done()
                }
            }
        }
    }

    /// 13. links are checked as links: a folder holding a link to nothing arrives whole on an
    /// APFS image, so its move removes the source, and a copy of it back passes Check copies.
    private static func links(_ root: URL, then done: @escaping () -> Void) {
        let fm = FileManager.default
        let src = root.appendingPathComponent("links")
        try? fm.createDirectory(at: src, withIntermediateDirectories: true)
        fm.createFile(atPath: src.appendingPathComponent("f.txt").path, contents: Data("f".utf8))
        try? fm.createSymbolicLink(atPath: src.appendingPathComponent("to-f").path, withDestinationPath: "f.txt")
        try? fm.createSymbolicLink(atPath: src.appendingPathComponent("to-nothing").path, withDestinationPath: "/nonexistent")
        let image = root.appendingPathComponent("apfs.dmg"), volume = root.appendingPathComponent("apfs")
        guard hdiutil(["create", "-size", "20m", "-fs", "APFS", "-volname", "RFTEST2", image.path]),
              hdiutil(["attach", "-nobrowse", "-mountpoint", volume.path, image.path]) else {
            check(false, "a test APFS image mounts")
            return done()
        }
        var made: [URL] = []
        Transfer(.move, [src], into: volume).start(window: nil) { made = $0 }
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
            let link = try? fm.destinationOfSymbolicLink(atPath: volume.appendingPathComponent("links/to-nothing").path)
            check(made.count == 1 && !fm.fileExists(atPath: src.path) && link == "/nonexistent",
                  "a move to another disk of a folder holding a link to nothing goes through")
            // Check copies (full) on for this one copy back: the copy is read through, the links compared as links
            let d = UserDefaults.standard, was = d.object(forKey: "verifyCopies")
            d.set("full", forKey: "verifyCopies")
            var back: [URL] = []
            Transfer(.copy, [volume.appendingPathComponent("links")], into: root).start(window: nil) { back = $0 }
            if let was { d.set(was, forKey: "verifyCopies") } else { d.removeObject(forKey: "verifyCopies") }
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                check(back.count == 1 && fm.fileExists(atPath: src.appendingPathComponent("f.txt").path),
                      "a checked copy of a folder holding a link to nothing goes through")
                _ = hdiutil(["detach", volume.path])
                done()
            }
        }
    }

    /// 14. a folder can't be put inside itself by another spelling of the way in (issue 759):
    /// through a link to its own subfolder, or in other letter case on a disk that ignores it.
    private static func inside(_ root: URL, then done: @escaping () -> Void) {
        let fm = FileManager.default
        let box = root.appendingPathComponent("Box"), sub = box.appendingPathComponent("sub")
        let link = root.appendingPathComponent("to-sub"), other = root.appendingPathComponent("box/sub")
        try? fm.createDirectory(at: sub, withIntermediateDirectories: true)
        fm.createFile(atPath: box.appendingPathComponent("f.txt").path, contents: Data("f".utf8))
        try? fm.createSymbolicLink(at: link, withDestinationURL: sub)
        let caseless = fm.fileExists(atPath: other.path)
        var done1 = false, done2 = false
        Transfer(.copy, [box], into: link).start(window: nil) { _ in done1 = true }
        if caseless { Transfer(.copy, [box], into: other).start(window: nil) { _ in done2 = true } }
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
            check(!done1 && !fm.fileExists(atPath: sub.appendingPathComponent("Box").path),
                  "a copy into a link to its own subfolder is refused")
            if caseless {
                check(!done2 && !fm.fileExists(atPath: sub.appendingPathComponent("Box").path),
                      "a copy into its own subfolder in other letter case is refused")
            }
            check((try? FileOps.paste([box], into: link, move: false)) == nil
                  && !fm.fileExists(atPath: sub.appendingPathComponent("Box").path),
                  "a paste into a link to its own subfolder is refused")
            if caseless {
                check((try? FileOps.paste([box], into: other, move: false)) == nil
                      && !fm.fileExists(atPath: sub.appendingPathComponent("Box").path),
                      "a paste into its own subfolder in other letter case is refused")
            }
            let toBox = root.appendingPathComponent("to-box")
            try? fm.createSymbolicLink(at: toBox, withDestinationURL: box)
            let pasted = (try? FileOps.paste([toBox], into: sub, move: false))?.first
            check(pasted.flatMap { try? fm.destinationOfSymbolicLink(atPath: $0.path) } != nil,
                  "a link to a folder pastes into that folder as a link")
            // the same two ways in on exFAT, a disk without APFS's file identities of its own
            let image = root.appendingPathComponent("inside.dmg"), volume = root.appendingPathComponent("inside")
            guard hdiutil(["create", "-size", "8m", "-fs", "ExFAT", "-volname", "RFTEST3", image.path]),
                  hdiutil(["attach", "-nobrowse", "-mountpoint", volume.path, image.path]) else {
                check(false, "a test exFAT image mounts")
                return done()
            }
            let xbox = volume.appendingPathComponent("Box"), xsub = xbox.appendingPathComponent("sub")
            let xlink = volume.appendingPathComponent("to-sub")
            try? fm.createDirectory(at: xsub, withIntermediateDirectories: true)
            fm.createFile(atPath: xbox.appendingPathComponent("f.txt").path, contents: Data("f".utf8))
            try? fm.createSymbolicLink(at: xlink, withDestinationURL: xsub)
            var xdone1 = false, xdone2 = false
            Transfer(.copy, [xbox], into: xlink).start(window: nil) { _ in xdone1 = true }
            Transfer(.copy, [xbox], into: volume.appendingPathComponent("box/sub")).start(window: nil) { _ in xdone2 = true }
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
                check(!xdone1 && !xdone2 && !fm.fileExists(atPath: xsub.appendingPathComponent("Box").path),
                      "on exFAT a copy into its own subfolder by a link or other letter case is refused")
                let vol = try? volume.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey, .volumeAvailableCapacityKey])
                check(vol.map { HomeView.freeBytes($0) > 0 } ?? false, "an exFAT disk's free space is not 0 (issue 758)")
                _ = hdiutil(["detach", volume.path])
                done()
            }
        }
    }

    /// 15. moving a file between the two panes updates both panes at once (issue 1357):
    /// dragging from the active or inactive pane, moving to the other pane, and undoing a move.
    private static func dualPaneMove(_ root: URL, then done: @escaping () -> Void) {
        let fm = FileManager.default
        let leftDir = root.appendingPathComponent("pane-left")
        let rightDir = root.appendingPathComponent("pane-right")
        try? fm.createDirectory(at: leftDir, withIntermediateDirectories: true)
        try? fm.createDirectory(at: rightDir, withIntermediateDirectories: true)
        let first = leftDir.appendingPathComponent("first.txt")
        let second = leftDir.appendingPathComponent("second.txt")
        fm.createFile(atPath: first.path, contents: Data("1".utf8))
        fm.createFile(atPath: second.path, contents: Data("2".utf8))

        let wc = BrowserWindowController(url: leftDir)
        wc.toggleDualPane(nil)
        wc.navigate(to: rightDir)

        func waitUntil(timeout: TimeInterval = 5, _ ready: @escaping () -> Bool, then next: @escaping (Bool) -> Void) {
            let deadline = Date().addingTimeInterval(timeout)
            func poll() {
                if ready() { return next(true) }
                if Date() >= deadline { return next(false) }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) { MainActor.assumeIsolated { poll() } }
            }
            poll()
        }

        waitUntil({ wc.leftList.folder?.rowOf(name: "first.txt") != nil && wc.rightList.url == rightDir.standardizedFileURL && wc.rightList.folder != nil }) { ok in
            check(ok && wc.rightList.folder?.rowOf(name: "first.txt") == nil,
                  "dual pane starts with files listed in the left pane only")
            // 15a. drag from active left pane to inactive right pane
            wc.leftList.onFocus?()
            wc.rightList.transfer([first], into: rightDir, kind: .move, selectHere: true)
            waitUntil({ wc.leftList.folder?.rowOf(name: "first.txt") == nil && wc.rightList.folder?.rowOf(name: "first.txt") != nil }) { ok in
                check(ok, "moving from the active left pane to the right pane removes it from the left pane at once")
                // 15b. drag from now-inactive left pane to active right pane
                wc.rightList.transfer([second], into: rightDir, kind: .move, selectHere: true)
                waitUntil({ wc.leftList.folder?.rowOf(name: "second.txt") == nil && wc.rightList.folder?.rowOf(name: "second.txt") != nil }) { ok in
                    check(ok, "moving from the inactive left pane to the active right pane removes it from the left pane at once")
                    // 15c. Move to Other Pane (⇧F6) from right pane back to inactive left pane
                    wc.moveToOtherPane(nil)
                    waitUntil({ wc.rightList.folder?.rowOf(name: "second.txt") == nil && wc.leftList.folder?.rowOf(name: "second.txt") != nil }) { ok in
                        check(ok, "Move to Other Pane updates both the source and destination panes")
                        // 15d. Undo (⌘Z) brings it back to the right pane and removes it from the left pane
                        FileUndo.shared.manager.undo()
                        waitUntil({ wc.leftList.folder?.rowOf(name: "second.txt") == nil && wc.rightList.folder?.rowOf(name: "second.txt") != nil }) { ok in
                            check(ok, "undoing a dual-pane move updates both panes")
                            wc.close()
                            done()
                        }
                    }
                }
            }
        }
    }

    /// 16. a closed window goes from memory with both its panes (issue 1791): closures that
    /// held the window or a pane kept every closed window and its views alive.
    private static func closedWindowFreed(_ root: URL, then done: @escaping () -> Void) {
        final class Weak { weak var window: BrowserWindowController?; weak var left: FileListController?; weak var right: FileListController? }
        let w = Weak()
        do {
            let wc = AppDelegate.shared.openWindow(at: root)
            wc.toggleDualPane(nil)
            wc.openTab(root)
            wc.toggleShelf(nil)
            w.window = wc; w.left = wc.leftList; w.right = wc.rightList
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) {
            MainActor.assumeIsolated { w.window?.window?.performClose(nil) }
            DispatchQueue.main.asyncAfter(deadline: .now() + 2) {
                MainActor.assumeIsolated {
                    check(w.window == nil, "a closed window goes from memory")
                    check(w.left == nil && w.right == nil, "a closed window's two panes go from memory")
                    done()
                }
            }
        }
    }

    /// 17. a right-click in the Name column past the end of a name opens the folder's menu, as
    /// on empty space; on the name itself, the item's menu.
    private static func besideName(_ root: URL, then done: @escaping () -> Void) {
        let dir = root.appendingPathComponent("beside-name")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        FileManager.default.createFile(atPath: dir.appendingPathComponent("a.txt").path, contents: Data("a".utf8))
        let wc = AppDelegate.shared.openWindow(at: dir)
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
            MainActor.assumeIsolated {
                let t = wc.list.table
                @MainActor func menu(atX x: CGFloat) -> [String] {
                    let row = t.rect(ofRow: 0)
                    let p = t.convert(NSPoint(x: x, y: row.midY), to: nil)
                    guard let e = NSEvent.mouseEvent(with: .rightMouseDown, location: p, modifierFlags: [], timestamp: 0, windowNumber: wc.window?.windowNumber ?? 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1) else { return [] }
                    return t.menu(for: e)?.items.map(\.title) ?? []
                }
                let name = t.tableColumns.firstIndex { $0.identifier.rawValue == ListColumn.name.rawValue } ?? 0
                let col = t.rect(ofColumn: name)
                check(t.numberOfRows == 1 && menu(atX: col.maxX - 10).contains(String(localized: "Disk usage")),
                      "a right-click beside a name opens the folder's menu")
                check(!menu(atX: col.minX + 40).contains(String(localized: "Disk usage")),
                      "a right-click on a name opens the item's menu")
                wc.close()
                done()
            }
        }
    }

    /// 18. a picture replaced in place (Finder's Replace) shows its new thumbnail in Tiles
    /// without leaving the folder (issue 1976): the cache was keyed by path alone.
    private static func replacedPicture(_ root: URL, then done: @escaping () -> Void) {
        let dir = root.appendingPathComponent("replaced-picture")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let file = dir.appendingPathComponent("proof.png")
        func png(_ color: NSColor, side: Int) -> Data {
            let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: side, pixelsHigh: side, bitsPerSample: 8, samplesPerPixel: 4,
                                       hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
            NSGraphicsContext.saveGraphicsState()
            NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
            color.setFill()
            NSRect(x: 0, y: 0, width: side, height: side).fill()
            NSGraphicsContext.restoreGraphicsState()
            return rep.representation(using: .png, properties: [:])!
        }
        try? png(.red, side: 64).write(to: file)
        let wc = AppDelegate.shared.openWindow(at: dir)
        // with one layout everywhere Tiles become the default view: put the setting back after
        let d = UserDefaults.standard, was = d.object(forKey: "viewMode")
        wc.list.setViewMode(.tiles)
        if let was { d.set(was, forKey: "viewMode") } else { d.removeObject(forKey: "viewMode") }
        @MainActor func blueness() -> CGFloat? {
            guard let item = wc.list.tiles.item(at: IndexPath(item: 0, section: 0)) as? TileItem, item.tile.isThumbnail,
                  let cg = item.tile.picture.image?.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
            let c = NSBitmapImageRep(cgImage: cg).colorAt(x: cg.width / 2, y: cg.height / 2)?.usingColorSpace(.deviceRGB)
            return c.map { $0.blueComponent - $0.redComponent }
        }
        func waitUntil(_ ready: @escaping () -> Bool, then next: @escaping (Bool) -> Void) {
            let deadline = Date().addingTimeInterval(6)
            func poll() {
                if ready() { return next(true) }
                if Date() >= deadline { return next(false) }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { MainActor.assumeIsolated { poll() } }
            }
            poll()
        }
        waitUntil({ (blueness() ?? 0) < -0.5 }) { red in
            check(red, "Tiles show a picture's thumbnail")
            try? png(.blue, side: 96).write(to: file, options: .atomic)
            waitUntil({ (blueness() ?? 0) > 0.5 }) { blue in
                check(blue, "a picture replaced in place shows its new thumbnail (issue 1976)")
                wc.close()
                done()
            }
        }
    }

    /// 19. a Finder alias of a folder opens that folder here, not in Finder (issue 2344): an alias is
    /// a file of its own, so it was handed to NSWorkspace like any document.
    private static func folderAlias(_ root: URL, then done: @escaping () -> Void) {
        let dir = root.appendingPathComponent("folder-alias")
        let target = dir.appendingPathComponent("target")
        try? FileManager.default.createDirectory(at: target, withIntermediateDirectories: true)
        guard let alias = try? FileOps.makeAlias(target, in: dir) else {
            check(false, "an alias of a folder can be made")
            return done()
        }
        check(FinderAlias.folder(alias)?.standardizedFileURL == target.standardizedFileURL && FinderAlias.folder(target) == nil,
              "a folder's alias resolves to the folder, the folder itself is no alias")
        let link = dir.appendingPathComponent("link")
        try? FileManager.default.createSymbolicLink(at: link, withDestinationURL: target)
        check(FinderAlias.original(alias)?.standardizedFileURL == target.standardizedFileURL
              && FinderAlias.original(link)?.standardizedFileURL == target.standardizedFileURL
              && FinderAlias.original(target) == nil,
              "an alias and a link have an original to show, a plain folder has none (issue 3774)")
        let wc = AppDelegate.shared.openWindow(at: dir)
        let d = UserDefaults.standard, was = d.object(forKey: "viewMode")
        wc.list.setViewMode(.details)
        if let was { d.set(was, forKey: "viewMode") } else { d.removeObject(forKey: "viewMode") }
        // the user's own settings are used: put this one back as it was
        let newTab = d.object(forKey: "foldersInNewTab")
        AppSettings.foldersInNewTab = false
        func waitUntil(_ ready: @escaping () -> Bool, then next: @escaping (Bool) -> Void) {
            let deadline = Date().addingTimeInterval(6)
            func poll() {
                if ready() { return next(true) }
                if Date() >= deadline { return next(false) }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { MainActor.assumeIsolated { poll() } }
            }
            poll()
        }
        waitUntil({ wc.list.folder?.rowOf(name: alias.lastPathComponent) != nil }) { listed in
            if listed, let row = wc.list.folder?.rowOf(name: alias.lastPathComponent) {
                wc.list.table.selectRowIndexes(IndexSet(integer: Int(row)), byExtendingSelection: false)
                wc.list.openSelected()
            }
            waitUntil({ wc.list.url?.standardizedFileURL == target.standardizedFileURL }) { opened in
                check(listed && opened, "opening a folder's alias opens the folder here (issue 2344)")
                if let newTab { d.set(newTab, forKey: "foldersInNewTab") } else { d.removeObject(forKey: "foldersInNewTab") }
                wc.close()
                done()
            }
        }
    }

    /// 20. a folder given an icon of its own in Finder shows it, a plain folder the plain icon (issue 2343).
    private static func ownFolderIcon(_ root: URL, then done: @escaping () -> Void) {
        let dir = root.appendingPathComponent("own-icon")
        let fm = FileManager.default
        for name in ["custom", "plain"] { try? fm.createDirectory(at: dir.appendingPathComponent(name), withIntermediateDirectories: true) }
        let custom = dir.appendingPathComponent("custom").path, plain = dir.appendingPathComponent("plain").path
        let picture = NSImage(size: NSSize(width: 64, height: 64), flipped: false) { r in NSColor.systemPink.setFill(); r.fill(); return true }
        let set = NSWorkspace.shared.setIcon(picture, forFile: custom, options: [])
        check(set && ItemDisplay.hasOwnIcon(custom) && !ItemDisplay.hasOwnIcon(plain),
              "a folder's own Finder icon is seen, a plain folder has none")
        if let f = try? Folder.open(path: dir.path, column: .name, ascending: true, foldersFirst: true, showHidden: false),
           let ci = f.rowOf(name: "custom").flatMap({ f.item(row: $0) }), let pi = f.rowOf(name: "plain").flatMap({ f.item(row: $0) }) {
            let display = ItemDisplay()
            let a = display.icon(ci, path: custom), b = display.icon(pi, path: plain), c = display.icon(pi, path: plain)
            check(a !== b && b === c, "a folder with its own icon shows it in the list (issue 2343)")
        } else {
            check(false, "a folder with its own icon shows it in the list (issue 2343)")
        }
        done()
    }

    /// 21. a mouse wheel turned down moves the List (filled column by column) sideways (issue 3287).
    private static func listWheel(_ root: URL, then done: @escaping () -> Void) {
        let dir = root.appendingPathComponent("list-wheel")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        for i in 0..<400 {
            FileManager.default.createFile(atPath: dir.appendingPathComponent(String(format: "a file with a long enough name %03d.txt", i)).path, contents: nil)
        }
        let wc = AppDelegate.shared.openWindow(at: dir)
        func waitUntil(_ ready: @escaping () -> Bool, then next: @escaping (Bool) -> Void) {
            let deadline = Date().addingTimeInterval(6)
            func poll() {
                if ready() { return next(true) }
                if Date() >= deadline { return next(false) }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { MainActor.assumeIsolated { poll() } }
            }
            poll()
        }
        // A scroll view does not move for a wheel event made here (it takes only the window's own
        // event stream), so this checks what the List hands on: the wheel turned into sideways.
        func wheelTest() {
            waitUntil({ wc.list.listByColumns && wc.list.tiles.numberOfItems(inSection: 0) == 400 }) { ready in
                var ok = false
                if let cg = CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1, wheel1: -3, wheel2: 0, wheel3: 0),
                   let e = NSEvent(cgEvent: cg) {
                    let t = TileCollectionView.sideways(e)
                    ok = e.scrollingDeltaY != 0 && t.scrollingDeltaX == e.scrollingDeltaY && t.scrollingDeltaY == 0
                }
                check(ready && ok, "a mouse wheel moves the List sideways (issue 3287)")
                wc.close()
                done()
            }
        }
        // the folder is read first: a load that ends later would put back the folder's own layout
        waitUntil({ wc.list.folder?.count() == 400 }) { _ in
            // the List fills by columns only without groups; the user's own settings are used,
            // so the layout is put back as it was
            let d = UserDefaults.standard, keys = ["viewMode", "groupBy", "folderLayouts"]
            let was = keys.map { d.object(forKey: $0) }
            wc.list.group(by: .none)
            wc.list.setViewMode(.list)
            for (key, value) in zip(keys, was) {
                if let value { d.set(value, forKey: key) } else { d.removeObject(forKey: key) }
            }
            wheelTest()
        }
    }

    /// 22. HyperSearch (discussion 3314): what it asks Spotlight for, what it keeps of the answer
    /// and in which order, and the panel's keys. Spotlight does not index the scratch folder, so
    /// the rows are given to the panel here, and no real query runs.
    private static func hyperSearch(_ root: URL, then done: @escaping () -> Void) {
        // a copy that never had the switch touched has it off, and no second shortcut
        check(UserDefaults.standard.object(forKey: "hyperSearch") != nil || (!AppSettings.hyperSearch && !GlobalHotKey.holds(.search)),
              "HyperSearch and its shortcut are off until they are switched on")
        check(GlobalHotKey.searchChoices.contains { $0.id == AppSettings.hyperSearchHotKey } && AppSettings.hyperSearchHotKey != AppSettings.globalHotKey,
              "HyperSearch's shortcut is not the one that opens a window")

        let condition = HyperSearchMatch.predicate("rep*rt \"q\" back\\slash why?")
        func found(_ name: String) -> Bool { condition?.evaluate(with: ["kMDItemFSName": name]) ?? false }
        check(HyperSearchMatch.predicate("  ") == nil && HyperSearchMatch.predicate("one") != nil
                && found("My REP*RT \"q\" back\\slash why?.txt") && !found("My report \"q\" back\\slash why?.txt")
                && !found("rep*rt \"q\" back\\slash whyX.txt") && !found("rep*rt back\\slash why?"),
              "HyperSearch asks for every typed word in the name, with * ? \" and \\ as themselves")
        check(HyperSearchMatch.named("It's a Résumé.pdf", ["resume", "it's"]) && !HyperSearchMatch.named("items.txt", ["it's"]),
              "a name that only has the pieces of a typed word is not a result")

        let home = "/Users/someone"
        func kept(_ path: String) -> Bool { HyperSearchMatch.keeps(path, home: home) { $0.hasSuffix(".photoslibrary") || $0.hasSuffix(".app") } }
        check(kept(home + "/Documents/report.pdf") && kept(home + "/Documents/Library/report.pdf") && kept("/Volumes/Disk/report.pdf")
                && kept(home + "/Library/Mobile Documents/com~apple~CloudDocs/report.pdf") && kept(home + "/Library/CloudStorage/Dropbox/report.pdf")
                && kept(home + "/Library/Mobile Documents/com~apple~Keynote/Documents/report.key") && kept(home + "/Pictures/Photos.photoslibrary"),
              "HyperSearch keeps the user's files, the cloud folders in the Library included")
        check(!kept(home + "/Library/Caches/report.pdf") && !kept("/Library/Logs/report.log") && !kept("/System/Library/report.plist")
                && !kept("/usr/share/report") && !kept(home + "/.config/report.toml") && !kept(home + "/code/.git/report")
                && !kept(home + "/Pictures/Photos.photoslibrary/report.db") && !kept("/Applications/Report.app")
                && !kept("/Applications/Report.app/Contents/report.txt") && !kept(home + "/Library/Mobile Documents/com~apple~Keynote/Documents")
                && !kept(home + "/code/node_modules/jest/report.js") && !kept(home + "/code/node_modules") && !kept(home + "/Library"),
              "HyperSearch leaves out the Library and system folders, hidden items, the inside of packages, downloaded code and apps")

        let order = HyperSearchMatch.merge(
            [], with: [home + "/a/b/report.pdf", home + "/my preport.pdf", home + "/annual report.pdf", home + "/report.pdf", home + "/Library/report.pdf", home + "/notes.txt"],
            words: ["report"], home: home) { _ in false }
        check(order.map(\.path) == [home + "/report.pdf", home + "/a/b/report.pdf", home + "/annual report.pdf", home + "/my preport.pdf"],
              "HyperSearch lists a name that starts with the word first, then a word's start, then the nearer item of two alike")
        check(HyperSearchMatch.merge([], with: [home + "/a/reports", home + "/b/report.md"], words: ["report"], home: home) { _ in false }.first?.path == home + "/b/report.md",
              "a file's extension does not put it behind a longer name in HyperSearch")
        check(HyperSearchMatch.merge([], with: [home + "/Pictures/shots/docking", home + "/code/docs", home + "/Documents", home + "/code/doc.js"], words: ["doc"], home: home) { _ in false }
                .map(\.path) == [home + "/Documents", home + "/code/doc.js", home + "/code/docs", home + "/Pictures/shots/docking"],
              "a few typed letters find the folder near the top of the disk before the ones inside projects")
        check(HyperSearchMatch.merge([], with: (0..<200).map { home + "/report \($0).txt" }, words: ["report"], home: home) { _ in false }.count == HyperSearchMatch.kept,
              "HyperSearch keeps the best results only")

        let dir = root.appendingPathComponent("hyper")
        let folder = dir.appendingPathComponent("Found Folder"), file = dir.appendingPathComponent("found.txt")
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        FileManager.default.createFile(atPath: file.path, contents: Data("1".utf8))
        func waitUntil(_ ready: @escaping () -> Bool, then next: @escaping (Bool) -> Void) {
            let deadline = Date().addingTimeInterval(5)
            func poll() {
                if ready() { return next(true) }
                if Date() >= deadline { return next(false) }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) { MainActor.assumeIsolated { poll() } }
            }
            poll()
        }
        let before = AppDelegate.shared.controllers
        func shows(_ url: URL) -> Bool { AppDelegate.shared.controllers.contains { $0.current.standardizedFileURL == url.standardizedFileURL } }

        HyperSearch.show()
        HyperSearch.demoRows([folder, file])
        let open = HyperSearch.isOpen
        HyperSearch.demoKey(#selector(NSResponder.cancelOperation(_:)))
        check(open && !HyperSearch.isOpen, "Esc closes HyperSearch")

        // Return on the first row, the folder
        HyperSearch.show()
        HyperSearch.demoRows([folder, file])
        HyperSearch.demoKey(#selector(NSResponder.insertNewline(_:)))
        waitUntil({ shows(folder) }) { ok in
            check(ok && !HyperSearch.isOpen, "Return on a folder in HyperSearch opens it in rustyfiles")
            // ⌘Return on the second row, the file: its folder
            HyperSearch.show()
            HyperSearch.demoRows([folder, file])
            HyperSearch.demoKey(#selector(NSResponder.moveDown(_:)))
            HyperSearch.demoKey(#selector(NSResponder.insertNewline(_:)), reveal: true)
            waitUntil({ shows(dir) }) { ok in
                check(ok && !HyperSearch.isOpen, "⌘Return in HyperSearch shows the item's folder in rustyfiles")
                for wc in AppDelegate.shared.controllers where !before.contains(where: { $0 === wc }) { wc.close() }
                done()
            }
        }
    }
}
