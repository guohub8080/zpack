// zpack 任务进度窗（Bandizip 式）。
// 运行态：标题 + 实时进度条（起初流光态，收到引擎进度即切确定百分比）+ 明细 + 随时可取消；
// 完成态：产物/哈希摘要（可选中复制）+ 「完成后打开文件夹」「完成后自动关闭」（记忆）+ 确定（5s 倒计时）；
// 失败态：展示引擎原因 + 提供「在 zpack 中打开…」按钮，一键移交桌面壳（如密码解压或手工调参）。
import AppKit

final class JobWindowController: NSWindowController, NSWindowDelegate {

    static let countdownSeconds = 5

    private var countdownTimer: Timer?
    private var secondsLeft = JobWindowController.countdownSeconds
    private var isRunning = true
    private var revealPath: String?

    // UserDefaults 键（对钩记忆）
    private static let openFolderKey = "jobWindow.openFolderAfterDone"
    private static let autoCloseKey = "jobWindow.autoCloseAfterDone"

    // UI
    private let statusLabel = NSTextField(labelWithString: "")
    private let percentLabel = NSTextField(labelWithString: "处理中…")
    private let progressBar = NSProgressIndicator()
    private let detailLabel = NSTextField(wrappingLabelWithString: "")
    private let summaryLabel = NSTextField(wrappingLabelWithString: "")
    private let openFolderCheck = NSButton(checkboxWithTitle: "完成后打开文件夹", target: nil, action: nil)
    private let autoCloseCheck = NSButton(checkboxWithTitle: "完成后自动关闭", target: nil, action: nil)
    private let openInAppButton = NSButton(title: "在 zpack 中打开…", target: nil, action: nil)
    private let actionButton = NSButton(title: "取消", target: nil, action: nil)

    /// 取消回调（App 层 terminate 进程 + 清半成品 + 退出）
    var onCancelled: (() -> Void)?

    /// 移交桌面壳回调（失败或需要交互参数时，打开 /Applications/zpack.app 直达对应页）
    var onOpenInApp: (() -> Void)?

