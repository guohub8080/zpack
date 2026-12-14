//! `zpack hash`：文件哈希计算与校验（`cli/hash.go` 的移植）。
//!
//! 四种形态：
//! - `hash <文件...> [--algorithm 算法]` → 计算哈希（多文件逐条）
//! - `hash <文件...> --algorithm 算法 --output 清单` → 生成 shasum 兼容校验清单
//! - `hash <文件> --algorithm 算法 --expect <十六进制>` → 单文件校验（匹配 exit 0 / 不匹配 exit 1）
//! - `hash --check <清单>` → 批量校验（算法按哈希长度自动判定）

use std::io::Read;

use sha2::Digest;

use crate::contract::Outcome;
use crate::contract::gopath;
use crate::contract::gotext;
use crate::contract::json::Json;

/// 哈希流式读取块大小（1MB——内存有界，任意大文件）
const HASH_IO_BLOCK: usize = 1 << 20;

/// 缺省算法
const DEFAULT_ALGORITHM: &str = "sha256";

/// 支持的算法清单（报错文案用）
const KNOWN_ALGORITHMS: &str = "md5/sha1/sha224/sha256/sha384/sha512/crc32";

/// 哈希算法规格（`by_hex_length` 按十六进制长度反查；crc32 为 IEEE 多项式——zlib/zip 同款）
#[derive(Clone, Copy)]
pub struct HashAlgorithm {
    pub name: &'static str,
    pub hex_length: usize,
    kind: DigestKind,
}

/// 摘要器的种类
#[derive(Clone, Copy)]
enum DigestKind {
    Md5,
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
    Crc32,
}

/// 支持的算法表（`--algorithm` 取值；十六进制长度互不相同，清单校验据此反推算法）
const ALGORITHMS: [HashAlgorithm; 7] = [
    HashAlgorithm {
        name: "md5",
        hex_length: 32,
        kind: DigestKind::Md5,
    },
    HashAlgorithm {
        name: "sha1",
        hex_length: 40,
        kind: DigestKind::Sha1,
    },
    HashAlgorithm {
        name: "sha224",
        hex_length: 56,
        kind: DigestKind::Sha224,
    },
    HashAlgorithm {
        name: "sha256",
        hex_length: 64,
        kind: DigestKind::Sha256,
    },
    HashAlgorithm {
        name: "sha384",
        hex_length: 96,
        kind: DigestKind::Sha384,
    },
    HashAlgorithm {
        name: "sha512",
        hex_length: 128,
        kind: DigestKind::Sha512,
    },
    HashAlgorithm {
        name: "crc32",
        hex_length: 8,
        kind: DigestKind::Crc32,
    },
];

fn find_algorithm(name: &str) -> Option<HashAlgorithm> {
    ALGORITHMS.iter().copied().find(|algo| algo.name == name)
}

/// 按十六进制长度反推算法（清单批量校验用）
fn algorithm_by_hex_length(hex_length: usize) -> Option<HashAlgorithm> {
    ALGORITHMS
        .iter()
        .copied()
        .find(|algo| algo.hex_length == hex_length)
}

