import { AlertCircle, CheckCircle2, Info, TriangleAlert, X } from "lucide-react";
import { useApp } from "@/context/AppContext";
import { cn } from "@/lib/cn";

export function ToastHost() {
  const { toasts, dismissToast } = useApp();
  if (toasts.length === 0) {
    return null;
  }

  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed top-3 left-1/2 z-50 flex -translate-x-1/2 flex-col items-center gap-2 px-4"
    >
      {toasts.map((item) => {
        const icon =
          item.kind === "success" ? (
            <CheckCircle2 className="h-4 w-4 shrink-0 text-[var(--success)]" />
          ) : item.kind === "error" ? (
            <AlertCircle className="h-4 w-4 shrink-0 text-[var(--danger)]" />
          ) : item.kind === "warning" ? (
            <TriangleAlert className="h-4 w-4 shrink-0 text-[var(--warning)]" />
          ) : (
            <Info className="h-4 w-4 shrink-0 text-[var(--primary)]" />
          );

        return (
          <div
            key={item.id}
            className={cn(
              "pointer-events-auto flex max-w-lg items-center gap-2.5 rounded-xl border bg-[var(--surface)] px-3.5 py-2.5 text-[12.5px] text-[var(--foreground)] shadow-[0_8px_24px_rgba(15,23,42,0.14)] backdrop-blur-md",
              item.kind === "error"
                ? "border-[color-mix(in_srgb,var(--danger)_40%,var(--border))]"
                : item.kind === "warning"
                  ? "border-[color-mix(in_srgb,var(--warning)_40%,var(--border))]"
                  : "border-[var(--border-strong)]",
            )}
          >
            {icon}
            <span className="leading-snug">{item.text}</span>
            <button
              type="button"
              onClick={() => dismissToast(item.id)}
              aria-label="关闭提示"
              className="ml-1 rounded-md p-0.5 text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
            >
              <X className="h-3.5 w-3.5" />
            </button>
          </div>
        );
      })}
    </div>
  );
}
