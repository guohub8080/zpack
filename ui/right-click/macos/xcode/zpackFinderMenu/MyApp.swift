// zpack Finder 右键非沙箱宿主执行器（一单一命）
// 职责：
//   1. 读取沙箱 FinderSync 扩展写入自家容器的 `zpack-job.json`（取单即删）
//   2. `mode == "gui"`：原子写入 `~/Library/Application Support/top.guohub.zpack/pending-launch-intent.json`
//      并拉起 `/Applications/zpack.app`（兼容冷启动与已运行热切页），一步跳到对应工具页
//   3. `mode == "direct"`：在 Bandizip 式浮动进度窗内执行内嵌 `zpack` CLI，实时显示进度/明细/可取消，
//      失败时提供「在 zpack 中打开…」一键移交桌面壳（如输入归档密码或调整参数）
import AppKit
import SwiftUI

@main
struct MyApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var appDelegate

    var body: some Scene {
        Settings {
            EmptyView()
        }
    }
}

private struct HostJobPayload: Decodable {
    let mode: String?
    let title: String?
    let page_id: String?
    let hash_mode: String?
    let cli_args: [String]?
    let paths: [String]?
    // 兼容旧版 4 动作任务结构
    let verb: String?
}

private struct LaunchIntentPayload: Encodable {
    let pageId: String?
    let hashMode: String?
    let paths: [String]
}

class AppDelegate: NSObject, NSApplicationDelegate {
    static weak var sharedRef: AppDelegate?

    private static let appexBundleId = "devplaceholder.UGFOSNW3.zpackFinderMenu.zpackSync"
    private static let mainAppBundleId = "top.guohub.zpack"
    private static let inboxFileName = "pending-launch-intent.json"

    override init() {
        super.init()
        AppDelegate.sharedRef = self
    }

    private func diag(_ message: String) {
        let stamp = DateFormatter.localizedString(from: Date(), dateStyle: .short, timeStyle: .medium)
        let line = "\(stamp) \(message)\n"
        guard let logsDir = FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask).first?
            .appendingPathComponent("Logs") else { return }
        try? FileManager.default.createDirectory(at: logsDir, withIntermediateDirectories: true)
        let logURL = logsDir.appendingPathComponent("zpack-finder-host.log")
        if let handle = FileHandle(forWritingAtPath: logURL.path) {
            handle.seekToEndOfFile()
            if let data = line.data(using: .utf8) { handle.write(data) }
            try? handle.close()
        } else {
            try? line.data(using: .utf8)?.write(to: logURL)
        }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        diag("did-launch")
        // 任务宿主要有前台态：启动即升 regular，确保弹窗与聚焦注册立即生效
        NSApp.setActivationPolicy(.regular)

        // 命令行直测通道：`zpackFinderMenu --zpack-job-file <json>`
        let arguments = ProcessInfo.processInfo.arguments
        if let fileFlagIdx = arguments.firstIndex(of: "--zpack-job-file"),
           arguments.count > fileFlagIdx + 1 {
            let jobPath = arguments[fileFlagIdx + 1]
            if let data = try? Data(contentsOf: URL(fileURLWithPath: jobPath)),
               let job = try? JSONDecoder().decode(HostJobPayload.self, from: data) {
                executeJob(job)
                return
            }
            presentFailure("zpack ❌ 启动失败", "无法读取任务文件：\(jobPath)", fallbackPage: nil, paths: [])
            return
        }