/// `hash` 命令入口
pub fn run(command_args: &[String]) -> Outcome {
    // 解析参数（值旗标跳过后继值，未知旗标静默忽略）
    let mut algorithm_name = String::from(DEFAULT_ALGORITHM);
    let mut expect_value = String::new();
    let mut output_manifest = String::new();
    let mut check_manifest_path = String::new();
    let mut input_paths: Vec<String> = Vec::new();
    let mut arg_idx = 0;
    while arg_idx < command_args.len() {
        match command_args[arg_idx].as_str() {
            "--algorithm" => {
                if arg_idx + 1 >= command_args.len() {
                    return Outcome::error("--algorithm 缺少值");
                }
                // 大小写与连字符归一（SHA-256 → sha256）
                algorithm_name = command_args[arg_idx + 1].replace('-', "").to_lowercase();
                arg_idx += 1;
            }
            "--expect" => {
                if arg_idx + 1 >= command_args.len() {
                    return Outcome::error("--expect 缺少值");
                }
                expect_value = command_args[arg_idx + 1].clone();
                arg_idx += 1;
            }
            "--output" => {
                if arg_idx + 1 >= command_args.len() {
                    return Outcome::error("--output 缺少值");
                }
                output_manifest = command_args[arg_idx + 1].clone();
                arg_idx += 1;
            }
            "--check" => {
                if arg_idx + 1 >= command_args.len() {
                    return Outcome::error("--check 缺少值");
                }
                check_manifest_path = command_args[arg_idx + 1].clone();
                arg_idx += 1;
            }
            flag if flag.starts_with('-') => {
                // 未知旗标静默忽略
            }
            _ => input_paths.push(command_args[arg_idx].clone()),
        }
        arg_idx += 1;
    }

    let Some(algo) = find_algorithm(&algorithm_name) else {
        return Outcome::error(format!(
            "未知算法: {algorithm_name}（支持 {KNOWN_ALGORITHMS}）"
        ));
    };

    if !check_manifest_path.is_empty() {
        if !expect_value.is_empty() || !output_manifest.is_empty() {
            return Outcome::error("--check 不能与 --expect/--output 同时使用");
        }
        return check_manifest(&check_manifest_path);
    }
    if !expect_value.is_empty() {
        if !output_manifest.is_empty() {
            return Outcome::error("--expect 不能与 --output 同时使用");
        }
        if input_paths.len() != 1 {
            return Outcome::error("--expect 校验需要恰好一个文件");
        }
        return verify_single(&input_paths[0], algo, &expect_value);
    }
    if !output_manifest.is_empty() {
        if input_paths.is_empty() {
            return Outcome::error("--output 生成清单需要至少一个文件");
        }
        return write_manifest(&input_paths, algo, &output_manifest);
    }
    if input_paths.is_empty() {
        return Outcome::error(
            "用法: hash <文件...> [--algorithm 算法] [--expect 值] [--output 清单] [--check 清单]",
        );
    }
    compute(&input_paths, algo)
}

/// 流式计算单个文件哈希（1MB 块，内存有界）；错误文案是 Go `os` 包的 PathError 原文
fn hash_file(path: &str, algo: HashAlgorithm) -> Result<(String, i64), String> {
    let mut file = std::fs::File::open(path)
        .map_err(|open_err| gopath::go_path_error("open", path, &open_err))?;
    let mut digest = DigestState::new(algo.kind);
    let mut buffer = vec![0u8; HASH_IO_BLOCK];
    let mut size_bytes: i64 = 0;
    loop {
        let read_count = file
            .read(&mut buffer)
            .map_err(|read_err| gopath::go_path_error("read", path, &read_err))?;
        if read_count == 0 {
            break;
        }
        digest.update(&buffer[..read_count]);
        size_bytes += read_count as i64;
    }
    Ok((hex_encode(&digest.finish()), size_bytes))
}

/// 路径校验（存在 + 非目录）后计算哈希；返回错误文案（Err = 失败）
fn stat_and_hash(absolute_path: &str, algo: HashAlgorithm) -> Result<(String, i64), String> {
    let info =
        std::fs::metadata(absolute_path).map_err(|_| format!("路径不存在：{absolute_path}"))?;
    if info.is_dir() {
        return Err(format!("不支持对目录计算哈希：{absolute_path}"));
    }
    hash_file(absolute_path, algo).map_err(|hash_err| format!("读取文件失败: {hash_err}"))
}

/// 计算模式：多文件逐条输出
fn compute(input_paths: &[String], algo: HashAlgorithm) -> Outcome {
    let mut results: Vec<Json> = Vec::with_capacity(input_paths.len());
    for input_path in input_paths {
        let absolute_path = gopath::abs(input_path).unwrap_or_default();
        match stat_and_hash(&absolute_path, algo) {
            Err(hash_err) => return Outcome::error(hash_err),
            Ok((digest_value, size_bytes)) => {
                results.push(file_json(&absolute_path, size_bytes, &digest_value))
            }
        }
    }
    Outcome::success_json(&Json::object(vec![
        ("algorithm", Json::str(algo.name)),
        ("files", Json::Array(results)),
    ]))
}

fn file_json(absolute_path: &str, size_bytes: i64, digest_value: &str) -> Json {
    Json::object(vec![
        ("path", Json::str(absolute_path)),
        ("size_bytes", Json::Int(size_bytes)),
        ("hash", Json::str(digest_value)),
    ])
}

