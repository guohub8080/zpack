//! 构建期注入版本号：`git rev-parse --short HEAD` → 编译期环境变量 `ZPACK_VERSION`。
//! 与 Go CLI 的 `-ldflags "-X main.version=$(git rev-parse --short HEAD)"` 同源同值。
//!
//! 另外按静态库在不在决定链接什么：官方 7-Zip（写 .7z）、官方 ffmpeg / ffprobe CLI 与 libav 家族
//! （媒体家族与 `zpack ffmpeg` 透传）。库不在时对应的 `cfg` 不发，那些能力报「需完整版」。
//!
//! 仅当 git 的引用文件变化时重跑（新提交、切分支）；工作区内容有未提交改动时与 Go 侧一致——不加脏标记。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 不在 git 仓库里（或 git 不可用）时的版本号
const FALLBACK_VERSION: &str = "dev";

/// 各平台产线前缀的默认目录（库统一落在前缀的 `lib/`，由 `build_cli/*/…_static.sh` 产出，不入库）
const MAC_PREFIX_DIR: &str = "../build_cli/mac/prefix";
const WINDOWS_PREFIX_DIR: &str = "../build_cli/windows/prefix";
const LINUX_PREFIX_DIR: &str = "../build_cli/linux/prefix";

/// 可覆盖产线前缀的环境变量：`ZPACK_SEVENZ_PREFIX` 只管 7z 库；`ZPACK_FFMPEG_PREFIX` 是完整版产线
/// `build.sh` 导出的那一个（两份库都在它指的前缀里）；`ZPACK_OCR_MODEL_DIR` 可覆盖内置 OCR 权重目录
const SEVENZ_PREFIX_ENV: &str = "ZPACK_SEVENZ_PREFIX";
const FFMPEG_PREFIX_ENV: &str = "ZPACK_FFMPEG_PREFIX";
const OCR_MODEL_DIR_ENV: &str = "ZPACK_OCR_MODEL_DIR";