        // 主通道：轮询 appex 沙箱容器任务文件（5 秒窗口，取单即删）
        pollJobFile()
    }

    private static func appexJobFileURL() -> URL {
        URL(fileURLWithPath: NSHomeDirectory())
            .appendingPathComponent("Library")
            .appendingPathComponent("Containers")
            .appendingPathComponent(appexBundleId)
            .appendingPathComponent("Data")
            .appendingPathComponent("zpack-job.json")
    }

    private func pollJobFile() {
        let jobURL = Self.appexJobFileURL()
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            for _ in 0..<50 {
                if let data = try? Data(contentsOf: jobURL),
                   let job = try? JSONDecoder().decode(HostJobPayload.self, from: data) {
                    try? FileManager.default.removeItem(at: jobURL)
                    self?.diag("任务命中：mode=\(job.mode ?? job.verb ?? "?") page=\(job.page_id ?? "-")")
                    self?.executeJob(job)
                    return
                }
                Thread.sleep(forTimeInterval: 0.1)
            }
            self?.diag("5 秒无任务——裸启动退出")
            DispatchQueue.main.async { NSApp.terminate(nil) }
        }
    }

    private func executeJob(_ job: HostJobPayload) {
        let paths = job.paths ?? []
        guard !paths.isEmpty else {
            DispatchQueue.main.async { NSApp.terminate(nil) }
            return
        }

        // 兼容旧版 4 动作任务结构
        if job.mode == nil, let legacyVerb = job.verb {
            let legacyArgs: [String]
            let legacyTitle: String
            let legacyPage: String
            switch legacyVerb {
            case "zip", "targz":
                legacyArgs = buildLegacyCompressArgs(verb: legacyVerb, paths: paths)
                legacyTitle = legacyVerb == "targz" ? "压缩为 TAR.GZ" : "压缩为 ZIP"
                legacyPage = "compress"
            case "extract":
                legacyArgs = ["extract"] + paths
                legacyTitle = "解压归档"
                legacyPage = "extract"
            default:
                legacyArgs = ["test"] + paths
                legacyTitle = "测试归档"
                legacyPage = "archive"
            }
            runDirectJob(title: legacyTitle, pageId: legacyPage, hashMode: nil, cliArgs: legacyArgs, paths: paths)
            return
        }

        let mode = job.mode ?? "gui"
        let pageId = job.page_id ?? "home"
        if mode == "gui" {
            openMainApp(pageId: pageId, hashMode: job.hash_mode, paths: paths)
            return
        }

        guard let rawArgs = job.cli_args, !rawArgs.isEmpty else {
            openMainApp(pageId: pageId, hashMode: job.hash_mode, paths: paths)
            return
        }

        let title = job.title ?? "处理文件"
        runDirectJob(title: title, pageId: pageId, hashMode: job.hash_mode, cliArgs: rawArgs, paths: paths)
    }

    // MARK: - 移交 `/Applications/zpack.app`（支持冷启动 + 已运行热切页）

    private func openMainApp(pageId: String, hashMode: String?, paths: [String]) {
        guard let mainAppURL = locateMainZpackApp() else {
            presentFailure(
                "zpack ❌ 未找到主应用",
                "请先安装 /Applications/zpack.app，再从右键菜单打开交互工具。",
                fallbackPage: nil,
                paths: []
            )
            return
        }

        writeLaunchIntentInbox(pageId: pageId, hashMode: hashMode, paths: paths)

        var launchArgs = ["--page", pageId]
        if let hashMode = hashMode, !hashMode.isEmpty {
            launchArgs.append(contentsOf: ["--hash-mode", hashMode])
        }
        launchArgs.append("--")
        launchArgs.append(contentsOf: paths)

        let config = NSWorkspace.OpenConfiguration()
        config.activates = true
        config.arguments = launchArgs

        DispatchQueue.main.async {
            NSWorkspace.shared.openApplication(at: mainAppURL, configuration: config) { _, error in
                if let error = error {
                    self.diag("拉起 zpack.app 失败：\(error.localizedDescription)")
                    self.presentFailure(
                        "zpack ❌ 无法打开主应用",
                        error.localizedDescription,
                        fallbackPage: nil,
                        paths: []
                    )
                } else {
                    self.diag("已移交主应用：page=\(pageId) paths=\(paths.count)")
                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) {
                        NSApp.terminate(nil)
                    }
                }
            }
        }
    }

    private func locateMainZpackApp() -> URL? {
        let candidates = [
            URL(fileURLWithPath: "/Applications").appendingPathComponent("zpack.app"),
            URL(fileURLWithPath: NSHomeDirectory())
                .appendingPathComponent("Applications")
                .appendingPathComponent("zpack.app"),
        ]
        for candidate in candidates {
            if FileManager.default.fileExists(atPath: candidate.path) {
                return candidate
            }
        }
        return NSWorkspace.shared.urlForApplication(withBundleIdentifier: Self.mainAppBundleId)
    }

    private func writeLaunchIntentInbox(pageId: String, hashMode: String?, paths: [String]) {
        guard let appSupport = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first else {
            return
        }
        let dirURL = appSupport.appendingPathComponent(Self.mainAppBundleId)
        try? FileManager.default.createDirectory(at: dirURL, withIntermediateDirectories: true)
        let inboxURL = dirURL.appendingPathComponent(Self.inboxFileName)
        let tmpURL = dirURL.appendingPathComponent(".\(Self.inboxFileName).tmp")
        let payload = LaunchIntentPayload(pageId: pageId, hashMode: hashMode, paths: paths)
        guard let data = try? JSONEncoder().encode(payload) else { return }
        do {
            try data.write(to: tmpURL, options: .atomic)
            _ = try? FileManager.default.removeItem(at: inboxURL)
            try FileManager.default.moveItem(at: tmpURL, to: inboxURL)
            diag("收件箱意图已写入：\(inboxURL.path)")
        } catch {
            diag("收件箱意图写入失败：\(error.localizedDescription)")
        }
    }

    // MARK: - 宿主直跑模式（带 Bandizip 式进度窗 + 取消清理 + 失败移交 GUI）

    private func runDirectJob(
        title: String,
        pageId: String,
        hashMode: String?,
        cliArgs: [String],
        paths: [String]
    ) {
        DispatchQueue.global(qos: .userInitiated).async { [self] in
            let zpack = hostedZpackPath()
            guard !zpack.isEmpty else {
                presentFailure("zpack ❌ 失败", "未找到内嵌 zpack 二进制", fallbackPage: pageId, paths: paths)
                return
            }

            let prepared = prepareCliArguments(cliArgs: cliArgs, paths: paths)
            let inputBytes = Self.totalInputBytes(paths: paths)

            let task = Process()
            task.executableURL = URL(fileURLWithPath: zpack)
            task.arguments = prepared.arguments
            if let cwd = prepared.workingDirectory {
                task.currentDirectoryURL = cwd
            }

            let outPipe = Pipe()
            let errPipe = Pipe()
            task.standardOutput = outPipe
            task.standardError = errPipe

            let window = JobWindowController(jobTitle: "正在\(title)…", inputBytes: inputBytes)
            DispatchQueue.main.async {
                window.onCancelled = { [weak self] in
                    self?.cancelJob(task: task, partialOutput: prepared.partialOutput)
                }
                window.onOpenInApp = { [weak self] in
                    self?.openMainApp(pageId: pageId, hashMode: hashMode, paths: paths)
                }
                window.show()
            }

            errPipe.fileHandleForReading.readabilityHandler = { handle in
                let chunk = handle.availableData
                guard !chunk.isEmpty else { handle.readabilityHandler = nil; return }
                if let text = String(data: chunk, encoding: .utf8) {
                    for line in text.split(separator: "\n") {
                        if let progress = Self.parseProgressLine(String(line)) {
                            window.updateProgress(percent: progress.percent, detail: progress.detail)
                        }
                    }
                }
            }

            do {
                try task.run()
            } catch {
                presentFailure(
                    "zpack ❌ 失败",
                    "启动 zpack 失败：\(error.localizedDescription)",
                    fallbackPage: pageId,
                    paths: paths
                )
                return
            }

            let outData = outPipe.fileHandleForReading.readDataToEndOfFile()
            task.waitUntilExit()
            errPipe.fileHandleForReading.readabilityHandler = nil

            let success = task.terminationStatus == 0
            let envelope = try? JSONDecoder().decode(ZpackEnvelope.self, from: outData)
            let summary = Self.buildResultSummary(
                success: success,
                actionTitle: title,
                commandHead: prepared.arguments.first ?? "",
                envelope: envelope,
                fallbackPath: prepared.partialOutput ?? paths.first
            )
            let offerGui = !success || (prepared.arguments.first == "hash")
            window.finish(
                success: success,
                title: summary.title,
                body: summary.body,
                revealPath: summary.revealPath,
                offerOpenInApp: offerGui
            )
        }
    }

    private struct PreparedInvocation {
        let arguments: [String]
        let workingDirectory: URL?
        let partialOutput: String?
    }

    // Finder 安全防覆盖保护：
    //   - `compress` 的 `--output` 若已存在则自动编号（照片.zip → 照片 2.zip）
    //   - `office ofd/to-pdf/convert/clean`、`pdf merge` 的尾部输出路径同样防覆盖
    //   - `extract` / `pdf compress/split/extract-image/to-text` 钉住工作目录为首输入父目录
    private func prepareCliArguments(cliArgs: [String], paths: [String]) -> PreparedInvocation {
        var args = cliArgs
        let firstCmd = args.first ?? ""
        let secondCmd = args.count > 1 ? args[1] : ""
        let parentDirURL = paths.first.map { URL(fileURLWithPath: $0).deletingLastPathComponent() }
        var partialOutput: String?

        if let outFlagIdx = args.firstIndex(of: "--output"), args.count > outFlagIdx + 1 {
            let safeOut = uniquePath(for: args[outFlagIdx + 1])
            args[outFlagIdx + 1] = safeOut
            partialOutput = safeOut
        } else if firstCmd == "compress", let firstPath = paths.first {
            let firstURL = URL(fileURLWithPath: firstPath)
            let stem = firstURL.deletingPathExtension().lastPathComponent
            let candidate = firstURL.deletingLastPathComponent().appendingPathComponent("\(stem).zip").path
            let safeOut = uniquePath(for: candidate)
            args.append(contentsOf: ["--output", safeOut])
            partialOutput = safeOut
        } else if (firstCmd == "office" && ["ofd", "to-pdf", "convert", "clean"].contains(secondCmd))
                    || (firstCmd == "pdf" && secondCmd == "merge") {
            if args.count >= 4 {
                let lastIdx = args.count - 1
                let safeOut = uniquePath(for: args[lastIdx])
                args[lastIdx] = safeOut
                partialOutput = safeOut
            }
        }

        return PreparedInvocation(
            arguments: args,
            workingDirectory: parentDirURL,
            partialOutput: partialOutput
        )
    }

    private func buildLegacyCompressArgs(verb: String, paths: [String]) -> [String] {
        guard let firstPath = paths.first else { return ["compress"] + paths }
        let firstURL = URL(fileURLWithPath: firstPath)
        let stem = firstURL.deletingPathExtension().lastPathComponent
        let ext = (verb == "targz") ? "tar.gz" : "zip"
        let candidate = firstURL.deletingLastPathComponent().appendingPathComponent("\(stem).\(ext)").path
        return ["compress"] + paths + ["--output", uniquePath(for: candidate)]
    }

    private func uniquePath(for path: String) -> String {
        let fm = FileManager.default
        guard fm.fileExists(atPath: path) else { return path }
        let url = URL(fileURLWithPath: path)
        let dirURL = url.deletingLastPathComponent()
        let fileName = url.lastPathComponent
        // 保留 `.tar.gz` / `.tar.zst` 这类双扩展名
        let compoundSuffixes = [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst"]
        let stem: String
        let extWithDot: String
        if let compound = compoundSuffixes.first(where: { fileName.lowercased().hasSuffix($0) }) {
            stem = String(fileName.dropLast(compound.count))
            extWithDot = compound
        } else {
            let ext = url.pathExtension
            stem = url.deletingPathExtension().lastPathComponent
            extWithDot = ext.isEmpty ? "" : ".\(ext)"
        }
        for index in 2...9999 {
            let candidate = dirURL.appendingPathComponent("\(stem) \(index)\(extWithDot)").path
            if !fm.fileExists(atPath: candidate) {
                return candidate
            }
        }
        return dirURL.appendingPathComponent("\(stem)-\(Int(Date().timeIntervalSince1970))\(extWithDot)").path
    }

    private func cancelJob(task: Process, partialOutput: String?) {
        task.terminate()
        task.waitUntilExit()
        if let partial = partialOutput {
            try? FileManager.default.removeItem(atPath: partial)
        }
        DispatchQueue.main.async { NSApp.terminate(nil) }
    }

    private func presentFailure(_ title: String, _ body: String, fallbackPage: String?, paths: [String]) {
        let window = JobWindowController(jobTitle: title, inputBytes: 0)
        DispatchQueue.main.async {
            if let pageId = fallbackPage, !paths.isEmpty {
                window.onOpenInApp = { [weak self] in
                    self?.openMainApp(pageId: pageId, hashMode: nil, paths: paths)
                }
            }
            window.show()
            window.finish(
                success: false,
                title: title,
                body: body,
                revealPath: nil,
                offerOpenInApp: fallbackPage != nil && !paths.isEmpty
            )
        }
    }

    private func hostedZpackPath() -> String {
        if let path = Bundle.main.path(forResource: "zpack", ofType: nil),
           FileManager.default.isExecutableFile(atPath: path) {
            return path
        }
        return ""
    }

    private static func totalInputBytes(paths: [String]) -> Int64 {
        let fm = FileManager.default
        var total: Int64 = 0
        let maxFilesScan = 2000
        var scanned = 0
        for rawPath in paths {
            var isDir: ObjCBool = false
            guard fm.fileExists(atPath: rawPath, isDirectory: &isDir) else { continue }
            if isDir.boolValue {
                let baseURL = URL(fileURLWithPath: rawPath)
                guard let enumerator = fm.enumerator(at: baseURL, includingPropertiesForKeys: [.fileSizeKey]) else {
                    continue
                }
                for case let itemURL as URL in enumerator {
                    scanned += 1
                    if scanned > maxFilesScan { return total }
                    if let values = try? itemURL.resourceValues(forKeys: [.fileSizeKey]),
                       let size = values.fileSize {
                        total += Int64(size)
                    }
                }
            } else if let attrs = try? fm.attributesOfItem(atPath: rawPath),
                      let size = attrs[.size] as? Int64 {
                total += size
            }
        }
        return total
    }

    // 通用进度行解析：`[时间] <阶段> ████ 25.0% | 500MB/2GB | ...`
    private static func parseProgressLine(_ line: String) -> (percent: Double, detail: String)? {
        var body = line
        if let close = line.firstIndex(of: "]") {
            body = String(line[line.index(after: close)...])
        }
        guard body.contains("%") else { return nil }
        guard let percentRange = body.range(of: #"([0-9]+(?:\.[0-9]+)?)%"#, options: .regularExpression) else {
            return nil
        }
        let percent = Double(body[percentRange].dropLast()) ?? 0
        var detail = String(body[percentRange.upperBound...])
        detail = detail.replacingOccurrences(of: "|", with: "·")
        detail = detail.trimmingCharacters(in: .whitespacesAndNewlines)
            .replacingOccurrences(of: "  +", with: " ", options: .regularExpression)
        return (percent, detail)
    }

    private static func humanSize(_ bytes: Int64) -> String {
        let units = ["B", "KB", "MB", "GB", "TB"]
        var value = Double(bytes)
        var unitIdx = 0
        while value >= 1024, unitIdx < units.count - 1 {
            value /= 1024
            unitIdx += 1
        }
        return unitIdx == 0 ? "\(bytes) B" : String(format: "%.1f %@", value, units[unitIdx])
    }

    // MARK: - 通用信封解码与人类可读结果摘要

    private struct ZpackEnvelope: Decodable {
        let is_success: Bool?
        let data: ZpackData?
        let error_info: String?
    }

    private struct ZpackHashItem: Decodable {
        let file: String?
        let hash: String?
        let algorithm: String?
    }

    private struct ZpackData: Decodable {
        let archive: String?
        let output: String?
        let output_dir: String?
        let file_count: Int?
        let image_count: Int?
        let page_count: Int?
        let size_bytes: Int64?
        let output_bytes: Int64?
        let skipped: Int?
        let tested_entries: Int?
        let hash: String?
        let algorithm: String?
        let files: [ZpackHashItem]?
        let passed: Int?
        let failed: Int?
    }

    private static func buildResultSummary(
        success: Bool,
        actionTitle: String,
        commandHead: String,
        envelope: ZpackEnvelope?,
        fallbackPath: String?
    ) -> (title: String, body: String, revealPath: String?) {
        let payload = envelope?.data
        guard success else {
            let reason = envelope?.error_info ?? "命令执行失败，可点击左下角「在 zpack 中打开…」进一步处理。"
            return ("zpack ❌ \(actionTitle)失败", reason, nil)
        }

        // 哈希单文件 / 批量 / 清单核对摘要
        if commandHead == "hash" {
            if let passed = payload?.passed, let failed = payload?.failed {
                let text = "通过 \(passed) 项 · 失败 \(failed) 项"
                return ("zpack ✅ 校验完成", text, nil)
            }
            if let digest = payload?.hash {
                let algo = (payload?.algorithm ?? "SHA-256").uppercased()
                return ("zpack ✅ \(algo)", digest, nil)
            }
            if let items = payload?.files, !items.isEmpty {
                let lines = items.prefix(3).compactMap { item -> String? in
                    guard let digest = item.hash else { return nil }
                    let name = item.file.map { URL(fileURLWithPath: $0).lastPathComponent } ?? ""
                    return "\(name)\n\(digest)"
                }
                let suffix = items.count > 3 ? "\n…等共 \(items.count) 个文件" : ""
                return ("zpack ✅ 哈希计算完成", lines.joined(separator: "\n") + suffix, nil)
            }
        }

        let productPath = payload?.archive ?? payload?.output ?? payload?.output_dir ?? fallbackPath
        let name = productPath.map { URL(fileURLWithPath: $0).lastPathComponent } ?? ""
        let location = productPath.map { URL(fileURLWithPath: $0).deletingLastPathComponent().path } ?? ""

        var metrics: [String] = []
        if let count = payload?.file_count { metrics.append("\(count) 个文件") }
        if let images = payload?.image_count { metrics.append("\(images) 张图片") }
        if let pages = payload?.page_count { metrics.append("\(pages) 页") }
        if let tested = payload?.tested_entries { metrics.append("\(tested) 个条目完好") }
        if let bytes = payload?.output_bytes ?? payload?.size_bytes, bytes > 0 {
            metrics.append(humanSize(bytes))
        }
        if let skipped = payload?.skipped, skipped > 0 {
            metrics.append("跳过已存在 \(skipped)")
        }

        var lines: [String] = []
        if !name.isEmpty { lines.append(name) }
        if !metrics.isEmpty { lines.append(metrics.joined(separator: " · ")) }
        if !location.isEmpty { lines.append("位置：\(location)") }
        let body = lines.isEmpty ? "已完成" : lines.joined(separator: "\n")
        return ("zpack ✅ \(actionTitle)完成", body, productPath)
    }
}
