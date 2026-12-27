/**
 * 低版本 Chromium / 信创浏览器（如银河麒麟 V10 SP1 奇安信可信浏览器 Chrome 78~95）运行时补丁层：
 * 必须在主线程入口（`main.tsx` 首行）与 PDF Web Worker 入口（`pdfWorkerEntry.ts` 首行）最先加载。
 */

import { isObject } from "es-toolkit/compat";
import {
  isBrowser,
  isFunction,
  isNil,
  isNotNil,
  isNull,
  isString,
} from "es-toolkit/predicate";

interface KylinTokenCarrier {
  __ZPACK_KYLIN_TOKEN__?: string;
}

/** Base64 标准字母表 */
const BASE64_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

function resolveGlobalScope(): Record<string, unknown> {
  try {
    if (isNotNil(globalThis)) {
      return globalThis as unknown as Record<string, unknown>;
    }
  } catch {
    // 旧内核缺少 globalThis，继续尝试 self / window
  }
  try {
    if (isNotNil(self)) {
      return self as unknown as Record<string, unknown>;
    }
  } catch {
    // 非浏览器 / Worker 环境缺少 self，继续尝试 window
  }
  if (isBrowser()) {
    return window as unknown as Record<string, unknown>;
  }
  return {};
}

function getOptionalPrototype(
  globalScope: Record<string, unknown>,
  ctorName: string,
): object | undefined {
  const ctor = globalScope[ctorName];
  if (!isFunction(ctor)) {
    return void 0;
  }
  const proto = (ctor as { prototype?: unknown }).prototype;
  return isObject(proto) ? proto : void 0;
}

