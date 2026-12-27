/**
 * 低版本 Chromium / 信创浏览器（如银河麒麟 V10 SP1 奇安信可信浏览器 Chrome 78~95）运行时补丁层：
 * 必须在主线程入口（`main.tsx` 首行）与 PDF Web Worker 入口（`pdfWorkerEntry.ts` 首行）最先加载。
 */

interface KylinTokenCarrier {
  __ZPACK_KYLIN_TOKEN__?: string;
}

/** Base64 标准字母表 */
const BASE64_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

function resolveGlobalScope(): Record<string, unknown> {
  if (typeof globalThis !== "undefined") {
    return globalThis as unknown as Record<string, unknown>;
  }
  if (typeof self !== "undefined") {
    return self as unknown as Record<string, unknown>;
  }
  if (typeof window !== "undefined") {
    return window as unknown as Record<string, unknown>;
  }
  return {};
}

function installLegacyPolyfills(): void {
  const globalScope = resolveGlobalScope();
  if (!("globalThis" in globalScope)) {
    globalScope.globalThis = globalScope;
  }

  // queueMicrotask (Chrome 71+)
  if (typeof globalScope.queueMicrotask !== "function") {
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
  if (typeof objectCtor.hasOwn !== "function") {
    objectCtor.hasOwn = (target: object, propertyKey: PropertyKey): boolean =>
      Object.prototype.hasOwnProperty.call(target, propertyKey);
  }

  // Object.fromEntries (Chrome 73+)
  if (typeof objectCtor.fromEntries !== "function") {
    objectCtor.fromEntries = (
      entries: Iterable<readonly [PropertyKey, unknown]>,
    ): Record<PropertyKey, unknown> => {
      const result: Record<PropertyKey, unknown> = {};
      for (const entry of entries) {
        if (entry && typeof entry === "object") {
          result[entry[0]] = entry[1];
        }
      }
      return result;
    };
  }

  // Object.groupBy / Map.groupBy (Chrome 117+)
  if (typeof objectCtor.groupBy !== "function") {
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
  if (typeof mapCtor.groupBy !== "function") {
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
          return undefined;
        }
        return this[normalized];
      },
    });
  };

  defineAtMethod(Array.prototype);
  defineAtMethod(String.prototype);
  const typedArrayProtos = [
    typeof Int8Array !== "undefined" ? Int8Array.prototype : undefined,
    typeof Uint8Array !== "undefined" ? Uint8Array.prototype : undefined,
    typeof Uint8ClampedArray !== "undefined" ? Uint8ClampedArray.prototype : undefined,
    typeof Int16Array !== "undefined" ? Int16Array.prototype : undefined,
    typeof Uint16Array !== "undefined" ? Uint16Array.prototype : undefined,
    typeof Int32Array !== "undefined" ? Int32Array.prototype : undefined,
    typeof Uint32Array !== "undefined" ? Uint32Array.prototype : undefined,
    typeof Float32Array !== "undefined" ? Float32Array.prototype : undefined,
    typeof Float64Array !== "undefined" ? Float64Array.prototype : undefined,
  ];
  for (const proto of typedArrayProtos) {
    defineAtMethod(proto);
  }

  // Array.prototype.findLast / findLastIndex (Chrome 97+)
  const arrayProto = Array.prototype as unknown as Record<string, unknown>;
  if (typeof arrayProto.findLast !== "function") {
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
        return undefined;
      },
    });
  }
  if (typeof arrayProto.findLastIndex !== "function") {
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
  if (typeof arrayProto.toSorted !== "function") {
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
  if (typeof arrayProto.toReversed !== "function") {
    Object.defineProperty(Array.prototype, "toReversed", {
      configurable: true,
      writable: true,
      value: function toReversed<Item>(this: Item[]): Item[] {
        return Array.prototype.slice.call(this).reverse();
      },
    });
  }
  if (typeof arrayProto.toSpliced !== "function") {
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
          copy.splice(start, deleteCount ?? 0, ...items);
        }
        return copy;
      },
    });
  }
  if (typeof arrayProto.with !== "function") {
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
  if (typeof stringProto.replaceAll !== "function") {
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
          typeof replaceValue === "function" ? replaceValue(needle) : String(replaceValue),
        );
      },
    });
  }

  // Promise.allSettled (Chrome 76+) & Promise.withResolvers (Chrome 119+)
  const promiseCtor = Promise as unknown as Record<string, unknown>;
  if (typeof promiseCtor.allSettled !== "function") {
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
  if (typeof promiseCtor.withResolvers !== "function") {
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
  if (typeof globalScope.structuredClone !== "function") {
    const cloneValue = (input: unknown, seen: WeakMap<object, unknown>): unknown => {
      if (input === null || typeof input !== "object") {
        return input;
      }
      const existing = seen.get(input);
      if (existing !== undefined) {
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
          return new DataView(input.buffer.slice(input.byteOffset, input.byteOffset + input.byteLength));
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
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID !== "function") {
    try {
      Object.defineProperty(crypto, "randomUUID", {
        configurable: true,
        writable: true,
        value: (): string => {
          const bytes = new Uint8Array(16);
          crypto.getRandomValues(bytes);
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
  if (typeof Uint8Array !== "undefined") {
    const u8Proto = Uint8Array.prototype as unknown as Record<string, unknown>;
    if (typeof u8Proto.toBase64 !== "function") {
      Object.defineProperty(Uint8Array.prototype, "toBase64", {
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
    if (typeof u8Proto.toHex !== "function") {
      Object.defineProperty(Uint8Array.prototype, "toHex", {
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
  if (typeof Blob !== "undefined" && typeof FileReader !== "undefined") {
    const blobProto = Blob.prototype as unknown as Record<string, unknown>;
    if (typeof blobProto.arrayBuffer !== "function") {
      Object.defineProperty(Blob.prototype, "arrayBuffer", {
        configurable: true,
        writable: true,
        value: function blobArrayBuffer(this: Blob): Promise<ArrayBuffer> {
          return new Promise<ArrayBuffer>((resolve, reject) => {
            const reader = new FileReader();
            reader.onload = () => resolve(reader.result as ArrayBuffer);
            reader.onerror = () => reject(reader.error ?? new Error("读取 Blob 失败"));
            reader.readAsArrayBuffer(this);
          });
        },
      });
    }
    if (typeof blobProto.text !== "function") {
      Object.defineProperty(Blob.prototype, "text", {
        configurable: true,
        writable: true,
        value: function blobText(this: Blob): Promise<string> {
          return new Promise<string>((resolve, reject) => {
            const reader = new FileReader();
            reader.onload = () => resolve(String(reader.result ?? ""));
            reader.onerror = () => reject(reader.error ?? new Error("读取文本失败"));
            reader.readAsText(this);
          });
        },
      });
    }
  }

  // AbortSignal.timeout (Chrome 103+) & AbortSignal.any (Chrome 116+)
  if (typeof AbortController !== "undefined" && typeof AbortSignal !== "undefined") {
    const signalCtor = AbortSignal as unknown as Record<string, unknown>;
    if (typeof signalCtor.timeout !== "function") {
      signalCtor.timeout = (milliseconds: number): AbortSignal => {
        const controller = new AbortController();
        setTimeout(() => {
          controller.abort(new DOMException("TimeoutError", "TimeoutError"));
        }, milliseconds);
        return controller.signal;
      };
    }
    if (typeof signalCtor.any !== "function") {
      signalCtor.any = (signals: Iterable<AbortSignal>): AbortSignal => {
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
  if (typeof Element !== "undefined") {
    const elemProto = Element.prototype as unknown as Record<string, unknown>;
    if (typeof elemProto.replaceChildren !== "function") {
      Object.defineProperty(Element.prototype, "replaceChildren", {
        configurable: true,
        writable: true,
        value: function replaceChildren(this: Element, ...nodes: Array<Node | string>): void {
          while (this.firstChild) {
            this.removeChild(this.firstChild);
          }
          for (const item of nodes) {
            this.appendChild(typeof item === "string" ? document.createTextNode(item) : item);
          }
        },
      });
    }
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
  if (typeof window === "undefined") {
    return;
  }
  const token = (window as unknown as KylinTokenCarrier).__ZPACK_KYLIN_TOKEN__;
  if (typeof token !== "string" || token.length === 0) {
    return;
  }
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
        detail: detail ?? "",
        url: window.location.href,
        userAgent: typeof navigator !== "undefined" ? navigator.userAgent : "",
      }),
    }).catch(() => {
      // 忽略上报网络异常
    });
  } catch {
    // 静默兜底
  }
}
