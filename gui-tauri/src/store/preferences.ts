import { atomWithStorage, createJSONStorage } from "jotai/utils";
import type {
  ContentAlign,
  DonePolicy,
  MaxConcurrentTasks,
  ThemeMode,
  UiScaleKey,
} from "@/types/app";
import { isBrowser } from "es-toolkit/predicate";

/** 旧版单键 localStorage 设置键（首次迁移后平滑沿用旧偏好） */
const LEGACY_SETTINGS_KEY = "zpack.tauri.settings.v1";

/** Jotai 持久化键：深浅主题 */
const THEME_STORAGE_KEY = "zpack.pref.theme";

/** Jotai 持久化键：全局界面缩放 */
const SCALE_STORAGE_KEY = "zpack.pref.scale";

/** Jotai 持久化键：任务完成后动作 */
const DONE_POLICY_STORAGE_KEY = "zpack.pref.donePolicy";

/** Jotai 持久化键：页面内容水平对齐方式（居左 / 居中） */
const CONTENT_ALIGN_STORAGE_KEY = "zpack.pref.contentAlign";

/** Jotai 持久化键：图片预览框自定义宽高 */
const IMAGE_PREVIEW_SIZE_STORAGE_KEY = "zpack.pref.imagePreviewSize";

/** Jotai 持久化键：视频剪辑预览监视器自定义高度 */
const VIDEO_PREVIEW_HEIGHT_STORAGE_KEY = "zpack.pref.videoPreviewHeight";

/** Jotai 持久化键：音频裁剪波形台自定义高度 */
const AUDIO_PREVIEW_HEIGHT_STORAGE_KEY = "zpack.pref.audioPreviewHeight";

/** Jotai 持久化键：最大并发后台任务数（1 / 2 / 4） */
const MAX_CONCURRENT_TASKS_STORAGE_KEY = "zpack.pref.maxConcurrentTasks";

/** Jotai 持久化键：侧栏已折叠分组标题列表 */
const SIDEBAR_COLLAPSED_GROUPS_STORAGE_KEY = "zpack.pref.sidebarCollapsedGroups";

/** localStorage 持久化键：处理台任务历史记录 */
export const TASK_HISTORY_STORAGE_KEY = "zpack.tasks.history.v1";

/** 图片预览框默认高度（px） */
export const DEFAULT_IMAGE_PREVIEW_HEIGHT = 220;

/** 视频剪辑预览框默认高度（px） */
export const DEFAULT_VIDEO_PREVIEW_HEIGHT = 340;

/** 音频裁剪波形区默认高度（px） */
export const DEFAULT_AUDIO_PREVIEW_HEIGHT = 128;

export interface StoredImagePreviewSize {
  width: number | null;
  height: number;
}

interface LegacySettingsSnapshot {
  theme: ThemeMode;
  scale: UiScaleKey | null;
  donePolicy: DonePolicy;
}

/** 仅在初始化时读取旧版设置快照作为初始值，避免已有用户丢失偏好 */
function readLegacyDefaults(): LegacySettingsSnapshot {
  const fallback: LegacySettingsSnapshot = {
    theme: "system",
    scale: null,
    donePolicy: "nothing",
  };
  if (!isBrowser()) {
    return fallback;
  }
  try {
    const raw = window.localStorage.getItem(LEGACY_SETTINGS_KEY);
    if (!raw) {
      return fallback;
    }
    const parsed = JSON.parse(raw) as Partial<LegacySettingsSnapshot>;
    const theme: ThemeMode =
      parsed.theme === "light" || parsed.theme === "dark" || parsed.theme === "system"
        ? parsed.theme
        : "system";
    const scale: UiScaleKey | null =
      parsed.scale === "100" ||
      parsed.scale === "115" ||
      parsed.scale === "125" ||
      parsed.scale === "140"
        ? parsed.scale
        : null;
    const donePolicy: DonePolicy =
      parsed.donePolicy === "open-folder" ? "open-folder" : "nothing";
    return { theme, scale, donePolicy };
  } catch {
    return fallback;
  }
}

const legacyDefaults = readLegacyDefaults();

/** 深浅色主题设置（localStorage 实时持久化） */
export const themeAtom = atomWithStorage<ThemeMode>(
  THEME_STORAGE_KEY,
  legacyDefaults.theme,
  createJSONStorage<ThemeMode>(),
  { getOnInit: true },
);

/** 界面缩放档位（null 表示按操作系统默认：Windows 115%，其余 100%） */
export const scaleAtom = atomWithStorage<UiScaleKey | null>(
  SCALE_STORAGE_KEY,
  legacyDefaults.scale,
  createJSONStorage<UiScaleKey | null>(),
  { getOnInit: true },
);

/** 任务完成后默认动作 */
export const donePolicyAtom = atomWithStorage<DonePolicy>(
  DONE_POLICY_STORAGE_KEY,
  legacyDefaults.donePolicy,
  createJSONStorage<DonePolicy>(),
  { getOnInit: true },
);

/** 全站内容区水平对齐方式：默认居中，可在设置页一键切换为居左 */
export const contentAlignAtom = atomWithStorage<ContentAlign>(
  CONTENT_ALIGN_STORAGE_KEY,
  "center",
  createJSONStorage<ContentAlign>(),
  { getOnInit: true },
);

/** 图片预览框用户拖出的尺寸（跨会话持久化） */
export const imagePreviewSizeAtom = atomWithStorage<StoredImagePreviewSize>(
  IMAGE_PREVIEW_SIZE_STORAGE_KEY,
  { width: null, height: DEFAULT_IMAGE_PREVIEW_HEIGHT },
  createJSONStorage<StoredImagePreviewSize>(),
  { getOnInit: true },
);

/** 视频剪辑预览监视器用户拖出的高度（跨会话持久化） */
export const videoPreviewHeightAtom = atomWithStorage<number>(
  VIDEO_PREVIEW_HEIGHT_STORAGE_KEY,
  DEFAULT_VIDEO_PREVIEW_HEIGHT,
  createJSONStorage<number>(),
  { getOnInit: true },
);

/** 音频裁剪波形轨道用户拖出的高度（跨会话持久化） */
export const audioPreviewHeightAtom = atomWithStorage<number>(
  AUDIO_PREVIEW_HEIGHT_STORAGE_KEY,
  DEFAULT_AUDIO_PREVIEW_HEIGHT,
  createJSONStorage<number>(),
  { getOnInit: true },
);

/** 处理台最大并发执行任务数（1 / 2 / 4，默认 2） */
export const maxConcurrentTasksAtom = atomWithStorage<MaxConcurrentTasks>(
  MAX_CONCURRENT_TASKS_STORAGE_KEY,
  2,
  createJSONStorage<MaxConcurrentTasks>(),
  { getOnInit: true },
);

/** 侧栏折叠的分组名列表（跨会话持久化） */
export const sidebarCollapsedGroupsAtom = atomWithStorage<string[]>(
  SIDEBAR_COLLAPSED_GROUPS_STORAGE_KEY,
  [],
  createJSONStorage<string[]>(),
  { getOnInit: true },
);