    init(jobTitle: String, inputBytes: Int64) {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 410, height: 220),
            styleMask: [.titled, .closable],
            backing: .buffered,
            defer: false
        )
        window.title = "zpack"
        window.isRestorable = false
        window.level = .floating

        super.init(window: window)
        window.delegate = self

        // ── 布局 ──
        statusLabel.font = .systemFont(ofSize: 14, weight: .semibold)
        statusLabel.stringValue = jobTitle
        percentLabel.font = .monospacedDigitSystemFont(ofSize: 12, weight: .regular)
        percentLabel.textColor = .secondaryLabelColor
        if inputBytes > 0 {
            percentLabel.stringValue = "准备中 · \(Self.formatBytes(inputBytes))"
        }

        // 始终展示进度条（初始为流光态，收到真实进度即切 0-100% 确定条，彻底避免“像卡死”）
        progressBar.style = .bar
        progressBar.isIndeterminate = true
        progressBar.minValue = 0
        progressBar.maxValue = 100
        progressBar.doubleValue = 0
        progressBar.controlSize = .regular
        progressBar.startAnimation(nil)

        detailLabel.font = .systemFont(ofSize: 11)
        detailLabel.textColor = .secondaryLabelColor
        detailLabel.maximumNumberOfLines = 2

        summaryLabel.font = .systemFont(ofSize: 12)
        summaryLabel.maximumNumberOfLines = 6
        summaryLabel.isSelectable = true
        summaryLabel.isHidden = true

        // 对钩（记忆态；默认：打开文件夹=off，自动关闭=on——Bandizip 同款缺省）
        let defaults = UserDefaults.standard
        if defaults.object(forKey: JobWindowController.openFolderKey) == nil {
            openFolderCheck.state = .off
        } else {
            openFolderCheck.state = defaults.bool(forKey: JobWindowController.openFolderKey) ? .on : .off
        }
        if defaults.object(forKey: JobWindowController.autoCloseKey) == nil {
            autoCloseCheck.state = .on
        } else {
            autoCloseCheck.state = defaults.bool(forKey: JobWindowController.autoCloseKey) ? .on : .off
        }
        openFolderCheck.target = self
        openFolderCheck.action = #selector(checkToggled(_:))
        autoCloseCheck.target = self
        autoCloseCheck.action = #selector(checkToggled(_:))
        openFolderCheck.isHidden = true
        autoCloseCheck.isHidden = true

        openInAppButton.bezelStyle = .push
        openInAppButton.keyEquivalent = ""
        openInAppButton.target = self
        openInAppButton.action = #selector(openInAppClicked(_:))
        openInAppButton.isHidden = true

        actionButton.bezelStyle = .push
        actionButton.keyEquivalent = ""  // 运行态不绑回车防误取消；完成态再绑回车确认
        actionButton.target = self
        actionButton.action = #selector(actionClicked(_:))

        let buttonsRow = NSStackView(views: [openInAppButton, NSView(), actionButton])
        buttonsRow.orientation = .horizontal
        buttonsRow.alignment = .centerY
        buttonsRow.spacing = 10

        let stack = NSStackView(views: [
            statusLabel,
            percentLabel,
            progressBar,
            detailLabel,
            summaryLabel,
            checksRow(),
            buttonsRow,
        ])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 8
        stack.translatesAutoresizingMaskIntoConstraints = false
        stack.setHuggingPriority(.required, for: .vertical)

        if let content = window.contentView {
            content.addSubview(stack)
            NSLayoutConstraint.activate([
                stack.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 20),
                stack.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -20),
                stack.topAnchor.constraint(equalTo: content.topAnchor, constant: 16),
                stack.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -16),
                progressBar.widthAnchor.constraint(equalTo: stack.widthAnchor),
                detailLabel.widthAnchor.constraint(equalTo: stack.widthAnchor),
                summaryLabel.widthAnchor.constraint(equalTo: stack.widthAnchor),
                buttonsRow.widthAnchor.constraint(equalTo: stack.widthAnchor),
            ])
        }

        window.center()
    }

    required init?(coder: NSCoder) { fatalError("不在用") }

    private func checksRow() -> NSView {
        let row = NSStackView(views: [openFolderCheck, autoCloseCheck])
        row.orientation = .horizontal
        row.spacing = 16
        return row
    }

    // ── 展示（焦点三件套齐上）──
    func show() {
        showWindow(nil)
        window?.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    // ── 运行态：进度更新（stderr 进度行解析后的值）──
    func updateProgress(percent: Double, detail: String) {
        guard isRunning else { return }
        DispatchQueue.main.async {
            if self.progressBar.isIndeterminate {
                self.progressBar.stopAnimation(nil)
                self.progressBar.isIndeterminate = false
            }
            self.progressBar.doubleValue = min(max(percent, 0), 100)
            self.percentLabel.stringValue = String(format: "%.1f%%", percent)
            self.detailLabel.stringValue = detail
        }
    }

    // ── 完成态 ──
    func finish(
        success: Bool,
        title: String,
        body: String,
        revealPath: String?,
        offerOpenInApp: Bool = false
    ) {
        DispatchQueue.main.async {
            self.isRunning = false
            self.revealPath = revealPath
            self.statusLabel.stringValue = title
            self.summaryLabel.stringValue = body
            self.summaryLabel.isHidden = false
            self.progressBar.stopAnimation(nil)
            self.progressBar.isIndeterminate = false
            self.progressBar.doubleValue = success ? 100 : self.progressBar.doubleValue
            self.progressBar.isHidden = !success
            self.percentLabel.isHidden = true
            self.detailLabel.isHidden = true

            self.openFolderCheck.isHidden = (revealPath == nil)
            self.autoCloseCheck.isHidden = !success
            self.openInAppButton.isHidden = !(offerOpenInApp && self.onOpenInApp != nil)
            self.actionButton.keyEquivalent = "\r"

            if success {
                if self.autoCloseCheck.state == .on {
                    self.actionButton.title = "确定 (\(JobWindowController.countdownSeconds))"
                    self.startCountdown()
                } else {
                    self.actionButton.title = "确定"
                }
            } else {
                // 失败不自动关（用户要看原因或一键转到 zpack 界面处理）
                self.actionButton.title = "确定"
            }

            if success, self.openFolderCheck.state == .on, let path = revealPath {
                let targetURL = URL(fileURLWithPath: path)
                NSWorkspace.shared.selectFile(
                    targetURL.path,
                    inFileViewerRootedAtPath: targetURL.deletingLastPathComponent().path
                )
            }
        }
    }

    private func startCountdown() {
        stopCountdown()
        secondsLeft = JobWindowController.countdownSeconds
        countdownTimer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { [weak self] timer in
            guard let self = self else { timer.invalidate(); return }
            self.secondsLeft -= 1
            if self.secondsLeft <= 0 {
                timer.invalidate()
                self.confirmAndClose()
            } else {
                self.actionButton.title = "确定 (\(self.secondsLeft))"
            }
        }
    }

    private func stopCountdown() {
        countdownTimer?.invalidate()
        countdownTimer = nil
    }

    @objc private func checkToggled(_ sender: NSButton) {
        let defaults = UserDefaults.standard
        defaults.set(openFolderCheck.state == .on, forKey: JobWindowController.openFolderKey)
        defaults.set(autoCloseCheck.state == .on, forKey: JobWindowController.autoCloseKey)
        if !isRunning {
            if autoCloseCheck.state == .on, countdownTimer == nil {
                actionButton.title = "确定 (\(JobWindowController.countdownSeconds))"
                startCountdown()
            } else if autoCloseCheck.state == .off {
                stopCountdown()
                actionButton.title = "确定"
            }
        }
    }

    @objc private func openInAppClicked(_ sender: NSButton) {
        stopCountdown()
        let callback = onOpenInApp
        onOpenInApp = nil
        window?.close()
        callback?()
    }

    @objc private func actionClicked(_ sender: NSButton) {
        if isRunning {
            let cancel = onCancelled
            onCancelled = nil
            cancel?()
        } else {
            confirmAndClose()
        }
    }

    private func confirmAndClose() {
        stopCountdown()
        if openFolderCheck.state == .on, let path = revealPath, !isRunning {
            let targetURL = URL(fileURLWithPath: path)
            NSWorkspace.shared.selectFile(
                targetURL.path,
                inFileViewerRootedAtPath: targetURL.deletingLastPathComponent().path
            )
        }
        window?.close()
        NSApp.terminate(nil)
    }

    func windowWillClose(_ notification: Notification) {
        if isRunning {
            let cancel = onCancelled
            onCancelled = nil
            cancel?()
        }
        stopCountdown()
    }

    private static func formatBytes(_ bytes: Int64) -> String {
        let units = ["B", "KB", "MB", "GB", "TB"]
        var value = Double(bytes)
        var unitIdx = 0
        while value >= 1024, unitIdx < units.count - 1 {
            value /= 1024
            unitIdx += 1
        }
        return unitIdx == 0 ? "\(bytes)B" : String(format: "%.1f%@", value, units[unitIdx])
    }
}