/// 单文件校验模式：--expect 与实算比对（匹配 exit 0 / 不匹配 exit 1）
fn verify_single(input_path: &str, algo: HashAlgorithm, expect_value: &str) -> Outcome {
    let normalized = expect_value.trim().to_lowercase();
    if normalized.len() != algo.hex_length {
        return Outcome::error(format!(
            "--expect 期望 {} 位十六进制（{}），收到 {} 位",
            algo.hex_length,
            algo.name,
            normalized.len()
        ));
    }
    if !normalized.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Outcome::error(format!("--expect 不是合法十六进制: {expect_value}"));
    }
    let absolute_path = gopath::abs(input_path).unwrap_or_default();
    let (digest_value, size_bytes) = match stat_and_hash(&absolute_path, algo) {
        Err(hash_err) => return Outcome::error(hash_err),
        Ok(hashed) => hashed,
    };
    let is_match = digest_value == normalized;
    let result = Json::object(vec![
        ("is_match", Json::Bool(is_match)),
        ("algorithm", Json::str(algo.name)),
        ("path", Json::str(&absolute_path)),
        ("size_bytes", Json::Int(size_bytes)),
        ("hash", Json::str(&digest_value)),
        ("expected", Json::str(&normalized)),
    ]);
    if is_match {
        Outcome::success_json(&result)
    } else {
        Outcome::verdict_failure(&result)
    }
}

/// 清单生成模式：shasum 文本格式（`<hex><两空格><原路径>`），
/// 产出可直接被 `shasum -a N -c` / zpack hash --check 消费
fn write_manifest(input_paths: &[String], algo: HashAlgorithm, manifest_path: &str) -> Outcome {
    let mut builder = String::new();
    for input_path in input_paths {
        let absolute_path = gopath::abs(input_path).unwrap_or_default();
        match stat_and_hash(&absolute_path, algo) {
            Err(hash_err) => return Outcome::error(hash_err),
            Ok((digest_value, _)) => {
                builder.push_str(&digest_value);
                builder.push_str("  ");
                builder.push_str(input_path);
                builder.push('\n');
            }
        }
    }
    if let Err(write_err) = gopath::write_file(manifest_path, builder.as_bytes(), 0o644) {
        return Outcome::error(format!("无法写入清单: {write_err}"));
    }
    let absolute_manifest = gopath::abs(manifest_path).unwrap_or_default();
    Outcome::success_json(&Json::object(vec![
        ("output", Json::str(absolute_manifest)),
        ("algorithm", Json::str(algo.name)),
        ("file_count", Json::Int(input_paths.len() as i64)),
    ]))
}

