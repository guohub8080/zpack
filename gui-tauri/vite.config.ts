import fs from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, normalizePath, type Alias, type Plugin } from "vite";
import { isNotNil, isNull, isString, isUndefined } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

const currentDir = fs.realpathSync.native(path.dirname(fileURLToPath(import.meta.url)));
const repoRoot = path.resolve(currentDir, "..");

/** 仅银河麒麟 V10 SP1（`--mode kylin` 或 `ZPACK_TARGET=kylin`）启用 Chrome 78 降级基线 */
const LEGACY_CHROMIUM_BUILD_TARGET = "chrome78";

/** LightningCSS 版本位编码（major << 16） */
const LIGHTNINGCSS_CHROME78_VERSION = 78 << 16;

/** 选择器伪类展开最大迭代轮次（防止极端嵌套死循环） */
const MAX_PSEUDO_EXPAND_PASSES = 12;

/** CSS 自定义属性解析最大嵌套层级 */
const MAX_CSS_VAR_DEPTH = 6;

/** Kylin 降级产物独立输出目录（放在已忽略的 `dev_temp/` 下，绝不覆盖现代端 `gui-tauri/dist/`） */
const KYLIN_DIST_OUT_DIR = path.resolve(repoRoot, "dev_temp", "gui-kylin-dist");

/** 复合 `transform` 统一模板（移除独立 `translate`/`scale`/`rotate` 防 Chrome 104+ 双倍位移） */
const LEGACY_COMPOSITE_TRANSFORM =
  "translate(var(--tw-translate-x, 0px), var(--tw-translate-y, 0px)) rotate(var(--tw-rotate-z, 0deg)) scale(var(--tw-scale-x, 1), var(--tw-scale-y, 1))";

interface RgbaColor {
  red: number;
  green: number;
  blue: number;
  alpha: number;
}

interface PostcssDeclNode {
  prop: string;
  value: string;
  remove: () => void;
}

interface PostcssRuleNode {
  selector: string;
  walkDecls: (visitor: (decl: PostcssDeclNode) => void) => void;
  prepend: (decl: { prop: string; value: string }) => void;
  append: (decl: { prop: string; value: string }) => void;
  after: (node: unknown) => void;
  cloneAfter: (overrides?: { selector?: string; nodes?: unknown[] }) => PostcssRuleNode;
}

interface PostcssAtRuleNode {
  params: string;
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
  rule: (props: { selector: string }) => PostcssRuleNode;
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

/** 按顶层逗号切分选择器或函数参数列表（忽略圆括号、方括号与引号内的逗号） */
function splitTopLevelCommas(rawText: string): string[] {
  const parts: string[] = [];
  let parenDepth = 0;
  let bracketDepth = 0;
  let activeQuote = "";
  let segmentStart = 0;

  for (let idx = 0; idx < rawText.length; idx += 1) {
    const ch = rawText[idx];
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
      const sliced = rawText.slice(segmentStart, idx).trim();
      if (sliced) {
        parts.push(sliced);
      }
      segmentStart = idx + 1;
    }
  }
  const trailing = rawText.slice(segmentStart).trim();
  if (trailing) {
    parts.push(trailing);
  }
  return parts;
}

/** 查找首个未转义的带括号调用（例如 `:where(...)`、`:is(...)`、`color-mix(...)`） */
function findBalancedFunctionCall(
  inputText: string,
  prefixes: string[],
  startAt = 0,
): { start: number; end: number; inner: string } | null {
  for (const tag of prefixes) {
    let searchFrom = startAt;
    while (searchFrom < inputText.length) {
      const foundPos = inputText.indexOf(tag, searchFrom);
      if (foundPos < 0) {
        break;
      }
      if (foundPos > 0 && inputText[foundPos - 1] === "\\") {
        searchFrom = foundPos + tag.length;
        continue;
      }
      const openParenIdx = foundPos + tag.length - 1;
      let parenDepth = 1;
      let bracketDepth = 0;
      let activeQuote = "";
      for (let idx = openParenIdx + 1; idx < inputText.length; idx += 1) {
        const ch = inputText[idx];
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
              inner: inputText.slice(openParenIdx + 1, idx),
            };
          }
        }
      }
      break;
    }
  }
  return null;
}

