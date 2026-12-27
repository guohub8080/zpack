import { Check, Copy, FileCode2, FolderOpen, X } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import {
  EmptyDropHero,
  OpenSettingRow,
  OutputDirField,
  SingleFileCard,
} from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { Switch } from "@/components/ui/Switch";
import { useApp, type FontConvertTargetExt } from "@/context/AppContext";
import {
  computeBatchSuffixedOutputs,
  computeDirOutput,
  computeSuffixedOutput,
  openFolderInExplorer,
  pickFiles,
  resolveParentDir,
  runBriefCommand,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import { extractFileExtension } from "@/lib/mediaSpec";
import { FONT_DIALOG_FILTERS } from "@/lib/pdfSpec";
import { defaultTo } from "es-toolkit/compat";

const INPUT_CLASS =
  "h-8.5 w-full max-w-[280px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

interface FontFaceMetadata {
  index: number;
  family: string;
  subfamily: string;
  weight: string;
  style: string;
  outline_type: string;
  glyph_count: number;
  char_count: number;
}

interface FontInfoMetadata {
  format: string;
  outline_type: string;
  family: string;
  subfamily: string;
  weight: string;
  style: string;
  variable_font: boolean;
  glyph_count: number;
  char_count: number;
  font_count: number;
  subsettable: boolean;
  faces?: FontFaceMetadata[];
}

interface FontSubsetResultPreview {
  output: string;
  cssPath?: string;
  css: string;
  keptCharCount: number;
  sourceCharCount: number;
  sourceSizeBytes: number;
  sizeBytes: number;
  ratio: number;
  folder: string;
}

const FONT_CONVERT_TARGET_OPTIONS: { value: FontConvertTargetExt; label: string }[] = [
  { value: ".woff2", label: "WOFF2 网页字体 (.woff2) · 推荐" },
  { value: ".woff", label: "WOFF 1.0 网页字体 (.woff)" },
  { value: ".ttf", label: "TrueType 桌面字体 (.ttf)" },
  { value: ".otf", label: "OpenType 桌面字体 (.otf)" },
];

type FontDisplayChoice = "swap" | "block" | "fallback" | "optional" | "auto";
const FONT_DISPLAY_OPTIONS: { value: FontDisplayChoice; label: string }[] = [
  { value: "swap", label: "swap（推荐 · 立即渲染后替换）" },
  { value: "fallback", label: "fallback（极短阻塞）" },
  { value: "optional", label: "optional（仅缓存命中生效）" },
  { value: "block", label: "block（短阻塞防闪烁）" },
  { value: "auto", label: "auto（交由浏览器决定）" },
];

const SUBSET_PRESET_CHIPS: { id: string; label: string }[] = [
  { id: "digits", label: "数字与符号" },
  { id: "ascii", label: "ASCII 英文" },
  { id: "latin", label: "Latin-1" },
  { id: "cjk-punct", label: "中文标点" },
  { id: "cjk-common", label: "常用 3500 汉字" },
  { id: "zh-sc", label: "简体 6767 字" },
  { id: "zh-tc", label: "繁体 2306 字" },
];

const SPLIT_KB_OPTIONS: { value: string; label: string }[] = [
  { value: "30", label: "30 KB（极速首屏）" },
  { value: "50", label: "50 KB（轻巧均衡）" },
  { value: "70", label: "70 KB（推荐 · HTTP/2 甜点）" },
  { value: "100", label: "100 KB（较少请求）" },
  { value: "150", label: "150 KB（大包合并）" },
];

const SPLIT_CHARS_OPTIONS: { value: string; label: string }[] = [
  { value: "150", label: "150 字 / 片" },
  { value: "250", label: "250 字 / 片" },
  { value: "500", label: "500 字 / 片" },
  { value: "1000", label: "1000 字 / 片" },
];

type SplitNamingChoice = "hash" | "index";
const SPLIT_NAMING_OPTIONS: { value: SplitNamingChoice; label: string }[] = [
  { value: "hash", label: "内容哈希 <hash>.woff2（CDN 缓存）" },
  { value: "index", label: "序号命名 chunk-001.woff2" },
];

/** 解析锚点路径的默认父目录 */
function useParentDir(anchorPath: string): string {
  const [dir, setDir] = useState("");
  useEffect(() => {
    if (!anchorPath) {
      setDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(anchorPath).then((resolved) => {
      if (!cancelled) {
        setDir(defaultTo(resolved, ""));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [anchorPath]);
  return dir;
}

/** 实时探测单字体元数据（家族、字重/可变轴、轮廓类型、字符数） */
function useFontInfo(fontPath: string): FontInfoMetadata | null {
  const [info, setInfo] = useState<FontInfoMetadata | null>(null);
  useEffect(() => {
    if (!fontPath) {
      setInfo(null);
      return;
    }
    let cancelled = false;
    void runBriefCommand(["font", "info", fontPath]).then((reply) => {
      if (cancelled || reply.exit_code !== 0 || !reply.data) {
        if (!cancelled) setInfo(null);
        return;
      }
      try {
        setInfo(JSON.parse(reply.data) as FontInfoMetadata);
      } catch {
        setInfo(null);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [fontPath]);
  return info;
}

/** 紧凑字体元信息条（支持传入合集已选子字体序号，实时展示该子字体元数据） */
function FontInfoStrip({
  info,
  selectedFaceIndex = 0,
}: {
  info: FontInfoMetadata | null;
  selectedFaceIndex?: number;
}) {
  if (!info) return null;
  const activeFace =
    info.faces && info.faces.length > 0
      ? (defaultTo(info.faces.find((face) => face.index === selectedFaceIndex), info.faces[0]))
      : null;
  const family = defaultTo(activeFace?.family, info.family);
  const subfamily = defaultTo(activeFace?.subfamily, info.subfamily);
  const weight = defaultTo(activeFace?.weight, info.weight);
  const outlineType = defaultTo(activeFace?.outline_type, info.outline_type);
  const charCount = defaultTo(activeFace?.char_count, info.char_count);
  const glyphCount = defaultTo(activeFace?.glyph_count, info.glyph_count);

  return (
    <SurfaceCard className="flex flex-wrap items-center gap-x-4 gap-y-1.5 px-4 py-2.5 text-[12px] text-[var(--muted-foreground)]">
      <span className="font-medium text-[var(--foreground)]">
        {family}
        {subfamily && subfamily !== "Regular" ? ` · ${subfamily}` : ""}
      </span>
      <span className="font-mono uppercase">{info.format}</span>
      <span>
        {info.font_count > 1
          ? `合集（${info.font_count} 个子字体）`
          : outlineType === "truetype"
            ? "TrueType"
            : outlineType.toUpperCase()}
      </span>
      <span>
        字重 {weight}
        {info.variable_font ? "（可变字体）" : ""}
      </span>
      {charCount > 0 && (
        <span className="tabular-nums">
          {charCount.toLocaleString()} 字符 · {glyphCount.toLocaleString()} 字形
        </span>
      )}
    </SurfaceCard>
  );
}

/**
 * 1. 字体转换解包页（`zpack font convert` / `zpack font unpack`）：
 * 支持 TTF / OTF ↔ WOFF2 / WOFF 批量无损互转，以及 `.ttc / .otc` 字体合集按字重拆包。
 */
export function FontConvertPage() {
  const { fontToolState, setFontToolState, addFontToolPaths, launchTask, pushToast } = useApp();
  const [submitting, setSubmitting] = useState(false);

  const firstPath = defaultTo(fontToolState.entries[0]?.path, "");
  const defaultDir = useParentDir(firstPath);
  const fontInfo = useFontInfo(fontToolState.entries.length === 1 ? firstPath : "");

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择字体或字体合集（支持多选）",
      multiple: true,
      directory: false,
      filters: FONT_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await addFontToolPaths(picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", directory: true });
    if (picked[0]) {
      setFontToolState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleRemove = (targetPath: string) => {
    setFontToolState((prev) => ({
      ...prev,
      entries: prev.entries.filter((entry) => entry.path !== targetPath),
    }));
  };

  const handleClear = () => {
    setFontToolState((prev) => ({ ...prev, entries: [], outDirOverride: "" }));
  };

  const totalBytes = useMemo(
    () => fontToolState.entries.reduce((sum, item) => sum + (defaultTo(item.size, 0)), 0),
    [fontToolState.entries],
  );

  const collectionCount = useMemo(
    () =>
      fontToolState.entries.filter((entry) =>
        [".ttc", ".otc"].includes(extractFileExtension(entry.path).toLowerCase()),
      ).length,
    [fontToolState.entries],
  );

  const handleRunConvert = async () => {
    if (fontToolState.entries.length === 0) return;
    setSubmitting(true);
    try {
      const singleFontEntries = fontToolState.entries.filter(
        (entry) => ![".ttc", ".otc"].includes(extractFileExtension(entry.path).toLowerCase()),
      );
      const collectionEntries = fontToolState.entries.filter((entry) =>
        [".ttc", ".otc"].includes(extractFileExtension(entry.path).toLowerCase()),
      );

      if (singleFontEntries.length > 0) {
        const sources = singleFontEntries.map((item) => item.path);
        const targetExt = fontToolState.targetExt;
        const suffixes = sources.map(() => targetExt);
        const outputs = await computeBatchSuffixedOutputs(
          sources,
          suffixes,
          fontToolState.outDirOverride,
        );
        if (outputs.length !== sources.length) {
          pushToast("error", "无法推导字体输出路径");
          return;
        }
        for (let idx = 0; idx < sources.length; idx += 1) {
          const src = sources[idx];
          const outPath = outputs[idx];
          if (!outPath) continue;
          const folder = await resolveParentDir(outPath);
          const args = ["font", "convert", src, outPath];
          if (targetExt === ".woff2") {
            args.push("--quality", String(fontToolState.woff2Quality));
          }
          await launchTask({
            title: displayLeafName(src),
            verb: `转 ${targetExt.slice(1).toUpperCase()}`,
            summarizeKind: "generic",
            args,
            workingDir: folder,
            folder,
            product: outPath,
          });
        }
      }

      for (const col of collectionEntries) {
        const outDir = await computeDirOutput(
          col.path,
          "-unpacked",
          fontToolState.outDirOverride,
        );
        if (!outDir) {
          pushToast("error", "无法推导字体合集解包目录");
          continue;
        }
        const parentDir = await resolveParentDir(outDir);
        await launchTask({
          title: displayLeafName(col.path),
          verb: "解包字体合集",
          summarizeKind: "generic",
          args: ["font", "unpack", col.path, outDir],
          workingDir: parentDir,
          folder: outDir,
          product: outDir,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  if (fontToolState.entries.length === 0) {
    return (
      <EmptyDropHero
        title="拖入字体互转 WOFF2 或解包 TTC 合集"
        description="支持 TTF / OTF ↔ WOFF2 / WOFF 批量无损互转，以及将 .ttc / .otc 字体合集按字重拆包为独立单字体"
        fileLabel="选择字体…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const singleEntry = fontToolState.entries.length === 1 ? fontToolState.entries[0] : null;

  return (
    <PageContainer size="lg" className="flex flex-col gap-4 pb-10">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <span className="text-[13px] text-[var(--muted-foreground)]">
          已选{" "}
          <span className="font-medium text-[var(--foreground)] tabular-nums">
            {fontToolState.entries.length}
          </span>{" "}
          个字体 ·{" "}
          <span className="font-mono text-[var(--foreground)] tabular-nums">
            {humanSize(totalBytes)}
          </span>
        </span>
        <FilePickActions size="sm" fileLabel="添加字体…" onPickFiles={handleBrowse} />
      </div>

      {singleEntry ? (
        <SingleFileCard
          path={singleEntry.path}
          sizeBytes={singleEntry.size}
          onClear={handleClear}
        />
      ) : (
        <FileListCard entries={fontToolState.entries} onRemove={handleRemove} />
      )}

      <FontInfoStrip info={fontInfo} />

      <div className="space-y-1">
        {collectionCount < fontToolState.entries.length && (
          <>
            <OpenSettingRow label="目标格式" hint="全向无损互转">
              <Select<FontConvertTargetExt>
                ariaLabel="选择目标字体格式"
                value={fontToolState.targetExt}
                options={FONT_CONVERT_TARGET_OPTIONS}
                onChange={(targetExt) =>
                  setFontToolState((prev) => ({ ...prev, targetExt }))
                }
                align="end"
                minMenuWidth={280}
                className="w-[280px]"
              />
            </OpenSettingRow>

            {fontToolState.targetExt === ".woff2" && (
              <OpenSettingRow
                label="Brotli 级别"
                hint={`当前 ${fontToolState.woff2Quality}（越高越小）`}
              >
                <div className="w-[240px]">
                  <Slider
                    min={0}
                    max={11}
                    step={1}
                    value={fontToolState.woff2Quality}
                    onChange={(woff2Quality) =>
                      setFontToolState((prev) => ({ ...prev, woff2Quality }))
                    }
                    ariaLabel="WOFF2 Brotli 压缩级别"
                  />
                </div>
              </OpenSettingRow>
            )}
          </>
        )}

        <OpenSettingRow label="输出位置" hint="默认同目录" alignTop>
          <OutputDirField
            value={fontToolState.outDirOverride}
            onChange={(outDirOverride) =>
              setFontToolState((prev) => ({ ...prev, outDirOverride }))
            }
            onPickDir={handlePickOutDir}
            defaultDir={defaultDir}
          />
        </OpenSettingRow>
      </div>

      <div className="flex items-center gap-2.5 pt-2">
        <Button variant="danger-outline" size="lg" onClick={handleClear}>
          清空
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={submitting}
          onClick={() => void handleRunConvert()}
        >
          {collectionCount === fontToolState.entries.length
            ? fontToolState.entries.length > 1
              ? `解包 ${fontToolState.entries.length} 个字体合集`
              : "解包字体合集"
            : fontToolState.entries.length > 1
              ? `转换 ${fontToolState.entries.length} 个字体为 ${fontToolState.targetExt.slice(1).toUpperCase()}`
              : `转换为 ${fontToolState.targetExt.slice(1).toUpperCase()}`}
        </Button>
      </div>
    </PageContainer>
  );
}

/**
 * 2. 字体子集化页（`zpack font subset`）：
 * 基于 Google Fontations `skera` 纯 Rust 子集化（支持 TTF / OTF CFF / 可变字体）并自动生成 `@font-face` CSS。
 */
export function FontSubsetPage() {
  const { fontToolState, setFontToolState, selectFontSingleFile, pushToast } = useApp();
  const [faceIndex, setFaceIndex] = useState("0");
  const [presets, setPresets] = useState<string[]>(["ascii"]);
  const [customText, setCustomText] = useState("");
  const [textFiles, setTextFiles] = useState<string[]>([]);
  const [unicodeSpec, setUnicodeSpec] = useState("");
  const [targetExt, setTargetExt] = useState<FontConvertTargetExt>(".woff2");
  const [generateCss, setGenerateCss] = useState(true);
  const [family, setFamily] = useState("");
  const [display, setDisplay] = useState<FontDisplayChoice>("swap");
  const [includeLocal, setIncludeLocal] = useState(true);
  const [minifyCss, setMinifyCss] = useState(false);
  const [keepLayout, setKeepLayout] = useState(true);
  const [submitting, setSubmitting] = useState(false);
  const [preview, setPreview] = useState<FontSubsetResultPreview | null>(null);
  const [copiedCss, setCopiedCss] = useState(false);

  const sourcePath = fontToolState.subsetPath;
  const defaultDir = useParentDir(sourcePath);
  const fontInfo = useFontInfo(sourcePath);
  const faces = defaultTo(fontInfo?.faces, []);
  const selectedFaceNum = Number.parseInt(faceIndex, 10) || 0;

  useEffect(() => {
    setPreview(null);
    setFaceIndex("0");
  }, [sourcePath]);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择要子集化的字体或合集文件",
      multiple: false,
      directory: false,
      filters: FONT_DIALOG_FILTERS,
    });
    if (picked[0]) {
      await selectFontSingleFile("subset", [picked[0]]);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", directory: true });
    if (picked[0]) {
      setFontToolState((prev) => ({ ...prev, subsetOutDir: picked[0] }));
    }
  };

  const handlePickTextFiles = async () => {
    const picked = await pickFiles({
      title: "选择用于提取字符的文本、网页或代码文件",
      multiple: true,
      directory: false,
      filters: [
        {
          name: "文本与源码文件",
          extensions: ["txt", "md", "html", "htm", "css", "js", "ts", "tsx", "jsx", "vue", "json"],
        },
      ],
    });
    if (picked.length > 0) {
      setTextFiles((prev) => [...prev, ...picked.filter((item) => !prev.includes(item))]);
    }
  };

  const togglePreset = (presetId: string) => {
    setPresets((prev) =>
      prev.includes(presetId) ? prev.filter((item) => item !== presetId) : [...prev, presetId],
    );
  };

  const handleClear = () => {
    setFontToolState((prev) => ({
      ...prev,
      subsetPath: "",
      subsetSize: null,
      subsetOutDir: "",
    }));
    setPreview(null);
  };

  const handleRun = async () => {
    if (!sourcePath) return;
    if (
      presets.length === 0 &&
      !customText.trim() &&
      textFiles.length === 0 &&
      !unicodeSpec.trim()
    ) {
      pushToast("warning", "请至少选择预设字符集、输入自定义文字、选取文本文件或填写 Unicode 区间");
      return;
    }
    setSubmitting(true);
    try {
      const outPath = await computeSuffixedOutput(
        sourcePath,
        `-subset${targetExt}`,
        fontToolState.subsetOutDir,
      );
      if (!outPath) {
        pushToast("error", "无法推导子集字体输出路径");
        return;
      }
      const args = ["font", "subset", sourcePath, outPath];
      if (faces.length > 0) args.push("--face", String(selectedFaceNum));
      if (customText.trim()) args.push("--text", customText);
      for (const txtPath of textFiles) args.push("--text-file", txtPath);
      if (presets.length > 0) args.push("--preset", presets.join(","));
      if (unicodeSpec.trim()) args.push("--unicode", unicodeSpec.trim());
      if (generateCss) args.push("--css");
      if (family.trim()) args.push("--family", family.trim());
      args.push("--display", display);
      if (!includeLocal) args.push("--no-local");
      if (minifyCss) args.push("--minify-css");
      if (!keepLayout) args.push("--no-layout");
      if (targetExt === ".woff2") {
        args.push("--quality", String(fontToolState.woff2Quality));
      }

      const reply = await runBriefCommand(args);
      if (reply.exit_code !== 0 || !reply.data) {
        pushToast("error", reply.error_info || "字体子集化失败");
        return;
      }
      const parsed = JSON.parse(reply.data) as {
        output: string;
        css_path?: string;
        css?: string;
        kept_char_count: number;
        source_char_count: number;
        source_size_bytes: number;
        size_bytes: number;
        ratio: number;
      };
      const folder = await resolveParentDir(parsed.output);
      setPreview({
        output: parsed.output,
        cssPath: parsed.css_path,
        css: defaultTo(parsed.css, ""),
        keptCharCount: parsed.kept_char_count,
        sourceCharCount: parsed.source_char_count,
        sourceSizeBytes: parsed.source_size_bytes,
        sizeBytes: parsed.size_bytes,
        ratio: parsed.ratio,
        folder: defaultTo(folder, ""),
      });
      const pct = (parsed.ratio * 100).toFixed(parsed.ratio < 0.01 ? 2 : 1);
      pushToast(
        "success",
        `子集化完成：${humanSize(parsed.size_bytes)}（原 ${humanSize(parsed.source_size_bytes)}，缩至 ${pct}% · 保留 ${parsed.kept_char_count} 字）`,
      );
    } catch (error) {
      pushToast("error", String(error));
    } finally {
      setSubmitting(false);
    }
  };

  if (!sourcePath) {
    return (
      <EmptyDropHero
        title="拖入字体按需精简子集并生成 CSS"
        description="原生支持 TTF / OTF / 可变字体 / WOFF / WOFF2，按指定文字、常用汉字或源码文件裁切极小字体并自动输出 @font-face CSS"
        fileLabel="选择字体…"
        onPickFiles={handleBrowse}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4 pb-10">
      <div className="flex items-center justify-between gap-2 pt-1">
        <span className="text-[13px] font-medium text-[var(--foreground)]">当前字体</span>
        <Button variant="outline" size="sm" onClick={() => void handleBrowse()}>
          <FolderOpen className="h-3.5 w-3.5" />
          更换字体…
        </Button>
      </div>

      <SingleFileCard
        path={sourcePath}
        sizeBytes={fontToolState.subsetSize}
        onClear={handleClear}
      />

      <FontInfoStrip info={fontInfo} selectedFaceIndex={selectedFaceNum} />

      {faces.length > 0 && (
        <OpenSettingRow label="合集内字体" hint="直取单字重子集化">
          <Select<string>
            ariaLabel="选择合集内子字体"
            value={faceIndex}
            options={faces.map((face) => ({
              value: String(face.index),
              label: `#${face.index + 1} ${face.family}${face.subfamily ? ` · ${face.subfamily}` : ""}（${face.char_count.toLocaleString()} 字）`,
            }))}
            onChange={setFaceIndex}
            align="end"
            minMenuWidth={320}
            className="w-full sm:w-[320px]"
          />
        </OpenSettingRow>
      )}

      <SurfaceCard className="space-y-3 p-4">
            <div className="text-[13px] font-medium text-[var(--foreground)]">保留字符范围</div>
            <div className="flex flex-wrap gap-1.5">
              {SUBSET_PRESET_CHIPS.map((chip) => {
                const active = presets.includes(chip.id);
                return (
                  <button
                    key={chip.id}
                    type="button"
                    onClick={() => togglePreset(chip.id)}
                    className={cn(
                      "h-7 cursor-pointer rounded-md border px-2.5 text-[12px] transition-colors",
                      active
                        ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_12%,var(--surface))] font-medium text-[var(--primary)]"
                        : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                    )}
                  >
                    {chip.label}
                  </button>
                );
              })}
            </div>

            <textarea
              value={customText}
              onChange={(event) => setCustomText(event.target.value)}
              rows={3}
              placeholder="输入要额外保留的文字（如品牌名、页面标题、按钮文案，自动去重）"
              className="w-full resize-y rounded-lg border border-[var(--border)] bg-[var(--bg)]/60 p-2.5 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
            />

            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-1.5">
                <Button variant="outline" size="sm" onClick={() => void handlePickTextFiles()}>
                  <FileCode2 className="h-3.5 w-3.5" />
                  从文本 / HTML 抽取字符…
                </Button>
                {textFiles.map((filePath) => (
                  <span
                    key={filePath}
                    className="inline-flex items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--bg)] px-2 py-0.5 text-[11.5px] text-[var(--foreground)]"
                  >
                    {displayLeafName(filePath)}
                    <button
                      type="button"
                      aria-label="移除字符文件"
                      onClick={() =>
                        setTextFiles((prev) => prev.filter((item) => item !== filePath))
                      }
                      className="cursor-pointer text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  </span>
                ))}
              </div>
              <input
                type="text"
                value={unicodeSpec}
                onChange={(event) => setUnicodeSpec(event.target.value)}
                placeholder="可选 Unicode 区间，如 U+0020-007E"
                aria-label="自定义 Unicode 区间"
                className="h-8 w-full max-w-[260px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 font-mono text-[12px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
            </div>
          </SurfaceCard>

          <div className="space-y-1">
            <OpenSettingRow label="输出格式">
              <Select<FontConvertTargetExt>
                ariaLabel="选择子集输出格式"
                value={targetExt}
                options={FONT_CONVERT_TARGET_OPTIONS}
                onChange={setTargetExt}
                align="end"
                minMenuWidth={280}
                className="w-[280px]"
              />
            </OpenSettingRow>

            <OpenSettingRow label="自动写出 CSS" hint="同目录生成 .css">
              <Switch
                checked={generateCss}
                onCheckedChange={setGenerateCss}
                label="同时输出配套 @font-face 样式表"
              />
            </OpenSettingRow>

            <OpenSettingRow label="CSS 字体族名" hint="留空自动识别">
              <input
                type="text"
                value={family}
                onChange={(event) => setFamily(event.target.value)}
                placeholder={fontInfo?.family || "自动识别"}
                className={INPUT_CLASS}
              />
            </OpenSettingRow>

            <OpenSettingRow label="font-display">
              <Select<FontDisplayChoice>
                ariaLabel="选择 font-display"
                value={display}
                options={FONT_DISPLAY_OPTIONS}
                onChange={setDisplay}
                align="end"
                minMenuWidth={280}
                className="w-[280px]"
              />
            </OpenSettingRow>

            <OpenSettingRow label="local() 回退">
              <Switch
                checked={includeLocal}
                onCheckedChange={setIncludeLocal}
                label="优先命中本机已安装同名系统字体"
              />
            </OpenSettingRow>

            <OpenSettingRow label="排版特性">
              <Switch
                checked={keepLayout}
                onCheckedChange={setKeepLayout}
                label="保留 OpenType 连字与字距微调 (GSUB/GPOS)"
              />
            </OpenSettingRow>

            <OpenSettingRow label="压缩 CSS">
              <Switch
                checked={minifyCss}
                onCheckedChange={setMinifyCss}
                label="输出单行紧凑样式代码"
              />
            </OpenSettingRow>

            <OpenSettingRow label="输出位置" hint="默认同目录" alignTop>
              <OutputDirField
                value={fontToolState.subsetOutDir}
                onChange={(subsetOutDir) =>
                  setFontToolState((prev) => ({ ...prev, subsetOutDir }))
                }
                onPickDir={handlePickOutDir}
                defaultDir={defaultDir}
              />
            </OpenSettingRow>
          </div>

          {preview && (
            <SurfaceCard className="space-y-2.5 p-3.5">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-[12.5px] font-medium text-[var(--foreground)]">
                  子集产物：{displayLeafName(preview.output)} ·{" "}
                  <span className="font-mono text-[var(--primary)]">
                    {humanSize(preview.sizeBytes)}
                  </span>{" "}
                  <span className="text-[var(--muted-foreground)]">
                    （原 {humanSize(preview.sourceSizeBytes)} · 保留 {preview.keptCharCount} 字）
                  </span>
                </span>
                <div className="flex items-center gap-1.5">
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={async () => {
                      await navigator.clipboard.writeText(preview.css);
                      setCopiedCss(true);
                      pushToast("success", "已复制 @font-face CSS");
                      window.setTimeout(() => setCopiedCss(false), 1800);
                    }}
                  >
                    {copiedCss ? (
                      <Check className="h-3.5 w-3.5 text-emerald-600" />
                    ) : (
                      <Copy className="h-3.5 w-3.5" />
                    )}
                    {copiedCss ? "已复制" : "复制 CSS"}
                  </Button>
                  {preview.folder && (
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => void openFolderInExplorer(preview.folder)}
                    >
                      <FolderOpen className="h-3.5 w-3.5" />
                      打开目录
                    </Button>
                  )}
                </div>
              </div>
              <pre className="max-h-[200px] select-text overflow-y-auto whitespace-pre-wrap rounded-lg border border-[var(--border)] bg-[var(--bg)] p-3 font-mono text-[11.5px] leading-relaxed text-[var(--foreground)]">
                {preview.css}
              </pre>
            </SurfaceCard>
          )}

          <div className="flex items-center gap-2.5 pt-2">
            <Button variant="danger-outline" size="lg" onClick={handleClear}>
              清空
            </Button>
            <Button
              variant="primary"
              size="lg"
              disabled={submitting}
              onClick={() => void handleRun()}
            >
              {submitting ? "子集化中…" : "生成字体子集与 CSS"}
            </Button>
          </div>
    </PageContainer>
  );
}

/**
 * 3. 网页字体分包页（`zpack font split`）：
 * 对齐 `cn-font-split` 的多语言+中文字频分桶、70KB 体积标定、立方根渐进分片与 `result.css` 自动生成，支持直读 `.ttc/.otc` 合集内字重。
 */
export function FontSplitPage() {
  const { fontToolState, setFontToolState, selectFontSingleFile, launchTask, pushToast } = useApp();
  const [faceIndex, setFaceIndex] = useState("0");
  const [strategy, setStrategy] = useState<"kb" | "chars">("kb");
  const [targetKb, setTargetKb] = useState("70");
  const [fixedChars, setFixedChars] = useState("250");
  const [format, setFormat] = useState<"woff2" | "woff" | "ttf" | "otf">("woff2");
  const [naming, setNaming] = useState<SplitNamingChoice>("hash");
  const [family, setFamily] = useState("");
  const [display, setDisplay] = useState<FontDisplayChoice>("swap");
  const [languageAreas, setLanguageAreas] = useState(true);
  const [includeLocal, setIncludeLocal] = useState(true);
  const [minifyCss, setMinifyCss] = useState(false);
  const [keepLayout, setKeepLayout] = useState(true);
  const [submitting, setSubmitting] = useState(false);

  const sourcePath = fontToolState.splitPath;
  const defaultDir = useParentDir(sourcePath);
  const fontInfo = useFontInfo(sourcePath);
  const faces = defaultTo(fontInfo?.faces, []);
  const selectedFaceNum = Number.parseInt(faceIndex, 10) || 0;

  useEffect(() => {
    setFaceIndex("0");
  }, [sourcePath]);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择要做网页按需分包的字体或合集文件",
      multiple: false,
      directory: false,
      filters: FONT_DIALOG_FILTERS,
    });
    if (picked[0]) {
      await selectFontSingleFile("split", [picked[0]]);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", directory: true });
    if (picked[0]) {
      setFontToolState((prev) => ({ ...prev, splitOutDir: picked[0] }));
    }
  };

  const handleClear = () => {
    setFontToolState((prev) => ({
      ...prev,
      splitPath: "",
      splitSize: null,
      splitOutDir: "",
    }));
  };

  const handleRun = async () => {
    if (!sourcePath) return;
    setSubmitting(true);
    try {
      const outDir = await computeDirOutput(
        sourcePath,
        "-webfonts",
        fontToolState.splitOutDir,
      );
      if (!outDir) {
        pushToast("error", "无法推导分包输出目录");
        return;
      }
      const parentDir = await resolveParentDir(outDir);
      const args = [
        "font",
        "split",
        sourcePath,
        outDir,
        "--format",
        format,
        "--naming",
        naming,
        "--display",
        display,
      ];
      if (faces.length > 0) args.push("--face", String(selectedFaceNum));
      if (strategy === "kb") {
        args.push("--chunk-size-kb", targetKb);
      } else {
        args.push("--chunk-size", fixedChars);
      }
      if (family.trim()) args.push("--family", family.trim());
      if (!languageAreas) args.push("--no-language-areas");
      if (!includeLocal) args.push("--no-local");
      if (minifyCss) args.push("--minify-css");
      if (!keepLayout) args.push("--no-layout");
      if (format === "woff2") {
        args.push("--quality", String(Math.min(fontToolState.woff2Quality, 9)));
      }
      await launchTask({
        title: displayLeafName(sourcePath),
        verb: "网页字体分包",
        summarizeKind: "generic",
        summaryHint:
          strategy === "kb"
            ? `目标 ${targetKb}KB · ${format.toUpperCase()}`
            : `每片 ${fixedChars} 字 · ${format.toUpperCase()}`,
        args,
        workingDir: parentDir,
        folder: outDir,
        product: outDir,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (!sourcePath) {
    return (
      <EmptyDropHero
        title="拖入大体积中文字体按需分包"
        description="支持 TTF / OTF / WOFF / WOFF2 及 TTC/OTC 合集直切，按中文字频分桶与 70KB 压缩体积标定生成 WOFF2 切片与 result.css"
        fileLabel="选择字体…"
        onPickFiles={handleBrowse}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4 pb-10">
      <div className="flex items-center justify-between gap-2 pt-1">
        <span className="text-[13px] font-medium text-[var(--foreground)]">当前字体</span>
        <Button variant="outline" size="sm" onClick={() => void handleBrowse()}>
          <FolderOpen className="h-3.5 w-3.5" />
          更换字体…
        </Button>
      </div>

      <SingleFileCard
        path={sourcePath}
        sizeBytes={fontToolState.splitSize}
        onClear={handleClear}
      />

      <FontInfoStrip info={fontInfo} selectedFaceIndex={selectedFaceNum} />

      <div className="space-y-1">
        {faces.length > 0 && (
          <OpenSettingRow label="合集内字体" hint="直取单字重分包">
            <Select<string>
              ariaLabel="选择合集内子字体"
              value={faceIndex}
              options={faces.map((face) => ({
                value: String(face.index),
                label: `#${face.index + 1} ${face.family}${face.subfamily ? ` · ${face.subfamily}` : ""}（${face.char_count.toLocaleString()} 字）`,
              }))}
              onChange={setFaceIndex}
              align="end"
              minMenuWidth={320}
              className="w-full sm:w-[320px]"
            />
          </OpenSettingRow>
        )}

        <OpenSettingRow label="切分方式">
              <SegmentedControl<"kb" | "chars">
                ariaLabel="选择分包切分方式"
                value={strategy}
                onChange={setStrategy}
                options={[
                  { value: "kb", label: "按目标体积 (KB)" },
                  { value: "chars", label: "按固定字符数" },
                ]}
              />
            </OpenSettingRow>

            {strategy === "kb" ? (
              <OpenSettingRow label="目标体积" hint="首屏高频包更轻巧">
                <Select<string>
                  ariaLabel="选择目标单包体积"
                  value={targetKb}
                  options={SPLIT_KB_OPTIONS}
                  onChange={setTargetKb}
                  align="end"
                  minMenuWidth={280}
                  className="w-[280px]"
                />
              </OpenSettingRow>
            ) : (
              <OpenSettingRow label="每片字符数">
                <Select<string>
                  ariaLabel="选择每片字符数"
                  value={fixedChars}
                  options={SPLIT_CHARS_OPTIONS}
                  onChange={setFixedChars}
                  align="end"
                  minMenuWidth={240}
                  className="w-[240px]"
                />
              </OpenSettingRow>
            )}

            <OpenSettingRow label="切片格式">
              <Select<"woff2" | "woff" | "ttf" | "otf">
                ariaLabel="选择分包格式"
                value={format}
                options={[
                  { value: "woff2", label: "WOFF2 (.woff2) · 推荐" },
                  { value: "woff", label: "WOFF (.woff)" },
                  { value: "ttf", label: "TrueType (.ttf)" },
                  { value: "otf", label: "OpenType (.otf)" },
                ]}
                onChange={setFormat}
                align="end"
                minMenuWidth={240}
                className="w-[240px]"
              />
            </OpenSettingRow>

            <OpenSettingRow label="文件命名">
              <Select<SplitNamingChoice>
                ariaLabel="选择切片命名策略"
                value={naming}
                options={SPLIT_NAMING_OPTIONS}
                onChange={setNaming}
                align="end"
                minMenuWidth={290}
                className="w-[290px]"
              />
            </OpenSettingRow>

            <OpenSettingRow label="CSS 字体族名" hint="留空自动识别">
              <input
                type="text"
                value={family}
                onChange={(event) => setFamily(event.target.value)}
                placeholder={fontInfo?.family || "自动识别"}
                className={INPUT_CLASS}
              />
            </OpenSettingRow>

            <OpenSettingRow label="font-display">
              <Select<FontDisplayChoice>
                ariaLabel="选择分包 font-display"
                value={display}
                options={FONT_DISPLAY_OPTIONS}
                onChange={setDisplay}
                align="end"
                minMenuWidth={280}
                className="w-[280px]"
              />
            </OpenSettingRow>

            <OpenSettingRow label="字频分桶">
              <Switch
                checked={languageAreas}
                onCheckedChange={setLanguageAreas}
                label="常用汉字与拉丁标点优先归入首屏小包"
              />
            </OpenSettingRow>

            <OpenSettingRow label="local() 回退">
              <Switch
                checked={includeLocal}
                onCheckedChange={setIncludeLocal}
                label="result.css 包含 local() 本地字体源"
              />
            </OpenSettingRow>

            <OpenSettingRow label="排版特性">
              <Switch
                checked={keepLayout}
                onCheckedChange={setKeepLayout}
                label="保留 OpenType 连字与字距微调 (GSUB/GPOS)"
              />
            </OpenSettingRow>

            <OpenSettingRow label="压缩 CSS">
              <Switch
                checked={minifyCss}
                onCheckedChange={setMinifyCss}
                label="单行压缩输出 result.css"
              />
            </OpenSettingRow>

            <OpenSettingRow label="输出位置" hint="默认同目录" alignTop>
              <OutputDirField
                value={fontToolState.splitOutDir}
                onChange={(splitOutDir) =>
                  setFontToolState((prev) => ({ ...prev, splitOutDir }))
                }
                onPickDir={handlePickOutDir}
                defaultDir={defaultDir}
              />
            </OpenSettingRow>
          </div>

          <div className="flex items-center gap-2.5 pt-2">
            <Button variant="danger-outline" size="lg" onClick={handleClear}>
              清空
            </Button>
            <Button
              variant="primary"
              size="lg"
              disabled={submitting}
              onClick={() => void handleRun()}
            >
              开始网页按需分包
            </Button>
          </div>
    </PageContainer>
  );
}
