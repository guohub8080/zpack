import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, normalizePath, type Plugin } from "vite";

const currentDir = fs.realpathSync.native(path.dirname(fileURLToPath(import.meta.url)));
const repoRoot = path.resolve(currentDir, "..");

const PDFJS_ASSET_MOUNTS: { prefix: string; sourceDir: string; outSubdir: string }[] = [
  {
    prefix: "/pdfjs-cmaps/",
    sourceDir: path.resolve(currentDir, "node_modules/pdfjs-dist/cmaps"),
    outSubdir: "pdfjs-cmaps",
  },
  {
    prefix: "/pdfjs-standard-fonts/",
    sourceDir: path.resolve(currentDir, "node_modules/pdfjs-dist/standard_fonts"),
    outSubdir: "pdfjs-standard-fonts",
  },
  {
    prefix: "/pdfjs-wasm/",
    sourceDir: path.resolve(currentDir, "node_modules/pdfjs-dist/wasm"),
    outSubdir: "pdfjs-wasm",
  },
];

function mimeForAsset(fileName: string): string {
  const lower = fileName.toLowerCase();
  if (lower.endsWith(".wasm")) {
    return "application/wasm";
  }
  if (lower.endsWith(".mjs") || lower.endsWith(".js")) {
    return "application/javascript";
  }
  if (lower.endsWith(".ttf")) {
    return "font/ttf";
  }
  return "application/octet-stream";
}

/**
 * 零入库、全离线挂载 pdfjs-dist 的 CMap / 标准字体 / WASM 解码器：
 * - dev 模式由开发服务器直接从 node_modules 提供，无需复制进 public/；
 * - build 模式随构建复制到 dist/ 供 Tauri 离线打包，不污染 Git 仓库。
 */
function pdfjsStaticAssetsPlugin(): Plugin {
  let outDir = path.resolve(currentDir, "dist");

  return {
    name: "zpack-pdfjs-static-assets",
    configResolved(config) {
      outDir = path.resolve(currentDir, config.build.outDir);
    },
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const rawUrl = (req.url ?? "").split("?")[0];
        for (const mount of PDFJS_ASSET_MOUNTS) {
          if (!rawUrl.startsWith(mount.prefix)) {
            continue;
          }
          const relative = decodeURIComponent(rawUrl.slice(mount.prefix.length));
          const resolved = path.resolve(mount.sourceDir, relative);
          const relCheck = path.relative(mount.sourceDir, resolved);
          if (relCheck.startsWith("..") || path.isAbsolute(relCheck) || !fs.existsSync(resolved)) {
            res.statusCode = 404;
            res.end();
            return;
          }
          const stat = fs.statSync(resolved);
          if (!stat.isFile()) {
            res.statusCode = 404;
            res.end();
            return;
          }
          res.setHeader("Content-Type", mimeForAsset(resolved));
          res.setHeader("Cache-Control", "public, max-age=86400");
          fs.createReadStream(resolved).pipe(res);
          return;
        }
        next();
      });
    },
    closeBundle() {
      for (const mount of PDFJS_ASSET_MOUNTS) {
        if (!fs.existsSync(mount.sourceDir)) {
          continue;
        }
        const targetDir = path.join(outDir, mount.outSubdir);
        fs.cpSync(mount.sourceDir, targetDir, { recursive: true, force: true });
      }
    },
  };
}

export default defineConfig({
  root: normalizePath(currentDir),
  plugins: [react(), tailwindcss(), pdfjsStaticAssetsPlugin()],
  clearScreen: false,
  resolve: {
    alias: {
      "@": "/src",
    },
  },
  server: {
    port: 1420,
    strictPort: true,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
    fs: {
      // 直接复用仓库已有 rust-gui/assets/fonts/*.woff2，避免 18MB 字体重复入库
      allow: [normalizePath(repoRoot)],
    },
  },
});
