import { useAtomValue } from "jotai";
import type { ReactNode } from "react";
import { cn } from "@/lib/cn";
import { contentAlignAtom } from "@/store/preferences";

export type PageContainerSize = "sm" | "md" | "lg";

/** 统一全站内容列宽档位，消除不同页面各自随意写死像素宽度的割裂感 */
const SIZE_WIDTH_CLASSES: Record<PageContainerSize, string> = {
  sm: "max-w-[560px]",
  md: "max-w-[660px]",
  lg: "max-w-[720px]",
};

/**
 * 统一页面内容容器：
 * 读取 Jotai `contentAlignAtom`（`center` / `left`），自动在全站所有工具页之间保持一致的水平对齐轴线。
 */
export function PageContainer({
  size = "lg",
  className,
  children,
}: {
  size?: PageContainerSize;
  className?: string;
  children: ReactNode;
}) {
  const contentAlign = useAtomValue(contentAlignAtom);
  return (
    <div
      className={cn(
        "w-full pb-10",
        SIZE_WIDTH_CLASSES[size],
        contentAlign === "center" && "mx-auto",
        className,
      )}
    >
      {children}
    </div>
  );
}
