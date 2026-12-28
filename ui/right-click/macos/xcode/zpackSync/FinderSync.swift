// zpack Finder 右键菜单（FinderSync 扩展主体）
// 接入与桌面端万能入口同源的 `zpack suggest` 引擎：
//   - 单次进程调用即按选中文件/文件夹类型与文件头魔数生成上下文菜单（取代逐文件多次探测）
//   - `direct` 动作交由非沙箱宿主带 Bandizip 式进度窗执行（可见进度、可取消、不卡死）
//   - `gui` 动作经收件箱意图文件唤醒 `/Applications/zpack.app` 直达对应工具页并自动预载文件
import FinderSync

private struct SuggestEnvelope: Decodable {
    let is_success: Bool?
    let data: SuggestPlanData?
}

private struct SuggestPlanData: Decodable {
    let kind_label: String
    let headline: String
    let primary: [SuggestActionData]
    let more: [SuggestActionData]
    let universal: [SuggestActionData]
}

private struct SuggestActionData: Decodable {
    let page_id: String
    let title: String
    let description: String
    let badge: String?
    let hash_mode: String?
    let mode: String
    let cli_args: [String]?
}

private final class MenuActionPayload: NSObject {
    let mode: String
    let title: String
    let pageId: String
    let hashMode: String?
    let cliArgs: [String]?
    let paths: [String]

    init(
        mode: String,
        title: String,
        pageId: String,
        hashMode: String?,
        cliArgs: [String]?,
        paths: [String]
    ) {
        self.mode = mode
        self.title = title
        self.pageId = pageId
        self.hashMode = hashMode
        self.cliArgs = cliArgs
        self.paths = paths
    }
}

class FinderSync: FIFinderSync {
    // 菜单构建时的选中快照（动作触发时菜单已关，selectedItemURLs 可能失效）
    private var selectionSnapshot: [String] = []

    // FIFinderSync 跨 XPC 往返 Finder.app 时不会序列化 NSMenuItem.representedObject，
    // 必须改用整数 tag（以及标题兜底）映射动作载荷
    private var actionPayloadsByTag: [Int: MenuActionPayload] = [:]
    private var actionPayloadsByTitle: [String: MenuActionPayload] = [:]
    private var nextActionTag: Int = 1

    // 超过此数量时加 `--no-probe` 跳过磁盘魔数探测，确保超大选区右键菜单毫秒级弹出
    private static let fastNoProbeThreshold = 60

    // 主菜单直接平铺的推荐动作上限，超出部分收入「更多工具 ▸」子菜单保持菜单克制
    private static let maxPrimaryVisible = 7

    // zpack 二进制定位（宿主包内 Resources/zpack > /usr/local/bin > 仓库产物）
    // 注意：bundleURL 为 .../Contents/PlugIns/zpackSync.appex，向上两层已是 .../Contents，绝不可再拼 Contents
    private var zpackPath: String {
        let bundle = Bundle(for: FinderSync.self)
        let hostResourcesURL = bundle.bundleURL
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .appendingPathComponent("Resources")
            .appendingPathComponent("zpack")
        if FileManager.default.isExecutableFile(atPath: hostResourcesURL.path) {
            return hostResourcesURL.path
        }
        let localBin = URL(fileURLWithPath: "/usr/local/bin").appendingPathComponent("zpack").path
        if FileManager.default.isExecutableFile(atPath: localBin) {
            return localBin
        }
        let repoBin = URL(fileURLWithPath: NSString(string: "~/WebstormProjects/zpack").expandingTildeInPath)
            .appendingPathComponent("bin")
            .appendingPathComponent("zpack").path
        if FileManager.default.isExecutableFile(atPath: repoBin) {
            return repoBin
        }
        return hostResourcesURL.path
    }

    override init() {
        super.init()
        FIFinderSyncController.default().directoryURLs = [URL(fileURLWithPath: "/")]
    }