/** 将 `:where(A, B)` / `:is(A, B)` 降级展开为标准 CSS3 选择器（兼容 Chrome < 88，严格遵守 `:not(...)` 德摩根律） */
function lowerWhereAndIsSelectors(selectorList: string): string {
  let queue = splitTopLevelCommas(selectorList);
  for (let pass = 0; pass < MAX_PSEUDO_EXPAND_PASSES; pass += 1) {
    let changed = false;
    const expanded: string[] = [];
    for (const current of queue) {
      const match = findBalancedFunctionCall(current, [":where(", ":is(", ":-webkit-any("]);
      if (isNull(match)) {
        expanded.push(current);
        continue;
      }
      changed = true;
      const prefix = current.slice(0, match.start);
      const suffix = current.slice(match.end);
      const alternatives = splitTopLevelCommas(match.inner);
      const trimmedPrefix = prefix.trimEnd();
      const trimmedSuffix = suffix.trimStart();

      // `:not(:where(A, B))` 不能拆成逗号或（那会恒真），必须按德摩根律转为合取
      if (trimmedPrefix.endsWith(":not(") && trimmedSuffix.startsWith(")")) {
        const beforeNot = trimmedPrefix.slice(0, -5);
        const afterNot = trimmedSuffix.slice(1);
        const isNotDarkVariant =
          alternatives.length === 2 &&
          alternatives.includes(".dark") &&
          alternatives.includes(".dark *");
        if (isNotDarkVariant) {
          if (beforeNot.startsWith("html") || beforeNot.startsWith(":root")) {
            expanded.push(`${beforeNot}:not(.dark)${afterNot}`.trim());
          } else {
            expanded.push(`html:not(.dark) ${beforeNot}${afterNot}`.trim());
          }
        } else {
          const chainedNots = alternatives.map((alt) => `:not(${alt})`).join("");
          expanded.push(`${beforeNot}${chainedNots}${afterNot}`.trim());
        }
        continue;
      }

      for (const alt of alternatives) {
        if (alt.endsWith(" *") && prefix.trim().length > 0) {
          const ancestorPrefix = alt.slice(0, -2).trim();
          expanded.push(`${ancestorPrefix} ${prefix.trim()}${suffix}`.trim());
        } else {
          expanded.push(`${prefix}${alt}${suffix}`.trim());
        }
      }
    }
    queue = expanded;
    if (!changed) {
      break;
    }
  }
  return Array.from(new Set(queue)).join(", ");
}

/** 解析常见 CSS 颜色字面量（hex / rgb / rgba / transparent / black / white）为 sRGBA */
function parseStaticColor(rawColor: string): RgbaColor | null {
  const trimmed = rawColor.trim().toLowerCase();
  if (trimmed === "transparent") {
    return { red: 0, green: 0, blue: 0, alpha: 0 };
  }
  if (trimmed === "black") {
    return { red: 0, green: 0, blue: 0, alpha: 1 };
  }
  if (trimmed === "white") {
    return { red: 255, green: 255, blue: 255, alpha: 1 };
  }
  if (trimmed.startsWith("#")) {
    const hex = trimmed.slice(1);
    if (hex.length === 3 || hex.length === 4) {
      const red = parseInt(hex[0] + hex[0], 16);
      const green = parseInt(hex[1] + hex[1], 16);
      const blue = parseInt(hex[2] + hex[2], 16);
      const alpha = hex.length === 4 ? parseInt(hex[3] + hex[3], 16) / 255 : 1;
      return { red, green, blue, alpha };
    }
    if (hex.length === 6 || hex.length === 8) {
      const red = parseInt(hex.slice(0, 2), 16);
      const green = parseInt(hex.slice(2, 4), 16);
      const blue = parseInt(hex.slice(4, 6), 16);
      const alpha = hex.length === 8 ? parseInt(hex.slice(6, 8), 16) / 255 : 1;
      return { red, green, blue, alpha };
    }
    return null;
  }
  const rgbMatch = trimmed.match(/^rgba?\(([^)]+)\)$/);
  if (isNotNil(rgbMatch)) {
    const inner = rgbMatch[1].trim();
    const parts = inner.includes("/")
      ? inner
          .split("/")
          .flatMap((side) => side.trim().split(/[\s,]+/))
          .filter(Boolean)
      : inner.split(/[\s,]+/).filter(Boolean);
    if (parts.length < 3) {
      return null;
    }
    const parseChannel = (token: string): number =>
      token.endsWith("%") ? Math.round((parseFloat(token) / 100) * 255) : parseFloat(token);
    const red = parseChannel(parts[0]);
    const green = parseChannel(parts[1]);
    const blue = parseChannel(parts[2]);
    let alpha = 1;
    if (parts.length >= 4) {
      alpha = parts[3].endsWith("%") ? parseFloat(parts[3]) / 100 : parseFloat(parts[3]);
    }
    if (
      Number.isFinite(red) &&
      Number.isFinite(green) &&
      Number.isFinite(blue) &&
      Number.isFinite(alpha)
    ) {
      return { red, green, blue, alpha: Math.max(0, Math.min(1, alpha)) };
    }
  }
  return null;
}

