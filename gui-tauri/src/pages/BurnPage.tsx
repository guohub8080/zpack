import { Radio } from "@base-ui/react/radio";
import { RadioGroup } from "@base-ui/react/radio-group";
import { Disc3, Lock, Network, RefreshCw, TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { Checkbox } from "@/components/ui/Checkbox";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Slider } from "@/components/ui/Slider";
import { useApp } from "@/context/AppContext";
import {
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
  type BurnDevice,
  type BurnWriteMode,
  type DiscExistingEntry,
  type DiscExistingSummary,
} from "@/types/app";
import { isBrowser, isNull, isNumber, isString } from "es-toolkit/predicate";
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

function deviceOverwritable(device: BurnDevice | undefined): boolean {
  if (!device) {
    return false;
  }
  return (
    device.media === "DVD+RW" ||
    device.media === "DVD+RW DL" ||
    device.media === "DVD-RAM"
  );
}

function deviceErasable(device: BurnDevice | undefined): boolean {
  if (!device) {
    return false;
  }
  return (
    (device.media.includes("RW") || device.media.includes("RE")) &&
    !deviceOverwritable(device)
  );
}

function deviceCaution(
  device: BurnDevice | undefined,
  erasable: boolean,
  overwritable: boolean,
  blankBeforeBurn: boolean,
  holdsDiscImage: boolean,
  isMacHost: boolean,
): string | null {
  if (!device) {
    return null;
  }
  if (device.status === "no-media") {
    return "所选刻录机内未检测到光盘（可能未放入光盘，或托盘打开后尚未合上）——放好光盘并合上托盘后点击右侧「刷新」";
  }
  if (device.status === "full" && !overwritable && !(erasable && blankBeforeBurn)) {
    return erasable
      ? "这张可擦写光盘已写满——如需重新写入，请勾选下方「先擦空再烧」或更换光盘"
      : "这张光盘已封盘写满且不可擦除——请更换空白或可追加光盘后点击「刷新」";
  }
  if (
    isMacHost &&
    device.status === "appendable" &&
    !overwritable &&
    !(erasable && blankBeforeBurn)
  ) {
    return erasable
      ? "这张可擦写光盘已有历史刻录区段，macOS 系统刻录框架（DiscRecording）不支持多区段续刻——请勾选下方「先擦空再烧」重新写入，或更换空白光盘"
      : "这张光盘已有历史刻录区段，macOS 系统刻录框架（DiscRecording）不支持多区段续刻（Windows 端通过 IMAPI2 原生支持）——请更换空白光盘后点击「刷新」";
  }
  if (
    holdsDiscImage &&
    device.status === "appendable" &&
    !overwritable &&
    !(erasable && blankBeforeBurn)
  ) {
    return erasable
      ? "直接刻录 ISO/IMG 镜像需整盘写入——请勾选下方「先擦空再烧」，或改放普通文件追加写入"
      : "直接刻录 ISO/IMG 镜像需使用空白光盘；向已有内容的光盘续刻请放入普通文件或文件夹";
  }
  return null;
}

function formatExistingEntrySize(entry: DiscExistingEntry): string {
  if (entry.isDir) {
    if (!isNull(entry.size) && entry.size > 0) {
      return humanSize(entry.size);
    }
    return "文件夹";
  }
  return humanSize(defaultTo(entry.size, 0));
}

