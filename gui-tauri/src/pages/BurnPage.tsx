import { Disc3, Network, RefreshCw, TriangleAlert } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { Slider } from "@/components/ui/Slider";
import { useApp } from "@/context/AppContext";
import { inspectStorageLocation, pickFiles, runBriefCommand } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import {
  displayLeafName,
  humanSize,
  sanitizeVolumeId,
  volumeIdIsMangled,
} from "@/lib/format";
import { BURN_SPEEDS, type BurnDevice, type BurnWriteMode } from "@/types/app";

/** 视为直接刻录镜像的扩展名（已内置文件系统与卷标，不支持重设卷标） */
const DISC_IMAGE_EXTENSIONS = new Set(["iso", "img", "bin"]);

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
      return "空白";
    case "appendable":
      return "可追加";
    case "full":
      return "已满";
    case "no-media":
      return "无介质";
    default:
      return "";
  }
}

function deviceLabel(device: BurnDevice): string {
  const combined = `${device.vendor} ${device.product}`.trim();
  const baseName = combined || device.path || "刻录机";
  let label = `${device.index + 1} · ${baseName}`;
  if (device.media) {
    label += ` · ${device.media}`;
  }
  const note = statusNote(device.status);
  if (note) {
    label += `（${note}）`;
  }
  return label;
}

function deviceErasable(device: BurnDevice | undefined): boolean {
  if (!device) {
    return false;
  }
  return (
    (device.media.includes("RW") || device.media.includes("RE")) &&
    device.media !== "DVD+RW"
  );
}

function deviceCaution(device: BurnDevice | undefined): string | null {
  if (!device) {
    return null;
  }
  if (device.status === "no-media") {
    return "这台刻录机里没有光盘——放好盘后点击「刷新」";
  }
  if (device.status === "full") {
    return deviceErasable(device)
      ? "这张盘已经写满——要继续写入请先勾选下方「先擦空再烧」，或更换光盘"
      : "这张盘已经写满且不可擦除——请更换新光盘后点击「刷新」";
  }
  return null;
}

export function BurnPage() {
  const { burnState, setBurnState, addBurnPaths, launchTask } = useApp();
  const [submitting, setSubmitting] = useState(false);
  const [hasNetworkSource, setHasNetworkSource] = useState(false);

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
        const record = (rawItem ?? {}) as Record<string, unknown>;
        return {
          index: typeof record.index === "number" ? record.index : idx,
          path: typeof record.path === "string" ? record.path : "",
          vendor: typeof record.vendor === "string" ? record.vendor : "",
          product: typeof record.product === "string" ? record.product : "",
          media: typeof record.media === "string" ? record.media : "",
          status: typeof record.status === "string" ? record.status : "",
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
            : (devices[0]?.index ?? 0),
          probing: false,
          probeFailed: false,
          probeError: "",
        };
      });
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
      burnState.devices.find((item) => item.index === burnState.selectedDeviceIndex) ??
      burnState.devices[0],
    [burnState.devices, burnState.selectedDeviceIndex],
  );

  const erasable = deviceErasable(selectedDevice);
  const caution = deviceCaution(selectedDevice);
  const holdsDiscImage =
    burnState.entries.length === 1 &&
    isDiscImageEntry(burnState.entries[0].path, burnState.entries[0].isDir);
  const appendingExistingDisc =
    selectedDevice?.status === "appendable" &&
    burnState.writeMode === "multi" &&
    !(erasable && burnState.blankBeforeBurn);
  const volumeIdDisabled = holdsDiscImage || appendingExistingDisc;

  const totalBytes = useMemo(
    () => burnState.entries.reduce((acc, item) => acc + (item.size ?? 0), 0),
    [burnState.entries],
  );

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
    if (burnState.devices.length > 0) {
      return "";
    }
    if (burnState.probing) {
      return "正在检测刻录机…";
    }
    if (burnState.probeFailed) {
      return "刻录机检测失败";
    }
    return "未检测到刻录机";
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
      const speed = BURN_SPEEDS[burnState.speedStep]?.value ?? 0;
      if (speed > 0) {
        args.push("--speed", String(speed));
      }
      args.push("--mode", burnState.writeMode);
      if (erasable && burnState.blankBeforeBurn) {
        args.push("--blank");
      }
      const trimmedVol = burnState.volumeId.trim();
      if (!volumeIdDisabled && trimmedVol) {
        args.push("--volid", trimmedVol);
      }

      const title =
        inputs.length === 1
          ? `刻录 ${displayLeafName(inputs[0])}`
          : `刻录 ${inputs.length} 项`;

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

  const deviceHint =
    burnState.devices.length > 0
      ? `检测到 ${burnState.devices.length} 台光驱`
      : burnState.probing
        ? "正在扫描光驱…"
        : burnState.probeFailed
          ? "检测失败"
          : "未检测到刻录机";

  const mangledVol = volumeIdIsMangled(burnState.volumeId);

  return (
    <PageContainer size="lg" className="flex flex-col gap-5">
      {/* 刻录内容区 */}
      {burnState.entries.length === 0 ? (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-4 py-3.5 shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
          <div className="min-w-0">
            <div className="text-[13.5px] font-medium text-[var(--foreground)]">
              拖入文件、文件夹或单个 ISO 镜像
            </div>
            <div className="mt-0.5 text-[12px] text-[var(--muted-foreground)]">
              支持普通文件、文件夹，或直接刻录单个 ISO 镜像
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
              待刻录{" "}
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

      {/* 刻录机与参数卡片（贯穿式细线分隔） */}
      <SurfaceCard className="overflow-hidden divide-y divide-[var(--border)]">
        <FieldRow label="刻录机" hint={deviceHint}>
          <div className="space-y-2">
            <div className="flex items-center gap-2">
              <Select<string>
                disabled={burnState.devices.length === 0}
                value={String(selectedDevice?.index ?? 0)}
                ariaLabel="选择刻录机"
                className="min-w-0 flex-1"
                placeholder={burnState.probing ? "正在检测刻录机…" : "未检测到可用刻录机"}
                options={burnState.devices.map((device) => ({
                  value: String(device.index),
                  label: deviceLabel(device),
                }))}
                onChange={(rawIndex) =>
                  setBurnState((prev) => ({
                    ...prev,
                    selectedDeviceIndex: Number(rawIndex),
                  }))
                }
              />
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
              ? "之后仍可继续追加写入"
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
              {BURN_SPEEDS[burnState.speedStep]?.label ?? "自动"}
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
                    ? "沿用原盘卷标"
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
            <label
              data-clickable="true"
              className="inline-flex items-center gap-2.5 pt-0.5 text-[13px] text-[var(--foreground)] select-none"
            >
              <input
                type="checkbox"
                checked={burnState.blankBeforeBurn}
                onChange={(event) =>
                  setBurnState((prev) => ({
                    ...prev,
                    blankBeforeBurn: event.target.checked,
                  }))
                }
                className="h-4 w-4 rounded accent-[var(--primary)]"
              />
              <span>写入前快速擦除可重写光盘</span>
            </label>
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