    override func menu(for menuKind: FIMenuKind) -> NSMenu {
        let items = FIFinderSyncController.default().selectedItemURLs() ?? []
        guard !items.isEmpty else { return NSMenu() }

        let paths = items.map(\.path)
        // 沙箱内子进程无法 stat 任意用户目录：用 Finder URL 自带的目录标记补尾斜杠供 `zpack suggest` 准确识别文件夹
        let probePaths = items.map { url -> String in
            let isDir = url.hasDirectoryPath || ((try? url.resourceValues(forKeys: [.isDirectoryKey]).isDirectory) ?? false)
            if isDir && !url.path.hasSuffix("/") {
                return url.path + "/"
            }
            return url.path
        }
        selectionSnapshot = paths
        actionPayloadsByTag.removeAll()
        actionPayloadsByTitle.removeAll()
        nextActionTag = 1
        diag("menu 构建：选中 \(paths.count) 项")

        let submenu = NSMenu()
        if let plan = fetchSuggestPlan(for: probePaths) {
            populateSubmenu(submenu, plan: plan, paths: paths)
        } else {
            populateFallbackSubmenu(submenu, paths: paths)
        }

        let root = NSMenu()
        let zpackItem = root.addItem(withTitle: "zpack", action: nil, keyEquivalent: "")
        // 菜单挂「透明底造型版」zpack-menu.icns（SVG 原汁原味、无底板；app 本体仍是圆角矩形 zpack.icns）
        if let iconPath = Bundle(for: FinderSync.self).path(forResource: "zpack-menu", ofType: "icns"),
           let icon = NSImage(contentsOfFile: iconPath) {
            icon.size = NSSize(width: 16, height: 16)
            icon.isTemplate = false
            zpackItem.image = icon
        }
        zpackItem.submenu = submenu
        return root
    }

    // MARK: - 单次调用 `zpack suggest` 取得上下文推荐计划

    private func fetchSuggestPlan(for paths: [String]) -> SuggestPlanData? {
        let engine = zpackPath
        guard FileManager.default.isExecutableFile(atPath: engine) else {
            diag("zpack 引擎不可执行：\(engine)")
            return nil
        }

        let task = Process()
        task.executableURL = URL(fileURLWithPath: engine)
        var arguments = ["suggest"]
        if paths.count > Self.fastNoProbeThreshold {
            arguments.append("--no-probe")
        }
        arguments.append("--")
        arguments.append(contentsOf: paths)
        task.arguments = arguments

        let outPipe = Pipe()
        task.standardOutput = outPipe
        task.standardError = Pipe()

        do {
            try task.run()
        } catch {
            diag("启动 zpack suggest 失败：\(error.localizedDescription)")
            return nil
        }

        let data = outPipe.fileHandleForReading.readDataToEndOfFile()
        task.waitUntilExit()
        guard task.terminationStatus == 0 else {
            diag("zpack suggest 退出码异常：\(task.terminationStatus)")
            return nil
        }
        guard let envelope = try? JSONDecoder().decode(SuggestEnvelope.self, from: data),
              envelope.is_success == true,
              let plan = envelope.data else {
            diag("zpack suggest JSON 解码失败")
            return nil
        }
        return plan
    }

    // MARK: - 动态组装上下文二级菜单

