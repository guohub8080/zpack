import CoreGraphics
import Foundation
// 列出某个进程名在屏幕上的窗口编号——只截应用自己的窗口用，不碰桌面。
// 用法：swift window-id.swift <进程名>；输出每行「窗口编号 宽x高」
let owner = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "zpack-gui"
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as! [[String: Any]]
for window in list {
    guard (window["kCGWindowOwnerName"] as? String) == owner else { continue }
    let bounds = window["kCGWindowBounds"] as? [String: Any] ?? [:]
    let width = bounds["Width"] as? Double ?? 0
    if width < 200 { continue }
    print("\(window["kCGWindowNumber"]!) \(Int(width))x\(Int(bounds["Height"] as? Double ?? 0))")
}
