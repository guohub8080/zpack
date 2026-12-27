import "@/lib/polyfills";
import { Component, StrictMode, type ErrorInfo, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "@/App";
import { reportClientErrorToKylinBridge } from "@/lib/polyfills";
import "@/styles/index.css";
import { defaultTo } from "es-toolkit/compat";

interface ErrorBoundaryState {
  errorMessage: string;
}

class AppErrorBoundary extends Component<{ children: ReactNode }, ErrorBoundaryState> {
  state: ErrorBoundaryState = { errorMessage: "" };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { errorMessage: error.message || "界面渲染异常" };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("[zpack-gui] 未捕获渲染异常:", error, info.componentStack);
    reportClientErrorToKylinBridge(
      "react-error-boundary",
      error.message || "React 渲染异常",
      `${defaultTo(error.stack, "")}\n${defaultTo(info.componentStack, "")}`.trim(),
    );
  }

  render() {
    if (this.state.errorMessage) {
      return (
        <div className="flex h-screen flex-col items-center justify-center gap-3 bg-[var(--bg)] p-6 text-center text-[var(--foreground)]">
          <div className="text-[14px] font-medium">界面遇到临时状态异常</div>
          <div className="max-w-[420px] font-mono text-[12px] text-[var(--muted-foreground)]">
            {this.state.errorMessage}
          </div>
          <button
            type="button"
            onClick={() => window.location.reload()}
            className="h-8 cursor-pointer rounded-lg bg-[var(--primary)] px-3.5 text-[12.5px] font-medium text-white"
          >
            重新加载界面
          </button>
        </div>
      );
    }
    return this.props.children;
  }
}

const rootElement = document.getElementById("root");
if (rootElement) {
  createRoot(rootElement).render(
    <StrictMode>
      <AppErrorBoundary>
        <App />
      </AppErrorBoundary>
    </StrictMode>,
  );
}