function formatRgba(color: RgbaColor): string {
  const red = Math.max(0, Math.min(255, Math.round(color.red)));
  const green = Math.max(0, Math.min(255, Math.round(color.green)));
  const blue = Math.max(0, Math.min(255, Math.round(color.blue)));
  const alpha = Math.max(0, Math.min(1, color.alpha));
  if (alpha >= 0.999) {
    return `rgb(${red}, ${green}, ${blue})`;
  }
  const alphaText = Number(alpha.toFixed(4)).toString();
  return `rgba(${red}, ${green}, ${blue}, ${alphaText})`;
}

/** 解析单个主题表（`:root` 或 `.dark`）中的颜色令牌（支持 `var(--other)` 引用） */
function resolveColorExpr(
  rawExpr: string,
  tokens: Map<string, string>,
  depth = 0,
): RgbaColor | null {
  if (depth > MAX_CSS_VAR_DEPTH) {
    return null;
  }
  const trimmed = rawExpr.trim();
  if (trimmed.toLowerCase() === "currentcolor") {
    const fgToken = tokens.get("--foreground");
    return isString(fgToken) ? resolveColorExpr(fgToken, tokens, depth + 1) : null;
  }
  const varMatch = trimmed.match(/^var\(\s*(--[A-Za-z0-9_-]+)\s*(?:,\s*(.+))?\)$/);
  if (isNotNil(varMatch)) {
    const resolvedRaw = tokens.get(varMatch[1]);
    if (isString(resolvedRaw)) {
      return resolveColorExpr(resolvedRaw, tokens, depth + 1);
    }
    if (isString(varMatch[2])) {
      return resolveColorExpr(varMatch[2], tokens, depth + 1);
    }
    return null;
  }
  return parseStaticColor(trimmed);
}

function parseColorMixComponent(
  rawComponent: string,
  tokens: Map<string, string>,
): { color: RgbaColor; pct: number | null } | null {
  const trimmed = rawComponent.trim();
  const trailingPct = trimmed.match(/^(.*)\s+(\d+(?:\.\d+)?)%$/);
  if (isNotNil(trailingPct)) {
    const color = resolveColorExpr(trailingPct[1], tokens);
    return isNull(color) ? null : { color, pct: parseFloat(trailingPct[2]) };
  }
  const leadingPct = trimmed.match(/^(\d+(?:\.\d+)?)%\s+(.*)$/);
  if (isNotNil(leadingPct)) {
    const color = resolveColorExpr(leadingPct[2], tokens);
    return isNull(color) ? null : { color, pct: parseFloat(leadingPct[1]) };
  }
  const color = resolveColorExpr(trimmed, tokens);
  return isNull(color) ? null : { color, pct: null };
}

/** 按 CSS Color 5 预乘 sRGB 规则在构建期静态求解 `color-mix(...)`（兼容 Chrome < 111） */
function evaluateSingleColorMix(inner: string, tokens: Map<string, string>): string | null {
  const args = splitTopLevelCommas(inner);
  if (args.length !== 3) {
    return null;
  }
  const first = parseColorMixComponent(args[1], tokens);
  const second = parseColorMixComponent(args[2], tokens);
  if (isNull(first) || isNull(second)) {
    return null;
  }
  let p1 = first.pct;
  let p2 = second.pct;
  if (isNull(p1) && isNull(p2)) {
    p1 = 50;
    p2 = 50;
  } else if (isNull(p1) && isNotNil(p2)) {
    p1 = Math.max(0, 100 - p2);
  } else if (isNotNil(p1) && isNull(p2)) {
    p2 = Math.max(0, 100 - p1);
  }
  const pct1 = defaultTo(p1, 50);
  const pct2 = defaultTo(p2, 50);
  const sum = pct1 + pct2;
  if (sum <= 0) {
    return "transparent";
  }
  const alphaMultiplier = sum < 100 ? sum / 100 : 1;
  const w1 = pct1 / sum;
  const w2 = pct2 / sum;
  const premultAlpha = w1 * first.color.alpha + w2 * second.color.alpha;
  const finalAlpha = premultAlpha * alphaMultiplier;
  if (premultAlpha <= 0) {
    return "transparent";
  }
  const red = (w1 * first.color.alpha * first.color.red + w2 * second.color.alpha * second.color.red) / premultAlpha;
  const green =
    (w1 * first.color.alpha * first.color.green + w2 * second.color.alpha * second.color.green) / premultAlpha;
  const blue =
    (w1 * first.color.alpha * first.color.blue + w2 * second.color.alpha * second.color.blue) / premultAlpha;
  return formatRgba({ red, green, blue, alpha: finalAlpha });
}

