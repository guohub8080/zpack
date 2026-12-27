import { ClipboardPaste, FolderOpen } from "lucide-react";
import { useEffect, useState } from "react";
import { ImageRedactStudio } from "@/components/image/ImageRedactStudio";
import { Button } from "@/components/ui/Button";
import { PageContainer } from "@/components/ui/PageContainer";
import { EmptyDropHero, SingleFileCard } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import {
  pickFiles,
  resolveDesktopDir,
  resolveParentDir,
} from "@/lib/bridge";
import {
  pasteImageFromClipboardButton,
  useClipboardImagePaste,
} from "@/lib/clipboardImage";
import { IMAGE_DIALOG_FILTERS } from "@/lib/mediaSpec";
import { defaultTo } from "es-toolkit/compat";

/**
 * 独立图片打码页（支持拖拽/选图/Ctrl+V 或 ⌘V 粘贴截图，手动框选马赛克/高斯模糊 + OCR 智能定位隐私文字）。
 */
export function ImageRedactPage() {
  const {
    activePage,
    engineInfo,
    imageRedactState,
    setImageRedactState,
    selectImageRedactFile,
    clearImageRedactFile,
    pushToast,
  } = useApp();

  const isMac = engineInfo?.os === "macos";
  const pasteShortcut = isMac ? "⌘V" : "Ctrl+V";
  const [pasting, setPasting] = useState(false);
  const [defaultDir, setDefaultDir] = useState("");

  useEffect(() => {
    if (!imageRedactState.sourcePath) {
      setDefaultDir("");
      return;
    }
    let cancelled = false;
    const loader = imageRedactState.fromClipboard
      ? resolveDesktopDir()
      : resolveParentDir(imageRedactState.sourcePath);
    void loader.then((dir) => {
      if (!cancelled) {
        setDefaultDir(defaultTo(dir, ""));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [imageRedactState.sourcePath, imageRedactState.fromClipboard]);

  useClipboardImagePaste(
    activePage === "image-redact",
    async (clip) => {
      await selectImageRedactFile([clip.path], { fromClipboard: true });
    },
    () => {
      pushToast("warning", "剪贴板里没有图片，请先截图或复制图片文件");
    },
  );

  const handlePasteButton = async () => {
    setPasting(true);
    try {
      const clip = await pasteImageFromClipboardButton();
      if (!clip) {
        pushToast("warning", "剪贴板里没有图片，请先截图或复制图片文件");
        return;
      }
      await selectImageRedactFile([clip.path], { fromClipboard: true });
    } catch (error) {
      pushToast("error", `读取剪贴板图片失败：${String(error)}`);
    } finally {
      setPasting(false);
    }
  };

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择要打码的图片",
      multiple: false,
      directory: false,
      filters: IMAGE_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await selectImageRedactFile(picked, { fromClipboard: false });
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出目录", directory: true });
    if (picked[0]) {
      setImageRedactState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  if (!imageRedactState.sourcePath) {
    return (
      <EmptyDropHero
        title="拖入图片或粘贴截图快速打码"
        description={`支持手动拖拽框选马赛克或高斯模糊，也支持离线 OCR 一键定位手机号、邮箱与长数字；直接按 ${pasteShortcut} 即可粘贴剪贴板截图。`}
        actions={
          <>
            <Button variant="primary" size="md" onClick={() => void handleBrowse()}>
              <FolderOpen className="h-4 w-4" />
              选择图片…
            </Button>
            <Button
              variant="outline"
              size="md"
              disabled={pasting}
              onClick={() => void handlePasteButton()}
            >
              <ClipboardPaste className="h-4 w-4" />
              {pasting ? "读取剪贴板…" : `粘贴剪贴板图片 (${pasteShortcut})`}
            </Button>
          </>
        }
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4 pb-10">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <span className="text-[12px] text-[var(--muted-foreground)]">
          按 <kbd className="rounded border border-[var(--border)] bg-[var(--surface)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--foreground)]">{pasteShortcut}</kbd> 可随时粘贴新截图
        </span>
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            disabled={pasting}
            onClick={() => void handlePasteButton()}
          >
            <ClipboardPaste className="h-3.5 w-3.5" />
            粘贴截图
          </Button>
          <Button variant="outline" size="sm" onClick={() => void handleBrowse()}>
            <FolderOpen className="h-3.5 w-3.5" />
            更换图片…
          </Button>
        </div>
      </div>

      <ImageRedactStudio
        sourcePath={imageRedactState.sourcePath}
        fromClipboard={imageRedactState.fromClipboard}
        outDirOverride={imageRedactState.outDirOverride}
        defaultDir={defaultDir}
        fileCard={
          <SingleFileCard
            path={imageRedactState.sourcePath}
            displayLabel={imageRedactState.fromClipboard ? "剪贴板图片" : undefined}
            metaBadge={
              imageRedactState.fromClipboard
                ? "来自剪贴板 · 清空或退出软件后自动清理"
                : undefined
            }
            sizeBytes={imageRedactState.sourceSize}
            onClear={clearImageRedactFile}
          />
        }
        onChangeOutDir={(outDirOverride) =>
          setImageRedactState((prev) => ({ ...prev, outDirOverride }))
        }
        onPickOutDir={() => void handlePickOutDir()}
        onClear={clearImageRedactFile}
      />
    </PageContainer>
  );
}