    private func populateSubmenu(_ submenu: NSMenu, plan: SuggestPlanData, paths: [String]) {
        if !plan.kind_label.isEmpty {
            let header = NSMenuItem(title: plan.kind_label, action: nil, keyEquivalent: "")
            header.isEnabled = false
            submenu.addItem(header)
            submenu.addItem(NSMenuItem.separator())
        }

        // 单归档场景在「解压归档」后顺手保留「测试归档」直跑项，覆盖原有全部右键能力
        var expandedPrimary: [SuggestActionData] = []
        for action in plan.primary {
            expandedPrimary.append(action)
            if action.page_id == "extract", paths.count == 1 {
                expandedPrimary.append(SuggestActionData(
                    page_id: "archive",
                    title: "测试归档",
                    description: "校验归档完整性",
                    badge: nil,
                    hash_mode: nil,
                    mode: "direct",
                    cli_args: ["test", paths[0]]
                ))
            }
        }

        let primaryVisible = Array(expandedPrimary.prefix(Self.maxPrimaryVisible))
        let primaryOverflow = Array(expandedPrimary.dropFirst(Self.maxPrimaryVisible))

        for action in primaryVisible {
            submenu.addItem(makeActionMenuItem(action: action, paths: paths))
        }

        // 「更多工具 ▸」汇总溢出主推荐 + 同类扩展工具 + 通用操作 + TAR.GZ 快捷打包
        var secondaryGroups: [[NSMenuItem]] = []
        let moreActions = primaryOverflow + plan.more
        if !moreActions.isEmpty {
            secondaryGroups.append(moreActions.map { makeActionMenuItem(action: $0, paths: paths) })
        }
        var universalItems = plan.universal.map { makeActionMenuItem(action: $0, paths: paths) }
        universalItems.append(makeTarGzMenuItem(paths: paths))
        if !universalItems.isEmpty {
            secondaryGroups.append(universalItems)
        }

        if !secondaryGroups.isEmpty {
            submenu.addItem(NSMenuItem.separator())
            let moreMenu = NSMenu()
            for (groupIdx, groupItems) in secondaryGroups.enumerated() {
                if groupIdx > 0 {
                    moreMenu.addItem(NSMenuItem.separator())
                }
                for item in groupItems {
                    moreMenu.addItem(item)
                }
            }
            let moreRoot = NSMenuItem(title: "更多工具", action: nil, keyEquivalent: "")
            moreRoot.submenu = moreMenu
            submenu.addItem(moreRoot)
        }

        submenu.addItem(NSMenuItem.separator())
        submenu.addItem(makeOpenHomeMenuItem(paths: paths))
    }

    private func populateFallbackSubmenu(_ submenu: NSMenu, paths: [String]) {
        let zipAction = SuggestActionData(
            page_id: "compress",
            title: "压缩为 ZIP",
            description: "打包为 ZIP 归档",
            badge: nil,
            hash_mode: nil,
            mode: "direct",
            cli_args: ["compress"] + paths
        )
        submenu.addItem(makeActionMenuItem(action: zipAction, paths: paths))
        submenu.addItem(makeTarGzMenuItem(paths: paths))
        submenu.addItem(NSMenuItem.separator())
        submenu.addItem(makeOpenHomeMenuItem(paths: paths))
    }

    private func registerAction(_ payload: MenuActionPayload, on item: NSMenuItem) {
        let tag = nextActionTag
        nextActionTag += 1
        item.tag = tag
        actionPayloadsByTag[tag] = payload
        actionPayloadsByTitle[item.title] = payload
    }

