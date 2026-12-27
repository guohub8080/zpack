//! 若前端已完成构建（`gui-tauri/dist/index.html` 存在，或经 `ZPACK_EMBED_DIST_DIR` 指定），
//! 将前端全部静态资源打包为单一二进制镜像 `embedded_dist.bin` 并发出 `has_embedded_dist` 特性开关。
//!
//! 这样 `zpack-kylin` 桌面桥接器可直接从 ELF/Mach-O 只读段零拷贝托管全部 50+ 工具页，
//! 彻底消除 200+ 个零散小文件，发行包仅保留核心二进制与极简脚本。

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

/// 允许显式指定待内嵌前端产物目录的环境变量
const EMBED_DIST_DIR_ENV: &str = "ZPACK_EMBED_DIST_DIR";

/// 显式禁用内嵌前端产物的环境变量（`1` / `true` 生效）
const NO_EMBED_DIST_ENV: &str = "ZPACK_NO_EMBED_DIST";

/// 二进制资源包魔数头（8 字节）
const BUNDLE_MAGIC: &[u8; 8] = b"ZPDIST01";

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_embedded_dist)");
    println!("cargo:rerun-if-env-changed={EMBED_DIST_DIR_ENV}");
    println!("cargo:rerun-if-env-changed={NO_EMBED_DIST_ENV}");

    if is_embed_disabled() {
        return;
    }

    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let dist_dir = env::var(EMBED_DIST_DIR_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(&manifest_dir)
                .join("..")
                .join("gui-tauri")
                .join("dist")
        });

    let index_html = dist_dir.join("index.html");
    println!("cargo:rerun-if-changed={}", dist_dir.display());
    println!("cargo:rerun-if-changed={}", index_html.display());
    if !index_html.is_file() {
        return;
    }

    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    collect_files(&dist_dir, &dist_dir, &mut entries);
    entries.sort_by(|left, right| left.0.cmp(&right.0));

    let out_dir = match env::var("OUT_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => return,
    };
    let bundle_path = out_dir.join("embedded_dist.bin");
    write_bundle(&bundle_path, &entries);
    println!("cargo:rustc-cfg=has_embedded_dist");
}

fn is_embed_disabled() -> bool {
    let Ok(value) = env::var(NO_EMBED_DIST_ENV) else {
        return false;
    };
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn collect_files(root: &Path, current: &Path, out: &mut Vec<(String, PathBuf)>) {
    println!("cargo:rerun-if-changed={}", current.display());
    let Ok(read_dir) = fs::read_dir(current) else {
        return;
    };
    let mut children: Vec<PathBuf> = read_dir
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    children.sort();

    for path in children {
        let Some(name) = path.file_name().and_then(|item| item.to_str()) else {
            continue;
        };
        // 跳过 macOS 桌面元文件，确保跨平台包体纯净
        if name == ".DS_Store" || name.starts_with("._") {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, out);
        } else if path.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
            if let Ok(relative) = path.strip_prefix(root) {
                let web_path = logical_web_path(relative);
                if !web_path.is_empty() {
                    out.push((web_path, path));
                }
            }
        }
    }
}

/// 将相对文件系统的路径转为标准化 HTTP 逻辑路径（始终使用 `/` 分隔，不含前导 `/`）
fn logical_web_path(relative: &Path) -> String {
    let segments: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    segments.join("/")
}

fn write_bundle(bundle_path: &Path, entries: &[(String, PathBuf)]) {
    let mut loaded: Vec<(&str, Vec<u8>)> = Vec::with_capacity(entries.len());
    for (web_path, disk_path) in entries {
        let bytes = fs::read(disk_path)
            .unwrap_or_else(|err| panic!("读取待内嵌前端文件 {} 失败: {err}", disk_path.display()));
        loaded.push((web_path.as_str(), bytes));
    }

    // 计算索引表之后的数据段起始偏移：magic(8) + count(4) + sum(4 + path_len + 8 + 8)
    let mut header_bytes: u64 = 8 + 4;
    for (web_path, _) in &loaded {
        header_bytes += 4 + web_path.len() as u64 + 8 + 8;
    }

    let mut file = File::create(bundle_path)
        .unwrap_or_else(|err| panic!("创建内嵌前端镜像 {} 失败: {err}", bundle_path.display()));
    file.write_all(BUNDLE_MAGIC).expect("写魔数头");
    let count = u32::try_from(loaded.len()).expect("内嵌前端文件数超出 u32 上限");
    file.write_all(&count.to_le_bytes()).expect("写文件数量");

    let mut cursor = header_bytes;
    for (web_path, bytes) in &loaded {
        let path_bytes = web_path.as_bytes();
        let path_len = u32::try_from(path_bytes.len()).expect("路径长度超出 u32 上限");
        let data_len = bytes.len() as u64;
        file.write_all(&path_len.to_le_bytes()).expect("写路径长度");
        file.write_all(path_bytes).expect("写路径");
        file.write_all(&cursor.to_le_bytes()).expect("写数据偏移");
        file.write_all(&data_len.to_le_bytes()).expect("写数据长度");
        cursor += data_len;
    }

    for (_, bytes) in &loaded {
        file.write_all(bytes).expect("写文件内容");
    }
    file.flush().expect("刷新内嵌前端镜像");
}
