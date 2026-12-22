import { FolderOpen } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/Button";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { OpenSettingRow, OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp, type ImageStudioEntry } from "@/context/AppContext";
import {
  computeBatchSuffixedOutputs,
  computeNamedOutput,
  createTransientPngBeside,
  pickFiles,
  resolveParentDir,
} from "@/lib/bridge";
import { displayLeafName } from "@/lib/format";
import {
  extractFileExtension,
  IMAGE_DIALOG_FILTERS,
  WATERMARK_POSITION_OPTIONS,
  type WatermarkPosition,
} from "@/lib/mediaSpec";
import { renderTextWatermarkPng } from "@/lib/watermarkCanvas";

interface ImagePanelBaseProps {
  entries: ImageStudioEntry[];
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

const INPUT_CLASS =
  "h-8.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

function safeImageExt(path: string): string {
  const ext = extractFileExtension(path).toLowerCase();
  if ([".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tiff", ".gif"].includes(ext)) {
    return ext;
  }
  return ".png";
}

/** 图片缩放（像素 + 物理尺寸/PPI）与旋转镜像内部实现 */
function ImageGeometryPanel({
  mode: subAction,
  entries,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: ImagePanelBaseProps & { mode: "resize" | "transform" }) {
  const { launchTask, pushToast } = useApp();
  const [widthVal, setWidthVal] = useState("1920");
  const [heightVal, setHeightVal] = useState("1080");
  const [unit, setUnit] = useState<"px" | "mm" | "cm" | "in">("px");
  const [ppi, setPpi] = useState("300");
  const [fitMode, setFitMode] = useState<"fit" | "exact">("fit");
  const [transformOp, setTransformOp] = useState<
    "rotate-right" | "rotate-left" | "rotate-180" | "mirror" | "flip"
  >("rotate-right");
  const [submitting, setSubmitting] = useState(false);

  const handleRun = async () => {
    if (entries.length === 0) return;
    setSubmitting(true);
    try {
      const sources = entries.map((e) => e.path);
      const suffixes = sources.map(
        (p) => `-${subAction === "resize" ? "resized" : transformOp}${safeImageExt(p)}`,
      );
      const outputs = await computeBatchSuffixedOutputs(sources, suffixes, outDirOverride);
      if (outputs.length !== sources.length) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      for (let idx = 0; idx < sources.length; idx += 1) {
        const src = sources[idx];
        const out = outputs[idx];
        if (!out) continue;
        const folder = await resolveParentDir(out);
        if (subAction === "resize") {
          const sizeSpec =
            unit === "px"
              ? `${widthVal.trim()}x${heightVal.trim()}`
              : `${widthVal.trim()}x${heightVal.trim()}${unit}`;
          const args = ["image", "resize", src, out, "--size", sizeSpec];
          if (unit !== "px") {
            args.push("--ppi", ppi.trim() || "300");
          }
          if (fitMode === "exact") {
            args.push("--exact");
          }
          await launchTask({
            title: displayLeafName(src),
            verb: "调整尺寸",
            summarizeKind: "image-studio",
            summaryHint: sizeSpec,
            args,
            workingDir: folder,
            folder,
            product: out,
          });
        } else {
          await launchTask({
            title: displayLeafName(src),
            verb: "旋转翻转",
            summarizeKind: "image-studio",
            args: ["image", transformOp, src, out],
            workingDir: folder,
            folder,
            product: out,
          });
        }
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="space-y-1">
      {subAction === "resize" ? (
        <>
          <OpenSettingRow label="目标尺寸" hint="支持像素或印刷物理单位">
            <div className="flex flex-wrap items-center gap-2">
              <input value={widthVal} onChange={(e) => setWidthVal(e.target.value)} placeholder="宽" className={`${INPUT_CLASS} w-[92px]`} />
              <span className="text-[12px] text-[var(--muted-foreground)]">×</span>
              <input value={heightVal} onChange={(e) => setHeightVal(e.target.value)} placeholder="高" className={`${INPUT_CLASS} w-[92px]`} />
              <SegmentedControl<"px" | "mm" | "cm" | "in">
                ariaLabel="尺寸单位"
                value={unit}
                options={[
                  { value: "px", label: "px" },
                  { value: "mm", label: "mm" },
                  { value: "cm", label: "cm" },
                  { value: "in", label: "in" },
                ]}
                onChange={setUnit}
              />
              {unit !== "px" && (
                <input value={ppi} onChange={(e) => setPpi(e.target.value)} placeholder="PPI" className={`${INPUT_CLASS} w-[76px]`} />
              )}
            </div>
          </OpenSettingRow>
          <OpenSettingRow label="适配策略" hint="默认保持原长宽比不拉伸">
            <SegmentedControl<"fit" | "exact">
              ariaLabel="缩放模式"
              value={fitMode}
              options={[
                { value: "fit", label: "等比缩放" },
                { value: "exact", label: "强制精确尺寸" },
              ]}
              onChange={setFitMode}
            />
          </OpenSettingRow>
        </>
      ) : (
        <OpenSettingRow label="方向变换" hint="无损像素旋转或镜像">
          <SegmentedControl<typeof transformOp>
            ariaLabel="图片旋转翻转"
            value={transformOp}
            options={[
              { value: "rotate-right", label: "右转 90°" },
              { value: "rotate-left", label: "左转 90°" },
              { value: "rotate-180", label: "倒置 180°" },
              { value: "mirror", label: "左右镜像" },
              { value: "flip", label: "上下翻转" },
            ]}
            onChange={setTransformOp}
          />
        </OpenSettingRow>
      )}

      <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
        <OutputDirField
          value={outDirOverride}
          onChange={onChangeOutDir}
          onPickDir={onPickOutDir}
          defaultDir={defaultParentDir}
        />
      </OpenSettingRow>

      <div className="pt-4">
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || (subAction === "resize" && (!widthVal.trim() || !heightVal.trim()))}
          onClick={() => void handleRun()}
        >
          {subAction === "resize" ? `缩放 ${entries.length} 张图片` : `旋转翻转 ${entries.length} 张图片`}
        </Button>
      </div>
    </div>
  );
}

export function ImageResizePanel(props: ImagePanelBaseProps) {
  return <ImageGeometryPanel {...props} mode="resize" />;
}

export function ImageRotatePanel(props: ImagePanelBaseProps) {
  return <ImageGeometryPanel {...props} mode="transform" />;
}

/** 图片裁切 / 水印 / 滤镜调色内部实现 */
function ImagePixelEditPanel({
  mode: subAction,
  entries,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: ImagePanelBaseProps & { mode: "watermark" | "filter" | "crop" }) {
  const { launchTask, pushToast } = useApp();

  const [cropX, setCropX] = useState("0");
  const [cropY, setCropY] = useState("0");
  const [cropW, setCropW] = useState("800");
  const [cropH, setCropH] = useState("600");

  const [wmType, setWmType] = useState<"text" | "image">("text");
  const [wmText, setWmText] = useState("仅供审核使用");
  const [wmImage, setWmImage] = useState("");
  const [wmPos, setWmPos] = useState<WatermarkPosition>("bottom-right");
  const [wmOpacity, setWmOpacity] = useState(55);
  const [wmScale, setWmScale] = useState(22);
  const [wmAngle, setWmAngle] = useState(-20);

  const [grayscale, setGrayscale] = useState(false);
  const [invert, setInvert] = useState(false);
  const [sepia, setSepia] = useState(false);
  const [brightness, setBrightness] = useState(0);
  const [contrast, setContrast] = useState(0);
  const [saturation, setSaturation] = useState(0);
  const [hue, setHue] = useState(0);
  const [blur, setBlur] = useState(0);
  const [sharpen, setSharpen] = useState(0);
  const [submitting, setSubmitting] = useState(false);

  const handleRun = async () => {
    if (entries.length === 0) return;
    setSubmitting(true);
    try {
      const sources = entries.map((e) => e.path);
      const suffixes = sources.map((p) => `-${subAction}${safeImageExt(p)}`);
      const outputs = await computeBatchSuffixedOutputs(sources, suffixes, outDirOverride);
      if (outputs.length !== sources.length) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      let renderedPngBytes: Uint8Array | null = null;
      if (subAction === "watermark" && wmType === "text") {
        renderedPngBytes = await renderTextWatermarkPng({
          text: wmText,
          fontSizePx: 46,
          angleDeg: wmPos === "tile" ? wmAngle : 0,
        });
      }

      for (let idx = 0; idx < sources.length; idx += 1) {
        const src = sources[idx];
        const out = outputs[idx];
        if (!out) continue;
        const folder = await resolveParentDir(out);

        if (subAction === "crop") {
          await launchTask({
            title: displayLeafName(src),
            verb: "图片裁切",
            summarizeKind: "image-studio",
            args: [
              "image",
              "crop",
              src,
              out,
              "--x",
              cropX.trim() || "0",
              "--y",
              cropY.trim() || "0",
              "--width",
              cropW.trim(),
              "--height",
              cropH.trim(),
            ],
            workingDir: folder,
            folder,
            product: out,
          });
        } else if (subAction === "watermark") {
          const cleanupFiles: string[] = [];
          let overlayPath = wmImage;
          if (wmType === "text" && renderedPngBytes) {
            overlayPath = await createTransientPngBeside(out, renderedPngBytes);
            cleanupFiles.push(overlayPath);
          }
          await launchTask({
            title: displayLeafName(src),
            verb: "添加水印",
            summarizeKind: "image-studio",
            args: [
              "image",
              "watermark",
              src,
              out,
              "--image",
              overlayPath,
              "--position",
              wmPos,
              "--opacity",
              String(wmOpacity),
              "--scale",
              String(wmScale),
            ],
            workingDir: folder,
            folder,
            product: out,
            cleanupFiles,
          });
        } else {
          const args = ["image", "filter", src, out];
          if (grayscale) args.push("--grayscale");
          if (invert) args.push("--invert");
          if (sepia) args.push("--sepia");
          if (brightness !== 0) args.push("--brightness", String(brightness));
          if (contrast !== 0) args.push("--contrast", String(contrast));
          if (saturation !== 0) args.push("--saturation", String(saturation));
          if (hue !== 0) args.push("--hue", String(hue));
          if (blur > 0) args.push("--blur", String(blur));
          if (sharpen > 0) args.push("--sharpen", String(sharpen));
          if (args.length <= 4) {
            pushToast("warning", "请至少选择或调整一项滤镜参数");
            return;
          }
          await launchTask({
            title: displayLeafName(src),
            verb: "图片滤镜",
            summarizeKind: "image-studio",
            args,
            workingDir: folder,
            folder,
            product: out,
          });
        }
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="space-y-1">
      {subAction === "watermark" && (
        <>
          <OpenSettingRow label="水印类型" hint="文字原生支持中文抗锯齿">
            <SegmentedControl<"text" | "image">
              ariaLabel="水印来源"
              value={wmType}
              options={[
                { value: "text", label: "文字水印" },
                { value: "image", label: "图片 / Logo" },
              ]}
              onChange={setWmType}
            />
          </OpenSettingRow>
          {wmType === "text" ? (
            <OpenSettingRow label="水印文字" hint="支持中文与平铺斜角">
              <input
                type="text"
                value={wmText}
                onChange={(e) => setWmText(e.target.value)}
                placeholder="输入水印文字"
                className={`${INPUT_CLASS} w-full max-w-[280px] font-sans`}
              />
            </OpenSettingRow>
          ) : (
            <OpenSettingRow label="水印图片" hint="推荐透明 PNG">
              <div className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 font-mono text-[12px]">
                  {wmImage ? displayLeafName(wmImage) : "未选择水印图片"}
                </span>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={async () => {
                    const picked = await pickFiles({ title: "选择水印图片", filters: IMAGE_DIALOG_FILTERS });
                    if (picked[0]) setWmImage(picked[0]);
                  }}
                >
                  <FolderOpen className="h-3.5 w-3.5" />
                  选择…
                </Button>
              </div>
            </OpenSettingRow>
          )}
          <OpenSettingRow label="位置与参数" hint={`透明度 ${wmOpacity}% · 比例 ${wmScale}%`}>
            <div className="flex flex-wrap items-center gap-3">
              <Select<WatermarkPosition>
                ariaLabel="水印位置"
                value={wmPos}
                options={WATERMARK_POSITION_OPTIONS}
                className="w-[128px]"
                onChange={setWmPos}
              />
              <Slider value={wmOpacity} min={10} max={100} step={5} ariaLabel="透明度" className="w-[120px]" onChange={setWmOpacity} />
              <Slider value={wmScale} min={5} max={60} step={1} ariaLabel="水印尺寸占比" className="w-[110px]" onChange={setWmScale} />
            </div>
          </OpenSettingRow>
          {wmType === "text" && wmPos === "tile" && (
            <OpenSettingRow label="斜铺角度" hint={`${wmAngle}°`}>
              <Slider value={wmAngle} min={-45} max={45} step={5} ariaLabel="倾斜角度" className="max-w-[220px]" onChange={setWmAngle} />
            </OpenSettingRow>
          )}
        </>
      )}

      {subAction === "filter" && (
        <>
          <OpenSettingRow label="一键风格" hint="可多选叠加">
            <div className="flex flex-wrap gap-1.5">
              {[
                { label: "黑白灰度", active: grayscale, toggle: () => setGrayscale((v) => !v) },
                { label: "怀旧棕褐", active: sepia, toggle: () => setSepia((v) => !v) },
                { label: "反色底片", active: invert, toggle: () => setInvert((v) => !v) },
              ].map((item) => (
                <button
                  key={item.label}
                  type="button"
                  onClick={item.toggle}
                  className={
                    item.active
                      ? "h-7 cursor-pointer rounded-md border border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_12%,var(--surface))] px-2.5 text-[12px] font-medium text-[var(--primary)]"
                      : "h-7 cursor-pointer rounded-md border border-[var(--border)] bg-[var(--surface)] px-2.5 text-[12px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
                  }
                >
                  {item.label}
                </button>
              ))}
            </div>
          </OpenSettingRow>
          <OpenSettingRow
            label="色彩与锐度"
            hint={`亮 ${brightness} · 对比 ${contrast} · 饱和 ${saturation} · 色相 ${hue}° · 模糊 ${blur} · 锐化 ${sharpen}`}
            alignTop
          >
            <div className="space-y-2 max-w-[300px]">
              <Slider value={brightness} min={-100} max={100} step={5} ariaLabel="亮度" onChange={setBrightness} />
              <Slider value={contrast} min={-100} max={100} step={5} ariaLabel="对比度" onChange={setContrast} />
              <Slider value={saturation} min={-100} max={100} step={5} ariaLabel="饱和度" onChange={setSaturation} />
              <Slider value={hue} min={-180} max={180} step={5} ariaLabel="色相旋转" onChange={setHue} />
              <Slider value={blur} min={0} max={20} step={1} ariaLabel="高斯模糊" onChange={setBlur} />
              <Slider value={sharpen} min={0} max={10} step={1} ariaLabel="锐化" onChange={setSharpen} />
            </div>
          </OpenSettingRow>
        </>
      )}

      {subAction === "crop" && (
        <OpenSettingRow label="裁切框" hint="X / Y / 宽 / 高（px）">
          <div className="flex flex-wrap items-center gap-2">
            <input value={cropX} onChange={(e) => setCropX(e.target.value)} placeholder="X" className={`${INPUT_CLASS} w-[76px]`} />
            <input value={cropY} onChange={(e) => setCropY(e.target.value)} placeholder="Y" className={`${INPUT_CLASS} w-[76px]`} />
            <input value={cropW} onChange={(e) => setCropW(e.target.value)} placeholder="宽" className={`${INPUT_CLASS} w-[84px]`} />
            <input value={cropH} onChange={(e) => setCropH(e.target.value)} placeholder="高" className={`${INPUT_CLASS} w-[84px]`} />
          </div>
        </OpenSettingRow>
      )}

      <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
        <OutputDirField
          value={outDirOverride}
          onChange={onChangeOutDir}
          onPickDir={onPickOutDir}
          defaultDir={defaultParentDir}
        />
      </OpenSettingRow>

      <div className="pt-4">
        <Button
          variant="primary"
          size="lg"
          disabled={
            submitting ||
            (subAction === "watermark" && ((wmType === "text" && !wmText.trim()) || (wmType === "image" && !wmImage)))
          }
          onClick={() => void handleRun()}
        >
          {subAction === "crop"
            ? `裁切 ${entries.length} 张图片`
            : subAction === "watermark"
              ? `为 ${entries.length} 张图片加水印`
              : `调色处理 ${entries.length} 张图片`}
        </Button>
      </div>
    </div>
  );
}

export function ImageCropPanel(props: ImagePanelBaseProps) {
  return <ImagePixelEditPanel {...props} mode="crop" />;
}

export function ImageWatermarkPanel(props: ImagePanelBaseProps) {
  return <ImagePixelEditPanel {...props} mode="watermark" />;
}

export function ImageFilterPanel(props: ImagePanelBaseProps) {
  return <ImagePixelEditPanel {...props} mode="filter" />;
}

/** 长图拼接面板（纵向 / 横向、间距与输出格式） */
export function ImageMergePanel({
  entries,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: ImagePanelBaseProps) {
  const { launchTask, pushToast } = useApp();
  const [direction, setDirection] = useState<"vertical" | "horizontal">("vertical");
  const [gapPx, setGapPx] = useState("0");
  const [outputExt, setOutputExt] = useState<".png" | ".jpg" | ".webp">(".png");
  const [quality, setQuality] = useState(90);
  const [submitting, setSubmitting] = useState(false);

  const handleRun = async () => {
    if (entries.length < 2) {
      pushToast("warning", "长图拼接至少需要 2 张图片");
      return;
    }
    setSubmitting(true);
    try {
      const firstPath = entries[0].path;
      const outputPath = await computeNamedOutput(
        firstPath,
        `拼图长图${outputExt}`,
        outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const folder = await resolveParentDir(outputPath);
      const args = [
        "image",
        "merge",
        ...entries.map((entry) => entry.path),
        outputPath,
        "--direction",
        direction,
        "--gap",
        gapPx.trim() || "0",
      ];
      if (outputExt !== ".png") {
        args.push("--quality", String(quality));
      }
      await launchTask({
        title: `拼接 ${entries.length} 张图片`,
        verb: "长图拼接",
        summarizeKind: "image-studio",
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="space-y-1">
      <OpenSettingRow label="拼接方向" hint="至少需要 2 张图片，按列表顺序拼接">
        <SegmentedControl<"vertical" | "horizontal">
          ariaLabel="拼接方向"
          value={direction}
          options={[
            { value: "vertical", label: "纵向长图" },
            { value: "horizontal", label: "横向拼接" },
          ]}
          onChange={setDirection}
        />
      </OpenSettingRow>

      <OpenSettingRow label="图片间距" hint="单位像素（0 为无缝衔接）">
        <input
          value={gapPx}
          onChange={(event) => setGapPx(event.target.value)}
          className={`${INPUT_CLASS} w-[96px]`}
        />
      </OpenSettingRow>

      <OpenSettingRow label="输出格式" hint="PNG 无损，JPG / WebP 体积更小">
        <SegmentedControl<".png" | ".jpg" | ".webp">
          ariaLabel="长图输出格式"
          value={outputExt}
          options={[
            { value: ".png", label: "PNG" },
            { value: ".jpg", label: "JPG" },
            { value: ".webp", label: "WebP" },
          ]}
          onChange={setOutputExt}
        />
      </OpenSettingRow>

      {outputExt !== ".png" && (
        <OpenSettingRow label="导出画质" hint="1–100，默认 90 兼顾清晰度与体积">
          <div className="flex w-[220px] items-center gap-3">
            <Slider
              ariaLabel="长图导出画质"
              min={1}
              max={100}
              step={1}
              value={quality}
              onChange={setQuality}
            />
            <span className="w-8 text-right font-mono text-[12px] text-[var(--foreground)] tabular-nums">
              {quality}
            </span>
          </div>
        </OpenSettingRow>
      )}

      <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
        <OutputDirField
          value={outDirOverride}
          onChange={onChangeOutDir}
          onPickDir={onPickOutDir}
          defaultDir={defaultParentDir}
        />
      </OpenSettingRow>

      <div className="pt-4">
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || entries.length < 2}
          onClick={() => void handleRun()}
        >
          {entries.length < 2 ? "至少需要 2 张图片" : `拼接 ${entries.length} 张长图`}
        </Button>
      </div>
    </div>
  );
}

/** 实况照片动态视频提取面板（支持单张与批量 HEIC 配对视频提取） */
export function ImageLivePhotoPanel({
  entries,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: ImagePanelBaseProps) {
  const { launchTask } = useApp();
  const [submitting, setSubmitting] = useState(false);

  const inspectingCount = entries.filter((entry) => entry.inspecting).length;
  const matchedEntries = entries.filter((entry) => entry.isLivePhoto);
  const singleEntry = entries.length === 1 ? entries[0] : null;

  const handleRun = async () => {
    if (entries.length === 0) return;
    setSubmitting(true);
    try {
      const trimmedOutDir = outDirOverride.trim();
      for (const entry of entries) {
        const args = ["image", "livephoto", entry.path];
        if (trimmedOutDir) {
          args.push("--output-dir", trimmedOutDir);
        }
        const folder = trimmedOutDir || (await resolveParentDir(entry.path)) || defaultParentDir;
        await launchTask({
          title: displayLeafName(entry.path),
          verb: "提取实况视频",
          summarizeKind: "image-studio",
          args,
          workingDir: folder,
          folder,
          product: folder,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="space-y-1">
      <div className="rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/50 px-3.5 py-2.5 text-[12.5px] leading-relaxed text-[var(--muted-foreground)]">
        {inspectingCount > 0 ? (
          <span>正在检测实况照片配对视频…</span>
        ) : singleEntry ? (
          singleEntry.isLivePhoto && singleEntry.liveVideoPath ? (
            <span className="text-[var(--foreground)]">
              已识别配对动态视频：
              <span className="font-mono">{displayLeafName(singleEntry.liveVideoPath)}</span>
              ，提取后保存为 <span className="font-mono">video_</span> 前缀副本。
            </span>
          ) : (
            <span>
              当前文件同目录未发现同名 <span className="font-mono">.MOV / .mp4</span>{" "}
              配对视频，请确认原片与动态视频位于同一文件夹。
            </span>
          )
        ) : (
          <span>
            已识别{" "}
            <span className="font-medium text-[var(--foreground)] tabular-nums">
              {matchedEntries.length} / {entries.length}
            </span>{" "}
            张包含同目录配对动态视频（<span className="font-mono">.MOV / .mp4</span>），提取后保存为{" "}
            <span className="font-mono">video_</span> 前缀副本。
          </span>
        )}
      </div>

      <OpenSettingRow label="输出位置" hint="留空保存在原实况照片同目录" alignTop>
        <OutputDirField
          value={outDirOverride}
          onChange={onChangeOutDir}
          onPickDir={onPickOutDir}
          defaultDir={defaultParentDir}
        />
      </OpenSettingRow>

      <div className="pt-4">
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || entries.length === 0}
          onClick={() => void handleRun()}
        >
          {entries.length === 1
            ? "提取动态视频"
            : `批量提取 ${entries.length} 张实况视频`}
        </Button>
      </div>
    </div>
  );
}