function replaceAllColorMix(rawValue: string, tokens: Map<string, string>): string | null {
  let cursor = rawValue;
  let replacedAny = false;
  for (let pass = 0; pass < MAX_PSEUDO_EXPAND_PASSES; pass += 1) {
    const found = findBalancedFunctionCall(cursor, ["color-mix("]);
    if (isNull(found)) {
      break;
    }
    const evaluated = evaluateSingleColorMix(found.inner, tokens);
    if (isNull(evaluated)) {
      return null;
    }
    cursor = `${cursor.slice(0, found.start)}${evaluated}${cursor.slice(found.end)}`;
    replacedAny = true;
  }
  return replacedAny ? cursor : null;
}

/** 判断单个选择器分支是否已限定在 `.dark` 主题下（兼容 `.dark .foo`、`html.dark` 以及展开后的 `.dark\:foo.dark`） */
function hasUnescapedDarkClass(rawSelectorPart: string): boolean {
  const withoutNotDark = rawSelectorPart.replace(/:not\(\s*\.dark\s*\)/g, "");
  let searchAt = 0;
  while (searchAt < withoutNotDark.length) {
    const pos = withoutNotDark.indexOf(".dark", searchAt);
    if (pos < 0) {
      return false;
    }
    let slashCount = 0;
    for (let back = pos - 1; back >= 0 && withoutNotDark[back] === "\\"; back -= 1) {
      slashCount += 1;
    }
    const nextChar = withoutNotDark[pos + 5];
    const boundaryOk =
      isUndefined(nextChar) || (nextChar !== "\\" && !/[A-Za-z0-9_-]/.test(nextChar));
    if (slashCount % 2 === 0 && boundaryOk) {
      return true;
    }
    searchAt = pos + 5;
  }
  return false;
}

function isDarkScopedSelector(selectorList: string): boolean {
  const parts = splitTopLevelCommas(selectorList);
  return parts.length > 0 && parts.every((part) => hasUnescapedDarkClass(part));
}

function scopeSelectorUnderDark(selectorList: string): string {
  return splitTopLevelCommas(selectorList)
    .map((part) => {
      if (hasUnescapedDarkClass(part)) {
        return part;
      }
      if (part.startsWith(":root") || part.startsWith("html")) {
        return part.replace(/^(:root|html)/, "$1.dark");
      }
      return `.dark ${part}`;
    })
    .join(", ");
}

