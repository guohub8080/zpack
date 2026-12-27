import { Check, Eraser, Loader2, Pencil, RotateCcw, Save } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { OutputDirField } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import {
  computeSuffixedOutput,
  probeMediaMetadataTags,
  resolveParentDir,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import {
  extractFileExtension,
  isVideoFileExtension,
  type MediaInfoReport,
} from "@/lib/mediaSpec";
import { isUndefined } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface MediaMetadataStudioProps {
  mediaKind: "video" | "audio";
  sourcePath: string;
  info: MediaInfoReport | null;
  bakeMetadata?: boolean;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

type EditableMetaKey =
  | "title"
  | "artist"
  | "album"
  | "year"
  | "genre"
  | "track"
  | "encoder"
  | "comment";

interface EditableFieldSpec {
  key: EditableMetaKey;
  flag: string;
  label: string;
  aliases: string[];
  audioOnly?: boolean;
}

// 编辑其他标签时顺带透传原有 `--encoder`，避免 FFmpeg 默认把原值或空白覆盖成 Lavf 版本号
const ENCODER_PRESERVE_EXTS = new Set([
  ".mp3",
  ".m4a",
  ".mp4",
  ".m4v",
  ".m4r",
  ".3gp",
  ".3g2",
  ".wav",
  ".avi",
  ".flac",
]);

const EDITABLE_FIELD_SPECS: EditableFieldSpec[] = [
  {
    key: "title",
    flag: "--title",
    label: "标题",
    aliases: ["title"],
  },
  {
    key: "artist",
    flag: "--artist",
    label: "作者 / 艺术家",
    aliases: ["artist", "album_artist", "author", "performer"],
  },
  {
    key: "album",
    flag: "--album",
    label: "专辑 / 系列",
    aliases: ["album", "show"],
  },
  {
    key: "year",
    flag: "--year",
    label: "年份 / 日期",
    aliases: ["date", "year", "tyer", "tdrc"],
  },
  {
    key: "genre",
    flag: "--genre",
    label: "流派 / 分类",
    aliases: ["genre"],
  },
  {
    key: "track",
    flag: "--track",
    label: "音轨序号",
    aliases: ["track", "tracknumber"],
    audioOnly: true,
  },
  {
    key: "encoder",
    flag: "--encoder",
    label: "编码工具",
    aliases: ["encoder", "encoded_by", "encoding_tool", "tsse", "isft"],
  },
  {
    key: "comment",
    flag: "--comment",
    label: "备注说明",
    aliases: ["comment", "description", "synopsis"],
  },
];

/** 无需作为用户元数据展示的 MP4 容器头固定常量键 */
const IGNORED_CONTAINER_BRAND_KEYS = new Set([
  "major_brand",
  "minor_version",
  "compatible_brands",
]);

/** 常见容器只读/设备隐私标签中文映射 */
function translateExtraTagKey(rawKey: string): string {
  const lower = rawKey.toLowerCase();
  if (lower === "encoder" || lower === "encoded_by" || lower === "tsse") {
    return "编码工具";
  }
  if (lower === "creation_time" || lower === "com.apple.quicktime.creationdate") {
    return "创建 / 录制时间";
  }
  if (
    lower === "location" ||
    lower === "location-eng" ||
    lower === "com.apple.quicktime.location.iso6709"
  ) {
    return "拍摄地理位置";
  }
  if (lower === "make" || lower === "com.apple.quicktime.make") {
    return "拍摄设备厂商";
  }
  if (lower === "model" || lower === "com.apple.quicktime.model") {
    return "拍摄设备型号";
  }
  if (lower === "software" || lower === "com.apple.quicktime.software") {
    return "录制系统 / 软件";
  }
  if (lower === "copyright") {
    return "版权声明";
  }
  if (lower === "composer") {
    return "作曲";
  }
  if (lower === "publisher") {
    return "发行方";
  }
  if (lower === "language") {
    return "语言标记";
  }
  return rawKey;
}

/** 规范化 ISO 录制时间便于阅读，其余原样呈现 */
function formatTagDisplayValue(rawKey: string, rawVal: string): string {
  const lower = rawKey.toLowerCase();
  if (
    (lower === "creation_time" || lower === "com.apple.quicktime.creationdate") &&
    /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}/.test(rawVal)
  ) {
    const parsed = new Date(rawVal);
    if (!Number.isNaN(parsed.getTime())) {
      const pad = (n: number) => String(n).padStart(2, "0");
      return `${parsed.getFullYear()}-${pad(parsed.getMonth() + 1)}-${pad(parsed.getDate())} ${pad(parsed.getHours())}:${pad(parsed.getMinutes())}:${pad(parsed.getSeconds())}`;
    }
  }
  return rawVal;
}

function emptyEditableMap(): Record<EditableMetaKey, string> {
  return {
    title: "",
    artist: "",
    album: "",
    year: "",
    genre: "",
    track: "",
    encoder: "",
    comment: "",
  };
}

function fallbackOutputExt(sourcePath: string, mediaKind: "video" | "audio"): string {
  const ext = extractFileExtension(sourcePath).toLowerCase();
  if (ext) {
    return ext;
  }
  return mediaKind === "video" ? ".mp4" : ".mp3";
}

/**
 * 结构化描述列表（Description List Card）媒体元数据查看与无损编辑工作台：
 * - 自动读取文件现有容器元数据（标题/作者/专辑/年份/流派/备注以及编码器、录制时间、拍摄设备与定位等隐私属性）；
 * - 以键值描述卡片呈现每个条目，点击任意可编辑行即可在单元格内原位修改，彻底告别空白输入框网格；
 * - 切换「清除全部元数据」时直观标出文件中将被一并抹除的所有标签与隐私字段。
 */
export function MediaMetadataStudio({
  mediaKind,
  sourcePath,
  info,
  bakeMetadata = false,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: MediaMetadataStudioProps) {
  const { launchTask, launchTaskPipeline, pushToast } = useApp();

  const [mode, setMode] = useState<"edit" | "strip">("edit");
  const [probingTags, setProbingTags] = useState(false);
  const [rawTags, setRawTags] = useState<Record<string, string>>({});
  const [initialValues, setInitialValues] = useState<Record<EditableMetaKey, string>>(
    emptyEditableMap,
  );
  const [draftValues, setDraftValues] = useState<Record<EditableMetaKey, string>>(
    emptyEditableMap,
  );
  const [activeKey, setActiveKey] = useState<EditableMetaKey | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const activeInputRef = useRef<HTMLInputElement | null>(null);

  const visibleSpecs = useMemo(
    () =>
      EDITABLE_FIELD_SPECS.filter(
        (spec) => !spec.audioOnly || mediaKind === "audio",
      ),
    [mediaKind],
  );

  // 切换源文件时自动探测真实容器元数据并填充描述卡片
  useEffect(() => {
    setActiveKey(null);
    if (!sourcePath) {
      setRawTags({});
      setInitialValues(emptyEditableMap());
      setDraftValues(emptyEditableMap());
      return;
    }

    let cancelled = false;
    setProbingTags(true);
    void probeMediaMetadataTags(sourcePath)
      .then((tags) => {
        if (cancelled) {
          return;
        }
        setRawTags(tags);
        const lowerLookup = new Map<string, string>();
        for (const [k, v] of Object.entries(tags)) {
          lowerLookup.set(k.toLowerCase(), v);
        }

        const nextInit = emptyEditableMap();
        for (const spec of EDITABLE_FIELD_SPECS) {
          if (spec.key === "encoder") {
            const rawEncoder = defaultTo(lowerLookup.get("encoder")?.trim(), "");
            const rawEncodedBy =
              lowerLookup.get("encoded_by")?.trim() ||
              lowerLookup.get("encoding_tool")?.trim() ||
              lowerLookup.get("tsse")?.trim() ||
              lowerLookup.get("isft")?.trim() ||
              "";
            // OGG/Opus 码流头会带 Lavc* 供应商字符串，若存在用户写入的 encoded_by 则优先展示后者
            if (rawEncodedBy && (!rawEncoder || /^Lav[cf]/i.test(rawEncoder))) {
              nextInit.encoder = rawEncodedBy;
            } else if (rawEncoder) {
              nextInit.encoder = rawEncoder;
            } else if (rawEncodedBy) {
              nextInit.encoder = rawEncodedBy;
            }
            continue;
          }
          for (const alias of spec.aliases) {
            const matched = lowerLookup.get(alias.toLowerCase());
            if (!isUndefined(matched) && matched.trim().length > 0) {
              nextInit[spec.key] = matched.trim();
              break;
            }
          }
        }
        setInitialValues(nextInit);
        setDraftValues(nextInit);
      })
      .finally(() => {
        if (!cancelled) {
          setProbingTags(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [sourcePath]);

  useEffect(() => {
    if (activeKey && activeInputRef.current) {
      activeInputRef.current.focus();
    }
  }, [activeKey]);

  // 提取除标准可编辑字段与 MP4 品牌常量外的附加容器/隐私属性
  const extraDetectedTags = useMemo(() => {
    const claimedAliases = new Set<string>();
    for (const spec of visibleSpecs) {
      for (const alias of spec.aliases) {
        claimedAliases.add(alias.toLowerCase());
      }
    }
    const items: { rawKey: string; label: string; value: string }[] = [];
    for (const [k, v] of Object.entries(rawTags)) {
      const lower = k.toLowerCase();
      if (
        !v.trim() ||
        claimedAliases.has(lower) ||
        IGNORED_CONTAINER_BRAND_KEYS.has(lower)
      ) {
        continue;
      }
      items.push({
        rawKey: k,
        label: translateExtraTagKey(k),
        value: formatTagDisplayValue(k, v.trim()),
      });
    }
    return items;
  }, [rawTags, visibleSpecs]);

  // 计算用户实际改动了哪些可编辑字段
  const modifiedSpecs = useMemo(
    () =>
      visibleSpecs.filter(
        (spec) => draftValues[spec.key].trim() !== initialValues[spec.key].trim(),
      ),
    [draftValues, initialValues, visibleSpecs],
  );

  const existingTagCount = useMemo(() => {
    let count = extraDetectedTags.length;
    for (const spec of visibleSpecs) {
      if (initialValues[spec.key].trim()) {
        count += 1;
      }
    }
    return count;
  }, [extraDetectedTags.length, initialValues, visibleSpecs]);

  const handleResetEdits = () => {
    setActiveKey(null);
    setDraftValues({ ...initialValues });
  };

  const handleRun = async () => {
    if (mode === "edit" && modifiedSpecs.length === 0) {
      pushToast("warning", "点击卡片中的任意条目修改后再保存，或切换为「清除全部元数据」");
      return;
    }

    setSubmitting(true);
    try {
      const ext = fallbackOutputExt(sourcePath, mediaKind);
      const suffix = mode === "strip" ? `-clean${ext}` : `-meta${ext}`;
      const outputPath = await computeSuffixedOutput(sourcePath, suffix, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      const subCmd = mediaKind === "video" ? "media" : "audio";
      const args = [subCmd, "metadata", sourcePath, outputPath];
      if (mode === "strip") {
        args.push("--strip-all");
      } else {
        let encoderExplicitlyPassed = false;
        for (const spec of modifiedSpecs) {
          if (spec.key === "encoder") {
            encoderExplicitlyPassed = true;
          }
          args.push(spec.flag, draftValues[spec.key].trim());
        }
        if (
          !encoderExplicitlyPassed &&
          ENCODER_PRESERVE_EXTS.has(ext.toLowerCase())
        ) {
          args.push("--encoder", initialValues.encoder.trim());
        }
      }

      const folder = await resolveParentDir(outputPath);
      const verb = mode === "strip" ? "清除元数据" : "保存元数据";
      const canBake = Boolean(
        mediaKind === "video" && bakeMetadata && info && info.bakeable.length > 0,
      );
      const productExt = extractFileExtension(outputPath);

      if (canBake && isVideoFileExtension(productExt)) {
        await launchTaskPipeline({
          title: displayLeafName(sourcePath),
          verb: `${verb}并烘焙`,
          summarizeKind: "media-studio",
          steps: [args, ["media", "bake", outputPath, outputPath]],
          workingDir: folder,
          folder,
          product: outputPath,
          partialOutput: outputPath,
        });
      } else {
        await launchTask({
          title: displayLeafName(sourcePath),
          verb,
          summarizeKind: "media-studio",
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="mt-4 space-y-4">
      {/* 结构化元数据 Description 卡片 */}
      <SurfaceCard className="overflow-hidden">
        {/* 卡片顶栏：标题状态 + 编辑/清除模式切换 */}
        <div className="flex flex-wrap items-center justify-between gap-2.5 border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--surface-hover)_32%,var(--surface))] px-4 py-2.5">
          <div className="flex items-center gap-2">
            <span className="text-[13px] font-semibold text-[var(--foreground)]">
              {mediaKind === "video" ? "容器元数据信息" : "音频标签信息"}
            </span>
            {probingTags ? (
              <span className="inline-flex items-center gap-1 text-[11.5px] text-[var(--muted-foreground)]">
                <Loader2 className="size-3 animate-spin" />
                读取中…
              </span>
            ) : (
              <span className="rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 py-0.5 text-[11px] text-[var(--muted-foreground)] tabular-nums">
                {existingTagCount > 0 ? `检出 ${existingTagCount} 项原始标签` : "当前无内嵌标签"}
              </span>
            )}
            {mode === "edit" && modifiedSpecs.length > 0 && (
              <span className="rounded-md border border-[color-mix(in_srgb,var(--primary)_30%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] px-2 py-0.5 text-[11px] font-medium text-[var(--primary)] tabular-nums">
                已修改 {modifiedSpecs.length} 项
              </span>
            )}
          </div>

          <div className="flex items-center gap-2">
            {mode === "edit" && modifiedSpecs.length > 0 && (
              <button
                type="button"
                onClick={handleResetEdits}
                className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md px-2 text-[11.5px] text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
              >
                <RotateCcw className="size-3.25" />
                还原修改
              </button>
            )}
            <SegmentedControl<"edit" | "strip">
              ariaLabel="元数据处理方式"
              value={mode}
              options={[
                { value: "edit", label: "编辑标签" },
                { value: "strip", label: "清除全部元数据" },
              ]}
              onChange={(next) => {
                setActiveKey(null);
                setMode(next);
              }}
            />
          </div>
        </div>

        {/* Description List 键值表 */}
        <dl className="divide-y divide-[var(--border)]">
          {visibleSpecs.map((spec) => {
            const origVal = initialValues[spec.key];
            const curVal = draftValues[spec.key];
            const isEditing = mode === "edit" && activeKey === spec.key;
            const isModified = curVal.trim() !== origVal.trim();

            return (
              <div
                key={spec.key}
                className={cn(
                  "grid grid-cols-1 transition-colors sm:grid-cols-[156px_minmax(0,1fr)]",
                  isEditing &&
                    "bg-[color-mix(in_srgb,var(--primary)_5%,var(--surface))]",
                )}
              >
                <dt className="flex items-center justify-between bg-[color-mix(in_srgb,var(--surface-hover)_28%,var(--surface))] px-4 py-2.75 text-[12.5px] font-medium text-[var(--muted-foreground)] sm:border-r sm:border-[var(--border)]/75">
                  <span>{spec.label}</span>
                  {mode === "edit" && isModified && (
                    <span
                      title="已修改"
                      className="size-1.75 rounded-full bg-[var(--primary)]"
                    />
                  )}
                </dt>

                <dd className="flex min-h-[42px] min-w-0 items-center px-4 py-1.5">
                  {mode === "strip" ? (
                    <div className="flex w-full min-w-0 items-center justify-between gap-3">
                      {origVal ? (
                        <>
                          <span className="truncate text-[13px] text-[var(--muted-foreground)] line-through decoration-[var(--danger)]/60">
                            {origVal}
                          </span>
                          <span className="shrink-0 rounded bg-[color-mix(in_srgb,var(--danger)_10%,var(--surface))] px-1.75 py-0.5 text-[11px] font-medium text-[var(--danger)]">
                            将被清除
                          </span>
                        </>
                      ) : (
                        <span className="text-[12.5px] text-[var(--muted-foreground)]/55">
                          未设置
                        </span>
                      )}
                    </div>
                  ) : isEditing ? (
                    <div className="flex w-full items-center gap-2">
                      <input
                        ref={activeInputRef}
                        type="text"
                        value={curVal}
                        onChange={(event) =>
                          setDraftValues((prev) => ({
                            ...prev,
                            [spec.key]: event.target.value,
                          }))
                        }
                        onBlur={() => setActiveKey(null)}
                        onKeyDown={(event) => {
                          if (event.key === "Enter") {
                            event.preventDefault();
                            setActiveKey(null);
                          } else if (event.key === "Escape") {
                            event.preventDefault();
                            setDraftValues((prev) => ({
                              ...prev,
                              [spec.key]: origVal,
                            }));
                            setActiveKey(null);
                          }
                        }}
                        placeholder={`输入${spec.label}（留空并回车可移除该标签）`}
                        className="h-7.5 w-full min-w-0 flex-1 bg-transparent text-[13px] text-[var(--foreground)] outline-none placeholder:text-[var(--muted-foreground)]/60"
                      />
                      <button
                        type="button"
                        onMouseDown={(event) => event.preventDefault()}
                        onClick={() => setActiveKey(null)}
                        aria-label="完成该项编辑"
                        className="inline-flex size-6.5 shrink-0 cursor-pointer items-center justify-center rounded-md text-[var(--primary)] hover:bg-[var(--surface-hover)]"
                      >
                        <Check className="size-3.75" />
                      </button>
                    </div>
                  ) : (
                    <div
                      role="button"
                      tabIndex={0}
                      onClick={() => setActiveKey(spec.key)}
                      onKeyDown={(event) => {
                        if (event.key === "Enter" || event.key === " ") {
                          event.preventDefault();
                          setActiveKey(spec.key);
                        }
                      }}
                      className="group/row flex w-full min-w-0 cursor-text items-center justify-between gap-3 rounded-md py-1 outline-none focus-visible:ring-2 focus-visible:ring-[var(--ring)]"
                    >
                      {curVal.trim() ? (
                        <span className="min-w-0 flex-1 truncate text-[13px] text-[var(--foreground)]">
                          {curVal}
                        </span>
                      ) : origVal.trim() && isModified ? (
                        <span className="text-[12.5px] text-[var(--danger)]/85">
                          已清空（原：{origVal}）
                        </span>
                      ) : (
                        <span className="text-[12.5px] text-[var(--muted-foreground)]/55 transition-colors group-hover/row:text-[var(--muted-foreground)]">
                          未设置
                        </span>
                      )}

                      <div className="flex shrink-0 items-center gap-2">
                        {isModified && (
                          <button
                            type="button"
                            onClick={(event) => {
                              event.stopPropagation();
                              setDraftValues((prev) => ({
                                ...prev,
                                [spec.key]: origVal,
                              }));
                            }}
                            className="cursor-pointer rounded px-1.5 py-0.5 text-[11px] text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                          >
                            还原
                          </button>
                        )}
                        <span className="inline-flex items-center gap-1 text-[11.5px] text-[var(--muted-foreground)] opacity-0 transition-opacity group-hover/row:opacity-100">
                          <Pencil className="size-3" />
                          修改
                        </span>
                      </div>
                    </div>
                  )}
                </dd>
              </div>
            );
          })}

          {/* 文件内检出的附加设备 / 编码器 / 时间戳属性行 */}
          {extraDetectedTags.map((extra) => (
            <div
              key={extra.rawKey}
              className="grid grid-cols-1 sm:grid-cols-[156px_minmax(0,1fr)]"
            >
              <dt className="flex items-center bg-[color-mix(in_srgb,var(--surface-hover)_28%,var(--surface))] px-4 py-2.75 text-[12.5px] font-medium text-[var(--muted-foreground)] sm:border-r sm:border-[var(--border)]/75">
                {extra.label}
              </dt>
              <dd className="flex min-h-[42px] min-w-0 items-center justify-between gap-3 px-4 py-1.5">
                <span
                  className={cn(
                    "min-w-0 flex-1 truncate text-[13px] tabular-nums",
                    mode === "strip"
                      ? "text-[var(--muted-foreground)] line-through decoration-[var(--danger)]/60"
                      : "text-[var(--foreground)]/88",
                  )}
                >
                  {extra.value}
                </span>
                {mode === "strip" ? (
                  <span className="shrink-0 rounded bg-[color-mix(in_srgb,var(--danger)_10%,var(--surface))] px-1.75 py-0.5 text-[11px] font-medium text-[var(--danger)]">
                    将被清除
                  </span>
                ) : (
                  <span className="shrink-0 rounded border border-[var(--border)] bg-[var(--surface)] px-1.75 py-0.5 text-[11px] text-[var(--muted-foreground)]">
                    原始属性
                  </span>
                )}
              </dd>
            </div>
          ))}
        </dl>
      </SurfaceCard>

      {/* 输出位置卡片 */}
      <SurfaceCard className="overflow-hidden">
        <FieldRow label="输出位置" hint="无损直拷，不重编码">
          <OutputDirField
            value={outDirOverride}
            onChange={onChangeOutDir}
            onPickDir={onPickOutDir}
            defaultDir={defaultParentDir}
          />
        </FieldRow>
      </SurfaceCard>

      <div className="pt-1">
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || (mode === "edit" && modifiedSpecs.length === 0)}
          onClick={() => void handleRun()}
        >
          {mode === "strip" ? (
            <>
              <Eraser className="size-4" />
              清除全部元数据
            </>
          ) : (
            <>
              <Save className="size-4" />
              {modifiedSpecs.length > 0
                ? `保存修改（${modifiedSpecs.length} 项）`
                : "点击卡片条目修改标签"}
            </>
          )}
        </Button>
      </div>
    </div>
  );
}
