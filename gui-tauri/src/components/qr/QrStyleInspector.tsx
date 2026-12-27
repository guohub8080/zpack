import {
  BookmarkPlus,
  ClipboardPaste,
  ImagePlus,
  RotateCcw,
  Trash2,
  X,
} from "lucide-react";
import { extname } from "pathe";
import { useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { ColorPicker } from "@/components/ui/ColorPicker";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { Slider } from "@/components/ui/Slider";
import { Switch } from "@/components/ui/Switch";
import { pickFiles, readImagePreviewBytes } from "@/lib/bridge";
import { pasteImageFromClipboardButton } from "@/lib/clipboardImage";
import { cn } from "@/lib/cn";
import { IMAGE_DIALOG_FILTERS } from "@/lib/mediaSpec";
import {
  BUILTIN_QR_LOGOS,
  QR_DOT_SHAPES,
  QR_EC_OPTIONS,
  QR_EYE_SHAPES,
  QR_FRAME_OPTIONS,
  QR_GRADIENT_DIRECTION_OPTIONS,
  QR_GRADIENT_PRESETS,
  QR_SOLID_SWATCHES,
  QR_TEMPLATE_PRESETS,
  QR_VERSION_OPTIONS,
  type QrBgMode,
  type QrColorMode,
  type QrContentDraft,
  type QrContentMode,
  type QrDotShape,
  type QrEyeShape,
  type QrLogoCrop,
  type QrStyleConfig,
  type SavedQrStyle,
} from "@/lib/qrSpec";
import {
  imageBytesToDataUrl,
  renderDataModulesMarkup,
  renderEyeMarkup,
} from "@/lib/qrSvgRenderer";
import { isNull } from "es-toolkit/predicate";

const CONTENT_MODE_OPTIONS: { value: QrContentMode; label: string }[] = [
  { value: "text", label: "文本 / 网址" },
  { value: "wifi", label: "Wi-Fi" },
  { value: "vcard", label: "名片" },
  { value: "email", label: "邮箱" },
  { value: "phone", label: "电话" },
];

const LOGO_CROP_OPTIONS: { value: QrLogoCrop; label: string }[] = [
  { value: "original", label: "原图" },
  { value: "rect", label: "矩形" },
  { value: "rounded", label: "圆角" },
  { value: "circle", label: "圆形" },
];

const COLOR_MODE_OPTIONS: { value: QrColorMode; label: string }[] = [
  { value: "solid", label: "纯色" },
  { value: "gradient", label: "渐变" },
  { value: "image", label: "前景图" },
];

const BG_MODE_OPTIONS: { value: QrBgMode; label: string }[] = [
  { value: "solid", label: "纯色" },
  { value: "transparent", label: "透明" },
  { value: "image", label: "背景图" },
];

/** 用于码点形状缩略图预览的迷你 5×5 样本矩阵（含连通横竖斜邻域） */
const MINI_DOT_SAMPLE = {
  version: 1,
  size: 5,
  ecLevel: "M" as const,
  rows: ["11101", "10110", "01101", "11011", "10101"],
};

function DotShapeThumb({ shape }: { shape: QrDotShape }) {
  const markup = useMemo(() => {
    const paddedSize = 14;
    const rows: string[] = [];
    for (let row = 0; row < paddedSize; row += 1) {
      let line = "";
      for (let col = 0; col < paddedSize; col += 1) {
        const sr = row - 7;
        const sc = col - 7;
        if (sr >= 0 && sr < 5 && sc >= 0 && sc < 5) {
          line += MINI_DOT_SAMPLE.rows[sr][sc];
        } else {
          line += "0";
        }
      }
      rows.push(line);
    }
    return renderDataModulesMarkup(
      { version: 1, size: paddedSize, ecLevel: "M", rows },
      shape,
      0,
      "currentColor",
      null,
    );
  }, [shape]);

  return (
    <svg
      viewBox="6.8 6.8 5.4 5.4"
      className="h-6.5 w-6.5 shrink-0 text-[var(--foreground)]"
      aria-hidden="true"
      dangerouslySetInnerHTML={{ __html: markup }}
    />
  );
}

function EyeShapeThumb({ shape }: { shape: QrEyeShape }) {
  const markup = useMemo(
    () => renderEyeMarkup(shape, 0, 0, "currentColor", "currentColor"),
    [shape],
  );
  return (
    <svg
      viewBox="-0.4 -0.4 7.8 7.8"
      className="h-6.5 w-6.5 shrink-0 text-[var(--foreground)]"
      aria-hidden="true"
      dangerouslySetInnerHTML={{ __html: markup }}
    />
  );
}

interface QrStyleInspectorProps {
  draft: QrContentDraft;
  onChangeDraft: (updater: (prev: QrContentDraft) => QrContentDraft) => void;
  style: QrStyleConfig;
  onChangeStyle: (updater: (prev: QrStyleConfig) => QrStyleConfig) => void;
  onResetStyle: () => void;
  savedStyles: SavedQrStyle[];
  onSaveCurrentStyle: (name: string) => void;
  onDeleteSavedStyle: (id: string) => void;
  onNotify: (kind: "info" | "success" | "warning" | "error", text: string) => void;
}

/**
 * 纵向堆叠的二维码参数配置面板（与全站图片/视频工作台保持一致的 `<SurfaceCard>` 分组行节奏，
 * 不使用横向小页签遮挡选项，配合左侧固定预览实时联动）。
 */
export function QrStyleInspector({
  draft,
  onChangeDraft,
  style,
  onChangeStyle,
  onResetStyle,
  savedStyles,
  onSaveCurrentStyle,
  onDeleteSavedStyle,
  onNotify,
}: QrStyleInspectorProps) {
  const [saveStyleName, setSaveStyleName] = useState("");
  const [pickingAsset, setPickingAsset] = useState<"" | "fg" | "bg" | "logo">("");

  const pickLocalImageAsDataUrl = async (
    kind: "fg" | "bg" | "logo",
    title: string,
  ): Promise<string | null> => {
    setPickingAsset(kind);
    try {
      const picked = await pickFiles({
        title,
        multiple: false,
        directory: false,
        filters: IMAGE_DIALOG_FILTERS,
      });
      if (picked.length === 0) {
        return null;
      }
      const bytes = await readImagePreviewBytes(picked[0]);
      if (bytes.byteLength === 0) {
        onNotify("error", "无法读取所选图片文件");
        return null;
      }
      return imageBytesToDataUrl(bytes, extname(picked[0]));
    } catch (error) {
      onNotify("error", `加载图片失败：${String(error)}`);
      return null;
    } finally {
      setPickingAsset("");
    }
  };

  const handlePasteLogo = async () => {
    setPickingAsset("logo");
    try {
      const clip = await pasteImageFromClipboardButton();
      if (!clip) {
        onNotify("warning", "剪贴板里没有图片");
        return;
      }
      const bytes = await readImagePreviewBytes(clip.path);
      if (bytes.byteLength === 0) {
        onNotify("error", "读取剪贴板图片失败");
        return;
      }
      const dataUrl = imageBytesToDataUrl(bytes, extname(clip.path) || "png");
      onChangeStyle((prev) => ({
        ...prev,
        logoId: "",
        logoDataUrl: dataUrl,
        ecLevel: prev.ecLevel === "L" ? "H" : prev.ecLevel,
      }));
      onNotify("success", "已粘贴自定义 Logo");
    } catch (error) {
      onNotify("error", `粘贴 Logo 失败：${String(error)}`);
    } finally {
      setPickingAsset("");
    }
  };

  const hasActiveLogo = Boolean(style.logoDataUrl || style.logoId);

  return (
    <div className="flex min-w-0 flex-col gap-4">
      {/* 1. 编码内容 */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
          <span className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
            内容类型
          </span>
          <div className="min-w-0 flex-1 overflow-x-auto">
            <SegmentedControl<QrContentMode>
              ariaLabel="内容类型"
              value={draft.mode}
              options={CONTENT_MODE_OPTIONS}
              onChange={(val) => onChangeDraft((prev) => ({ ...prev, mode: val }))}
            />
          </div>
        </div>

        {draft.mode === "text" && (
          <div className="p-4">
            <textarea
              rows={3}
              value={draft.text}
              onChange={(event) =>
                onChangeDraft((prev) => ({ ...prev, text: event.target.value }))
              }
              placeholder="输入网址、微信号、纯文本或任意多行内容…"
              aria-label="二维码文本或网址内容"
              className="w-full resize-y rounded-lg border border-[var(--border)] bg-[var(--bg)]/55 px-3 py-2 text-[13px] leading-relaxed text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:bg-[var(--surface)] focus:outline-none"
            />
            <div className="mt-1.5 flex items-center justify-between text-[11.5px] text-[var(--muted-foreground)] tabular-nums">
              <span>实时离线编码</span>
              <span>{new TextEncoder().encode(draft.text).length} 字节</span>
            </div>
          </div>
        )}

        {draft.mode === "wifi" && (
          <>
            <div className="space-y-2.5 p-4">
              <div className="flex items-center gap-3">
                <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
                  网络名称
                </span>
                <input
                  type="text"
                  value={draft.wifiSsid}
                  onChange={(event) =>
                    onChangeDraft((prev) => ({ ...prev, wifiSsid: event.target.value }))
                  }
                  placeholder="Wi-Fi SSID"
                  className="h-8.5 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
              </div>
              {draft.wifiAuth !== "nopass" && (
                <div className="flex items-center gap-3">
                  <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
                    Wi-Fi 密码
                  </span>
                  <input
                    type="text"
                    value={draft.wifiPassword}
                    onChange={(event) =>
                      onChangeDraft((prev) => ({
                        ...prev,
                        wifiPassword: event.target.value,
                      }))
                    }
                    placeholder="输入无线密码"
                    className="h-8.5 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
                  />
                </div>
              )}
            </div>
            <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
              <span className="text-[13px] text-[var(--foreground)]">加密方式</span>
              <Select
                value={draft.wifiAuth}
                onChange={(val) =>
                  onChangeDraft((prev) => ({ ...prev, wifiAuth: val }))
                }
                align="end"
                className="w-[176px]"
                options={[
                  { value: "WPA", label: "WPA / WPA2 / WPA3" },
                  { value: "WEP", label: "WEP" },
                  { value: "nopass", label: "无密码开放网络" },
                ]}
              />
            </div>
            <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
              <span className="text-[13px] text-[var(--foreground)]">隐藏 SSID 网络</span>
              <Switch
                checked={draft.wifiHidden}
                onCheckedChange={(checked) =>
                  onChangeDraft((prev) => ({ ...prev, wifiHidden: checked }))
                }
                ariaLabel="隐藏 SSID 网络"
              />
            </div>
          </>
        )}

        {draft.mode === "vcard" && (
          <div className="space-y-2.5 p-4">
            {(
              [
                { key: "vcardName", label: "姓名", placeholder: "张三" },
                { key: "vcardOrg", label: "公司 / 单位", placeholder: "选填" },
                { key: "vcardTitle", label: "职位", placeholder: "选填" },
                { key: "vcardPhone", label: "手机号", placeholder: "13800138000" },
                { key: "vcardEmail", label: "电子邮箱", placeholder: "name@example.com" },
                { key: "vcardUrl", label: "个人主页", placeholder: "https://" },
              ] as const
            ).map((field) => (
              <div key={field.key} className="flex items-center gap-3">
                <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
                  {field.label}
                </span>
                <input
                  type="text"
                  value={draft[field.key]}
                  onChange={(event) =>
                    onChangeDraft((prev) => ({ ...prev, [field.key]: event.target.value }))
                  }
                  placeholder={field.placeholder}
                  className="h-8.5 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
              </div>
            ))}
          </div>
        )}

        {draft.mode === "email" && (
          <div className="space-y-2.5 p-4">
            <div className="flex items-center gap-3">
              <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
                收件人
              </span>
              <input
                type="email"
                value={draft.emailTo}
                onChange={(event) =>
                  onChangeDraft((prev) => ({ ...prev, emailTo: event.target.value }))
                }
                placeholder="hello@example.com"
                className="h-8.5 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
            </div>
            <div className="flex items-center gap-3">
              <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
                邮件主题
              </span>
              <input
                type="text"
                value={draft.emailSubject}
                onChange={(event) =>
                  onChangeDraft((prev) => ({ ...prev, emailSubject: event.target.value }))
                }
                placeholder="选填"
                className="h-8.5 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
            </div>
            <div className="flex items-start gap-3">
              <span className="w-[76px] shrink-0 pt-2 text-[13px] text-[var(--foreground)]">
                正文内容
              </span>
              <textarea
                rows={2}
                value={draft.emailBody}
                onChange={(event) =>
                  onChangeDraft((prev) => ({ ...prev, emailBody: event.target.value }))
                }
                placeholder="选填"
                className="min-w-0 flex-1 resize-y rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
            </div>
          </div>
        )}

        {draft.mode === "phone" && (
          <div className="p-4">
            <div className="flex items-center gap-3">
              <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
                电话号码
              </span>
              <input
                type="tel"
                value={draft.phoneNumber}
                onChange={(event) =>
                  onChangeDraft((prev) => ({ ...prev, phoneNumber: event.target.value }))
                }
                placeholder="+86 13800138000"
                className="h-8.5 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
            </div>
          </div>
        )}
      </SurfaceCard>

      {/* 2. 经典模板与我的样式 */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <div className="p-4">
          <div className="mb-2.5 flex items-center justify-between">
            <span className="text-[13px] font-medium text-[var(--foreground)]">
              模板样式
            </span>
            <Button size="sm" variant="ghost" onClick={onResetStyle}>
              <RotateCcw className="h-3.5 w-3.5" />
              恢复默认
            </Button>
          </div>
          <div className="grid grid-cols-2 gap-2">
            {QR_TEMPLATE_PRESETS.map((preset) => {
              const isSelected =
                style.framePreset === preset.patch.framePreset &&
                style.dotShape === preset.patch.dotShape;
              return (
                <button
                  key={preset.id}
                  type="button"
                  onClick={() =>
                    onChangeStyle((prev) => ({
                      ...prev,
                      ...preset.patch,
                    }))
                  }
                  className={cn(
                    "flex cursor-pointer items-center gap-2.5 rounded-lg border px-3 py-2 text-left transition-colors",
                    isSelected
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_9%,var(--surface))]"
                      : "border-[var(--border)] bg-[var(--surface)] hover:bg-[var(--surface-hover)]/65",
                  )}
                >
                  <span
                    className="h-6 w-6 shrink-0 rounded-md border border-black/10 shadow-2xs"
                    style={{ backgroundColor: preset.accent }}
                  />
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-[12.5px] font-medium text-[var(--foreground)]">
                      {preset.name}
                    </div>
                    <div className="text-[11px] text-[var(--muted-foreground)]">
                      {preset.category}
                    </div>
                  </div>
                </button>
              );
            })}
          </div>
        </div>

        <div className="space-y-2.5 p-4">
          <div className="flex items-center gap-2">
            <input
              type="text"
              value={saveStyleName}
              onChange={(event) => setSaveStyleName(event.target.value)}
              placeholder="另存为我的样式（如：资产蓝标）"
              className="h-8.5 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
            />
            <Button
              variant="outline"
              size="md"
              onClick={() => {
                const label = saveStyleName.trim() || `我的样式 ${savedStyles.length + 1}`;
                onSaveCurrentStyle(label);
                setSaveStyleName("");
              }}
            >
              <BookmarkPlus className="h-3.5 w-3.5" />
              收藏当前
            </Button>
          </div>

          {savedStyles.length > 0 && (
            <div className="space-y-1.5 pt-1">
              {savedStyles.map((item) => (
                <div
                  key={item.id}
                  className="flex items-center justify-between gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)]/45 px-2.5 py-1.5"
                >
                  <button
                    type="button"
                    onClick={() => onChangeStyle(() => ({ ...item.style }))}
                    className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left"
                  >
                    <span
                      className="h-4 w-4 shrink-0 rounded-sm border border-black/10"
                      style={{
                        background:
                          item.style.colorMode === "gradient"
                            ? `linear-gradient(135deg, ${item.style.gradientStart}, ${item.style.gradientEnd})`
                            : item.style.fgColor,
                      }}
                    />
                    <span className="truncate text-[12.5px] font-medium text-[var(--foreground)]">
                      {item.name}
                    </span>
                  </button>
                  <button
                    type="button"
                    onClick={() => onDeleteSavedStyle(item.id)}
                    aria-label={`删除样式 ${item.name}`}
                    className="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--danger)]/10 hover:text-[var(--danger)]"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      </SurfaceCard>

      {/* 3. 码点与码眼形态 */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <div className="p-4">
          <div className="mb-2.5 text-[13px] font-medium text-[var(--foreground)]">
            码点形状
          </div>
          <div className="grid grid-cols-5 gap-1.5 sm:grid-cols-7">
            {QR_DOT_SHAPES.map((item) => {
              const selected = style.dotShape === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() =>
                    onChangeStyle((prev) => ({ ...prev, dotShape: item.id }))
                  }
                  className={cn(
                    "flex cursor-pointer flex-col items-center gap-1 rounded-lg border px-1 py-2 transition-colors",
                    selected
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)]/70 hover:text-[var(--foreground)]",
                  )}
                >
                  <DotShapeThumb shape={item.id} />
                  <span className="text-[11px] leading-none">{item.label}</span>
                </button>
              );
            })}
          </div>
        </div>

        <div className="p-4">
          <div className="mb-2.5 text-[13px] font-medium text-[var(--foreground)]">
            码眼形状
          </div>
          <div className="grid grid-cols-4 gap-1.5 sm:grid-cols-6">
            {QR_EYE_SHAPES.map((item) => {
              const selected = style.eyeShape === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() =>
                    onChangeStyle((prev) => ({ ...prev, eyeShape: item.id }))
                  }
                  className={cn(
                    "flex cursor-pointer flex-col items-center gap-1 rounded-lg border px-1 py-2 transition-colors",
                    selected
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)]/70 hover:text-[var(--foreground)]",
                  )}
                >
                  <EyeShapeThumb shape={item.id} />
                  <span className="text-[11px] leading-none">{item.label}</span>
                </button>
              );
            })}
          </div>
        </div>
      </SurfaceCard>

      {/* 4. 配色与背景 */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <div className="space-y-3 p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-[13px] font-medium text-[var(--foreground)]">
              码点前景色
            </span>
            <SegmentedControl<QrColorMode>
              ariaLabel="前景色模式"
              value={style.colorMode}
              options={COLOR_MODE_OPTIONS}
              onChange={(val) => onChangeStyle((prev) => ({ ...prev, colorMode: val }))}
            />
          </div>

          {style.colorMode === "solid" && (
            <div className="space-y-2.5">
              <div className="grid grid-cols-9 gap-1.5">
                {QR_SOLID_SWATCHES.map((swatch) => {
                  const active =
                    style.fgColor.toUpperCase() === swatch.hex.toUpperCase();
                  return (
                    <button
                      key={swatch.hex}
                      type="button"
                      title={swatch.label}
                      aria-label={swatch.label}
                      onClick={() =>
                        onChangeStyle((prev) => ({ ...prev, fgColor: swatch.hex }))
                      }
                      className={cn(
                        "h-6 w-full cursor-pointer rounded-md border border-black/15 transition-transform hover:scale-110",
                        active &&
                          "ring-2 ring-[var(--primary)] ring-offset-2 ring-offset-[var(--surface)]",
                      )}
                      style={{ backgroundColor: swatch.hex }}
                    />
                  );
                })}
              </div>
              <div className="flex items-center justify-between pt-0.5">
                <span className="text-[12.5px] text-[var(--muted-foreground)]">
                  自定义前景色
                </span>
                <ColorPicker
                  value={style.fgColor}
                  supportsAlpha={false}
                  onChange={(hex) =>
                    onChangeStyle((prev) => ({ ...prev, fgColor: hex || "#111827" }))
                  }
                  ariaLabel="自定义前景色"
                />
              </div>
            </div>
          )}

          {style.colorMode === "gradient" && (
            <div className="space-y-3">
              <div className="grid grid-cols-8 gap-1.5">
                {QR_GRADIENT_PRESETS.map((preset) => {
                  const active =
                    style.gradientStart.toUpperCase() === preset.start.toUpperCase() &&
                    style.gradientEnd.toUpperCase() === preset.end.toUpperCase();
                  const cssGrad =
                    preset.direction === "radial"
                      ? `radial-gradient(circle, ${preset.start}, ${preset.end})`
                      : preset.direction === "horizontal"
                        ? `linear-gradient(90deg, ${preset.start}, ${preset.end})`
                        : preset.direction === "vertical"
                          ? `linear-gradient(180deg, ${preset.start}, ${preset.end})`
                          : `linear-gradient(135deg, ${preset.start}, ${preset.end})`;
                  return (
                    <button
                      key={preset.id}
                      type="button"
                      title={preset.label}
                      aria-label={preset.label}
                      onClick={() =>
                        onChangeStyle((prev) => ({
                          ...prev,
                          gradientStart: preset.start,
                          gradientEnd: preset.end,
                          gradientDirection: preset.direction,
                        }))
                      }
                      className={cn(
                        "h-6.5 w-full cursor-pointer rounded-md border border-black/12 transition-transform hover:scale-110",
                        active &&
                          "ring-2 ring-[var(--primary)] ring-offset-2 ring-offset-[var(--surface)]",
                      )}
                      style={{ background: cssGrad }}
                    />
                  );
                })}
              </div>

              <div className="flex items-center justify-between gap-2">
                <span className="text-[12.5px] text-[var(--foreground)]">渐变起止色</span>
                <div className="flex items-center gap-2">
                  <ColorPicker
                    value={style.gradientStart}
                    supportsAlpha={false}
                    onChange={(hex) =>
                      onChangeStyle((prev) => ({
                        ...prev,
                        gradientStart: hex || "#1D4ED8",
                      }))
                    }
                    ariaLabel="渐变起始色"
                  />
                  <span className="text-[12px] text-[var(--muted-foreground)]">→</span>
                  <ColorPicker
                    value={style.gradientEnd}
                    supportsAlpha={false}
                    onChange={(hex) =>
                      onChangeStyle((prev) => ({
                        ...prev,
                        gradientEnd: hex || "#0EA5E9",
                      }))
                    }
                    ariaLabel="渐变结束色"
                  />
                </div>
              </div>
            </div>
          )}

          {style.colorMode === "image" && (
            <div className="flex items-center justify-between gap-2">
              <span className="text-[12.5px] text-[var(--muted-foreground)]">
                {style.fgImageDataUrl ? "已载入前景纹理图" : "用图片纹理填充二维码深色点"}
              </span>
              <div className="flex items-center gap-1.5">
                <Button
                  size="sm"
                  variant="outline"
                  disabled={pickingAsset === "fg"}
                  onClick={() => {
                    void pickLocalImageAsDataUrl("fg", "选择前景纹理图片").then((url) => {
                      if (url) {
                        onChangeStyle((prev) => ({ ...prev, fgImageDataUrl: url }));
                      }
                    });
                  }}
                >
                  <ImagePlus className="h-3.5 w-3.5" />
                  {style.fgImageDataUrl ? "更换图片" : "选择图片"}
                </Button>
                {style.fgImageDataUrl && (
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() =>
                      onChangeStyle((prev) => ({ ...prev, fgImageDataUrl: "" }))
                    }
                  >
                    <X className="h-3.5 w-3.5" />
                  </Button>
                )}
              </div>
            </div>
          )}
        </div>

        {style.colorMode === "gradient" && (
          <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
            <span className="text-[13px] text-[var(--foreground)]">渐变方向</span>
            <Select
              value={style.gradientDirection}
              onChange={(val) =>
                onChangeStyle((prev) => ({ ...prev, gradientDirection: val }))
              }
              align="end"
              className="w-[148px]"
              options={QR_GRADIENT_DIRECTION_OPTIONS}
            />
          </div>
        )}

        <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
          <span className="text-[13px] text-[var(--foreground)]">码眼独立配色</span>
          <Switch
            checked={style.customEyeColor}
            onCheckedChange={(checked) =>
              onChangeStyle((prev) => ({ ...prev, customEyeColor: checked }))
            }
            ariaLabel="码眼独立配色"
          />
        </div>

        {style.customEyeColor && (
          <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5">
            <div className="flex items-center gap-2">
              <span className="text-[12.5px] text-[var(--muted-foreground)]">外框</span>
              <ColorPicker
                value={style.eyeOuterColor}
                supportsAlpha={false}
                onChange={(hex) =>
                  onChangeStyle((prev) => ({
                    ...prev,
                    eyeOuterColor: hex || "#111827",
                  }))
                }
                ariaLabel="码眼外框颜色"
              />
            </div>
            <div className="flex items-center gap-2">
              <span className="text-[12.5px] text-[var(--muted-foreground)]">内芯</span>
              <ColorPicker
                value={style.eyeInnerColor}
                supportsAlpha={false}
                onChange={(hex) =>
                  onChangeStyle((prev) => ({
                    ...prev,
                    eyeInnerColor: hex || "#111827",
                  }))
                }
                ariaLabel="码眼内芯颜色"
              />
            </div>
          </div>
        )}

        <div className="space-y-3 p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-[13px] font-medium text-[var(--foreground)]">
              二维码背景
            </span>
            <SegmentedControl<QrBgMode>
              ariaLabel="二维码背景模式"
              value={style.bgMode}
              options={BG_MODE_OPTIONS}
              onChange={(val) => onChangeStyle((prev) => ({ ...prev, bgMode: val }))}
            />
          </div>

          {style.bgMode === "solid" && (
            <div className="flex items-center justify-between">
              <span className="text-[12.5px] text-[var(--muted-foreground)]">背景色</span>
              <ColorPicker
                value={style.bgColor}
                supportsAlpha={false}
                onChange={(hex) =>
                  onChangeStyle((prev) => ({ ...prev, bgColor: hex || "#FFFFFF" }))
                }
                ariaLabel="二维码背景色"
              />
            </div>
          )}

          {style.bgMode === "image" && (
            <div className="space-y-2.5">
              <div className="flex items-center justify-between gap-2">
                <span className="text-[12.5px] text-[var(--muted-foreground)]">
                  {style.bgImageDataUrl ? "已载入背景图片" : "选一张浅色背景图更易识别"}
                </span>
                <div className="flex items-center gap-1.5">
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={pickingAsset === "bg"}
                    onClick={() => {
                      void pickLocalImageAsDataUrl("bg", "选择二维码背景图片").then(
                        (url) => {
                          if (url) {
                            onChangeStyle((prev) => ({ ...prev, bgImageDataUrl: url }));
                          }
                        },
                      );
                    }}
                  >
                    <ImagePlus className="h-3.5 w-3.5" />
                    {style.bgImageDataUrl ? "更换" : "选择图片"}
                  </Button>
                  {style.bgImageDataUrl && (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() =>
                        onChangeStyle((prev) => ({ ...prev, bgImageDataUrl: "" }))
                      }
                    >
                      <X className="h-3.5 w-3.5" />
                    </Button>
                  )}
                </div>
              </div>
              <div className="flex items-center gap-3">
                <span className="w-[76px] shrink-0 text-[12.5px] text-[var(--muted-foreground)]">
                  背景不透明
                </span>
                <div className="min-w-0 flex-1">
                  <Slider
                    value={style.bgImageOpacity}
                    min={15}
                    max={100}
                    step={5}
                    onChange={(val) =>
                      onChangeStyle((prev) => ({ ...prev, bgImageOpacity: val }))
                    }
                    ariaLabel="背景图不透明度"
                  />
                </div>
                <span className="w-10 shrink-0 text-right font-mono text-[12px] tabular-nums text-[var(--muted-foreground)]">
                  {style.bgImageOpacity}%
                </span>
              </div>
            </div>
          )}
        </div>

        <div className="flex items-center gap-3 px-4 py-2.5">
          <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
            码区圆角
          </span>
          <div className="min-w-0 flex-1">
            <Slider
              value={style.bgCornerRadius}
              min={0}
              max={36}
              step={2}
              onChange={(val) =>
                onChangeStyle((prev) => ({ ...prev, bgCornerRadius: val }))
              }
              ariaLabel="二维码圆角"
            />
          </div>
          <span className="w-10 shrink-0 text-right font-mono text-[12px] tabular-nums text-[var(--muted-foreground)]">
            {style.bgCornerRadius}px
          </span>
        </div>
      </SurfaceCard>

      {/* 5. 中心 Logo */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <div className="space-y-3 p-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-[13px] font-medium text-[var(--foreground)]">
              中心 Logo
            </span>
            <div className="flex items-center gap-1.5">
              <Button
                size="sm"
                variant="outline"
                disabled={pickingAsset === "logo"}
                onClick={() => {
                  void pickLocalImageAsDataUrl("logo", "选择中心 Logo 图片").then((url) => {
                    if (url) {
                      onChangeStyle((prev) => ({
                        ...prev,
                        logoId: "",
                        logoDataUrl: url,
                        ecLevel: prev.ecLevel === "L" ? "H" : prev.ecLevel,
                      }));
                    }
                  });
                }}
              >
                <ImagePlus className="h-3.5 w-3.5" />
                上传图片
              </Button>
              <Button
                size="sm"
                variant="outline"
                disabled={pickingAsset === "logo"}
                onClick={() => void handlePasteLogo()}
              >
                <ClipboardPaste className="h-3.5 w-3.5" />
                粘贴
              </Button>
            </div>
          </div>

          <div className="grid grid-cols-4 gap-1.5 sm:grid-cols-6">
            <button
              type="button"
              onClick={() =>
                onChangeStyle((prev) => ({ ...prev, logoId: "", logoDataUrl: "" }))
              }
              className={cn(
                "flex cursor-pointer flex-col items-center justify-center gap-1 rounded-lg border px-1 py-2 transition-colors",
                !hasActiveLogo
                  ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] text-[var(--primary)]"
                  : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
              )}
            >
              <X className="h-5.5 w-5.5 opacity-65" />
              <span className="text-[11px] leading-none">无</span>
            </button>

            {BUILTIN_QR_LOGOS.map((item) => {
              const selected = !style.logoDataUrl && style.logoId === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  onClick={() =>
                    onChangeStyle((prev) => ({
                      ...prev,
                      logoId: item.id,
                      logoDataUrl: "",
                      ecLevel: prev.ecLevel === "L" ? "H" : prev.ecLevel,
                    }))
                  }
                  className={cn(
                    "flex cursor-pointer flex-col items-center gap-1 rounded-lg border px-1 py-2 transition-colors",
                    selected
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  <img
                    src={item.dataUrl}
                    alt={item.label}
                    className="h-5.5 w-5.5 rounded-sm object-contain"
                  />
                  <span className="text-[11px] leading-none">{item.label}</span>
                </button>
              );
            })}
          </div>
        </div>

        {hasActiveLogo && (
          <>
            <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-2.5">
              <span className="text-[13px] text-[var(--foreground)]">裁剪形态</span>
              <SegmentedControl<QrLogoCrop>
                ariaLabel="Logo 裁剪形态"
                value={style.logoCrop}
                options={LOGO_CROP_OPTIONS}
                onChange={(val) => onChangeStyle((prev) => ({ ...prev, logoCrop: val }))}
              />
            </div>

            <div className="flex items-center gap-3 px-4 py-2.5">
              <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
                Logo 占比
              </span>
              <div className="min-w-0 flex-1">
                <Slider
                  value={style.logoScale}
                  min={12}
                  max={28}
                  step={1}
                  onChange={(val) =>
                    onChangeStyle((prev) => ({ ...prev, logoScale: val }))
                  }
                  ariaLabel="Logo 占比"
                />
              </div>
              <span className="w-10 shrink-0 text-right font-mono text-[12px] tabular-nums text-[var(--muted-foreground)]">
                {style.logoScale}%
              </span>
            </div>

            <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
              <span className="text-[13px] text-[var(--foreground)]">
                中心挖空留白保护
              </span>
              <Switch
                checked={style.logoKnockout}
                onCheckedChange={(checked) =>
                  onChangeStyle((prev) => ({ ...prev, logoKnockout: checked }))
                }
                ariaLabel="中心挖空留白保护"
              />
            </div>

            {style.ecLevel === "L" && (
              <div className="flex items-center justify-between gap-2 px-4 py-2 text-[12px] text-amber-600 dark:text-amber-400">
                <span>带 Logo 时容错 L 易影响扫码识别</span>
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() => onChangeStyle((prev) => ({ ...prev, ecLevel: "H" }))}
                >
                  切至 H (30%)
                </Button>
              </div>
            )}
          </>
        )}
      </SurfaceCard>

      {/* 6. 外框与标签文字 */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
          <span className="text-[13px] font-medium text-[var(--foreground)]">
            外框与标牌
          </span>
          <Select
            value={style.framePreset}
            onChange={(val) =>
              onChangeStyle((prev) => ({ ...prev, framePreset: val }))
            }
            align="end"
            className="w-[208px]"
            options={QR_FRAME_OPTIONS}
          />
        </div>

        {style.framePreset !== "none" && (
          <>
            <div className="flex items-center justify-between gap-3 px-4 py-2.5">
              <span className="text-[13px] text-[var(--foreground)]">外框主题色</span>
              <ColorPicker
                value={style.frameAccentColor}
                supportsAlpha={false}
                onChange={(hex) =>
                  onChangeStyle((prev) => ({
                    ...prev,
                    frameAccentColor: hex || "#111827",
                  }))
                }
                ariaLabel="外框主题色"
              />
            </div>

            <div className="space-y-2.5 p-4">
              <div className="flex items-center gap-3">
                <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
                  主标题
                </span>
                <input
                  type="text"
                  value={style.frameTitle}
                  onChange={(event) =>
                    onChangeStyle((prev) => ({ ...prev, frameTitle: event.target.value }))
                  }
                  placeholder="扫码查看详情"
                  className="h-8.5 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
              </div>

              {(style.framePreset === "horizontal-card" ||
                style.framePreset === "wechat-mp" ||
                style.framePreset === "vertical-poster" ||
                style.framePreset === "doc-top-bar") && (
                <div className="flex items-center gap-3">
                  <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
                    副标题说明
                  </span>
                  <input
                    type="text"
                    value={style.frameSubtitle}
                    onChange={(event) =>
                      onChangeStyle((prev) => ({
                        ...prev,
                        frameSubtitle: event.target.value,
                      }))
                    }
                    placeholder="可写资产编号、用途或扫码说明"
                    className="h-8.5 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
                  />
                </div>
              )}

              {style.framePreset !== "soft-blue" && style.framePreset !== "dark-badge" && (
                <div className="flex items-center gap-3">
                  <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
                    底部标注
                  </span>
                  <input
                    type="text"
                    value={style.frameFooter}
                    onChange={(event) =>
                      onChangeStyle((prev) => ({
                        ...prev,
                        frameFooter: event.target.value,
                      }))
                    }
                    placeholder="微信 / 浏览器扫一扫"
                    className="h-8.5 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
                  />
                </div>
              )}
            </div>
          </>
        )}
      </SurfaceCard>

      {/* 7. 编码规格 */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
          <span className="text-[13px] text-[var(--foreground)]">容错等级</span>
          <Select
            value={style.ecLevel}
            onChange={(val) =>
              onChangeStyle((prev) => ({ ...prev, ecLevel: val }))
            }
            align="end"
            minMenuWidth={308}
            className="w-[292px]"
            options={QR_EC_OPTIONS}
          />
        </div>

        <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
          <span className="text-[13px] text-[var(--foreground)]">锁定码版本</span>
          <Select
            value={isNull(style.lockedVersion) ? "auto" : String(style.lockedVersion)}
            onChange={(val) =>
              onChangeStyle((prev) => ({
                ...prev,
                lockedVersion: val === "auto" ? null : Number.parseInt(val, 10),
              }))
            }
            align="end"
            minMenuWidth={292}
            className="w-[292px]"
            options={QR_VERSION_OPTIONS}
          />
        </div>

        <div className="flex items-center gap-3 px-4 py-2.5">
          <span className="w-[76px] shrink-0 text-[13px] text-[var(--foreground)]">
            码边距静区
          </span>
          <div className="min-w-0 flex-1">
            <Slider
              value={style.margin}
              min={0}
              max={6}
              step={1}
              onChange={(val) =>
                onChangeStyle((prev) => ({ ...prev, margin: val }))
              }
              ariaLabel="二维码静区边距"
            />
          </div>
          <span className="w-12 shrink-0 text-right font-mono text-[12px] tabular-nums text-[var(--muted-foreground)]">
            {style.margin} 格
          </span>
        </div>
      </SurfaceCard>
    </div>
  );
}