/// 清单批量校验模式：逐行解析（算法按 hex 长度自动判定），
/// 相对路径以清单所在目录为基准；任一不匹配/缺失 → exit 1
fn check_manifest(manifest_path: &str) -> Outcome {
    let content = match gopath::read_file(manifest_path) {
        Ok(content) => content,
        Err(read_err) => return Outcome::error(format!("无法读取清单: {read_err}")),
    };
    let absolute_manifest = gopath::abs(manifest_path).unwrap_or_default();
    let base_dir = gopath::dir(&absolute_manifest);

    let mut mismatched: Vec<Json> = Vec::new();
    let mut missing: Vec<Json> = Vec::new();
    let mut checked_count: i64 = 0;
    let mut matched_count: i64 = 0;

    for (line_idx, raw_line) in content.split(|byte| *byte == b'\n').enumerate() {
        let line = gotext::trim_space(raw_line);
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let Some(space_idx) = line.iter().position(|byte| *byte == b' ') else {
            return Outcome::error(format!(
                "清单第 {} 行无法解析: {}",
                line_idx + 1,
                String::from_utf8_lossy(raw_line)
            ));
        };
        let expected_hex = String::from_utf8_lossy(&line[..space_idx]).to_lowercase();
        let mut remainder = &line[space_idx + 1..];
        // shasum 分隔形态："  "（文本）或 " *"（二进制）
        if remainder.first() == Some(&b'*') || remainder.first() == Some(&b' ') {
            remainder = &remainder[1..];
        }
        let entry_path = String::from_utf8_lossy(remainder).into_owned();
        let Some(algo) = algorithm_by_hex_length(expected_hex.len()) else {
            return Outcome::error(format!(
                "清单第 {} 行哈希长度 {} 无法判定算法",
                line_idx + 1,
                expected_hex.len()
            ));
        };
        let resolved_path = if gopath::is_abs(&entry_path) {
            entry_path
        } else {
            gopath::join(&[&base_dir, &entry_path])
        };
        checked_count += 1;
        match stat_and_hash(&resolved_path, algo) {
            Err(_) => missing.push(Json::str(resolved_path)),
            Ok((digest_value, _)) if digest_value == expected_hex => matched_count += 1,
            Ok((digest_value, _)) => mismatched.push(Json::object(vec![
                ("path", Json::str(resolved_path)),
                ("algorithm", Json::str(algo.name)),
                ("expected", Json::str(expected_hex)),
                ("actual", Json::str(digest_value)),
            ])),
        }
    }

    let all_match = mismatched.is_empty() && missing.is_empty();
    let result = Json::object(vec![
        ("checked", Json::Int(checked_count)),
        ("matched", Json::Int(matched_count)),
        ("mismatched", Json::Array(mismatched)),
        ("missing", Json::Array(missing)),
    ]);
    if all_match {
        Outcome::success_json(&result)
    } else {
        Outcome::verdict_failure(&result)
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 进行中的摘要器
enum DigestState {
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha224(sha2::Sha224),
    Sha256(sha2::Sha256),
    Sha384(sha2::Sha384),
    Sha512(sha2::Sha512),
    Crc32(crc32fast::Hasher),
}

impl DigestState {
    fn new(kind: DigestKind) -> Self {
        match kind {
            DigestKind::Md5 => DigestState::Md5(md5::Md5::new()),
            DigestKind::Sha1 => DigestState::Sha1(sha1::Sha1::new()),
            DigestKind::Sha224 => DigestState::Sha224(sha2::Sha224::new()),
            DigestKind::Sha256 => DigestState::Sha256(sha2::Sha256::new()),
            DigestKind::Sha384 => DigestState::Sha384(sha2::Sha384::new()),
            DigestKind::Sha512 => DigestState::Sha512(sha2::Sha512::new()),
            DigestKind::Crc32 => DigestState::Crc32(crc32fast::Hasher::new()),
        }
    }

    fn update(&mut self, data: &[u8]) {
        match self {
            DigestState::Md5(digest) => digest.update(data),
            DigestState::Sha1(digest) => digest.update(data),
            DigestState::Sha224(digest) => digest.update(data),
            DigestState::Sha256(digest) => digest.update(data),
            DigestState::Sha384(digest) => digest.update(data),
            DigestState::Sha512(digest) => digest.update(data),
            DigestState::Crc32(digest) => digest.update(data),
        }
    }

    fn finish(self) -> Vec<u8> {
        match self {
            DigestState::Md5(digest) => digest.finalize().to_vec(),
            DigestState::Sha1(digest) => digest.finalize().to_vec(),
            DigestState::Sha224(digest) => digest.finalize().to_vec(),
            DigestState::Sha256(digest) => digest.finalize().to_vec(),
            DigestState::Sha384(digest) => digest.finalize().to_vec(),
            DigestState::Sha512(digest) => digest.finalize().to_vec(),
            // Go 的 hash/crc32 摘要是大端 4 字节
            DigestState::Crc32(digest) => digest.finalize().to_be_bytes().to_vec(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 空输入的摘要值取自各算法的公开标准向量
    #[test]
    fn empty_digests_match_known_vectors() {
        for (name, expected) in [
            ("md5", "d41d8cd98f00b204e9800998ecf8427e"),
            ("sha1", "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
            (
                "sha224",
                "d14a028c2a3a2bc9476102bb288234c415a2b01f828ea62ac5b3e42f",
            ),
            (
                "sha256",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                "sha384",
                "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da274edebfe76f65fbd51ad2f14898b95b",
            ),
            (
                "sha512",
                "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
            ),
            ("crc32", "00000000"),
        ] {
            let algo = find_algorithm(name).expect("算法必在表里");
            let mut digest = DigestState::new(algo.kind);
            digest.update(b"");
            assert_eq!(hex_encode(&digest.finish()), expected, "{name}");
            assert_eq!(algorithm_by_hex_length(algo.hex_length).unwrap().name, name);
        }
    }

    #[test]
    fn known_vectors_with_input() {
        for (name, expected) in [
            ("md5", "900150983cd24fb0d6963f7d28e17f72"),
            ("sha1", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            (
                "sha256",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            ("crc32", "352441c2"),
        ] {
            let algo = find_algorithm(name).expect("算法必在表里");
            let mut digest = DigestState::new(algo.kind);
            digest.update(b"abc");
            assert_eq!(hex_encode(&digest.finish()), expected, "{name}");
        }
        // CRC-32 的标准校验值（IEEE 多项式）
        let algo = find_algorithm("crc32").expect("算法必在表里");
        let mut digest = DigestState::new(algo.kind);
        digest.update(b"123456789");
        assert_eq!(hex_encode(&digest.finish()), "cbf43926");
    }
}