/**
 * 仅在 Kylin 构建模式下将 Tailwind CSS v4 产出的现代 CSS（`@layer`、`oklch`/`oklab`、`color-mix`、
 * `:where`/`:is`、独立 `translate`/`scale`/`rotate`、`inset`）无损降级到 Chrome 78 基线；
 * macOS / Windows 现代构建完全不执行本转换。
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

  // 2. 展开 `@supports (color: color-mix(...))`（Chrome < 111 会跳过该块并回落成不透明纯色）
  astRoot.walkAtRules("supports", (atRule) => {
    if (atRule.params.includes("color-mix(")) {
      if (atRule.nodes && atRule.nodes.length > 0) {
        atRule.replaceWith(atRule.nodes);
      } else {
        atRule.remove();
      }
    }
  });

  // 3. 收集 `:root`（浅色）与 `.dark`（深色）静态颜色变量表，用于编译期静态求解 500+ 处 `color-mix()`
  const lightTokens = new Map<string, string>();
  const darkTokens = new Map<string, string>();
  astRoot.walkRules((rule) => {
    const selectors = splitTopLevelCommas(rule.selector);
    const isRootRule = selectors.some((sel) => sel === ":root" || sel === ":host");
    const isDarkRoot = selectors.some((sel) => sel === ".dark");
    if (!isRootRule && !isDarkRoot) {
      return;
    }
    rule.walkDecls((decl) => {
      if (!decl.prop.startsWith("--")) {
        return;
      }
      const trimmedVal = decl.value.trim();
      // 跳过 LightningCSS 附加的 `lab(...)` / `oklab(...)` 现代颜色覆写，避免冲掉同属性前面的 `#rrggbb` 回退值
      const isUsableToken =
        isNotNil(parseStaticColor(trimmedVal)) || trimmedVal.startsWith("var(");
      if (!isUsableToken) {
        return;
      }
      if (isRootRule) {
        lightTokens.set(decl.prop, trimmedVal);
      }
      if (isDarkRoot) {
        darkTokens.set(decl.prop, trimmedVal);
      }
    });
  });
  const mergedDarkTokens = new Map<string, string>(lightTokens);
  for (const [tokenKey, tokenVal] of darkTokens.entries()) {
    mergedDarkTokens.set(tokenKey, tokenVal);
  }

  // 4. 展开 `:where()`/`:is()`、替换独立 `translate`/`scale`/`rotate` 为单一 `transform`（防 Chrome 104+ 双倍偏移）、
  //    并将所有 `color-mix()` 静态展开为浅色/深色 `rgba(...)`
  const deferredDarkRules: Array<{ anchor: PostcssRuleNode; selector: string; decls: Array<{ prop: string; value: string }> }> = [];

  astRoot.walkRules((rule) => {
    if (
      rule.selector.includes(":where(") ||
      rule.selector.includes(":is(") ||
      rule.selector.includes(":-webkit-any(")
    ) {
      rule.selector = lowerWhereAndIsSelectors(rule.selector);
    }

    // 4a. 将百分比 `--tw-scale-x`/`--tw-scale-y`（如 `108%`）转为 `transform: scale()` 可识别的无单位小数 `1.08`
    let hasTransformDecl = false;
    const standaloneTransformDecls: PostcssDeclNode[] = [];
    let rotateAngleValue: string | null = null;
    rule.walkDecls((decl) => {
      if (decl.prop === "--tw-scale-x" || decl.prop === "--tw-scale-y") {
        const pctMatch = decl.value.trim().match(/^(-?\d+(?:\.\d+)?)%$/);
        if (isNotNil(pctMatch)) {
          decl.value = String(parseFloat(pctMatch[1]) / 100);
        }
      } else if (decl.prop === "transform") {
        hasTransformDecl = true;
      } else if (decl.prop === "translate" || decl.prop === "scale" || decl.prop === "rotate") {
        standaloneTransformDecls.push(decl);
        if (decl.prop === "rotate" && decl.value.trim() !== "none") {
          rotateAngleValue = decl.value.trim();
        }
      } else if (decl.prop === "transition-property" && decl.value.includes("translate")) {
        decl.value = decl.value.replace(/\btranslate\b/g, "transform");
      }
    });
    if (!hasTransformDecl && standaloneTransformDecls.length > 0) {
      const isNoneOnly = standaloneTransformDecls.every((decl) => decl.value.trim() === "none");
      for (const decl of standaloneTransformDecls) {
        decl.remove();
      }
      if (isNotNil(rotateAngleValue)) {
        rule.prepend({ prop: "--tw-rotate-z", value: rotateAngleValue });
      }
      rule.append({
        prop: "transform",
        value: isNoneOnly ? "none" : LEGACY_COMPOSITE_TRANSFORM,
      });
    }

    // 4b. 静态替换 `color-mix(...)`（浅色直写原规则；若深色值不同且当前规则非 `.dark` 限定，则补一条 `.dark` 覆写规则）
    const alreadyDark = isDarkScopedSelector(rule.selector);
    const darkOverrides: Array<{ prop: string; value: string }> = [];
    rule.walkDecls((decl) => {
      if (!decl.value.includes("color-mix(")) {
        return;
      }
      const lightResolved = replaceAllColorMix(decl.value, lightTokens);
      const darkResolved = replaceAllColorMix(decl.value, mergedDarkTokens);
      if (alreadyDark) {
        if (isString(darkResolved)) {
          decl.value = darkResolved;
        }
        return;
      }
      if (isString(lightResolved)) {
        decl.value = lightResolved;
        if (isString(darkResolved) && darkResolved !== lightResolved) {
          darkOverrides.push({ prop: decl.prop, value: darkResolved });
        }
      }
    });
    if (darkOverrides.length > 0) {
      deferredDarkRules.push({
        anchor: rule,
        selector: scopeSelectorUnderDark(rule.selector),
        decls: darkOverrides,
      });
    }
  });

  for (const pending of deferredDarkRules) {
    const darkRule = postcssLib.rule({ selector: pending.selector });
    for (const decl of pending.decls) {
      darkRule.append(decl);
    }
    pending.anchor.after(darkRule);
  }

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
