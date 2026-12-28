import { Upload } from "lucide-react";
import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { Sidebar } from "@/components/Sidebar";
import { BrandLogo } from "@/components/ui/BrandLogo";
import { ToastHost } from "@/components/ui/ToastHost";
import { WindowControls } from "@/components/WindowControls";
import {
  AppProvider,
  isAudioToolKey,
  isImageToolKey,
  isVideoToolKey,
  useApp,
} from "@/context/AppContext";
import {
  dispatchScopedNativeDrop,
  isKylinBridgeRuntime,
  subscribeLaunchIntent,
  subscribeNativeDrop,
  takePendingLaunchIntent,
  toggleMaximizeWindow,
  type LaunchIntentPayload,
} from "@/lib/bridge";
import { ArchiveBrowsePage } from "@/pages/ArchiveBrowsePage";
import { BurnPage } from "@/pages/BurnPage";
import { CompressPage } from "@/pages/CompressPage";
import { DecryptPage, EncryptPage, KeysPage } from "@/pages/CryptoPages";
import { DocImagesPage } from "@/pages/DocImagesPage";
import { EbookPage } from "@/pages/EbookPage";
import { Base64Page, HashPage, RandomPasswordPage, RandomUuidPage } from "@/pages/EncodingPages";
import { ExtractPage } from "@/pages/ExtractPage";
import { FileMetaPage } from "@/pages/FileMetaPage";
import { HomePage } from "@/pages/HomePage";
import { ImageOcrPage } from "@/pages/ImageOcrPage";
import { ImageRedactPage } from "@/pages/ImageRedactPage";
import {
  ImageCropPage,
  ImageFilterPage,
  ImageLivePhotoPage,
  ImageMergePage,
  ImageNewPage,
  ImageResizePage,
  ImageRotatePage,
  ImageStudioPage,
  ImageWatermarkPage,
} from "@/pages/ImagePages";
import {
  AudioClipPage,
  AudioCoverPage,
  AudioFilterPage,
  AudioMergePage,
  AudioMetadataPage,
  AudioMixPage,
  AudioSplitPage,
  AudioStudioPage,
  VideoClipPage,
  VideoCoverPage,
  VideoCropPage,
  VideoDelogoPage,
  VideoDemuxPage,
  VideoFilterPage,
  VideoGifPage,
  VideoInsertFramePage,
  VideoMergePage,
  VideoMetadataPage,
  VideoMuxPage,
  VideoRotatePage,
  VideoScreenshotPage,
  VideoSpeedPage,
  VideoSplitPage,
  VideoStudioPage,
  VideoSubtitlePage,
  VideoWatermarkPage,
} from "@/pages/MediaPages";
import { FontConvertPage, FontSplitPage, FontSubsetPage } from "@/pages/FontPages";
import { OfficeToPdfPage, OfficeUpgradePage } from "@/pages/OfficeConvertPage";
import { OfficeDataPage } from "@/pages/OfficeDataPage";
import { QrCodePage } from "@/pages/QrCodePage";

const PdfEditPage = lazy(() =>
  import("@/pages/PdfEditPage").then((mod) => ({ default: mod.PdfEditPage })),
);
const PdfMergePage = lazy(() =>
  import("@/pages/PdfMergePage").then((mod) => ({ default: mod.PdfMergePage })),
);
const PdfSplitPage = lazy(() =>
  import("@/pages/PdfToolsPage").then((mod) => ({ default: mod.PdfSplitPage })),
);
const PdfFromImagesPage = lazy(() =>
  import("@/pages/PdfToolsPage").then((mod) => ({ default: mod.PdfFromImagesPage })),
);
const PdfToImagesPage = lazy(() =>
  import("@/pages/PdfToolsPage").then((mod) => ({ default: mod.PdfToImagesPage })),
);
const PdfCompressPage = lazy(() =>
  import("@/pages/PdfToolsPage").then((mod) => ({ default: mod.PdfCompressPage })),
);
const PdfEncryptPage = lazy(() =>
  import("@/pages/PdfToolsPage").then((mod) => ({ default: mod.PdfEncryptPage })),
);
const PdfDecryptPage = lazy(() =>
  import("@/pages/PdfToolsPage").then((mod) => ({ default: mod.PdfDecryptPage })),
);
const PdfToTextPage = lazy(() =>
  import("@/pages/PdfToolsPage").then((mod) => ({ default: mod.PdfToTextPage })),
);
import { RenamePage } from "@/pages/RenamePage";
import { SettingsPage } from "@/pages/SettingsPage";
import { SubtitleConvertPage } from "@/pages/SubtitleConvertPage";
import { TasksPage } from "@/pages/TasksPage";
import { PAGE_LABELS, type PageId } from "@/types/app";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

