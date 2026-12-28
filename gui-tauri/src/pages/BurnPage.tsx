import { Radio } from "@base-ui/react/radio";
import { RadioGroup } from "@base-ui/react/radio-group";
import { ChevronRight, Disc3, Info, Lock, Network, RefreshCw, TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { Checkbox } from "@/components/ui/Checkbox";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/Popover";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select, type SelectOption } from "@/components/ui/Select";
import { Slider } from "@/components/ui/Slider";
import { useApp } from "@/context/AppContext";
import {
  cleanupTransientDropPaths,
  inspectDiscMedia,
  inspectStorageLocation,
  pickFiles,
  runBriefCommand,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import {
  displayLeafName,
  humanSize,
  sanitizeVolumeId,
  volumeIdIsMangled,
} from "@/lib/format";
import {
  BURN_SPEEDS,
  type BurnConflictPolicy,
  type BurnDevice,
  type BurnWriteMode,
  type DiscExistingEntry,
  type DiscExistingSummary,
} from "@/types/app";
import { isBrowser, isNotNil, isNull, isNumber, isString } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

/** 视为直接刻录镜像的扩展名（已内置文件系统与卷标，不支持重设卷标） */
const DISC_IMAGE_EXTENSIONS = new Set(["iso", "img", "bin"]);

/** 空的光盘已有内容快照 */
const EMPTY_DISC_SUMMARY: DiscExistingSummary = {
  hasContent: false,
  volumeLabel: "",
  filesystem: "",
  entries: [],
  totalCount: 0,
};

/** 续刻同名文件冲突处理下拉选项 */
const CONFLICT_POLICY_OPTIONS: SelectOption<BurnConflictPolicy>[] = [
  {
    value: "rename",
    label: "自动改名并存，保留新旧两版",
  },
  {
    value: "skip",
    label: "跳过同名文件，保留盘内旧版",
  },
  {
    value: "overwrite",
    label: "覆盖为新版，旧版仍继续占用盘面空间",
  },
  {
    value: "fail",
    label: "遇同名即报错中止",
  },
];

function optionalByteCount(raw: unknown): number | null {
  return isNumber(raw) && Number.isFinite(raw) && raw >= 0 ? raw : null;
}

function isDiscImageEntry(path: string, isDir: boolean): boolean {
  if (isDir) {
    return false;
  }
  const leaf = displayLeafName(path);
  const dotIdx = leaf.lastIndexOf(".");
  if (dotIdx < 0) {
    return false;
  }
  return DISC_IMAGE_EXTENSIONS.has(leaf.slice(dotIdx + 1).toLowerCase());
}

function statusNote(status: string): string {
  switch (status) {
    case "blank":
      return "空白盘";
    case "appendable":
      return "已有内容 · 可追加";
    case "full":
      return "已有内容 · 已满";
    case "no-media":
      return "无光盘 / 未合舱";
    default:
      return status || "待识别";
  }
}

function statusBadgeTone(status: string): string {
  switch (status) {
    case "blank":
      return "border-[color-mix(in_srgb,var(--primary)_30%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_9%,var(--surface))] text-[var(--primary)]";
    case "appendable":
      return "border-[color-mix(in_srgb,var(--primary)_26%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_7%,var(--surface))] text-[var(--foreground)]";
    case "full":
      return "border-[color-mix(in_srgb,var(--warning)_38%,var(--border))] bg-[color-mix(in_srgb,var(--warning)_10%,var(--surface))] text-[var(--warning)]";
    case "no-media":
    default:
      return "border-[var(--border)] bg-[var(--surface-hover)]/70 text-[var(--muted-foreground)]";
  }
}

function deviceDisplayName(device: BurnDevice): string {
  const combined = `${device.vendor} ${device.product}`.trim();
  if (combined) {
    return combined;
  }
  if (device.path) {
    return `刻录机 (${device.path})`;
  }
  return `刻录机 #${device.index + 1}`;
}

function deviceShortTarget(device: BurnDevice): string {
  if (device.path) {
    return device.path;
  }
  const combined = `${device.vendor} ${device.product}`.trim();
  return combined || `#${device.index + 1}`;
}

function deviceRewritable(device: BurnDevice | undefined): boolean {
  if (!device) {
    return false;
  }
  return (
    device.media.includes("RW") ||
    device.media.includes("RE") ||
    device.media.includes("DVD-RAM")
  );
}

function deviceCaution(
  device: BurnDevice | undefined,
  rewritable: boolean,
  blankBeforeBurn: boolean,
  holdsDiscImage: boolean,
  isMacHost: boolean,
  isWindowsHost: boolean,
  windowsLiveUdfBlocked: boolean,
): string | null {
  if (!device) {
    return null;
  }
  if (device.status === "no-media") {
    return "未检测到光盘，放盘合舱后点刷新";
  }
  const willErase = rewritable && blankBeforeBurn;
  if (device.status === "full" && !willErase) {
    return rewritable
      ? "光盘已写满，请勾选先擦空再烧以整盘重写并释放空间"
      : "光盘已封盘，不可再追加或修改，请更换光盘";
  }
  if (windowsLiveUdfBlocked) {
    if (rewritable) {
      return isWindowsHost
        ? "这张可重写光盘是 Windows 类似于 U 盘私有格式，zpack 无法直接续刻，请勾选先擦空再烧以改用通用格式重写。"
        : "这张可重写光盘是 Windows 类似于 U 盘格式，其他系统无法续刻，请勾选先擦空再烧以整盘擦除后重新写入。";
    }
    return isWindowsHost
      ? "这张盘是 Windows 类似于 U 盘私有格式，只能在 Windows 资源管理器里读写，其他系统无法续刻。如需跨系统通用追加，请换空白盘用 zpack 刻录。"
      : "这张盘是 Windows 类似于 U 盘格式，只能在 Windows 资源管理器里继续写入，其他系统只能读取不能续刻，强行写入会导致整盘变空。";
  }
  if (isMacHost && device.status === "appendable" && !willErase) {
    return rewritable
      ? "macOS 不支持续刻，请勾选先擦空再烧或换空白盘"
      : "macOS 不支持多区段续刻，请换空白光盘";
  }
  if (holdsDiscImage && device.status === "appendable" && !willErase) {
    return rewritable
      ? "刻录镜像需整盘写入，请勾选先擦空再烧"
      : "刻录镜像需使用空白光盘";
  }
  return null;
}

function formatExistingEntrySize(entry: DiscExistingEntry): string {
  if (entry.isDir) {
    if (!isNull(entry.size) && entry.size > 0) {
      return humanSize(entry.size);
    }
    const childCount = defaultTo(entry.children?.length, 0);
    return childCount > 0 ? `${childCount} 项` : "文件夹";
  }
  return humanSize(defaultTo(entry.size, 0));
}

function ExistingDiscTreeNodes({
  entries,
  parentKey,
  depth,
  expandedKeys,
  onToggleExpand,
  willEraseExisting,
}: {
  entries: DiscExistingEntry[];
  parentKey: string;
  depth: number;
  expandedKeys: Set<string>;
  onToggleExpand: (key: string) => void;
  willEraseExisting: boolean;
}) {
  return (
    <>
      {entries.map((entry) => {
        const nodeKey = `${parentKey}/${entry.isDir ? "d" : "f"}:${entry.name}`;
        const childList = defaultTo(entry.children, []);
        const expandable = entry.isDir && childList.length > 0;
        const isExpanded = expandable && expandedKeys.has(nodeKey);
        const paddingLeftPx = 12 + depth * 18;
        return (
          <li key={nodeKey} className="select-none">
            <div
              onClick={expandable ? () => onToggleExpand(nodeKey) : void 0}
              style={{ paddingLeft: `${paddingLeftPx}px` }}
              className={cn(
                "flex items-center gap-2 pr-3 py-2",
                expandable
                  ? "cursor-pointer transition-colors hover:bg-[var(--surface-hover)]/65"
                  : "opacity-80",
              )}
            >
              {entry.isDir ? (
                <ChevronRight
                  className={cn(
                    "h-3.5 w-3.5 shrink-0 text-[var(--muted-foreground)] transition-transform duration-150",
                    !expandable && "opacity-25",
                    isExpanded && "rotate-90",
                  )}
                  aria-hidden="true"
                />
              ) : (
                <span className="w-3.5 shrink-0" aria-hidden="true" />
              )}
              <ArtIcon
                kind={entry.isDir ? "folder" : "file"}
                className="h-[16px] w-[16px] shrink-0 opacity-80"
              />
              <div
                className={cn(
                  "min-w-0 flex-1 break-all font-mono text-[12px] leading-relaxed text-[var(--foreground)]/80",
                  willEraseExisting && "line-through opacity-65",
                )}
              >
                {entry.name}
              </div>
              <div className="flex shrink-0 items-center gap-2">
                <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
                  {formatExistingEntrySize(entry)}
                </span>
                <span className="rounded bg-[var(--border)]/80 px-1.5 py-0.5 text-[10.5px] font-medium text-[var(--muted-foreground)]">
                  {willEraseExisting ? "待擦除" : "盘内只读"}
                </span>
              </div>
            </div>
            {isExpanded && (
              <ul className="divide-y divide-[var(--border)]/50 border-t border-[var(--border)]/50 bg-[var(--bg)]/35">
                <ExistingDiscTreeNodes
                  entries={childList}
                  parentKey={nodeKey}
                  depth={depth + 1}
                  expandedKeys={expandedKeys}
                  onToggleExpand={onToggleExpand}
                  willEraseExisting={willEraseExisting}
                />
              </ul>
            )}
          </li>
        );
      })}
    </>
  );
}

export function BurnPage() {
  const { engineInfo, burnState, setBurnState, addBurnPaths, launchTask, tasks } = useApp();
  const isMacHost =
    engineInfo?.os === "macos" ||
    (!engineInfo?.os &&
      isBrowser() &&
      /Mac/i.test(navigator.userAgent));
  const isWindowsHost =
    engineInfo?.os === "windows" ||
    (!engineInfo?.os &&
      isBrowser() &&
      /Win/i.test(navigator.userAgent));
  const [submitting, setSubmitting] = useState(false);
  const [hasNetworkSource, setHasNetworkSource] = useState(false);
  const [probeGeneration, setProbeGeneration] = useState(0);
  const [discSummary, setDiscSummary] = useState<DiscExistingSummary>(EMPTY_DISC_SUMMARY);
  const [discLoading, setDiscLoading] = useState(false);
  const [expandedDiscFolders, setExpandedDiscFolders] = useState<Set<string>>(() => new Set());
  const seenFinishedBurnTasksRef = useRef<Set<string>>(new Set());

  const probeDevices = useCallback(async () => {
    setBurnState((prev) => ({
      ...prev,
      probing: true,
      probeFailed: false,
      probeError: "",
      probedOnce: true,
    }));
    try {
      const reply = await runBriefCommand(["burn", "devices"]);
      if (reply.exit_code !== 0) {
        setBurnState((prev) => ({
          ...prev,
          probing: false,
          probeFailed: true,
          probeError: reply.error_info || "读不出刻录机清单",
        }));
        return;
      }
      const parsed = reply.data ? (JSON.parse(reply.data) as { devices?: unknown[] }) : null;
      const rawList = Array.isArray(parsed?.devices) ? parsed.devices : [];
      const devices: BurnDevice[] = rawList.map((rawItem, idx) => {
        const record = (defaultTo(rawItem, {})) as Record<string, unknown>;
        return {
          index: isNumber(record.index) ? record.index : idx,
          path: isString(record.path) ? record.path : "",
          vendor: isString(record.vendor) ? record.vendor : "",
          product: isString(record.product) ? record.product : "",
          media: isString(record.media) ? record.media : "",
          status: isString(record.status) ? record.status : "",
          totalBytes: optionalByteCount(record.total_bytes),
          usedBytes: optionalByteCount(record.used_bytes),
          freeBytes: optionalByteCount(record.free_bytes),
        };
      });
      setBurnState((prev) => {
        const hasPrevSelected = devices.some(
          (item) => item.index === prev.selectedDeviceIndex,
        );
        return {
          ...prev,
          devices,
          selectedDeviceIndex: hasPrevSelected
            ? prev.selectedDeviceIndex
            : (defaultTo(devices[0]?.index, 0)),
          probing: false,
          probeFailed: false,
          probeError: "",
        };
      });
      setProbeGeneration((prev) => prev + 1);
    } catch (error) {
      setBurnState((prev) => ({
        ...prev,
        probing: false,
        probeFailed: true,
        probeError: String(error),
      }));
    }
  }, [setBurnState]);

  useEffect(() => {
    if (!burnState.probedOnce) {
      void probeDevices();
    }
  }, [burnState.probedOnce, probeDevices]);

  // 刻录任务结束后自动刷新刻录机容量与盘内最新目录树，无需用户手工点「刷新」
  useEffect(() => {
    let shouldRefresh = false;
    for (const task of tasks) {
      if (task.summarizeKind !== "burn") {
        continue;
      }
      if (task.status === "done" || task.status === "failed") {
        if (!seenFinishedBurnTasksRef.current.has(task.id)) {
          seenFinishedBurnTasksRef.current.add(task.id);
          shouldRefresh = true;
        }
      }
    }
    if (shouldRefresh && burnState.probedOnce) {
      void probeDevices();
    }
  }, [tasks, burnState.probedOnce, probeDevices]);

  const selectedDevice = useMemo(
    () =>
      defaultTo(burnState.devices.find((item) => item.index === burnState.selectedDeviceIndex), burnState.devices[0]),
    [burnState.devices, burnState.selectedDeviceIndex],
  );

  // 跟随当前选中的刻录机与盘片状态，只读探测该光驱内光盘的已有内容（多台刻录机切换时即时联动）
  const selectedDevicePath = defaultTo(selectedDevice?.path, "");
  const selectedDeviceStatus = defaultTo(selectedDevice?.status, "");
  const selectedDeviceIdx = defaultTo(selectedDevice?.index, -1);

  useEffect(() => {
    if (
      selectedDeviceIdx < 0 ||
      selectedDeviceStatus === "no-media" ||
      selectedDeviceStatus === "blank" ||
      selectedDeviceStatus === ""
    ) {
      setDiscSummary(EMPTY_DISC_SUMMARY);
      setDiscLoading(false);
      return;
    }

    let cancelled = false;
    setDiscLoading(true);
    void inspectDiscMedia(selectedDevicePath, selectedDeviceStatus)
      .then((summary) => {
        if (!cancelled) {
          setDiscSummary(summary);
          const defaultOpen = new Set<string>();
          if (summary.entries.length <= 4) {
            for (const entry of summary.entries) {
              if (entry.isDir && defaultTo(entry.children?.length, 0) > 0) {
                defaultOpen.add(`/d:${entry.name}`);
              }
            }
          }
          setExpandedDiscFolders(defaultOpen);
          setDiscLoading(false);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setDiscSummary({
            ...EMPTY_DISC_SUMMARY,
            hasContent:
              selectedDeviceStatus === "appendable" || selectedDeviceStatus === "full",
          });
          setDiscLoading(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [selectedDeviceIdx, selectedDevicePath, selectedDeviceStatus, probeGeneration]);

  const rewritable = deviceRewritable(selectedDevice);
  const willEraseExisting = Boolean(rewritable && burnState.blankBeforeBurn);
  const holdsDiscImage =
    burnState.entries.length === 1 &&
    isDiscImageEntry(burnState.entries[0].path, burnState.entries[0].isDir);
  const macMultisessionBlocked = Boolean(
    isMacHost &&
      selectedDevice?.status === "appendable" &&
      !willEraseExisting,
  );
  const isWindowsLiveUdfDisc = discSummary.filesystem === "UDF";
  const windowsLiveUdfBlocked = Boolean(
    isWindowsLiveUdfDisc &&
      selectedDevice?.status === "appendable" &&
      !willEraseExisting,
  );
  const caution = deviceCaution(
    selectedDevice,
    rewritable,
    burnState.blankBeforeBurn,
    holdsDiscImage,
    isMacHost,
    isWindowsHost,
    windowsLiveUdfBlocked,
  );

  const discHasExistingContent = Boolean(
    selectedDevice &&
      (selectedDevice.status === "appendable" ||
        selectedDevice.status === "full" ||
        discSummary.hasContent),
  );

  const appendingExistingDisc =
    !isMacHost &&
    !windowsLiveUdfBlocked &&
    selectedDevice?.status === "appendable" &&
    !willEraseExisting &&
    !holdsDiscImage;
  const volumeIdDisabled = holdsDiscImage || appendingExistingDisc;

  const totalBytes = useMemo(
    () => burnState.entries.reduce((acc, item) => acc + (defaultTo(item.size, 0)), 0),
    [burnState.entries],
  );

  // 三端统一由 `burn devices` 提供物理光盘总容量 / 已用 / 剩余可用字节数
  const discTotalBytes = defaultTo(selectedDevice?.totalBytes, null);
  const discUsedBytes = defaultTo(selectedDevice?.usedBytes, null);
  const discFreeBytes = defaultTo(selectedDevice?.freeBytes, null);
  const effectiveAvailableBytes = useMemo(() => {
    if (!selectedDevice || selectedDevice.status === "no-media") {
      return null;
    }
    if (willEraseExisting) {
      return defaultTo(discTotalBytes, discFreeBytes);
    }
    if (selectedDevice.status === "blank") {
      return defaultTo(discFreeBytes, discTotalBytes);
    }
    if (selectedDevice.status === "appendable") {
      return discFreeBytes;
    }
    return 0;
  }, [discFreeBytes, discTotalBytes, selectedDevice, willEraseExisting]);

  const exceedsDiscCapacity = Boolean(
    !isNull(effectiveAvailableBytes) &&
      effectiveAvailableBytes > 0 &&
      totalBytes > effectiveAvailableBytes,
  );

  const existingEntriesBytes = useMemo(() => {
    if (!isNull(discUsedBytes) && discUsedBytes > 0) {
      return discUsedBytes;
    }
    const summed = discSummary.entries.reduce((acc, item) => acc + (defaultTo(item.size, 0)), 0);
    return summed > 0 ? summed : null;
  }, [discSummary.entries, discUsedBytes]);

  // 检测本次新增项是否与光盘已有条目同名（区分同名文件冲突与同名文件夹合并）
  const overlappingExistingInfo = useMemo(() => {
    if (!appendingExistingDisc || discSummary.entries.length === 0 || burnState.entries.length === 0) {
      return { fileConflicts: [] as string[], folderMerges: [] as string[] };
    }
    const existingByLower = new Map<string, DiscExistingEntry>();
    for (const entry of discSummary.entries) {
      existingByLower.set(entry.name.toLowerCase(), entry);
    }
    const fileConflicts: string[] = [];
    const folderMerges: string[] = [];
    for (const pending of burnState.entries) {
      const leaf = displayLeafName(pending.path);
      if (!leaf) {
        continue;
      }
      const hit = existingByLower.get(leaf.toLowerCase());
      if (isNotNil(hit)) {
        if (hit.isDir && pending.isDir) {
          if (!folderMerges.includes(leaf)) {
            folderMerges.push(leaf);
          }
        } else if (!fileConflicts.includes(leaf)) {
          fileConflicts.push(leaf);
        }
      }
    }
    return { fileConflicts, folderMerges };
  }, [appendingExistingDisc, burnState.entries, discSummary.entries]);

  const handleToggleDiscFolder = useCallback((nodeKey: string) => {
    setExpandedDiscFolders((prev) => {
      const next = new Set(prev);
      if (next.has(nodeKey)) {
        next.delete(nodeKey);
      } else {
        next.add(nodeKey);
      }
      return next;
    });
  }, []);

  const burnEntryPaths = useMemo(
    () => burnState.entries.map((item) => item.path),
    [burnState.entries],
  );

  useEffect(() => {
    if (burnEntryPaths.length === 0) {
      setHasNetworkSource(false);
      return;
    }
    let cancelled = false;
    void inspectStorageLocation(burnEntryPaths).then((info) => {
      if (!cancelled) {
        setHasNetworkSource(info.hasNetwork);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [burnEntryPaths]);

  const handleBrowseFiles = async () => {
    const picked = await pickFiles({
      title: "选择要刻录的文件或 ISO 镜像",
      multiple: true,
      directory: false,
    });
    await addBurnPaths(picked);
  };

  const handleBrowseFolders = async () => {
    const picked = await pickFiles({
      title: "选择要刻录的文件夹",
      multiple: true,
      directory: true,
    });
    await addBurnPaths(picked);
  };

  const handleRemove = (targetPath: string) => {
    void cleanupTransientDropPaths([targetPath]);
    setBurnState((prev) => ({
      ...prev,
      entries: prev.entries.filter((item) => item.path !== targetPath),
    }));
  };

  const handleClearEntries = () => {
    void cleanupTransientDropPaths(burnState.entries.map((item) => item.path));
    setBurnState((prev) => ({ ...prev, entries: [] }));
  };

  const blockerText = (() => {
    if (burnState.entries.length === 0) {
      return "先放入刻录内容";
    }
    if (burnState.devices.length === 0) {
      if (burnState.probing) {
        return "正在检测刻录机…";
      }
      if (burnState.probeFailed) {
        return "刻录机检测失败";
      }
      return "未检测到刻录机";
    }
    if (selectedDevice?.status === "no-media") {
      return "未检测到光盘";
    }
    if (selectedDevice?.status === "full" && !willEraseExisting) {
      return rewritable ? "光盘已满，请先勾选擦空" : "光盘已封盘，请更换光盘";
    }
    if (windowsLiveUdfBlocked) {
      return rewritable ? "请先勾选擦空再重写" : "Windows U盘模式不可续刻";
    }
    if (macMultisessionBlocked) {
      return rewritable
        ? "macOS 不支持续刻，请先擦空"
        : "macOS 不支持续刻，请换空白盘";
    }
    if (
      holdsDiscImage &&
      selectedDevice?.status === "appendable" &&
      !willEraseExisting
    ) {
      return rewritable ? "刻录镜像请先勾选擦空" : "刻录镜像需空白光盘";
    }
    if (exceedsDiscCapacity) {
      return "超出光盘可用空间";
    }
    if (
      appendingExistingDisc &&
      burnState.conflictPolicy === "fail" &&
      overlappingExistingInfo.fileConflicts.length > 0
    ) {
      return "存在同名文件，已选报错中止";
    }
    return "";
  })();

  const handleStartBurn = async () => {
    if (blockerText || submitting || !selectedDevice) {
      return;
    }
    setSubmitting(true);
    try {
      const inputs = burnState.entries.map((item) => item.path);
      const args: string[] = [
        "burn",
        ...inputs,
        "--device",
        String(selectedDevice.index),
      ];
      const speed = defaultTo(BURN_SPEEDS[burnState.speedStep]?.value, 0);
      if (speed > 0) {
        args.push("--speed", String(speed));
      }
      args.push("--mode", burnState.writeMode);
      if (appendingExistingDisc) {
        args.push("--on-conflict", burnState.conflictPolicy);
      }
      if (willEraseExisting) {
        args.push("--blank");
      }
      const trimmedVol = burnState.volumeId.trim();
      if (!volumeIdDisabled && trimmedVol) {
        args.push("--volid", trimmedVol);
      }

      const baseTitle =
        inputs.length === 1
          ? `刻录 ${displayLeafName(inputs[0])}`
          : `刻录 ${inputs.length} 项`;
      const title =
        burnState.devices.length > 1
          ? `${baseTitle} → ${deviceShortTarget(selectedDevice)}`
          : baseTitle;

      await launchTask({
        title,
        verb: "刻录",
        summarizeKind: "burn",
        args,
      });
    } finally {
      setSubmitting(false);
    }
  };

  const multipleDevices = burnState.devices.length > 1;
  const deviceHint =
    burnState.devices.length > 1
      ? `检测到 ${burnState.devices.length} 台刻录机 · 点击切换目标设备`
      : burnState.devices.length === 1
        ? "已就绪 1 台刻录机"
        : burnState.probing
          ? "正在扫描刻录设备…"
          : burnState.probeFailed
            ? "检测失败"
            : "未检测到刻录机";

  const mangledVol = volumeIdIsMangled(burnState.volumeId);

  return (
    <PageContainer size="lg" className="flex flex-col gap-5">
      {/* 分区一：光盘已有内容（独立展示、整区灰显只读不可操作；多刻录机切换时跟随当前光驱联动） */}
      {discHasExistingContent && selectedDevice && (
        <section aria-label="光盘已有内容" className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2 text-[12.5px] text-[var(--muted-foreground)]">
              <span className="inline-flex items-center gap-1.5 font-medium text-[var(--muted-foreground)]">
                <Lock className="h-3.5 w-3.5 shrink-0 opacity-75" aria-hidden="true" />
                光盘已有内容
              </span>
              {multipleDevices && selectedDevice.path && (
                <span className="rounded bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)]">
                  {selectedDevice.path}
                </span>
              )}
              {discSummary.volumeLabel && (
                <span className="rounded border border-[var(--border)] bg-[var(--surface-hover)]/60 px-1.5 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)]">
                  {discSummary.volumeLabel}
                </span>
              )}
              {isWindowsLiveUdfDisc && (
                <span className="rounded border border-[color-mix(in_srgb,var(--warning)_38%,var(--border))] bg-[color-mix(in_srgb,var(--warning)_10%,var(--surface))] px-1.5 py-0.5 font-mono text-[11px] font-medium text-[var(--warning)]">
                  Windows U盘模式
                </span>
              )}
              {isNumber(discSummary.sessionCount) && discSummary.sessionCount > 0 && (
                <span className="tabular-nums">
                  · {discSummary.sessionCount} 区段
                </span>
              )}
              {discSummary.totalCount > 0 && (
                <span className="tabular-nums">
                  · {discSummary.totalCount} 项
                </span>
              )}
              {!isNull(existingEntriesBytes) && (
                <span className="font-mono tabular-nums">
                  · 已占 {humanSize(existingEntriesBytes)}
                </span>
              )}
              {selectedDevice.status === "appendable" &&
                !willEraseExisting &&
                !isNull(discFreeBytes) &&
                discFreeBytes > 0 && (
                  <span className="font-mono tabular-nums">
                    · 剩余 {humanSize(discFreeBytes)}
                  </span>
                )}
            </div>

            <span
              className={cn(
                "text-[11.5px]",
                willEraseExisting
                  ? "text-[var(--warning)]"
                  : "text-[var(--muted-foreground)]",
              )}
            >
              {willEraseExisting
                ? "开刻前将整盘擦空"
                : "已刻文件不可删除，仅支持追加或同名覆盖"}
            </span>
          </div>

          <div
            aria-label="光盘已有目录清单"
            className="overflow-hidden rounded-xl border border-dashed border-[var(--border)] bg-[var(--surface-hover)]/45"
          >
            {discLoading ? (
              <div className="flex select-none items-center gap-2.5 px-3 py-2.5 text-[12px] text-[var(--muted-foreground)] opacity-75">
                <RefreshCw className="h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden="true" />
                <span>正在读取光盘已有内容…</span>
              </div>
            ) : discSummary.entries.length > 0 ? (
              <ul className="max-h-56 divide-y divide-[var(--border)]/70 overflow-y-auto">
                <ExistingDiscTreeNodes
                  entries={discSummary.entries}
                  parentKey=""
                  depth={0}
                  expandedKeys={expandedDiscFolders}
                  onToggleExpand={handleToggleDiscFolder}
                  willEraseExisting={willEraseExisting}
                />
                {discSummary.totalCount > discSummary.entries.length && (
                  <li className="select-none px-3 py-2 text-[11.5px] text-[var(--muted-foreground)] opacity-70">
                    …另有 {discSummary.totalCount - discSummary.entries.length} 项
                  </li>
                )}
              </ul>
            ) : (
              <div className="flex select-none items-center justify-between gap-2.5 px-3 py-2.5 text-[12px] text-[var(--muted-foreground)] opacity-75">
                <span className="inline-flex items-center gap-2">
                  <Disc3 className="h-3.5 w-3.5 shrink-0 opacity-75" aria-hidden="true" />
                  <span>
                    {isWindowsLiveUdfDisc
                      ? "盘内为 Windows 类似于 U 盘格式，只读不可删改"
                      : "盘内已有历史刻录区段，点刷新可重读目录"}
                  </span>
                </span>
                <span className="shrink-0 rounded bg-[var(--border)]/75 px-1.5 py-0.5 text-[10.5px] font-medium text-[var(--muted-foreground)]">
                  {willEraseExisting ? "待擦除" : "盘内只读"}
                </span>
              </div>
            )}
          </div>
        </section>
      )}

      {/* 分区二：本次待刻录内容区 */}
      <section aria-label="本次待刻录内容" className="space-y-2.5">
        {discHasExistingContent && burnState.entries.length === 0 && (
          <div className="text-[12.5px] font-medium text-[var(--foreground)]">
            {appendingExistingDisc ? "本次新增内容" : "本次待刻内容"}
          </div>
        )}

        {burnState.entries.length === 0 ? (
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-4 py-3.5 shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
            <div className="min-w-0">
              <div className="text-[13.5px] font-medium text-[var(--foreground)]">
                {appendingExistingDisc
                  ? "拖入要追加的文件或文件夹"
                  : "拖入文件、文件夹或单个 ISO 镜像"}
              </div>
              <div className="mt-0.5 text-[12px] text-[var(--muted-foreground)]">
                {appendingExistingDisc
                  ? "原有盘内内容保持不变"
                  : "支持数据刻录与单个 ISO/IMG 镜像直刻"}
              </div>
            </div>
            <FilePickActions
              size="sm"
              fileLabel="选择文件…"
              folderLabel="选择文件夹…"
              onPickFiles={handleBrowseFiles}
              onPickFolders={handleBrowseFolders}
            />
          </div>
        ) : (
          <div className="space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="text-[13px] text-[var(--muted-foreground)]">
                {appendingExistingDisc ? "本次追加 " : "待刻录 "}
                <span className="font-semibold text-[var(--foreground)] tabular-nums">
                  {burnState.entries.length}
                </span>{" "}
                项 ·{" "}
                <span className="font-mono font-medium text-[var(--foreground)] tabular-nums">
                  {humanSize(totalBytes)}
                </span>
              </div>
              <FilePickActions
                size="sm"
                fileLabel="添加文件…"
                folderLabel="添加文件夹…"
                onPickFiles={handleBrowseFiles}
                onPickFolders={handleBrowseFolders}
              />
            </div>
            <FileListCard entries={burnState.entries} onRemove={handleRemove} />

            {overlappingExistingInfo.folderMerges.length > 0 && (
              <div className="rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/55 px-3 py-2 text-[12px] text-[var(--muted-foreground)]">
                同名文件夹将自动合并，包含{" "}
                <span className="font-mono text-[var(--foreground)]">
                  {overlappingExistingInfo.folderMerges.slice(0, 3).join("、")}
                  {overlappingExistingInfo.folderMerges.length > 3
                    ? ` 等 ${overlappingExistingInfo.folderMerges.length} 项`
                    : ""}
                </span>
              </div>
            )}

            {overlappingExistingInfo.fileConflicts.length > 0 && (
              <div
                className={cn(
                  "rounded-lg border px-3 py-2 text-[12px]",
                  burnState.conflictPolicy === "fail"
                    ? "border-[color-mix(in_srgb,var(--danger)_35%,var(--border))] bg-[var(--danger-hover)] text-[var(--danger)]"
                    : burnState.conflictPolicy === "overwrite"
                      ? "border-[color-mix(in_srgb,var(--warning)_38%,var(--border))] bg-[color-mix(in_srgb,var(--warning)_8%,var(--surface))] text-[var(--warning)]"
                      : "border-[var(--border)] bg-[var(--surface-hover)]/55 text-[var(--muted-foreground)]",
                )}
              >
                存在同名文件{" "}
                <span className="font-mono font-medium">
                  {overlappingExistingInfo.fileConflicts.slice(0, 3).join("、")}
                  {overlappingExistingInfo.fileConflicts.length > 3
                    ? ` 等 ${overlappingExistingInfo.fileConflicts.length} 项`
                    : ""}
                </span>
                ，将按下方同名文件策略处理
              </div>
            )}

            {hasNetworkSource && (
              <div className="flex items-center gap-2 rounded-lg border border-[color-mix(in_srgb,var(--primary)_26%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_7%,var(--surface))] px-3 py-2 text-[12px] text-[var(--muted-foreground)]">
                <Network className="h-3.5 w-3.5 shrink-0 text-[var(--primary)]" />
                <span>含 SMB 网络文件，开刻前自动暂存至本机防断流</span>
              </div>
            )}
          </div>
        )}
      </section>

      {/* 刻录机与参数卡片（贯穿式细线分隔；单台与多台刻录机均原生支持） */}
      <SurfaceCard className="overflow-hidden divide-y divide-[var(--border)]">
        <FieldRow label="刻录机" hint={deviceHint}>
          <div className="space-y-2">
            <div className="flex items-start gap-2">
              {burnState.devices.length === 0 ? (
                <div className="flex h-8.5 min-w-0 flex-1 items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/45 px-3 text-[12.5px] text-[var(--muted-foreground)]">
                  <Disc3 className="h-3.5 w-3.5 shrink-0 opacity-65" aria-hidden="true" />
                  <span className="truncate">
                    {burnState.probing ? "正在检测刻录机…" : "未检测到可用刻录机"}
                  </span>
                </div>
              ) : burnState.devices.length === 1 && selectedDevice ? (
                <div className="flex min-h-8.5 min-w-0 flex-1 flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5">
                  <div className="flex min-w-0 items-center gap-2">
                    <Disc3
                      className="h-3.5 w-3.5 shrink-0 text-[var(--primary)]"
                      aria-hidden="true"
                    />
                    <span className="truncate text-[13px] font-medium text-[var(--foreground)]">
                      {deviceDisplayName(selectedDevice)}
                    </span>
                    {selectedDevice.path && (
                      <span className="shrink-0 rounded bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)]">
                        {selectedDevice.path}
                      </span>
                    )}
                  </div>
                  <span
                    className={cn(
                      "shrink-0 rounded-md border px-2 py-0.5 text-[11.5px] font-medium",
                      statusBadgeTone(selectedDevice.status),
                    )}
                  >
                    {selectedDevice.media
                      ? `${selectedDevice.media} · ${statusNote(selectedDevice.status)}`
                      : statusNote(selectedDevice.status)}
                  </span>
                </div>
              ) : (
                <RadioGroup
                  value={defaultTo(selectedDevice?.index, 0)}
                  onValueChange={(nextIndex) => {
                    if (isNumber(nextIndex)) {
                      setBurnState((prev) => ({
                        ...prev,
                        selectedDeviceIndex: nextIndex,
                      }));
                    }
                  }}
                  aria-label="选择目标刻录机"
                  className="max-h-52 min-w-0 flex-1 divide-y divide-[var(--border)] overflow-y-auto rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[var(--shadow-xs)]"
                >
                  {burnState.devices.map((device) => {
                    const isSelected = selectedDevice?.index === device.index;
                    return (
                      <label
                        key={`${device.index}-${device.path}`}
                        data-clickable="true"
                        className={cn(
                          "flex cursor-pointer items-center justify-between gap-2.5 px-3 py-2 transition-colors duration-100 select-none",
                          isSelected
                            ? "bg-[color-mix(in_srgb,var(--primary)_7%,var(--surface))]"
                            : "hover:bg-[var(--surface-hover)]/65",
                        )}
                      >
                        <span className="flex min-w-0 items-center gap-2.5">
                          <Radio.Root
                            value={device.index}
                            className="relative inline-flex size-4 shrink-0 cursor-pointer items-center justify-center rounded-full border border-[var(--border-strong)] bg-[var(--surface)] not-dark:bg-clip-padding shadow-xs/5 transition-shadow outline-none before:pointer-events-none before:absolute before:inset-0 before:rounded-full not-data-[disabled]:not-data-[checked]:before:shadow-[0_1px_rgba(0,0,0,0.04)] focus-visible:ring-2 focus-visible:ring-[var(--primary)] focus-visible:ring-offset-1 focus-visible:ring-offset-[var(--bg)] dark:not-data-[checked]:bg-[var(--surface-hover)]/40 dark:not-data-[disabled]:not-data-[checked]:before:shadow-[0_-1px_rgba(255,255,255,0.06)] [[data-disabled],[data-checked]]:shadow-none"
                          >
                            <Radio.Indicator className="absolute -inset-px flex size-4 items-center justify-center rounded-full before:size-1.5 before:rounded-full before:bg-[var(--primary-foreground)] data-[checked]:bg-[var(--primary)] data-[unchecked]:hidden" />
                          </Radio.Root>
                          <span className="shrink-0 font-mono text-[11.5px] text-[var(--muted-foreground)] tabular-nums">
                            #{device.index + 1}
                          </span>
                          <span
                            className={cn(
                              "truncate text-[13px]",
                              isSelected
                                ? "font-medium text-[var(--foreground)]"
                                : "text-[var(--foreground)]",
                            )}
                          >
                            {deviceDisplayName(device)}
                          </span>
                          {device.path && (
                            <span className="shrink-0 rounded bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)]">
                              {device.path}
                            </span>
                          )}
                        </span>

                        <span
                          className={cn(
                            "shrink-0 rounded-md border px-2 py-0.5 text-[11.5px] font-medium",
                            statusBadgeTone(device.status),
                          )}
                        >
                          {device.media
                            ? `${device.media} · ${statusNote(device.status)}`
                            : statusNote(device.status)}
                        </span>
                      </label>
                    );
                  })}
                </RadioGroup>
              )}

              <Button
                variant="outline"
                size="md"
                disabled={burnState.probing}
                onClick={() => void probeDevices()}
              >
                <RefreshCw
                  className={cn("h-3.5 w-3.5", burnState.probing && "animate-spin")}
                />
                刷新
              </Button>
            </div>

            {selectedDevice &&
              selectedDevice.status !== "no-media" &&
              !isNull(discTotalBytes) &&
              discTotalBytes > 0 && (() => {
                const activeUsedBytes = willEraseExisting ? 0 : (defaultTo(discUsedBytes, 0));
                const usedPct = Math.min(100, (activeUsedBytes / discTotalBytes) * 100);
                const pendingPct = Math.min(
                  Math.max(0, 100 - usedPct),
                  (totalBytes / discTotalBytes) * 100,
                );
                const visibleBytes = isNumber(discSummary.visibleFilesBytes)
                  ? discSummary.visibleFilesBytes
                  : null;
                const sessionOverheadBytes =
                  !willEraseExisting &&
                  isNumber(visibleBytes) &&
                  activeUsedBytes > visibleBytes
                    ? activeUsedBytes - visibleBytes
                    : null;
                return (
                  <div className="space-y-2 rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/35 px-3 py-2.5">
                    <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px] text-[var(--muted-foreground)]">
                      <span className="font-mono tabular-nums">
                        {activeUsedBytes > 0 ? (
                          <>
                            已占 <strong className="font-medium text-[var(--foreground)]">{humanSize(activeUsedBytes)}</strong>
                            {" / "}{humanSize(discTotalBytes)}
                            {isNumber(visibleBytes) && visibleBytes > 0 && isNumber(sessionOverheadBytes) && sessionOverheadBytes > 1024 * 1024 && (
                              <span className="text-[var(--muted-foreground)]">
                                {" "}· 文件 {humanSize(visibleBytes)} · 导轨与旧扇区 {humanSize(sessionOverheadBytes)}
                              </span>
                            )}
                          </>
                        ) : (
                          <>
                            总容量 <strong className="font-medium text-[var(--foreground)]">{humanSize(discTotalBytes)}</strong>
                            {willEraseExisting && " · 擦空后全盘可用"}
                          </>
                        )}
                      </span>
                      <span className="flex flex-wrap items-center gap-2 font-mono tabular-nums">
                        {totalBytes > 0 && (
                          <span
                            className={cn(
                              exceedsDiscCapacity
                                ? "font-medium text-[var(--danger)]"
                                : "text-[var(--primary)]",
                            )}
                          >
                            待刻 {humanSize(totalBytes)}
                          </span>
                        )}
                        {!isNull(effectiveAvailableBytes) && (
                          <span>
                            {effectiveAvailableBytes > 0
                              ? `剩余 ${humanSize(effectiveAvailableBytes)}`
                              : "无剩余空间"}
                          </span>
                        )}
                      </span>
                    </div>
                    <div className="flex h-1.5 w-full overflow-hidden rounded-full bg-[var(--border)]/75">
                      {usedPct > 0 && (
                        <div
                          className="h-full bg-[var(--muted-foreground)]/55 transition-all duration-200"
                          style={{ width: `${usedPct}%` }}
                        />
                      )}
                      {pendingPct > 0 && (
                        <div
                          className={cn(
                            "h-full transition-all duration-200",
                            exceedsDiscCapacity ? "bg-[var(--danger)]" : "bg-[var(--primary)]",
                          )}
                          style={{ width: `${pendingPct}%` }}
                        />
                      )}
                    </div>
                    {discHasExistingContent && !willEraseExisting && (
                      <div className="flex items-start gap-1.5 pt-0.5 text-[11px] leading-relaxed text-[var(--muted-foreground)]">
                        <Info className="mt-0.5 h-3 w-3 shrink-0 opacity-75" aria-hidden="true" />
                        <span>
                          光盘已刻文件不支持删除，同名覆盖后旧文件仍会继续占用物理空间，每次追加还会消耗约 15MB 导轨空间，只有可擦写光盘整盘擦空才能释放空间。
                        </span>
                      </div>
                    )}
                  </div>
                );
              })()}

            {exceedsDiscCapacity && !isNull(effectiveAvailableBytes) && (
              <div className="flex items-center gap-2 rounded-lg border border-[color-mix(in_srgb,var(--danger)_35%,var(--border))] bg-[var(--danger-hover)] px-3 py-2 text-[12px] text-[var(--danger)]">
                <TriangleAlert className="h-3.5 w-3.5 shrink-0" />
                <span>
                  待刻 {humanSize(totalBytes)} 超出可用空间 {humanSize(effectiveAvailableBytes)}
                </span>
              </div>
            )}

            {burnState.probeFailed && burnState.probeError && (
              <div className="flex items-center gap-2 rounded-lg border border-[color-mix(in_srgb,var(--danger)_35%,var(--border))] bg-[var(--danger-hover)] px-3 py-2 text-[12px] text-[var(--danger)]">
                <TriangleAlert className="h-3.5 w-3.5 shrink-0" />
                <span>{burnState.probeError}</span>
              </div>
            )}

            {caution && (
              <div className="flex items-center gap-2 rounded-lg border border-[color-mix(in_srgb,var(--warning)_40%,var(--border))] bg-[color-mix(in_srgb,var(--warning)_8%,var(--surface))] px-3 py-2 text-[12px] text-[var(--warning)]">
                <TriangleAlert className="h-3.5 w-3.5 shrink-0" />
                <span>{caution}</span>
              </div>
            )}
          </div>
        </FieldRow>

        <FieldRow
          label={appendingExistingDisc ? "追加模式" : "刻录模式"}
          hint={
            burnState.writeMode === "multi"
              ? appendingExistingDisc
                ? "追加后仍可继续写入"
                : "刻后可继续追加"
              : appendingExistingDisc
                ? "追加后封盘，不可再改"
                : "刻完即定稿，不可再改"
          }
        >
          <div className="flex flex-wrap items-center gap-2">
            <SegmentedControl<BurnWriteMode>
              value={burnState.writeMode}
              onChange={(writeMode) => setBurnState((prev) => ({ ...prev, writeMode }))}
              options={
                appendingExistingDisc
                  ? [
                      { value: "multi", label: "继续可追加" },
                      { value: "mastered", label: "追加后封盘" },
                    ]
                  : [
                      { value: "multi", label: "可追加，不封盘" },
                      { value: "mastered", label: "刻完即封盘" },
                    ]
              }
            />

            <Popover>
              <PopoverTrigger asChild>
                <Button variant="ghost" size="sm" aria-label="查看刻录模式与兼容性说明">
                  <Info className="h-3.5 w-3.5" />
                  说明
                </Button>
              </PopoverTrigger>
              <PopoverContent
                align="start"
                className="w-[340px] space-y-2.5 p-3.5 text-[12px] leading-relaxed"
              >
                <div>
                  <div className="font-semibold text-[var(--foreground)]">跨平台标准可追加格式</div>
                  <p className="mt-0.5 text-[var(--muted-foreground)]">
                    与 Windows 的「类似于 U 盘」模式不同，zpack 采用兼容性最好、最标准的跨平台多区段格式，刻后可在各系统的 zpack 中反复追加。
                  </p>
                </div>
                <div>
                  <div className="font-semibold text-[var(--foreground)]">避免格式化冲突</div>
                  <p className="mt-0.5 text-[var(--muted-foreground)]">
                    使用本模式时，请勿先用 Windows 自带的模式格式化光盘，否则其他系统无法继续追加写入。
                  </p>
                </div>
                <div>
                  <div className="font-semibold text-[var(--foreground)]">删除与空间释放</div>
                  <p className="mt-0.5 text-[var(--muted-foreground)]">
                    普通光盘隐藏或替换旧文件不会腾出已占空间；只有可擦写光盘勾选「先擦空再烧」才会整盘清空并释放全部容量。
                  </p>
                </div>
              </PopoverContent>
            </Popover>
          </div>
        </FieldRow>

        {appendingExistingDisc && (
          <FieldRow label="同名文件" hint="同名文件夹自动合并">
            <Select<BurnConflictPolicy>
              value={burnState.conflictPolicy}
              options={CONFLICT_POLICY_OPTIONS}
              onChange={(conflictPolicy) =>
                setBurnState((prev) => ({ ...prev, conflictPolicy }))
              }
              ariaLabel="同名文件处理策略"
              className="w-full sm:max-w-md"
            />
          </FieldRow>
        )}

        <FieldRow label="刻录速度" hint="默认自动匹配倍速">
          <div className="flex items-center gap-4 pt-0.5">
            <Slider
              min={0}
              max={BURN_SPEEDS.length - 1}
              step={1}
              value={burnState.speedStep}
              ariaLabel="刻录速度"
              onChange={(speedStep) =>
                setBurnState((prev) => ({
                  ...prev,
                  speedStep,
                }))
              }
              className="flex-1"
            />
            <span className="min-w-[44px] text-right font-mono text-[12.5px] font-medium text-[var(--foreground)] tabular-nums">
              {defaultTo(BURN_SPEEDS[burnState.speedStep]?.label, "自动")}
            </span>
          </div>
        </FieldRow>

        <FieldRow label="光盘卷标">
          <div className="space-y-1.5">
            <input
              type="text"
              disabled={volumeIdDisabled}
              value={volumeIdDisabled ? "" : burnState.volumeId}
              onChange={(event) =>
                setBurnState((prev) => ({ ...prev, volumeId: event.target.value }))
              }
              placeholder={
                holdsDiscImage
                  ? "沿用镜像卷标"
                  : appendingExistingDisc
                    ? discSummary.volumeLabel
                      ? `沿用原盘卷标 ${discSummary.volumeLabel}`
                      : "沿用原盘卷标"
                    : "如 BACKUP_2026"
              }
              className="h-8.5 w-full rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none disabled:cursor-not-allowed disabled:bg-[var(--surface-hover)]/70 disabled:text-[var(--muted-foreground)] disabled:opacity-65 sm:max-w-xs"
            />
            {!volumeIdDisabled && mangledVol && (
              <p className="text-[11.5px] text-[var(--warning)]">
                仅支持 30 字内大写字母、数字与下划线，实际写入{" "}
                <span className="font-mono font-semibold">
                  {sanitizeVolumeId(burnState.volumeId)}
                </span>
              </p>
            )}
          </div>
        </FieldRow>

        {rewritable && selectedDevice && (
          <FieldRow
            label="先擦空再烧"
            hint={`清空这张 ${selectedDevice.media} 并释放全部空间后重新写入`}
          >
            <Checkbox
              checked={burnState.blankBeforeBurn}
              onCheckedChange={(blankBeforeBurn) =>
                setBurnState((prev) => ({
                  ...prev,
                  blankBeforeBurn,
                }))
              }
              label="写入前清空整张可重写光盘"
              className="pt-0.5"
            />
          </FieldRow>
        )}

        <div className="flex items-start gap-2 bg-[var(--bg)]/55 px-4 py-2.5 text-[12px] leading-relaxed text-[var(--muted-foreground)]">
          <Info className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--primary)]/80" />
          <span>
            {burnState.writeMode === "multi"
              ? "与 Windows 的「类似于 U 盘」模式不同，zpack 采用兼容性最好、最标准的跨平台追加格式。使用本模式时，请勿先用 Windows 自带的模式格式化光盘。"
              : "刻完后立即封盘定稿，此后不能再追加或修改文件，在各类系统与老式光驱上读取最稳妥。"}
          </span>
        </div>
      </SurfaceCard>

      {/* 底部操作条（与全站左侧成对主行动行统一） */}
      <div className="flex items-center gap-2.5 pt-1">
        {burnState.entries.length > 0 && (
          <Button
            variant="danger-outline"
            size="lg"
            onClick={handleClearEntries}
          >
            清空内容
          </Button>
        )}
        <Button
          variant="primary"
          size="lg"
          disabled={Boolean(blockerText) || submitting}
          onClick={() => void handleStartBurn()}
        >
          <Disc3 className="h-4 w-4" />
          {blockerText || "开始刻录"}
        </Button>
      </div>
    </PageContainer>
  );
}
