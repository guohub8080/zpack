import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, normalizePath, type Alias, type Plugin } from "vite";
import { isString } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

const currentDir = fs.realpathSync.native(path.dirname(fileURLToPath(import.meta.url)));
const repoRoot = path.resolve(currentDir, "..");

/** 仅银河麒麟 V10 SP1（`--mode kylin` 或 `ZPACK_TARGET=kylin`）启用 Chrome 78 降级基线 */
const LEGACY_CHROMIUM_BUILD_TARGET = "chrome78";

/** LightningCSS 版本位编码（major << 16） */
const LIGHTNINGCSS_CHROME78_VERSION = 78 << 16;

/** 选择器伪类展开最大迭代轮次（防止极端嵌套死循环） */
const MAX_PSEUDO_EXPAND_PASSES = 12;

/** Kylin 降级产物独立输出目录（放在已忽略的 `dev_temp/` 下，绝不覆盖现代端 `gui-tauri/dist/`） */
const KYLIN_DIST_OUT_DIR = path.resolve(repoRoot, "dev_temp", "gui-kylin-dist");

interface PostcssDeclNode {
  prop: string;
  value: string;
}

interface PostcssRuleNode {
  selector: string;
  walkDecls: (visitor: (decl: PostcssDeclNode) => void) => void;
  prepend: (decl: { prop: string; value: string }) => void;
}

interface PostcssAtRuleNode {
  nodes?: unknown[];
  replaceWith: (nodes: unknown[]) => void;
  remove: () => void;
}

interface PostcssRootNode {
  walkAtRules: (name: string, visitor: (atRule: PostcssAtRuleNode) => void) => void;
  walkRules: (visitor: (rule: PostcssRuleNode) => void) => void;
  toString: () => string;
}

interface PostcssModule {
  parse: (cssText: string) => PostcssRootNode;
}

interface LightningCssModule {
  transform: (options: {
    filename: string;
    code: Buffer;
    minify: boolean;
    targets: { chrome: number };
  }) => { code: Uint8Array };
}

const rootRequire = createRequire(import.meta.url);
const viteRequire = createRequire(rootRequire.resolve("vite"));
const tailwindPluginRequire = createRequire(rootRequire.resolve("@tailwindcss/vite"));
const tailwindNodeRequire = createRequire(tailwindPluginRequire.resolve("@tailwindcss/node"));

const postcssLib = viteRequire("postcss") as PostcssModule;
const lightningCssLib = tailwindNodeRequire("lightningcss") as LightningCssModule;