export function BurnPage() {
  const { engineInfo, burnState, setBurnState, addBurnPaths, launchTask } = useApp();
  const isMacHost =
    engineInfo?.os === "macos" ||
    (!engineInfo?.os &&
      isBrowser() &&
      /Mac/i.test(navigator.userAgent));
  const [submitting, setSubmitting] = useState(false);
  const [hasNetworkSource, setHasNetworkSource] = useState(false);
  const [probeGeneration, setProbeGeneration] = useState(0);
  const [discSummary, setDiscSummary] = useState<DiscExistingSummary>(EMPTY_DISC_SUMMARY);
  const [discLoading, setDiscLoading] = useState(false);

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

  const overwritable = deviceOverwritable(selectedDevice);
  const erasable = deviceErasable(selectedDevice);
  const willEraseExisting = Boolean(erasable && burnState.blankBeforeBurn);
  const holdsDiscImage =
    burnState.entries.length === 1 &&
    isDiscImageEntry(burnState.entries[0].path, burnState.entries[0].isDir);
  const macMultisessionBlocked = Boolean(
    isMacHost &&
      selectedDevice?.status === "appendable" &&
      !overwritable &&
      !willEraseExisting,
  );
  const caution = deviceCaution(
    selectedDevice,
    erasable,
    overwritable,
    burnState.blankBeforeBurn,
    holdsDiscImage,
    isMacHost,
  );

  const discHasExistingContent = Boolean(
    selectedDevice &&
      (selectedDevice.status === "appendable" ||
        selectedDevice.status === "full" ||
        discSummary.hasContent),
  );

  const appendingExistingDisc =
    !isMacHost &&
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
    if (willEraseExisting || overwritable) {
      return defaultTo(discTotalBytes, discFreeBytes);
    }
    if (selectedDevice.status === "blank") {
      return defaultTo(discFreeBytes, discTotalBytes);
    }
    if (selectedDevice.status === "appendable") {
      return discFreeBytes;
    }
    return 0;
  }, [discFreeBytes, discTotalBytes, overwritable, selectedDevice, willEraseExisting]);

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

  // 检测本次新增顶层项是否与光盘已有条目同名（Windows 多区段续刻会自动合并文件夹、文件加 -2 避让，提前温和提示）
  const overlappingExistingNames = useMemo(() => {
    if (!appendingExistingDisc || discSummary.entries.length === 0 || burnState.entries.length === 0) {
      return [];
    }
    const existingSet = new Set(
      discSummary.entries.map((entry) => entry.name.toLowerCase()),
    );
    const hits: string[] = [];
    for (const pending of burnState.entries) {
      const leaf = displayLeafName(pending.path);
      if (leaf && existingSet.has(leaf.toLowerCase()) && !hits.includes(leaf)) {
        hits.push(leaf);
      }
    }
    return hits;
  }, [appendingExistingDisc, burnState.entries, discSummary.entries]);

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
    setBurnState((prev) => ({
      ...prev,
      entries: prev.entries.filter((item) => item.path !== targetPath),
    }));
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
      return "未检测到光盘（请放盘或合上托盘）";
    }
    if (selectedDevice?.status === "full" && !overwritable && !willEraseExisting) {
      return erasable ? "光盘已满，请先勾选先擦空再烧" : "光盘已封盘，请更换光盘";
    }
    if (macMultisessionBlocked) {
      return erasable
        ? "macOS 不支持续刻，请先勾选先擦空再烧"
        : "macOS 不支持多区段续刻，请换空白光盘";
    }
    if (
      holdsDiscImage &&
      selectedDevice?.status === "appendable" &&
      !overwritable &&
      !willEraseExisting
    ) {
      return "刻录镜像需空白光盘（或先擦空）";
    }
    if (exceedsDiscCapacity) {
      return "待刻内容超出光盘可用空间";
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
                  卷标 {discSummary.volumeLabel}
                </span>
              )}
              {discSummary.totalCount > 0 && (
                <span className="tabular-nums">
                  · 共 {discSummary.totalCount} 项
                </span>
              )}
              {!isNull(existingEntriesBytes) && (
                <span className="font-mono tabular-nums">
                  · 已占 {humanSize(existingEntriesBytes)}
                </span>
              )}
              {!isNull(discTotalBytes) && discTotalBytes > 0 && (
                <span className="font-mono tabular-nums">
                  · 总容量 {humanSize(discTotalBytes)}
                </span>
              )}
              {selectedDevice.status === "appendable" &&
                !willEraseExisting &&
                !isNull(discFreeBytes) &&
                discFreeBytes > 0 && (
                  <span className="font-mono tabular-nums">
                    · 剩余可用 {humanSize(discFreeBytes)}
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
                ? "已勾选先擦空 · 开刻前将清空原有内容"
                : "盘内已有 · 灰色只读不可操作"}
            </span>
          </div>

          <div
            aria-disabled="true"
            className="overflow-hidden rounded-xl border border-dashed border-[var(--border)] bg-[var(--surface-hover)]/45"
          >
            {discLoading ? (
              <div className="flex select-none items-center gap-2.5 px-3 py-2.5 text-[12px] text-[var(--muted-foreground)] opacity-75">
                <RefreshCw className="h-3.5 w-3.5 shrink-0 animate-spin" aria-hidden="true" />
                <span>正在读取光盘已有内容…</span>
              </div>
            ) : discSummary.entries.length > 0 ? (
              <ul className="max-h-48 divide-y divide-[var(--border)]/70 overflow-y-auto">
                {discSummary.entries.map((entry) => (
                  <li
                    key={`${entry.isDir ? "d" : "f"}:${entry.name}`}
                    className="flex cursor-not-allowed select-none items-center gap-2.5 px-3 py-2 opacity-65"
                  >
                    <ArtIcon
                      kind={entry.isDir ? "folder" : "file"}
                      className="h-[16px] w-[16px] shrink-0 opacity-70 grayscale"
                    />
                    <div
                      className={cn(
                        "min-w-0 flex-1 break-all font-mono text-[12px] leading-relaxed text-[var(--muted-foreground)]",
                        willEraseExisting && "line-through",
                      )}
                    >
                      {entry.name}
                    </div>
                    <div className="flex shrink-0 items-center gap-2">
                      <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
                        {formatExistingEntrySize(entry)}
                      </span>
                      <span className="rounded bg-[var(--border)]/75 px-1.5 py-0.5 text-[10.5px] font-medium text-[var(--muted-foreground)]">
                        {willEraseExisting ? "待擦除" : "已有"}
                      </span>
                    </div>
                  </li>
                ))}
                {discSummary.totalCount > discSummary.entries.length && (
                  <li className="cursor-not-allowed select-none px-3 py-2 text-[11.5px] text-[var(--muted-foreground)] opacity-65">
                    …光盘根目录另有 {discSummary.totalCount - discSummary.entries.length} 项已有内容（只读）
                  </li>
                )}
              </ul>
            ) : (
              <div className="flex cursor-not-allowed select-none items-center justify-between gap-2.5 px-3 py-2.5 text-[12px] text-[var(--muted-foreground)] opacity-70">
                <span className="inline-flex items-center gap-2">
                  <Disc3 className="h-3.5 w-3.5 shrink-0 opacity-75" aria-hidden="true" />
                  <span>
                    这张{selectedDevice.media ? ` ${selectedDevice.media} ` : ""}光盘已存在历史刻录区段（只读，不可在此修改或移除）
                  </span>
                </span>
                <span className="shrink-0 rounded bg-[var(--border)]/75 px-1.5 py-0.5 text-[10.5px] font-medium text-[var(--muted-foreground)]">
                  {willEraseExisting ? "待擦除" : "已有"}
                </span>
              </div>
            )}
          </div>
        </section>
      )}

      {/* 分区二：本次待刻录内容区（与上方灰色已有内容明确分开，可正常添加与移除） */}
      <section aria-label="本次待刻录内容" className="space-y-2.5">
        {discHasExistingContent && burnState.entries.length === 0 && (
          <div className="text-[12.5px] font-medium text-[var(--foreground)]">
            {appendingExistingDisc ? "本次新增刻录内容" : "本次待刻录内容"}
          </div>
        )}

        {burnState.entries.length === 0 ? (
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-4 py-3.5 shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
            <div className="min-w-0">
              <div className="text-[13.5px] font-medium text-[var(--foreground)]">
                {appendingExistingDisc
                  ? "拖入本次要追加刻录的文件或文件夹"
                  : "拖入文件、文件夹或单个 ISO 镜像"}
              </div>
              <div className="mt-0.5 text-[12px] text-[var(--muted-foreground)]">
                {appendingExistingDisc
                  ? "将作为新区段续刻写入，上方灰色的光盘已有内容会原样保留"
                  : "支持普通文件、文件夹，或直接刻录单个 ISO 镜像"}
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
                {discHasExistingContent
                  ? appendingExistingDisc
                    ? "本次新增待刻录 "
                    : "本次待刻录 "
                  : "待刻录 "}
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

            {overlappingExistingNames.length > 0 && (
              <div className="rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/55 px-3 py-2 text-[12px] text-[var(--muted-foreground)]">
                光盘中已存在同名项（
                <span className="font-mono text-[var(--foreground)]">
                  {overlappingExistingNames.slice(0, 3).join("、")}
                  {overlappingExistingNames.length > 3
                    ? ` 等 ${overlappingExistingNames.length} 项`
                    : ""}
                </span>
                ）：续刻时同名文件夹会自动合并，同名文件自动加 <span className="font-mono">-2</span> 后缀避让，不覆盖原有数据
              </div>
            )}

            {hasNetworkSource && (
              <div className="flex items-center gap-2 rounded-lg border border-[color-mix(in_srgb,var(--primary)_26%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_7%,var(--surface))] px-3 py-2 text-[12px] text-[var(--muted-foreground)]">
                <Network className="h-3.5 w-3.5 shrink-0 text-[var(--primary)]" />
                <span>
                  检测到网络共享（SMB）内容：开始刻录前将自动完整缓存至本机临时目录，确保激光烧录阶段不断流、不废盘
                </span>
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
                return (
                  <div className="space-y-1.5 rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/35 px-3 py-2">
                    <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px] text-[var(--muted-foreground)]">
                      <span className="font-mono tabular-nums">
                        {activeUsedBytes > 0 ? (
                          <>
                            已占 <strong className="font-medium text-[var(--foreground)]">{humanSize(activeUsedBytes)}</strong>
                            {" / "}总容量 {humanSize(discTotalBytes)}
                          </>
                        ) : (
                          <>
                            总容量 <strong className="font-medium text-[var(--foreground)]">{humanSize(discTotalBytes)}</strong>
                            {willEraseExisting && "（擦空后全盘可用）"}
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
                              ? `可用 ${humanSize(effectiveAvailableBytes)}`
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
                  </div>
                );
              })()}

            {exceedsDiscCapacity && !isNull(effectiveAvailableBytes) && (
              <div className="flex items-center gap-2 rounded-lg border border-[color-mix(in_srgb,var(--danger)_35%,var(--border))] bg-[var(--danger-hover)] px-3 py-2 text-[12px] text-[var(--danger)]">
                <TriangleAlert className="h-3.5 w-3.5 shrink-0" />
                <span>
                  待刻内容（{humanSize(totalBytes)}）超过当前光盘可用容量（{humanSize(effectiveAvailableBytes)}），请精简内容或更换更大容量光盘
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
          label="写入模式"
          hint={
            burnState.writeMode === "multi"
              ? isMacHost
                ? "刻完不封盘（可在 Windows 端继续追加写入）"
                : "之后仍可继续追加写入"
              : "刻完封盘，老播放机和车机兼容最好"
          }
        >
          <SegmentedControl<BurnWriteMode>
            value={burnState.writeMode}
            onChange={(writeMode) => setBurnState((prev) => ({ ...prev, writeMode }))}
            options={[
              { value: "multi", label: "可追加" },
              { value: "mastered", label: "一次性烧录" },
            ]}
          />
        </FieldRow>

        <FieldRow label="刻录速度" hint="速度过快可能引发兼容问题">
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

        <FieldRow label="光盘卷标" hint="光盘显示名称">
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
                      ? `沿用原盘卷标（${discSummary.volumeLabel}）`
                      : "沿用原盘卷标"
                    : "如 BACKUP_2026"
              }
              className="h-8.5 w-full rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none disabled:cursor-not-allowed disabled:bg-[var(--surface-hover)]/70 disabled:text-[var(--muted-foreground)] disabled:opacity-65 sm:max-w-xs"
            />
            {!volumeIdDisabled && mangledVol && (
              <p className="text-[11.5px] text-[var(--warning)]">
                仅支持大写字母、数字与下划线（30 字内），实际写入：
                <span className="font-mono font-semibold">
                  {sanitizeVolumeId(burnState.volumeId)}
                </span>
              </p>
            )}
          </div>
        </FieldRow>

        {erasable && selectedDevice && (
          <FieldRow
            label="先擦空再烧"
            hint={`清空这张 ${selectedDevice.media} 后重新写入`}
          >
            <Checkbox
              checked={burnState.blankBeforeBurn}
              onCheckedChange={(blankBeforeBurn) =>
                setBurnState((prev) => ({
                  ...prev,
                  blankBeforeBurn,
                }))
              }
              label="写入前快速擦除可重写光盘"
              className="pt-0.5"
            />
          </FieldRow>
        )}
      </SurfaceCard>

      {/* 底部操作条（与全站左侧成对主行动行统一） */}
      <div className="flex items-center gap-2.5 pt-1">
        {burnState.entries.length > 0 && (
          <Button
            variant="danger-outline"
            size="lg"
            onClick={() => setBurnState((prev) => ({ ...prev, entries: [] }))}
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
