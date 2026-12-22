import { Upload } from "lucide-react";
import { useEffect, useRef, useState } from "react";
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
import { subscribeNativeDrop, toggleMaximizeWindow } from "@/lib/bridge";
import { ArchiveBrowsePage } from "@/pages/ArchiveBrowsePage";
import { BurnPage } from "@/pages/BurnPage";
import { CompressPage } from "@/pages/CompressPage";
import { DecryptPage, EncryptPage, KeysPage } from "@/pages/CryptoPages";
import { EbookPage } from "@/pages/EbookPage";
import { Base64Page, HashPage, RandomPasswordPage, RandomUuidPage } from "@/pages/EncodingPages";
import { ExtractPage } from "@/pages/ExtractPage";
import { HomePage } from "@/pages/HomePage";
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
import { OfficeToPdfPage, OfficeUpgradePage } from "@/pages/OfficeConvertPage";
import { PdfEditPage } from "@/pages/PdfEditPage";
import { PdfMergePage } from "@/pages/PdfMergePage";
import {
  PdfCompressPage,
  PdfDecryptPage,
  PdfEncryptPage,
  PdfFromImagesPage,
  PdfSplitPage,
  PdfToImagesPage,
  PdfToTextPage,
} from "@/pages/PdfToolsPage";
import { RenamePage } from "@/pages/RenamePage";
import { SettingsPage } from "@/pages/SettingsPage";
import { TasksPage } from "@/pages/TasksPage";
import { PAGE_LABELS, type PageId } from "@/types/app";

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
      return "松开载入视频（转换格式 / 压缩体积 / 场景预设）";
    case "video-clip":
      return "松开载入视频截取片段";
    case "video-split":
      return "松开载入视频批量分割";
    case "video-speed":
      return "松开载入视频调整播放倍速";
    case "video-merge":
      return "松开载入主视频开始多段拼接";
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
    case "video-filter":
      return "松开载入视频防抖、调色或补边";
    case "video-metadata":
      return "松开载入视频编辑或清除元数据";
    case "video-gif":
      return "松开载入视频生成 GIF 动图";
    case "video-screenshot":
      return "松开载入视频截取高清静帧";
    case "video-cover":
      return "松开载入视频嵌入封面缩略图";
    case "video-insert-frame":
      return "松开载入视频插入静帧画面";
    case "audio":
      return "松开载入音频或视频（转换 / 提取音轨 / 压缩）";
    case "audio-merge":
      return "松开载入主音频首尾拼接";
    case "audio-mix":
      return "松开载入主音频多轨混音";
    case "audio-clip":
      return "松开载入音频区间裁剪";
    case "audio-split":
      return "松开载入音频批量分段";
    case "audio-filter":
      return "松开载入音频调整音效滤镜";
    case "audio-cover":
      return "松开载入音频嵌入专辑封面";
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
      return "松开添加实况照片（提取配对动态视频）";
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
      return "松开载入 Office / WPS 文档导出为 PDF";
    case "office-upgrade":
      return "松开载入旧版文档（DOC/WPS/XLS/ET/PPT/DPS）转为新版";
    case "ebook":
      return "松开载入电子书或文本文档（EPUB / TXT / MD / HTML）";
    case "rename":
      return "松开添加到批量重命名清单";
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
    engineInfo,
    ingestHomePaths,
    addCompressPaths,
    addBurnPaths,
    selectArchiveBrowsePaths,
    selectSingleFileForPage,
    addImagePathsForTool,
    setExtractState,
    addPdfMergePaths,
    loadPdfEditSource,
    setPdfToolsState,
    selectOfficeFile,
    selectEbookFile,
    addRenamePaths,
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

  // 订阅 Tauri 2 原生窗口文件拖放事件（直接拿到跨平台 OS 路径，无手写 file:// 解析）
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;

    void subscribeNativeDrop((event) => {
      if (!active) {
        return;
      }
      const page = activePageRef.current;
      const acceptsDrop = dropTargetPrompt(page) !== null;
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
      } else if (
        page === "media" ||
        page === "audio" ||
        isVideoToolKey(page) ||
        isAudioToolKey(page)
      ) {
        void selectSingleFileForPage(page, event.paths);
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
      } else if (page === "ebook") {
        void selectEbookFile(event.paths);
      } else if (page === "rename") {
        void addRenamePaths(event.paths);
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
    selectSingleFileForPage,
    addImagePathsForTool,
    setExtractState,
    addPdfMergePaths,
    loadPdfEditSource,
    setPdfToolsState,
    selectOfficeFile,
    selectEbookFile,
    addRenamePaths,
    dropPathsForCipher,
    selectBase64File,
    addHashPaths,
    selectHashManifest,
    pushToast,
  ]);

  const dropPrompt = dropTargetPrompt(activePage);
  const showRightWindowControls = engineInfo?.os !== "macos";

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
      case "ebook":
        return <EbookPage />;
      case "rename":
        return <RenamePage />;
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

        {/* 主滚动内容区 */}
        <div className="relative z-10 flex-1 overflow-y-auto px-4 pt-4 sm:px-7">
          {renderPage()}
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