function installLegacyPolyfills(): void {
  const globalScope = resolveGlobalScope();
  if (!("globalThis" in globalScope)) {
    globalScope.globalThis = globalScope;
  }

  // queueMicrotask (Chrome 71+)
  if (!isFunction(globalScope.queueMicrotask)) {
    const resolvedPromise = Promise.resolve();
    globalScope.queueMicrotask = (callback: () => void): void => {
      resolvedPromise.then(callback).catch((err: unknown) => {
        setTimeout(() => {
          throw err;
        }, 0);
      });
    };
  }

  // Object.hasOwn (Chrome 93+)
  const objectCtor = Object as unknown as Record<string, unknown>;
  if (!isFunction(objectCtor.hasOwn)) {
    objectCtor.hasOwn = (target: object, propertyKey: PropertyKey): boolean =>
      Object.prototype.hasOwnProperty.call(target, propertyKey);
  }

  // Object.fromEntries (Chrome 73+)
  if (!isFunction(objectCtor.fromEntries)) {
    objectCtor.fromEntries = (
      entries: Iterable<readonly [PropertyKey, unknown]>,
    ): Record<PropertyKey, unknown> => {
      const result: Record<PropertyKey, unknown> = {};
      for (const entry of entries) {
        if (isObject(entry)) {
          result[entry[0]] = entry[1];
        }
      }
      return result;
    };
  }

  // Object.groupBy / Map.groupBy (Chrome 117+)
  if (!isFunction(objectCtor.groupBy)) {
    objectCtor.groupBy = <Item, Key extends PropertyKey>(
      items: Iterable<Item>,
      keySelector: (item: Item, index: number) => Key,
    ): Partial<Record<Key, Item[]>> => {
      const grouped = Object.create(null) as Record<Key, Item[]>;
      let idx = 0;
      for (const item of items) {
        const key = keySelector(item, idx);
        idx += 1;
        if (grouped[key]) {
          grouped[key].push(item);
        } else {
          grouped[key] = [item];
        }
      }
      return grouped;
    };
  }

  const mapCtor = Map as unknown as Record<string, unknown>;
  if (!isFunction(mapCtor.groupBy)) {
    mapCtor.groupBy = <Item, Key>(
      items: Iterable<Item>,
      keySelector: (item: Item, index: number) => Key,
    ): Map<Key, Item[]> => {
      const grouped = new Map<Key, Item[]>();
      let idx = 0;
      for (const item of items) {
        const key = keySelector(item, idx);
        idx += 1;
        const bucket = grouped.get(key);
        if (bucket) {
          bucket.push(item);
        } else {
          grouped.set(key, [item]);
        }
      }
      return grouped;
    };
  }

  // Array.prototype.at / String.prototype.at / TypedArray.prototype.at (Chrome 92+)
  const defineAtMethod = (proto: object | undefined): void => {
    if (!proto || "at" in proto) {
      return;
    }
    Object.defineProperty(proto, "at", {
      configurable: true,
      writable: true,
      value: function atMethod(this: ArrayLike<unknown>, relativeIndex: number): unknown {
        const len = this.length >>> 0;
        let normalized = Math.trunc(Number(relativeIndex) || 0);
        if (normalized < 0) {
          normalized += len;
        }
        if (normalized < 0 || normalized >= len) {
          return void 0;
        }
        return this[normalized];
      },
    });
  };

  defineAtMethod(Array.prototype);
  defineAtMethod(String.prototype);
  const typedArrayNames = [
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "Float32Array",
    "Float64Array",
  ];
  for (const name of typedArrayNames) {
    defineAtMethod(getOptionalPrototype(globalScope, name));
  }

  // Array.prototype.findLast / findLastIndex (Chrome 97+)
  const arrayProto = Array.prototype as unknown as Record<string, unknown>;
  if (!isFunction(arrayProto.findLast)) {
    Object.defineProperty(Array.prototype, "findLast", {
      configurable: true,
      writable: true,
      value: function findLast<Item>(
        this: Item[],
        predicate: (value: Item, index: number, array: Item[]) => unknown,
        thisArg?: unknown,
      ): Item | undefined {
        for (let idx = this.length - 1; idx >= 0; idx -= 1) {
          const item = this[idx];
          if (predicate.call(thisArg, item, idx, this)) {
            return item;
          }
        }
        return void 0;
      },
    });
  }
  if (!isFunction(arrayProto.findLastIndex)) {
    Object.defineProperty(Array.prototype, "findLastIndex", {
      configurable: true,
      writable: true,
      value: function findLastIndex<Item>(
        this: Item[],
        predicate: (value: Item, index: number, array: Item[]) => unknown,
        thisArg?: unknown,
      ): number {
        for (let idx = this.length - 1; idx >= 0; idx -= 1) {
          if (predicate.call(thisArg, this[idx], idx, this)) {
            return idx;
          }
        }
        return -1;
      },
    });
  }

  // Array.prototype.toSorted / toReversed / toSpliced / with (Chrome 110+)
  if (!isFunction(arrayProto.toSorted)) {
    Object.defineProperty(Array.prototype, "toSorted", {
      configurable: true,
      writable: true,
      value: function toSorted<Item>(
        this: Item[],
        compareFn?: (left: Item, right: Item) => number,
      ): Item[] {
        return Array.prototype.slice.call(this).sort(compareFn);
      },
    });
  }
  if (!isFunction(arrayProto.toReversed)) {
    Object.defineProperty(Array.prototype, "toReversed", {
      configurable: true,
      writable: true,
      value: function toReversed<Item>(this: Item[]): Item[] {
        return Array.prototype.slice.call(this).reverse();
      },
    });
  }
  if (!isFunction(arrayProto.toSpliced)) {
    Object.defineProperty(Array.prototype, "toSpliced", {
      configurable: true,
      writable: true,
      value: function toSpliced<Item>(
        this: Item[],
        start: number,
        deleteCount?: number,
        ...items: Item[]
      ): Item[] {
        const copy = Array.prototype.slice.call(this) as Item[];
        if (arguments.length === 1) {
          copy.splice(start);
        } else {
          copy.splice(start, isNotNil(deleteCount) ? deleteCount : 0, ...items);
        }
        return copy;
      },
    });
  }
  if (!isFunction(arrayProto.with)) {
    Object.defineProperty(Array.prototype, "with", {
      configurable: true,
      writable: true,
      value: function arrayWith<Item>(this: Item[], index: number, value: Item): Item[] {
        const copy = Array.prototype.slice.call(this) as Item[];
        let normalized = Math.trunc(Number(index) || 0);
        if (normalized < 0) {
          normalized += copy.length;
        }
        if (normalized < 0 || normalized >= copy.length) {
          throw new RangeError("Invalid index");
        }
        copy[normalized] = value;
        return copy;
      },
    });
  }

  // String.prototype.replaceAll (Chrome 85+)
  const stringProto = String.prototype as unknown as Record<string, unknown>;
  if (!isFunction(stringProto.replaceAll)) {
    Object.defineProperty(String.prototype, "replaceAll", {
      configurable: true,
      writable: true,
      value: function replaceAll(
        this: string,
        searchValue: string | RegExp,
        replaceValue: string | ((substring: string, ...args: unknown[]) => string),
      ): string {
        if (searchValue instanceof RegExp) {
          if (!searchValue.flags.includes("g")) {
            throw new TypeError("replaceAll must be called with a global RegExp");
          }
          return this.replace(searchValue, replaceValue as never);
        }
        const needle = String(searchValue);
        if (needle === "") {
          return this;
        }
        return this.split(needle).join(
          isFunction(replaceValue) ? replaceValue(needle) : String(replaceValue),
        );
      },
    });
  }

  // Promise.allSettled (Chrome 76+) & Promise.withResolvers (Chrome 119+)
  const promiseCtor = Promise as unknown as Record<string, unknown>;
  if (!isFunction(promiseCtor.allSettled)) {
    promiseCtor.allSettled = <Value>(
      promises: Iterable<PromiseLike<Value> | Value>,
    ): Promise<Array<{ status: "fulfilled"; value: Value } | { status: "rejected"; reason: unknown }>> =>
      Promise.all(
        Array.from(promises, (item) =>
          Promise.resolve(item).then(
            (value) => ({ status: "fulfilled" as const, value }),
            (reason: unknown) => ({ status: "rejected" as const, reason }),
          ),
        ),
      );
  }
  if (!isFunction(promiseCtor.withResolvers)) {
    promiseCtor.withResolvers = <Value>() => {
      let resolve!: (value: Value | PromiseLike<Value>) => void;
      let reject!: (reason?: unknown) => void;
      const promise = new Promise<Value>((res, rej) => {
        resolve = res;
        reject = rej;
      });
      return { promise, resolve, reject };
    };
  }

  // structuredClone (Chrome 98+)
  if (!isFunction(globalScope.structuredClone)) {
    const cloneValue = (input: unknown, seen: WeakMap<object, unknown>): unknown => {
      if (isNull(input) || !isObject(input) || isFunction(input)) {
        return input;
      }
      const existing = seen.get(input);
      if (isNotNil(existing)) {
        return existing;
      }
      if (input instanceof Date) {
        return new Date(input.getTime());
      }
      if (input instanceof RegExp) {
        return new RegExp(input.source, input.flags);
      }
      if (input instanceof ArrayBuffer) {
        return input.slice(0);
      }
      if (ArrayBuffer.isView(input)) {
        if (input instanceof DataView) {
          return new DataView(
            input.buffer.slice(input.byteOffset, input.byteOffset + input.byteLength),
          );
        }
        const typedCtor = input.constructor as new (buffer: ArrayBufferLike) => unknown;
        return new typedCtor(
          input.buffer.slice(input.byteOffset, input.byteOffset + input.byteLength),
        );
      }
      if (Array.isArray(input)) {
        const out: unknown[] = new Array(input.length);
        seen.set(input, out);
        for (let idx = 0; idx < input.length; idx += 1) {
          out[idx] = cloneValue(input[idx], seen);
        }
        return out;
      }
      if (input instanceof Map) {
        const out = new Map<unknown, unknown>();
        seen.set(input, out);
        input.forEach((val, key) => {
          out.set(cloneValue(key, seen), cloneValue(val, seen));
        });
        return out;
      }
      if (input instanceof Set) {
        const out = new Set<unknown>();
        seen.set(input, out);
        input.forEach((val) => {
          out.add(cloneValue(val, seen));
        });
        return out;
      }
      const out: Record<string, unknown> = {};
      seen.set(input, out);
      for (const key of Object.keys(input)) {
        out[key] = cloneValue((input as Record<string, unknown>)[key], seen);
      }
      return out;
    };
    globalScope.structuredClone = (value: unknown): unknown => cloneValue(value, new WeakMap());
  }

  // crypto.randomUUID (Chrome 92+)
  const cryptoObj = globalScope.crypto as Crypto | undefined;
  if (isNotNil(cryptoObj) && !isFunction(cryptoObj.randomUUID)) {
    try {
      Object.defineProperty(cryptoObj, "randomUUID", {
        configurable: true,
        writable: true,
        value: (): string => {
          const bytes = new Uint8Array(16);
          cryptoObj.getRandomValues(bytes);
          bytes[6] = (bytes[6] & 0x0f) | 0x40;
          bytes[8] = (bytes[8] & 0x3f) | 0x80;
          let hex = "";
          for (let idx = 0; idx < 16; idx += 1) {
            hex += bytes[idx].toString(16).padStart(2, "0");
          }
          return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
        },
      });
    } catch {
      // 某些只读宿主忽略
    }
  }

  // Uint8Array.prototype.toBase64 / toHex (Chrome 140+，pdfjs-dist 6.5 调用)
  const u8Proto = getOptionalPrototype(globalScope, "Uint8Array") as
    | Record<string, unknown>
    | undefined;
  if (isNotNil(u8Proto)) {
    if (!isFunction(u8Proto.toBase64)) {
      Object.defineProperty(u8Proto, "toBase64", {
        configurable: true,
        writable: true,
        value: function toBase64(this: Uint8Array): string {
          let output = "";
          const length = this.length;
          let idx = 0;
          while (idx + 2 < length) {
            const triplet = (this[idx] << 16) | (this[idx + 1] << 8) | this[idx + 2];
            output +=
              BASE64_ALPHABET[(triplet >> 18) & 63] +
              BASE64_ALPHABET[(triplet >> 12) & 63] +
              BASE64_ALPHABET[(triplet >> 6) & 63] +
              BASE64_ALPHABET[triplet & 63];
            idx += 3;
          }
          const remaining = length - idx;
          if (remaining === 1) {
            const pair = this[idx] << 16;
            output += `${BASE64_ALPHABET[(pair >> 18) & 63]}${BASE64_ALPHABET[(pair >> 12) & 63]}==`;
          } else if (remaining === 2) {
            const pair = (this[idx] << 16) | (this[idx + 1] << 8);
            output += `${BASE64_ALPHABET[(pair >> 18) & 63]}${BASE64_ALPHABET[(pair >> 12) & 63]}${BASE64_ALPHABET[(pair >> 6) & 63]}=`;
          }
          return output;
        },
      });
    }
    if (!isFunction(u8Proto.toHex)) {
      Object.defineProperty(u8Proto, "toHex", {
        configurable: true,
        writable: true,
        value: function toHex(this: Uint8Array): string {
          let hex = "";
          for (let idx = 0; idx < this.length; idx += 1) {
            hex += this[idx].toString(16).padStart(2, "0");
          }
          return hex;
        },
      });
    }
  }

  // Blob.prototype.arrayBuffer / text (Chrome 76+)
  const blobProto = getOptionalPrototype(globalScope, "Blob") as
    | Record<string, unknown>
    | undefined;
  if (isNotNil(blobProto) && isFunction(globalScope.FileReader)) {
    if (!isFunction(blobProto.arrayBuffer)) {
      Object.defineProperty(blobProto, "arrayBuffer", {
        configurable: true,
        writable: true,
        value: function blobArrayBuffer(this: Blob): Promise<ArrayBuffer> {
          return new Promise<ArrayBuffer>((resolve, reject) => {
            const reader = new FileReader();
            reader.onload = () => resolve(reader.result as ArrayBuffer);
            reader.onerror = () =>
              reject(isNotNil(reader.error) ? reader.error : new Error("读取 Blob 失败"));
            reader.readAsArrayBuffer(this);
          });
        },
      });
    }
    if (!isFunction(blobProto.text)) {
      Object.defineProperty(blobProto, "text", {
        configurable: true,
        writable: true,
        value: function blobText(this: Blob): Promise<string> {
          return new Promise<string>((resolve, reject) => {
            const reader = new FileReader();
            reader.onload = () => resolve(String(isNotNil(reader.result) ? reader.result : ""));
            reader.onerror = () =>
              reject(isNotNil(reader.error) ? reader.error : new Error("读取文本失败"));
            reader.readAsText(this);
          });
        },
      });
    }
  }

  // AbortSignal.timeout (Chrome 103+) & AbortSignal.any (Chrome 116+)
  const abortSignalCtor = globalScope.AbortSignal as Record<string, unknown> | undefined;
  if (isFunction(globalScope.AbortController) && isNotNil(abortSignalCtor)) {
    if (!isFunction(abortSignalCtor.timeout)) {
      abortSignalCtor.timeout = (milliseconds: number): AbortSignal => {
        const controller = new AbortController();
        setTimeout(() => {
          controller.abort(new DOMException("TimeoutError", "TimeoutError"));
        }, milliseconds);
        return controller.signal;
      };
    }
    if (!isFunction(abortSignalCtor.any)) {
      abortSignalCtor.any = (signals: Iterable<AbortSignal>): AbortSignal => {
        const controller = new AbortController();
        for (const sig of signals) {
          if (sig.aborted) {
            controller.abort();
            return controller.signal;
          }
          sig.addEventListener("abort", () => controller.abort(), { once: true });
        }
        return controller.signal;
      };
    }
  }

  // Element.prototype.replaceChildren (Chrome 86+)
  const elemProto = getOptionalPrototype(globalScope, "Element") as
    | Record<string, unknown>
    | undefined;
  if (isNotNil(elemProto) && !isFunction(elemProto.replaceChildren)) {
    Object.defineProperty(elemProto, "replaceChildren", {
      configurable: true,
      writable: true,
      value: function replaceChildren(this: Element, ...nodes: Array<Node | string>): void {
        while (this.firstChild) {
          this.removeChild(this.firstChild);
        }
        for (const item of nodes) {
          this.appendChild(isString(item) ? document.createTextNode(item) : item);
        }
      },
    });
  }
}

installLegacyPolyfills();

/**
 * 在 Kylin 回环桥接模式下将前端捕获到的未处理异常上报至 `/api/client-error`，
 * 由 `zpack-kylin` 自动落盘到 `<安装目录>/Debug/bug-*.md` 供离线排障。
 */
export function reportClientErrorToKylinBridge(
  kind: string,
  message: string,
  detail?: string,
): void {
  if (!isBrowser()) {
    return;
  }
  const token = (window as unknown as KylinTokenCarrier).__ZPACK_KYLIN_TOKEN__;
  if (!isString(token) || token.length === 0) {
    return;
  }
  const nav = (window as unknown as { navigator?: Navigator }).navigator;
  try {
    void fetch(`/api/client-error?token=${encodeURIComponent(token)}`, {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-Zpack-Token": token,
      },
      body: JSON.stringify({
        kind,
        message,
        detail: isNil(detail) ? "" : detail,
        url: window.location.href,
        userAgent: isNotNil(nav) ? nav.userAgent : "",
      }),
    }).catch(() => {
      // 忽略上报网络异常
    });
  } catch {
    // 静默兜底
  }
}