/// 默认前缀目录（按目标平台的产线定）；`override_env_names` 依次是可覆盖它的环境变量
fn platform_prefix_dir(target_os: &str, override_env_names: &[&str]) -> Option<PathBuf> {
    let platform_dir = match target_os {
        "macos" => MAC_PREFIX_DIR,
        "windows" => WINDOWS_PREFIX_DIR,
        "linux" => LINUX_PREFIX_DIR,
        _ => return None,
    };
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let override_dir = override_env_names.iter().find_map(|env_name| {
        println!("cargo:rerun-if-env-changed={env_name}");
        std::env::var(env_name)
            .ok()
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    Some(override_dir.unwrap_or_else(|| Path::new(&manifest_dir).join(platform_dir)))
}

fn main() {
    for reference_path in [
        "../.git/HEAD",
        "../.git/packed-refs",
        "../.git/refs/heads",
        "../.git/refs/remotes",
    ] {
        println!("cargo:rerun-if-changed={reference_path}");
    }
    let version = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|head_text| !head_text.is_empty())
        .unwrap_or_else(|| FALLBACK_VERSION.to_string());
    println!("cargo:rustc-env=ZPACK_VERSION={version}");
    let linked_sevenz = link_sevenz_cli();
    let linked_ffmpeg = link_ffmpeg_tools();
    if linked_sevenz || linked_ffmpeg {
        link_windows_gnu_cxx_runtime();
    }
    embed_ocr_models();
}

/// 7z 对象用到的 Windows 系统库：7-Zip 自己的 Build.mak `LIBS`，加头文件里 `#pragma comment(lib)` 点名的
/// `uuid.lib`（全是出厂 DLL）
const SEVENZ_WINDOWS_SYSTEM_LIBS: [&str; 6] =
    ["oleaut32", "ole32", "user32", "advapi32", "shell32", "uuid"];

/// 官方 7-Zip C++ 静态库在不在：在就链进来并发 `has_sevenz_cli`；不在时 `archive::sevenzcli` 走桩、7z 写入报「需完整版」。
/// mac/linux 的库是 `ld -r` 合并后的单一成员归档；Windows 的库（MSVC `zpack_7zcli.lib` 或 MinGW `libzpack_7zcli.a`）
/// 是整包对象归档，必须 whole-archive——7z 的格式 / 编码器注册靠静态构造函数，普通按需拉取的静态库拉不到这些注册对象（命令全 E_NOTIMPL）
fn link_sevenz_cli() -> bool {
    println!("cargo:rustc-check-cfg=cfg(has_sevenz_cli)");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    // 库名随平台与工具链产线（mac/linux 与 windows-gnu：.a；windows-msvc：.lib）；别的目标平台即使目录里有也不能混链
    let lib_file = match (target_os.as_str(), target_env.as_str()) {
        ("macos" | "linux", _) => "libzpack_7zcli.a",
        ("windows", "msvc") => "zpack_7zcli.lib",
        ("windows", _) => "libzpack_7zcli.a",
        _ => return false,
    };
    let Some(prefix_dir) = platform_prefix_dir(&target_os, &[SEVENZ_PREFIX_ENV, FFMPEG_PREFIX_ENV])
    else {
        return false;
    };
    let libs_dir = prefix_dir.join("lib");
    let lib_path = libs_dir.join(lib_file);
    // 库出现 / 消失都要重跑（开发机上跑过产线前后行为不同）
    println!("cargo:rerun-if-changed={}", lib_path.display());
    if !lib_path.is_file() {
        return false;
    }
    println!("cargo:rustc-link-search=native={}", libs_dir.display());
    if target_os == "windows" {
        // Windows（MSVC /MD 或 MSYS2/UCRT64 GNU）均共享动态 UCRT；注册 ctor 靠 whole-archive 整包链入。
        // 注意 windows-gnu 的 C++ 运行库（stdc++ / winpthread）必须在 whole-archive 之后以 `static:-bundle=` 注入，
        // 统一由 `link_windows_gnu_cxx_runtime` 收尾（若用默认 +bundle 会被提前打包进 librust_core.rlib 而排在 7z 之前）。
        println!("cargo:rustc-link-lib=static:+whole-archive=zpack_7zcli");
        if target_env != "msvc" {
            println!("cargo:rustc-link-lib=gdi32");
        }
        for lib in SEVENZ_WINDOWS_SYSTEM_LIBS {
            println!("cargo:rustc-link-lib={lib}");
        }
    } else if target_os == "linux" {
        // Linux ELF GNU ld 按序解析：`libzpack_7zcli.a` 经 `ld -r` 合并为单成员归档，随后链 stdc++ / pthread / dl / m
        println!("cargo:rustc-link-lib=static=zpack_7zcli");
        println!("cargo:rustc-link-lib=stdc++");
        println!("cargo:rustc-link-lib=pthread");
        println!("cargo:rustc-link-lib=dl");
        println!("cargo:rustc-link-lib=m");
    } else {
        println!("cargo:rustc-link-lib=static=zpack_7zcli");
        println!("cargo:rustc-link-lib=c++");
    }
    println!("cargo:rustc-cfg=has_sevenz_cli");
    true
}

/// 对象库要用到的 libav 家族与编码器（产线前缀里的静态库），按「谁依赖谁」排：调用方在前、
/// 被依赖的在后（GNU ld 按序解析，mac 的 ld64 不挑）。avdevice 排头：ffmpeg CLI 引用它
/// （-devices / -sources / -sinks），少了就是一串 `avdevice_*` 未定义
const FFMPEG_LIBAV_LIBS: [&str; 20] = [
    "avdevice",
    "avfilter",
    "avformat",
    "avcodec",
    "swscale",
    "swresample",
    "avutil",
    "vpx",
    "aom",
    "jxl_cms",
    "jxl_threads",
    "jxl",
    "hwy",
    "brotlienc",
    "brotlidec",
    "brotlicommon",
    "mp3lame",
    "opus",
    "x264",
    "x265",
];

/// libav 静态库用到的系统框架（`pkg-config --static --libs` 各包 Requires 链的并集：avdevice 那一份
/// 带 AVFoundation / Foundation / CoreAudio / CoreGraphics——ffmpeg CLI 引用它，少了就是一串 `avdevice_*` 未定义）
const FFMPEG_FRAMEWORKS: [&str; 14] = [
    "VideoToolbox",
    "CoreFoundation",
    "CoreMedia",
    "CoreVideo",
    "CoreServices",
    "CoreImage",
    "AppKit",
    "AudioToolbox",
    "Security",
    "OpenGL",
    "AVFoundation",
    "Foundation",
    "CoreAudio",
    "CoreGraphics",
];

/// libav 静态库用到的 macOS 系统库（出厂动态库）
const FFMPEG_MACOS_SYSTEM_LIBS: [&str; 7] = ["c++", "dl", "pthread", "m", "z", "bz2", "iconv"];

/// libav 静态库用到的 Linux 系统库：压缩静态库（`libz.a` / `libbz2.a` / `liblzma.a`）排前，
/// `stdc++` / `pthread` / `dl` / `m` 排后，满足 GNU ld 严格单遍依赖拓扑（例如 `liblzma.a` 引用 `pthread`）
const FFMPEG_LINUX_SYSTEM_LIBS: [&str; 7] = ["z", "bz2", "lzma", "stdc++", "pthread", "dl", "m"];

/// Linux 侧按 GNU ld 严格拓扑顺序排列的 libav 与编码器静态库（含 `jxl_merged` 化解 jxl↔jxl_cms 互引）
const FFMPEG_LINUX_LIBAV_LIBS: [&str; 15] = [
    "avdevice",
    "avfilter",
    "avformat",
    "avcodec",
    "swscale",
    "swresample",
    "avutil",
    "vpx",
    "aom",
    "jxl_threads",
    "jxl_merged",
    "mp3lame",
    "opus",
    "x264",
    "x265",
];

/// Windows（MSYS2/UCRT64 GNU ld）FFmpeg 专属静态压缩与编码支持库（以 `static:-bundle=` 排在 `librust_core.rlib`
/// 之后、`stdc++ / winpthread` 之前）
const FFMPEG_WINDOWS_STATIC_DEP_LIBS: [&str; 4] = ["z", "bz2", "lzma", "iconv"];

/// Windows（MSYS2/UCRT64 GNU ld）7-Zip 与 FFmpeg（jxl/x265）共用的静态 C++ 与线程运行库：
/// 必须以 `static:-bundle=` 在最后注入，确保排在 `librust_core.rlib` 与 `--whole-archive libzpack_7zcli.a`
/// 之后，且 `winpthread` 严格排在 `lzma` 与 `stdc++` 之后（Windows 陷阱 #19）
const WINDOWS_GNU_STATIC_CXX_RUNTIME_LIBS: [&str; 3] = ["stdc++", "atomic", "winpthread"];

/// Windows 侧 libav / avdevice / schannel / mediafoundation 用到的系统出厂库与静态 GUID 库（零非系统 DLL）
const FFMPEG_WINDOWS_SYSTEM_LIBS: [&str; 22] = [
    "ws2_32", "secur32", "bcrypt", "ncrypt", "crypt32", "ole32", "oleaut32", "uuid", "strmiids",
    "mfuuid", "gdi32", "user32", "advapi32", "shell32", "shlwapi", "psapi", "vfw32", "avicap32",
    "winmm", "imm32", "cfgmgr32", "userenv",
];

/// 官方 ffmpeg / ffprobe CLI 与它们依赖的静态 libav 家族在不在：都在就链进来。
/// 对象库发 `has_ffmpeg_cli` / `has_ffprobe_cli`（分别看两份库在不在）；libav 家族不在时两份都链不上——
/// 那是「完整版」才有的东西（`build_cli/{mac,linux,windows}/build.sh` 产线），纯构建下媒体家族与 ffmpeg 透传报「需完整版」。
fn link_ffmpeg_tools() -> bool {
    println!("cargo:rustc-check-cfg=cfg(has_ffmpeg_cli)");
    println!("cargo:rustc-check-cfg=cfg(has_ffprobe_cli)");
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let supports_static_ffmpeg = target_os == "macos"
        || target_os == "linux"
        || (target_os == "windows" && target_env != "msvc");
    if !supports_static_ffmpeg {
        return false;
    }
    let Some(prefix_dir) = platform_prefix_dir(&target_os, &[FFMPEG_PREFIX_ENV]) else {
        return false;
    };
    let libs_dir = prefix_dir.join("lib");
    let ffmpeg_lib = libs_dir.join("libzpack_ffmpeg_cli.a");
    let ffprobe_lib = libs_dir.join("libzpack_ffprobe_cli.a");
    let libavcodec_lib = libs_dir.join("libavcodec.a");
    for lib_path in [&ffmpeg_lib, &ffprobe_lib, &libavcodec_lib] {
        println!("cargo:rerun-if-changed={}", lib_path.display());
    }
    // 对象库引用的 libav 符号要靠静态库族解析：库族不在，对象库一份也链不了
    if !libavcodec_lib.is_file() {
        return false;
    }
    if !ffmpeg_lib.is_file() && !ffprobe_lib.is_file() {
        return false;
    }
    println!("cargo:rustc-link-search=native={}", libs_dir.display());
    if ffmpeg_lib.is_file() {
        println!("cargo:rustc-link-lib=static=zpack_ffmpeg_cli");
        println!("cargo:rustc-cfg=has_ffmpeg_cli");
    }
    if ffprobe_lib.is_file() {
        println!("cargo:rustc-link-lib=static=zpack_ffprobe_cli");
        println!("cargo:rustc-cfg=has_ffprobe_cli");
    }
    if target_os == "linux" {
        // GNU ld 严格单遍按序解析：libav 按调用链由外向内排列，jxl 族经 `libjxl_merged.a` 物理合并化解互引
        let has_jxl_merged = libs_dir.join("libjxl_merged.a").is_file();
        let libs: &[&str] = if has_jxl_merged {
            &FFMPEG_LINUX_LIBAV_LIBS
        } else {
            &FFMPEG_LIBAV_LIBS
        };
        for lib in libs {
            println!("cargo:rustc-link-lib=static={lib}");
        }
        // GNU ld 下某些静态库反向引用 avutil/avcodec 基础符号时补一次兜底顺序
        println!("cargo:rustc-link-lib=static=avutil");
        for lib in FFMPEG_LINUX_SYSTEM_LIBS {
            if libs_dir.join(format!("lib{lib}.a")).is_file() {
                println!("cargo:rustc-link-lib=static={lib}");
            } else {
                println!("cargo:rustc-link-lib={lib}");
            }
        }
    } else if target_os == "windows" {
        // Windows MSYS2/UCRT64 GNU ld 同样为严格单遍解析：libav 按由外向内排列，基础压缩/编码静态库以 `static:-bundle=`
        // 排在 rlib 之后，C++ 与线程静态运行库由 `link_windows_gnu_cxx_runtime` 排在最末
        let has_jxl_merged = libs_dir.join("libjxl_merged.a").is_file();
        let libs: &[&str] = if has_jxl_merged {
            &FFMPEG_LINUX_LIBAV_LIBS
        } else {
            &FFMPEG_LIBAV_LIBS
        };
        for lib in libs {
            println!("cargo:rustc-link-lib=static={lib}");
        }
        println!("cargo:rustc-link-lib=static=avutil");
        for lib in FFMPEG_WINDOWS_STATIC_DEP_LIBS {
            if libs_dir.join(format!("lib{lib}.a")).is_file() {
                println!("cargo:rustc-link-lib=static:-bundle={lib}");
            }
        }
        for lib in FFMPEG_WINDOWS_SYSTEM_LIBS {
            println!("cargo:rustc-link-lib={lib}");
        }
    } else {
        for lib in FFMPEG_LIBAV_LIBS {
            println!("cargo:rustc-link-lib=static={lib}");
        }
        for framework in FFMPEG_FRAMEWORKS {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
        for lib in FFMPEG_MACOS_SYSTEM_LIBS {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
    true
}

/// Windows GNU（MSYS2/UCRT64）在所有静态对象归档之后追加静态 `stdc++ / atomic / winpthread`。
/// 必须使用 `static:-bundle=`：默认的 `+bundle` 会把 `libstdc++.a` 提前塞进 `librust_core.rlib`，
/// 而在下游链接 `zpack.exe` 时 `--whole-archive libzpack_7zcli.a` 排在 `librust_core.rlib` 之后，
/// 会导致 7-Zip C++ 对象找不到 `operator delete[]` 与 RTTI `typeinfo` 符号。
fn link_windows_gnu_cxx_runtime() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env == "msvc" {
        return;
    }
    let Some(prefix_dir) = platform_prefix_dir(&target_os, &[FFMPEG_PREFIX_ENV, SEVENZ_PREFIX_ENV])
    else {
        return;
    };
    let libs_dir = prefix_dir.join("lib");
    println!("cargo:rustc-link-search=native={}", libs_dir.display());
    for lib in WINDOWS_GNU_STATIC_CXX_RUNTIME_LIBS {
        if libs_dir.join(format!("lib{lib}.a")).is_file() {
            println!("cargo:rustc-link-lib=static:-bundle={lib}");
        } else if lib == "winpthread" && libs_dir.join("libpthread.a").is_file() {
            println!("cargo:rustc-link-lib=static:-bundle=pthread");
        } else if lib == "stdc++" {
            println!("cargo:rustc-link-lib=static:-bundle=stdc++");
        }
    }
}

/// 跨平台内置离线 OCR 模型（PP-OCRv5-mobile MNN 权重）内嵌检查：
/// 若 `ZPACK_OCR_MODEL_DIR` 或默认的 `build_cli/ocr/prefix/ppocrv5-mobile/` 下齐备
/// `det.mnn`、`rec.mnn`、`dict.txt`，则发出 `has_embedded_ocr` 并导出绝对路径给
/// `include_bytes!` 直接编进单文件（运行时纯内存加载，零磁盘释盘、零外置依赖）。
fn embed_ocr_models() {
    println!("cargo:rustc-check-cfg=cfg(has_embedded_ocr)");
    println!("cargo:rerun-if-env-changed={OCR_MODEL_DIR_ENV}");

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let model_dir = std::env::var(OCR_MODEL_DIR_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(&manifest_dir)
                .join("..")
                .join("build_cli")
                .join("ocr")
                .join("prefix")
                .join("ppocrv5-mobile")
        });

    let det_path = model_dir.join("det.mnn");
    let rec_path = model_dir.join("rec.mnn");
    let dict_path = model_dir.join("dict.txt");
    for asset_path in [&det_path, &rec_path, &dict_path] {
        println!("cargo:rerun-if-changed={}", asset_path.display());
    }
    if !det_path.is_file() || !rec_path.is_file() || !dict_path.is_file() {
        return;
    }

    let det_resolved = det_path.canonicalize().unwrap_or(det_path);
    let rec_resolved = rec_path.canonicalize().unwrap_or(rec_path);
    let dict_resolved = dict_path.canonicalize().unwrap_or(dict_path);
    println!(
        "cargo:rustc-env=ZPACK_OCR_DET_PATH={}",
        det_resolved.display()
    );
    println!(
        "cargo:rustc-env=ZPACK_OCR_REC_PATH={}",
        rec_resolved.display()
    );
    println!(
        "cargo:rustc-env=ZPACK_OCR_DICT_PATH={}",
        dict_resolved.display()
    );
    println!("cargo:rustc-cfg=has_embedded_ocr");
}