    private func makeActionMenuItem(action: SuggestActionData, paths: [String]) -> NSMenuItem {
        let isGui = action.mode != "direct" || (action.cli_args?.isEmpty ?? true)
        let displayTitle = isGui ? "\(action.title)…" : action.title
        let item = NSMenuItem(title: displayTitle, action: #selector(triggerAction(_:)), keyEquivalent: "")
        item.target = self
        item.toolTip = action.description
        let normalizedCliArgs: [String]? = isGui ? nil : action.cli_args?.map { arg in
            if arg.count > 1 && arg.hasSuffix("/") {
                return String(arg.dropLast())
            }
            return arg
        }
        registerAction(
            MenuActionPayload(
                mode: isGui ? "gui" : "direct",
                title: action.title,
                pageId: action.page_id,
                hashMode: action.hash_mode,
                cliArgs: normalizedCliArgs,
                paths: paths
            ),
            on: item
        )
        return item
    }

    private func makeTarGzMenuItem(paths: [String]) -> NSMenuItem {
        let item = NSMenuItem(title: "压缩为 TAR.GZ", action: #selector(triggerAction(_:)), keyEquivalent: "")
        item.target = self
        let targetArgs: [String]
        if let firstPath = paths.first {
            let firstURL = URL(fileURLWithPath: firstPath)
            let stem = firstURL.deletingPathExtension().lastPathComponent
            let outURL = firstURL.deletingLastPathComponent().appendingPathComponent("\(stem).tar.gz")
            targetArgs = ["compress"] + paths + ["--output", outURL.path]
        } else {
            targetArgs = ["compress"] + paths
        }
        registerAction(
            MenuActionPayload(
                mode: "direct",
                title: "压缩为 TAR.GZ",
                pageId: "compress",
                hashMode: nil,
                cliArgs: targetArgs,
                paths: paths
            ),
            on: item
        )
        return item
    }

    private func makeOpenHomeMenuItem(paths: [String]) -> NSMenuItem {
        let item = NSMenuItem(title: "在 zpack 万能入口打开…", action: #selector(triggerAction(_:)), keyEquivalent: "")
        item.target = self
        registerAction(
            MenuActionPayload(
                mode: "gui",
                title: "万能入口",
                pageId: "home",
                hashMode: nil,
                cliArgs: nil,
                paths: paths
            ),
            on: item
        )
        return item
    }

    // MARK: - 动作派发（写自家沙箱容器任务文件 + 无参唤醒非沙箱宿主）

    @objc private func triggerAction(_ sender: NSMenuItem) {
        guard let payload = actionPayloadsByTag[sender.tag] ?? actionPayloadsByTitle[sender.title] else {
            diag("triggerAction 未命中 tag=\(sender.tag) title=\(sender.title)")
            return
        }
        let resolvedPaths = payload.paths.isEmpty ? selectedPaths() : payload.paths
        guard !resolvedPaths.isEmpty else { return }

        var job: [String: Any] = [
            "mode": payload.mode,
            "title": payload.title,
            "page_id": payload.pageId,
            "paths": resolvedPaths,
        ]
        if let hashMode = payload.hashMode {
            job["hash_mode"] = hashMode
        }
        if let cliArgs = payload.cliArgs {
            job["cli_args"] = cliArgs
        }

        diag("dispatch mode=\(payload.mode) page=\(payload.pageId) title=\(payload.title) count=\(resolvedPaths.count)")
        dispatchJobToHost(job)
    }

    private func selectedPaths() -> [String] {
        let live = (FIFinderSyncController.default().selectedItemURLs() ?? []).map(\.path)
        return selectionSnapshot.isEmpty ? live : selectionSnapshot
    }

    // 沙箱内写自家容器（100% 合法）→ 无参拉起非沙箱宿主（规避沙箱 LS 丢参数与 GURL 不可达）
    private func dispatchJobToHost(_ job: [String: Any]) {
        let homeURL = URL(fileURLWithPath: NSHomeDirectory())
        let jobURL = homeURL.appendingPathComponent("zpack-job.json")
        let tmpURL = homeURL.appendingPathComponent(".zpack-job.tmp")
        guard JSONSerialization.isValidJSONObject(job),
              let data = try? JSONSerialization.data(withJSONObject: job) else {
            diag("任务 JSON 构造失败")
            return
        }
        do {
            try data.write(to: tmpURL, options: .atomic)
            _ = try? FileManager.default.removeItem(at: jobURL)
            try FileManager.default.moveItem(at: tmpURL, to: jobURL)
        } catch {
            diag("任务文件写入失败：\(error.localizedDescription)")
            return
        }

        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = true
        NSWorkspace.shared.openApplication(at: appHostURL(), configuration: configuration) { runningApp, error in
            if let error = error {
                self.diag("拉起宿主失败：\(error.localizedDescription)")
            } else {
                self.diag("宿主已拉起 \(runningApp?.bundleIdentifier ?? "?")")
            }
        }
    }

    // 宿主 app URL（PlugIns/<appex> → Host.app）
    private func appHostURL() -> URL {
        Bundle(for: FinderSync.self).bundleURL
            .deletingLastPathComponent()
            .deletingLastPathComponent()
            .deletingLastPathComponent()
    }

    // MARK: - 沙箱容器诊断日志（写自家容器永远合法）

    private func diag(_ message: String) {
        let stamp = DateFormatter.localizedString(from: Date(), dateStyle: .short, timeStyle: .medium)
        let line = "\(stamp) \(message)\n"
        let logURL = URL(fileURLWithPath: NSHomeDirectory()).appendingPathComponent("zpack-diag.log")
        if let handle = FileHandle(forWritingAtPath: logURL.path) {
            handle.seekToEndOfFile()
            if let data = line.data(using: .utf8) { handle.write(data) }
            try? handle.close()
        } else {
            try? line.data(using: .utf8)?.write(to: logURL)
        }
    }
}
