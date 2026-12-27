/**
 * 现代桌面内核（macOS WKWebView / Windows WebView2）轻量占位模块：
 * 无需任何低版本 polyfill，构建时由 `vite.config.ts` 在非 Kylin 模式下零成本替换。
 */
export function reportClientErrorToKylinBridge(
  _kind: string,
  _message: string,
  _detail?: string,
): void {
  // 现代 Tauri 桌面壳不接入 Kylin 回环错误上报通道
}
