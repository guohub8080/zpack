import type { ReactNode } from "react";
import { cn } from "@/lib/cn";

export function SurfaceCard({
  children,
  className,
}: {
  children: ReactNode;
  className?: string;
}) {
  return (
    <div
      className={cn(
        "rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]",
        className,
      )}
    >
      {children}
    </div>
  );
}

export function FieldRow({
  label,
  hint,
  children,
  className,
}: {
  label: string;
  hint?: ReactNode;
  children: ReactNode;
  className?: string;
}) {
  return (
    <div
      className={cn(
        "flex flex-col gap-2 px-5 py-3.5 sm:flex-row sm:items-start sm:justify-between sm:gap-6",
        className,
      )}
    >
      <div className="min-w-0 sm:w-44 sm:shrink-0 sm:pt-1">
        <div className="text-[13px] font-medium text-[var(--foreground)]">{label}</div>
        {hint && (
          <div className="mt-0.5 text-[11.5px] leading-relaxed text-[var(--muted-foreground)]">
            {hint}
          </div>
        )}
      </div>
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}