function dropTargetPrompt(page: PageId): string | null {
  switch (page) {
    case "home":
      return "松开载入任意文件或文件夹，自动推荐可用工具";
    case "compress":
      return "松开添加到压缩清单";
    case "extract":
      return "松开选择待解压归档";
    case "burn":
      return "松开添加到刻录清单";
    case "archive":
      return "松开查看归档内容与校验完整性";
    case "media":
      return "松开载入视频或本地 .m3u8 分片清单";
    case "video-clip":
      return "松开载入视频截取片段";
    case "video-split":
      return "松开载入视频批量分割";
    case "video-speed":
      return "松开载入视频调整播放倍速";
    case "video-merge":
      return "松开添加到视频拼接清单（支持一次拖入多段或重复添加）";
    case "video-mux":
      return "松开载入视频消音或配乐";
    case "video-demux":
      return "松开载入视频无损拆流";
    case "video-rotate":
      return "松开载入视频旋转或镜像翻转";
    case "video-crop":
      return "松开载入视频裁切画面";
    case "video-delogo":
      return "松开载入视频去除水印或打马赛克";
    case "video-watermark":
      return "松开载入视频添加水印";
    case "video-subtitle":
      return "松开载入视频封装、烧录或提取字幕";
    case "subtitle-convert":
      return "松开添加字幕或 LRC 歌词文件批量互转";
    case "video-filter":
      return "松开载入视频防抖、调色或补边";
    case "video-metadata":
      return "松开载入视频编辑或清除元数据";
    case "video-gif":
      return "松开载入视频生成 GIF 动图";
    case "video-screenshot":
      return "松开载入视频截取高清静帧";
    case "video-cover":
      return "松开载入视频，或将图片直接设为视频封面";
    case "video-insert-frame":
      return "松开载入视频插入静帧画面";
    case "audio":
      return "松开载入音频或视频（转换 / 提取音轨 / 压缩）";
    case "audio-merge":
      return "松开添加到音频拼接清单（支持一次拖入多段或重复添加）";
    case "audio-mix":
      return "松开载入主音频多轨混音";
    case "audio-clip":
      return "松开载入音频区间裁剪";
    case "audio-split":
      return "松开载入音频批量分段";
    case "audio-filter":
      return "松开载入音频调整音效滤镜";
    case "audio-cover":
      return "松开载入音频，或将图片直接设为专辑封面";
    case "audio-metadata":
      return "松开载入音频编辑或清除 ID3 标签";
    case "image":
      return "松开添加到图片转换压缩清单";
    case "image-resize":
      return "松开添加到图片缩放清单";
    case "image-rotate":
      return "松开添加到图片旋转翻转清单";
    case "image-crop":
      return "松开添加到图片裁切清单";
    case "image-watermark":
      return "松开添加到图片水印清单";
    case "image-filter":
      return "松开添加到图片调色清单";
    case "image-merge":
      return "松开添加到长图拼接清单";
    case "image-livephoto":
      return "松开载入实况照片提取视频，或拖入短视频合成实况照片";
    case "image-ocr":
      return "松开载入图片进行离线识字与二维码识别（多图自动批量扫码）";
    case "image-redact":
      return "松开载入图片进行交互式打码";
    case "pdf-edit":
      return "松开载入 PDF 进入可视化编辑";
    case "pdf-merge":
      return "松开添加到 PDF 合并清单";
    case "pdf-split":
      return "松开载入 PDF 批量拆分为多份";
    case "pdf-from-images":
      return "松开添加图片合成 PDF";
    case "pdf-to-images":
      return "松开载入 PDF 导出为高清图片";
    case "pdf-compress":
      return "松开载入 PDF 瘦身压缩";
    case "pdf-encrypt":
      return "松开载入 PDF 设置 AES-256 密码";
    case "pdf-decrypt":
      return "松开载入加密 PDF 解除密码";
    case "pdf-to-text":
      return "松开载入 PDF 提取纯文本";
    case "office":
      return "松开载入 OFD 发票或 Office / WPS 文档导出为 PDF";
    case "office-upgrade":
      return "松开载入旧版或带宏/模板文档转为标准新版";
    case "office-data":
      return "松开载入表格或文档（表格互转 / 文本提取 / 宏清理）";
    case "doc-images":
      return "松开添加 PDF 或 Office 文档提取内嵌原图";
    case "ebook":
      return "松开载入电子书、漫画归档或文本文档";
    case "rename":
      return "松开添加到批量重命名清单";
    case "file-meta":
      return "松开添加文件或文件夹修改创建时间、修改时间与属性";
    case "font-tool":
      return "松开添加字体或 TTC 合集（WOFF2 / WOFF / TTF / OTF 互转或解包）";
    case "font-subset":
      return "松开载入字体（含 TTC/OTC）按需裁切子集并生成 CSS";
    case "font-split":
      return "松开载入字体（含 TTC/OTC）按 70KB 切分为网页按需分包";
    case "encrypt":
      return "松开载入待加密文件或 .pem 公钥";
    case "decrypt":
      return "松开载入待解密文件或 .pem 私钥";
    case "base64":
      return "松开载入文件进行 Base64 编解码";
    case "hash":
      return "松开添加到文件哈希清单";
    default:
      return null;
  }
}