const PDFJS_ASSET_MOUNTS: { prefix: string; sourceDir: string; outSubdir: string }[] = [
  {
    prefix: "/pdfjs-cmaps/",
    sourceDir: path.resolve(currentDir, "node_modules", "pdfjs-dist", "cmaps"),
    outSubdir: "pdfjs-cmaps",
  },
  {
    prefix: "/pdfjs-standard-fonts/",
    sourceDir: path.resolve(currentDir, "node_modules", "pdfjs-dist", "standard_fonts"),
    outSubdir: "pdfjs-standard-fonts",
  },
  {
    prefix: "/pdfjs-wasm/",
    sourceDir: path.resolve(currentDir, "node_modules", "pdfjs-dist", "wasm"),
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

/** 按顶层逗号切分选择器列表（忽略圆括号、方括号与引号内的逗号） */
function splitTopLevelSelectorCommas(selectorText: string): string[] {
  const parts: string[] = [];
  let parenDepth = 0;
  let bracketDepth = 0;
  let activeQuote = "";
  let segmentStart = 0;

  for (let idx = 0; idx < selectorText.length; idx += 1) {
    const ch = selectorText[idx];
    if (ch === "\\") {
      idx += 1;
      continue;
    }
    if (activeQuote) {
      if (ch === activeQuote) {
        activeQuote = "";
      }
      continue;
    }
    if (ch === '"' || ch === "'") {
      activeQuote = ch;
      continue;
    }
    if (ch === "[") {
      bracketDepth += 1;
    } else if (ch === "]") {
      bracketDepth = Math.max(0, bracketDepth - 1);
    } else if (ch === "(") {
      parenDepth += 1;
    } else if (ch === ")") {
      parenDepth = Math.max(0, parenDepth - 1);
    } else if (ch === "," && parenDepth === 0 && bracketDepth === 0) {
      const sliced = selectorText.slice(segmentStart, idx).trim();
      if (sliced) {
        parts.push(sliced);
      }
      segmentStart = idx + 1;
    }
  }
  const trailing = selectorText.slice(segmentStart).trim();
  if (trailing) {
    parts.push(trailing);
  }
  return parts;
}

/** 查找单个选择器内首个未转义的 `:where(...)` 或 `:is(...)` */
function findFirstWhereOrIsCall(
  selector: string,
): { start: number; end: number; inner: string } | null {
  for (const tag of [":where(", ":is("]) {
    let searchFrom = 0;
    while (searchFrom < selector.length) {
      const foundPos = selector.indexOf(tag, searchFrom);
      if (foundPos < 0) {
        break;
      }
      if (foundPos > 0 && selector[foundPos - 1] === "\\") {
        searchFrom = foundPos + tag.length;
        continue;
      }
      const openParenIdx = foundPos + tag.length - 1;
      let parenDepth = 1;
      let bracketDepth = 0;
      let activeQuote = "";
      for (let idx = openParenIdx + 1; idx < selector.length; idx += 1) {
        const ch = selector[idx];
        if (ch === "\\") {
          idx += 1;
          continue;
        }
        if (activeQuote) {
          if (ch === activeQuote) {
            activeQuote = "";
          }
          continue;
        }
        if (ch === '"' || ch === "'") {
          activeQuote = ch;
          continue;
        }
        if (ch === "[") {
          bracketDepth += 1;
        } else if (ch === "]") {
          bracketDepth = Math.max(0, bracketDepth - 1);
        } else if (ch === "(" && bracketDepth === 0) {
          parenDepth += 1;
        } else if (ch === ")" && bracketDepth === 0) {
          parenDepth -= 1;
          if (parenDepth === 0) {
            return {
              start: foundPos,
              end: idx + 1,
              inner: selector.slice(openParenIdx + 1, idx),
            };
          }
        }
      }
      break;
    }
  }
  return null;
}

/** 将 `:where(A, B)` / `:is(A, B)` 降级展开为标准 CSS3 逗号选择器（兼容 Chrome < 88） */
function lowerWhereAndIsSelectors(selectorList: string): string {
  let queue = splitTopLevelSelectorCommas(selectorList);
  for (let pass = 0; pass < MAX_PSEUDO_EXPAND_PASSES; pass += 1) {
    let changed = false;
    const expanded: string[] = [];
    for (const current of queue) {
      const match = findFirstWhereOrIsCall(current);
      if (!match) {
        expanded.push(current);
        continue;
      }
      changed = true;
      const prefix = current.slice(0, match.start);
      const suffix = current.slice(match.end);
      const alternatives = splitTopLevelSelectorCommas(match.inner);
      for (const alt of alternatives) {
        expanded.push(`${prefix}${alt}${suffix}`.trim());
      }
    }
    queue = expanded;
    if (!changed) {
      break;
    }
  }
  return Array.from(new Set(queue)).join(", ");
}

/**
 * 仅在 Kylin 构建模式下将 Tailwind CSS v4 产出的现代 CSS（`@layer`、`oklch`/`oklab`、`:where`/`:is`、独立 `translate`/`scale`/`rotate`、`inset`）
 * 无损降级到 Chrome 78 基线；macOS / Windows 现代构建完全不执行本转换。
 */
function lowerCssForLegacyChromium(rawCssBytes: Uint8Array, fileName: string): string {
  const firstPass = lightningCssLib.transform({
    filename: fileName,
    code: Buffer.from(rawCssBytes),
    minify: false,
    targets: { chrome: LIGHTNINGCSS_CHROME78_VERSION },
  });
  const astRoot = postcssLib.parse(Buffer.from(firstPass.code).toString("utf8"));

  // 1. 按原始级联顺序展开所有 `@layer`（Chrome < 99 不识别 `@layer` 会直接丢弃块内全部样式）
  let hadLayer = true;
  while (hadLayer) {
    hadLayer = false;
    astRoot.walkAtRules("layer", (atRule) => {
      hadLayer = true;
      if (atRule.nodes && atRule.nodes.length > 0) {
        atRule.replaceWith(atRule.nodes);
      } else {
        atRule.remove();
      }
    });
  }

  // 2. 展开 `:where()` / `:is()`（Chrome < 88）并为独立 `translate`/`scale`/`rotate`（Chrome < 104）补 `transform` 回退
  astRoot.walkRules((rule) => {
    if (rule.selector.includes(":where(") || rule.selector.includes(":is(")) {
      rule.selector = lowerWhereAndIsSelectors(rule.selector);
    }
    let hasTransformDecl = false;
    let translateValue: string | null = null;
    let scaleValue: string | null = null;
    let rotateValue: string | null = null;
    rule.walkDecls((decl) => {
      if (decl.prop === "transform") {
        hasTransformDecl = true;
      } else if (decl.prop === "translate") {
        translateValue = decl.value;
      } else if (decl.prop === "scale") {
        scaleValue = decl.value;
      } else if (decl.prop === "rotate") {
        rotateValue = decl.value;
      }
    });
    if (!hasTransformDecl && (translateValue || scaleValue || rotateValue)) {
      const transformSegments: string[] = [];
      if (translateValue && translateValue !== "none") {
        const tokens = String(translateValue).trim().split(/\s+/);
        if (tokens.length === 1) {
          transformSegments.push(`translateX(${tokens[0]})`);
        } else {
          transformSegments.push(`translate(${tokens[0]}, ${tokens[1]})`);
        }
      }
      if (rotateValue && rotateValue !== "none") {
        transformSegments.push(`rotate(${String(rotateValue).trim()})`);
      }
      if (scaleValue && scaleValue !== "none") {
        const tokens = String(scaleValue).trim().split(/\s+/);
        if (tokens.length === 1) {
          transformSegments.push(`scale(${tokens[0]})`);
        } else {
          transformSegments.push(`scale(${tokens[0]}, ${tokens[1]})`);
        }
      }
      if (transformSegments.length > 0) {
        rule.prepend({ prop: "transform", value: transformSegments.join(" ") });
      }
    }
  });

  const secondPass = lightningCssLib.transform({
    filename: fileName,
    code: Buffer.from(astRoot.toString(), "utf8"),
    minify: true,
    targets: { chrome: LIGHTNINGCSS_CHROME78_VERSION },
  });
  return Buffer.from(secondPass.code).toString("utf8");
}

function legacyChromiumCssCompatPlugin(): Plugin {
  return {
    name: "zpack-legacy-chromium-css-compat",
    enforce: "post",
    generateBundle(_outputOptions, bundle) {
      for (const [assetName, chunkOrAsset] of Object.entries(bundle)) {
        if (chunkOrAsset.type !== "asset" || !assetName.endsWith(".css")) {
          continue;
        }
        const rawBytes =
          isString(chunkOrAsset.source)
            ? Buffer.from(chunkOrAsset.source, "utf8")
            : chunkOrAsset.source;
        chunkOrAsset.source = lowerCssForLegacyChromium(rawBytes, assetName);
      }
    },
  };
}

/**
 * 零入库、全离线挂载 pdfjs-dist 的 CMap / 标准字体 / WASM 解码器：
 * - dev 模式由开发服务器直接从 node_modules 提供，无需复制进 public/；
 * - build 模式随构建复制到对应 outDir（现代为 `dist/`，Kylin 为 `dev_temp/gui-kylin-dist/`）。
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
        const rawUrl = (defaultTo(req.url, "")).split("?")[0];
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

export default defineConfig(({ mode }) => {
  const isKylinBuild = mode === "kylin" || process.env.ZPACK_TARGET === "kylin";
  const aliases: Alias[] = isKylinBuild
    ? [
        {
          find: "@",
          replacement: path.resolve(currentDir, "src"),
        },
        {
          find: /^pdfjs-dist$/,
          replacement: path.resolve(
            currentDir,
            "node_modules",
            "pdfjs-dist",
            "legacy",
            "build",
            "pdf.mjs",
          ),
        },
      ]
    : [
        {
          find: /^@\/lib\/polyfills$/,
          replacement: path.resolve(currentDir, "src", "lib", "polyfills.modern.ts"),
        },
        {
          find: /^@\/lib\/pdfWorkerEntry$/,
          replacement: path.resolve(currentDir, "src", "lib", "pdfWorkerEntry.modern.ts"),
        },
        {
          find: "@",
          replacement: path.resolve(currentDir, "src"),
        },
      ];

  const plugins: Plugin[] = [react(), tailwindcss(), pdfjsStaticAssetsPlugin()];
  if (isKylinBuild) {
    plugins.push(legacyChromiumCssCompatPlugin());
  }

  return {
    root: normalizePath(currentDir),
    plugins,
    clearScreen: false,
    resolve: {
      alias: aliases,
    },
    worker: {
      format: isKylinBuild ? "iife" : "es",
    },
    build: isKylinBuild
      ? {
          outDir: normalizePath(KYLIN_DIST_OUT_DIR),
          emptyOutDir: true,
          target: LEGACY_CHROMIUM_BUILD_TARGET,
          cssTarget: LEGACY_CHROMIUM_BUILD_TARGET,
        }
      : {
          outDir: "dist",
          emptyOutDir: true,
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
  };
});