function AppShell() {
  const {
    activePage,
    setActivePage,
    handoffPathsToPage,
    engineInfo,
    ingestHomePaths,
    addCompressPaths,
    addBurnPaths,
    selectArchiveBrowsePaths,
    addVideoMergePaths,
    addAudioMergePaths,
    selectSingleFileForPage,
    addImagePathsForTool,
    selectLivePhotoInput,
    selectImageOcrFile,
    selectImageRedactFile,
    setExtractState,
    addPdfMergePaths,
    loadPdfEditSource,
    setPdfToolsState,
    selectOfficeFile,
    selectOfficeDataFile,
    addDocImagesPaths,
    selectEbookFile,
    addRenamePaths,
    addFileMetaPaths,
    addFontToolPaths,
    selectFontSingleFile,
    addSubtitleConvertPaths,
    dropPathsForCipher,
    selectBase64File,
    hashState,
    addHashPaths,
    selectHashManifest,
    pushToast,
  } = useApp();
  const [dropHovering, setDropHovering] = useState(false);
  const activePageRef = useRef<PageId>(activePage);
  activePageRef.current = activePage;
  const hashModeRef = useRef(hashState.mode);
  hashModeRef.current = hashState.mode;

  // 桌面原生体验保护：拦截非文本输入框的浏览器默认右键菜单与 F5 / Ctrl+R 网页刷新
  useEffect(() => {
    const isEditableTextTarget = (target: EventTarget | null): boolean => {
      if (!(target instanceof HTMLElement)) {
        return false;
      }
      const editable = target.closest(
        'textarea, [contenteditable="true"], input:not([type="button"]):not([type="submit"]):not([type="reset"]):not([type="checkbox"]):not([type="radio"]):not([type="range"]):not([type="file"]):not([type="color"])',
      );
      return Boolean(editable);
    };

    const handleContextMenu = (event: MouseEvent) => {
      if (isEditableTextTarget(event.target)) {
        return;
      }
      event.preventDefault();
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      if (import.meta.env.DEV) {
        return;
      }
      const lowerKey = event.key.toLowerCase();
      if (
        event.key === "F5" ||
        ((event.ctrlKey || event.metaKey) && lowerKey === "r")
      ) {
        event.preventDefault();
      }
    };

    window.addEventListener("contextmenu", handleContextMenu);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("contextmenu", handleContextMenu);
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, []);

  // 接管右键菜单 / CLI `--page <id> -- <paths...>` / macOS 访达打开方式的冷热启动意图
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;

    const applyLaunchIntent = (intent: LaunchIntentPayload | null) => {
      if (!active || !intent) {
        return;
      }
      const requestedPage = defaultTo(intent.pageId?.trim(), "");
      const validPage =
        requestedPage.length > 0 &&
        Object.prototype.hasOwnProperty.call(PAGE_LABELS, requestedPage)
          ? (requestedPage as PageId)
          : null;
      const hashMode =
        intent.hashMode === "manifest" || intent.hashMode === "compute"
          ? intent.hashMode
          : undefined;

      if ((!validPage || validPage === "home") && intent.paths.length > 0) {
        setActivePage("home");
        void ingestHomePaths(intent.paths, "replace");
        return;
      }
      if (validPage) {
        if (intent.paths.length > 0) {
          void handoffPathsToPage(validPage, intent.paths, { hashMode });
        } else {
          setActivePage(validPage);
        }
      }
    };

    void takePendingLaunchIntent().then(applyLaunchIntent);
    void subscribeLaunchIntent(applyLaunchIntent).then((fn) => {
      if (active) {
        unlisten = fn;
      } else {
        fn();
      }
    });

    return () => {
      active = false;
      unlisten?.();
    };
  }, [setActivePage, ingestHomePaths, handoffPathsToPage]);

  // 订阅 Tauri 2 原生窗口文件拖放事件（直接拿到跨平台 OS 路径，无手写 file:// 解析）
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;

    void subscribeNativeDrop((event) => {
      if (!active) {
        return;
      }
      if (dispatchScopedNativeDrop(event)) {
        setDropHovering(false);
        return;
      }
      const page = activePageRef.current;
      const acceptsDrop = !isNull(dropTargetPrompt(page));
      if (event.type === "enter" || event.type === "over") {
        setDropHovering(acceptsDrop);
        return;
      }
      setDropHovering(false);
      if (event.type !== "drop" || !acceptsDrop || event.paths.length === 0) {
        return;
      }
      if (page === "home") {
        void ingestHomePaths(event.paths, "replace");
      } else if (page === "compress") {
        void addCompressPaths(event.paths);
      } else if (page === "burn") {
        void addBurnPaths(event.paths);
      } else if (page === "archive") {
        void selectArchiveBrowsePaths(event.paths);
      } else if (page === "video-merge") {
        void addVideoMergePaths(event.paths);
      } else if (page === "audio-merge") {
        void addAudioMergePaths(event.paths);
      } else if (
        page === "media" ||
        page === "audio" ||
        isVideoToolKey(page) ||
        isAudioToolKey(page)
      ) {
        void selectSingleFileForPage(page, event.paths);
      } else if (page === "subtitle-convert") {
        void addSubtitleConvertPaths(event.paths);
      } else if (page === "image-livephoto") {
        void selectLivePhotoInput(event.paths);
      } else if (page === "image-ocr") {
        void selectImageOcrFile(event.paths);
      } else if (page === "image-redact") {
        void selectImageRedactFile(event.paths);
      } else if (page === "image" || isImageToolKey(page)) {
        void addImagePathsForTool(page, event.paths);
      } else if (page === "pdf-merge") {
        void addPdfMergePaths(event.paths);
      } else if (page === "extract") {
        if (event.paths.length > 1) {
          pushToast("info", "解压台一次处理一个归档，已选入首个文件");
        }
        setExtractState((prev) => ({
          ...prev,
          archivePath: event.paths[0],
          archiveSize: null,
          inspecting: false,
          inspect: null,
        }));
      } else if (page === "pdf-edit") {
        if (event.paths.length > 1) {
          pushToast("info", "PDF 编辑一次处理一份文档，已载入首个文件");
        }
        void loadPdfEditSource(event.paths[0], "");
      } else if (page === "pdf-from-images") {
        setPdfToolsState((prev) => ({
          ...prev,
          imagePaths: [
            ...prev.imagePaths,
            ...event.paths.filter((p) => !prev.imagePaths.includes(p)),
          ],
        }));
      } else if (
        page === "pdf-split" ||
        page === "pdf-to-images" ||
        page === "pdf-compress" ||
        page === "pdf-encrypt" ||
        page === "pdf-decrypt" ||
        page === "pdf-to-text"
      ) {
        if (event.paths.length > 1) {
          pushToast("info", "当前功能一次处理一份 PDF，已载入首个文件");
        }
        setPdfToolsState((prev) => ({
          ...prev,
          slots: {
            ...prev.slots,
            [page]: { ...prev.slots[page], pdfPath: event.paths[0] },
          },
        }));
      } else if (page === "office" || page === "office-upgrade") {
        void selectOfficeFile(page === "office" ? "to-pdf" : "upgrade", event.paths);
      } else if (page === "office-data") {
        void selectOfficeDataFile(event.paths);
      } else if (page === "doc-images") {
        void addDocImagesPaths(event.paths);
      } else if (page === "ebook") {
        void selectEbookFile(event.paths);
      } else if (page === "rename") {
        void addRenamePaths(event.paths);
      } else if (page === "file-meta") {
        void addFileMetaPaths(event.paths);
      } else if (page === "font-tool") {
        void addFontToolPaths(event.paths);
      } else if (page === "font-subset") {
        void selectFontSingleFile("subset", event.paths);
      } else if (page === "font-split") {
        void selectFontSingleFile("split", event.paths);
      } else if (page === "encrypt" || page === "decrypt") {
        void dropPathsForCipher(page, event.paths);
      } else if (page === "base64") {
        void selectBase64File(event.paths);
      } else if (page === "hash") {
        if (hashModeRef.current === "manifest") {
          void selectHashManifest(event.paths);
        } else {
          void addHashPaths(event.paths);
        }
      }
    }).then((fn) => {
      if (active) {
        unlisten = fn;
      } else {
        fn();
      }
    });

    return () => {
      active = false;
      unlisten?.();
    };
  }, [
    ingestHomePaths,
    addCompressPaths,
    addBurnPaths,
    selectArchiveBrowsePaths,
    addVideoMergePaths,
    addAudioMergePaths,
    selectSingleFileForPage,
    addImagePathsForTool,
    selectLivePhotoInput,
    selectImageOcrFile,
    selectImageRedactFile,
    setExtractState,
    addPdfMergePaths,
    loadPdfEditSource,
    setPdfToolsState,
    selectOfficeFile,
    selectOfficeDataFile,
    addDocImagesPaths,
    selectEbookFile,
    addRenamePaths,
    addFileMetaPaths,
    addFontToolPaths,
    selectFontSingleFile,
    addSubtitleConvertPaths,
    dropPathsForCipher,
    selectBase64File,
    addHashPaths,
    selectHashManifest,
    pushToast,
  ]);

  const dropPrompt = dropTargetPrompt(activePage);
  const showRightWindowControls = engineInfo?.os !== "macos" && !isKylinBridgeRuntime();

  const renderPage = () => {
    switch (activePage) {
      case "home":
        return <HomePage />;
      case "compress":
        return <CompressPage />;
      case "extract":
        return <ExtractPage />;
      case "burn":
        return <BurnPage />;
      case "archive":
        return <ArchiveBrowsePage />;
      case "media":
        return <VideoStudioPage />;
      case "video-clip":
        return <VideoClipPage />;
      case "video-split":
        return <VideoSplitPage />;
      case "video-speed":
        return <VideoSpeedPage />;
      case "video-merge":
        return <VideoMergePage />;
      case "video-mux":
        return <VideoMuxPage />;
      case "video-demux":
        return <VideoDemuxPage />;
      case "video-rotate":
        return <VideoRotatePage />;
      case "video-crop":
        return <VideoCropPage />;
      case "video-delogo":
        return <VideoDelogoPage />;
      case "video-watermark":
        return <VideoWatermarkPage />;
      case "video-subtitle":
        return <VideoSubtitlePage />;
      case "subtitle-convert":
        return <SubtitleConvertPage />;
      case "video-filter":
        return <VideoFilterPage />;
      case "video-metadata":
        return <VideoMetadataPage />;
      case "video-gif":
        return <VideoGifPage />;
      case "video-screenshot":
        return <VideoScreenshotPage />;
      case "video-cover":
        return <VideoCoverPage />;
      case "video-insert-frame":
        return <VideoInsertFramePage />;
      case "audio":
        return <AudioStudioPage />;
      case "audio-merge":
        return <AudioMergePage />;
      case "audio-mix":
        return <AudioMixPage />;
      case "audio-clip":
        return <AudioClipPage />;
      case "audio-split":
        return <AudioSplitPage />;
      case "audio-filter":
        return <AudioFilterPage />;
      case "audio-cover":
        return <AudioCoverPage />;
      case "audio-metadata":
        return <AudioMetadataPage />;
      case "image":
        return <ImageStudioPage />;
      case "image-resize":
        return <ImageResizePage />;
      case "image-rotate":
        return <ImageRotatePage />;
      case "image-crop":
        return <ImageCropPage />;
      case "image-watermark":
        return <ImageWatermarkPage />;
      case "image-filter":
        return <ImageFilterPage />;
      case "image-merge":
        return <ImageMergePage />;
      case "image-livephoto":
        return <ImageLivePhotoPage />;
      case "image-ocr":
        return <ImageOcrPage />;
      case "image-redact":
        return <ImageRedactPage />;
      case "image-new":
        return <ImageNewPage />;
      case "pdf-edit":
        return <PdfEditPage />;
      case "pdf-merge":
        return <PdfMergePage />;
      case "pdf-split":
        return <PdfSplitPage />;
      case "pdf-from-images":
        return <PdfFromImagesPage />;
      case "pdf-to-images":
        return <PdfToImagesPage />;
      case "pdf-compress":
        return <PdfCompressPage />;
      case "pdf-encrypt":
        return <PdfEncryptPage />;
      case "pdf-decrypt":
        return <PdfDecryptPage />;
      case "pdf-to-text":
        return <PdfToTextPage />;
      case "office":
        return <OfficeToPdfPage />;
      case "office-upgrade":
        return <OfficeUpgradePage />;
      case "office-data":
        return <OfficeDataPage />;
      case "doc-images":
        return <DocImagesPage />;
      case "ebook":
        return <EbookPage />;
      case "rename":
        return <RenamePage />;
      case "file-meta":
        return <FileMetaPage />;
      case "font-tool":
        return <FontConvertPage />;
      case "font-subset":
        return <FontSubsetPage />;
      case "font-split":
        return <FontSplitPage />;
      case "qr-code":
        return <QrCodePage />;
      case "keys":
        return <KeysPage />;
      case "encrypt":
        return <EncryptPage />;
      case "decrypt":
        return <DecryptPage />;
      case "base64":
        return <Base64Page />;
      case "hash":
        return <HashPage />;
      case "random-password":
        return <RandomPasswordPage />;
      case "random-uuid":
        return <RandomUuidPage />;
      case "tasks":
        return <TasksPage />;
      case "settings":
        return <SettingsPage />;
    }
  };

  return (
    <div className="relative flex h-full w-full overflow-hidden bg-[var(--bg)] text-[var(--foreground)]">
      <Sidebar />

      <main className="relative flex min-w-0 flex-1 flex-col overflow-hidden">
        {/* 常驻品牌水印：右下贴角溢出、极低透明度，不干扰阅读 */}
        <div className="pointer-events-none fixed right-[-36px] bottom-[-36px] z-0 opacity-[0.045] dark:opacity-[0.055]">
          <BrandLogo className="h-[220px] w-[220px]" />
        </div>

        {/* 沉浸式顶栏：无系统边框，Windows/Linux 收窄至 32px 对齐 Win11 原生标题区比例，整条支持拖拽与双击最大化 */}
        <header
          data-tauri-drag-region
          onDoubleClick={() => void toggleMaximizeWindow()}
          className={
            showRightWindowControls
              ? "relative z-20 flex h-[32px] shrink-0 select-none items-center justify-between border-b border-[var(--border)]/65 bg-[var(--bg)]/85 pl-4 backdrop-blur-sm sm:pl-7"
              : "relative z-20 flex h-[44px] shrink-0 select-none items-center justify-between border-b border-[var(--border)]/65 bg-[var(--bg)]/85 pl-4 backdrop-blur-sm sm:pl-7"
          }
        >
          <h1
            data-tauri-drag-region
            className="text-[13px] font-semibold tracking-tight text-[var(--foreground)]"
          >
            {PAGE_LABELS[activePage]}
          </h1>

          {showRightWindowControls && <WindowControls os={engineInfo?.os} />}
        </header>

        {/* 主内容区：视频转 GIF 采用剪映风格全屏无外层滚动 NLE 工作台，其余工具页保持标准滚动容器 */}
        <div
          className={
            activePage === "video-gif"
              ? "relative z-10 flex min-h-0 flex-1 flex-col overflow-hidden"
              : "relative z-10 flex-1 overflow-x-hidden overflow-y-auto px-4 pt-4 sm:px-7"
          }
        >
          <Suspense
            fallback={
              <div className="flex h-40 items-center justify-center text-[13px] text-[var(--muted-foreground)]">
                正在载入工作台…
              </div>
            }
          >
            {renderPage()}
          </Suspense>
        </div>

        {/* 拖放浮层反馈 */}
        {dropHovering && dropPrompt && (
          <div className="pointer-events-none absolute inset-0 z-40 flex items-center justify-center bg-[var(--drop-haze)] backdrop-blur-[2px]">
            <div className="flex flex-col items-center gap-2 rounded-2xl border-2 border-dashed border-[var(--primary)] bg-[var(--surface)]/95 px-8 py-6 shadow-[0_12px_32px_rgba(15,23,42,0.16)]">
              <Upload className="h-7 w-7 text-[var(--primary)]" />
              <span className="text-[14px] font-semibold text-[var(--foreground)]">
                {dropPrompt}
              </span>
            </div>
          </div>
        )}
      </main>

      <ToastHost />
    </div>
  );
}

export function App() {
  return (
    <AppProvider>
      <AppShell />
    </AppProvider>
  );
}
