//! RSA 密钥生成与混合加密（`cli/crypto.go` 里 genkey / encrypt / decrypt 的引擎部分）。
//!
//! - 填充方案：RSA-OAEP-SHA256；大数据自动混合加密（RSA 保护 AES-256-GCM 会话密钥）
//! - 密钥格式：私钥 PKCS#1 PEM、公钥 PKIX PEM；输入自动识别 PEM / Base64 编码的 PEM
//!
//! PEM 解码是 Go `encoding/pem.Decode` 的逐行移植（先找 END、再回找最近的 BEGIN、
//! 头部行、结束行校验）——密钥内容与 Go CLI 互通，两边的产物互解。
//! 失败文案沿用 Go 的原文（`crypto/rsa: decryption error` 等），上层原样拼进 error_info。

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use rand::Rng;
use rsa::pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey, EncodeRsaPrivateKey};
use rsa::pkcs8::der::Decode;
use rsa::pkcs8::spki::{DecodePublicKey, SubjectPublicKeyInfoRef};
use rsa::pkcs8::{DecodePrivateKey, EncodePublicKey, LineEnding, PrivateKeyInfoRef};
use rsa::sha2::Sha256;
use rsa::traits::PublicKeyParts;
use rsa::{PrivateKey, PublicKey};

use crate::tools::base64::decode_standard;

/// 混合加密魔数前缀（区分直接 RSA vs 混合 RSA+AES）
pub const CRYPTO_HYBRID_MAGIC: &str = "ZPACK:";

/// OAEP 的摘要字节数（SHA-256）
const OAEP_HASH_BYTES: usize = 32;

/// 混合加密的会话密钥长度（AES-256）
const SESSION_KEY_BYTES: usize = 32;

/// AES-GCM 的随机数长度（12 字节，Go `cipher.GCM.NonceSize()` 的缺省值）
const GCM_NONCE_BYTES: usize = 12;

/// Go `rsa.ErrMessageTooLong` 的文案
const MESSAGE_TOO_LONG: &str = "crypto/rsa: message too long for RSA public key size";

/// Go `rsa.ErrDecryption` 的文案（不区分原因——不给攻击者判定oracle）
const DECRYPTION_ERROR: &str = "crypto/rsa: decryption error";

/// Go 解密认证失败时的文案（`cipher: message authentication failed`）
const AUTHENTICATION_FAILED: &str = "cipher: message authentication failed";

/// Go 认识的非 RSA 密钥算法标识（EC / Ed25519 / X25519 / DSA）——碰到时文案是「不是 RSA …」
const NON_RSA_ALGORITHM_OIDS: [&str; 4] = [
    "1.2.840.10045.2.1",
    "1.3.101.112",
    "1.3.101.110",
    "1.2.840.10040.4.1",
];

/// PEM 的块起止标记（与 Go `encoding/pem` 相同：换行打头，数据开头处可省略换行）
const PEM_START: &[u8] = b"\n-----BEGIN ";
const PEM_END: &[u8] = b"\n-----END ";
const PEM_END_OF_LINE: &[u8] = b"-----";

/// 生成的一对密钥（PEM 文本：私钥 PKCS#1、公钥 PKIX——与 Go 的输出同格式）
pub struct KeyPairPem {
    pub private_pem: String,
    pub public_pem: String,
}

/// 生成指定位数的密钥对并编码成 PEM
pub fn generate_key_pair(bits: usize) -> Result<KeyPairPem, String> {
    let mut rng = rand::rng();
    let private_key = PrivateKey::new(&mut rng, bits)
        .map_err(|gen_err| format!("crypto/rsa: key generation failed ({gen_err})"))?;
    let private_pem = private_key
        .to_pkcs1_pem(LineEnding::LF)
        .map_err(|encode_err| format!("crypto/rsa: key encoding failed ({encode_err})"))?
        .to_string();
    let public_pem = private_key
        .to_public_key()
        .to_public_key_pem(LineEnding::LF)
        .map_err(|encode_err| format!("crypto/rsa: key encoding failed ({encode_err})"))?;
    Ok(KeyPairPem {
        private_pem,
        public_pem,
    })
}

/// 解析公钥：自动识别 PEM 格式 / Base64 编码的 PEM
pub fn parse_public_key(key_text: &str) -> Result<PublicKey, String> {
    let key_text = key_text.trim();
    // 如果已是 PEM 格式
    if key_text.contains("-----BEGIN") {
        let (_, der_bytes) = pem_decode(key_text.as_bytes()).ok_or("无效的 PEM 格式")?;
        return parse_public_der(&der_bytes);
    }
    // 尝试 Base64 解码出 PEM（去掉换行/空白——macOS base64 命令是多行输出）
    let cleaned = strip_whitespace(key_text);
    let decoded = decode_standard(cleaned.as_bytes())
        .map_err(|_| "无法识别的公钥格式（需要 PEM 或 Base64 编码 PEM）")?;
    let (_, der_bytes) = pem_decode(&decoded).ok_or("Base64 解码后不是有效的 PEM")?;
    parse_public_der(&der_bytes)
}

fn parse_public_der(der_bytes: &[u8]) -> Result<PublicKey, String> {
    // 尝试 PKIX 格式（最通用）
    if let Ok(public_key) = PublicKey::from_public_key_der(der_bytes) {
        return Ok(public_key);
    }
    // PKIX 结构合法但算法不是 RSA
    if let Some(algorithm_oid) = public_algorithm_oid(der_bytes)
        && NON_RSA_ALGORITHM_OIDS.contains(&algorithm_oid.as_str())
    {
        return Err("不是 RSA 公钥".to_string());
    }
    // 尝试 PKCS1 格式
    if let Ok(public_key) = PublicKey::from_pkcs1_der(der_bytes) {
        return Ok(public_key);
    }
    Err("无法解析公钥 DER 数据".to_string())
}

/// 解析私钥：自动识别 PEM / Base64 编码的 PEM
pub fn parse_private_key(key_text: &str) -> Result<PrivateKey, String> {
    let key_text = key_text.trim();
    if key_text.contains("-----BEGIN") {
        let (_, der_bytes) = pem_decode(key_text.as_bytes()).ok_or("无效的 PEM 格式")?;
        return parse_private_der(&der_bytes);
    }
    let cleaned = strip_whitespace(key_text);
    let decoded = decode_standard(cleaned.as_bytes()).map_err(|_| "无法识别的私钥格式")?;
    let (_, der_bytes) = pem_decode(&decoded).ok_or("Base64 解码后不是有效的 PEM")?;
    parse_private_der(&der_bytes)
}

fn parse_private_der(der_bytes: &[u8]) -> Result<PrivateKey, String> {
    // PKCS1（传统 RSA 私钥格式）
    if let Ok(private_key) = PrivateKey::from_pkcs1_der(der_bytes) {
        return Ok(private_key);
    }
    // PKCS8（通用私钥格式）
    if let Ok(private_key) = PrivateKey::from_pkcs8_der(der_bytes) {
        return Ok(private_key);
    }
    // PKCS#8 结构合法但算法不是 RSA
    if let Some(algorithm_oid) = private_algorithm_oid(der_bytes)
        && NON_RSA_ALGORITHM_OIDS.contains(&algorithm_oid.as_str())
    {
        return Err("不是 RSA 私钥".to_string());
    }
    Err("无法解析私钥 DER 数据".to_string())
}

/// PKIX 外壳（SubjectPublicKeyInfo）的算法标识；结构不合法返回 None
fn public_algorithm_oid(der_bytes: &[u8]) -> Option<String> {
    SubjectPublicKeyInfoRef::from_der(der_bytes)
        .ok()
        .map(|spki| spki.algorithm.oid.to_string())
}

/// PKCS#8 外壳（PrivateKeyInfo）的算法标识；结构不合法返回 None
fn private_algorithm_oid(der_bytes: &[u8]) -> Option<String> {
    PrivateKeyInfoRef::from_der(der_bytes)
        .ok()
        .map(|info| info.algorithm.oid.to_string())
}

/// 去掉换行、回车、空格、制表符（Go 的 `strings.Map` 同款）
fn strip_whitespace(text: &str) -> String {
    text.chars()
        .filter(|character| !matches!(character, '\n' | '\r' | ' ' | '\t'))
        .collect()
}

// ── 加密 / 解密 ──

/// 混合加密：短数据直接 RSA-OAEP；长数据自动 RSA+AES-256-GCM
pub fn encrypt(public_key: &PublicKey, plaintext: &[u8]) -> Result<Vec<u8>, String> {
    // OAEP-SHA256 最大明文；密钥太短时为负（Go 的有符号减法同款）
    let maximum_direct = public_key.size() as isize - 2 * OAEP_HASH_BYTES as isize - 2;
    if plaintext.len() as isize <= maximum_direct {
        return public_key
            .oaep_encrypt::<Sha256>(plaintext)
            .map_err(|_| MESSAGE_TOO_LONG.to_string());
    }
    // 混合：RSA 加密 AES 会话密钥 → AES-GCM 加密数据
    let mut session_key = [0u8; SESSION_KEY_BYTES];
    let mut rng = rand::rng();
    rng.fill_bytes(&mut session_key);
    let encrypted_key = public_key
        .oaep_encrypt::<Sha256>(&session_key)
        .map_err(|_| MESSAGE_TOO_LONG.to_string())?;
    let cipher = Aes256Gcm::new_from_slice(&session_key)
        .map_err(|_| format!("crypto/aes: invalid key length {SESSION_KEY_BYTES}"))?;
    let mut nonce_bytes = [0u8; GCM_NONCE_BYTES];
    rng.fill_bytes(&mut nonce_bytes);
    let encrypted_body = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), plaintext)
        .map_err(|_| AUTHENTICATION_FAILED.to_string())?;
    // 格式：magic + key_len(2B) + encrypted_key + nonce + encrypted_data
    let mut result = Vec::with_capacity(
        CRYPTO_HYBRID_MAGIC.len()
            + 2
            + encrypted_key.len()
            + GCM_NONCE_BYTES
            + encrypted_body.len(),
    );
    result.extend_from_slice(CRYPTO_HYBRID_MAGIC.as_bytes());
    result.extend_from_slice(&(encrypted_key.len() as u16).to_be_bytes());
    result.extend_from_slice(&encrypted_key);
    result.extend_from_slice(&nonce_bytes);
    result.extend_from_slice(&encrypted_body);
    Ok(result)
}

/// 混合解密：自动识别直接 RSA vs 混合 RSA+AES
pub fn decrypt(private_key: &PrivateKey, ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    // 检查混合加密魔数
    if ciphertext.len() > CRYPTO_HYBRID_MAGIC.len()
        && ciphertext.starts_with(CRYPTO_HYBRID_MAGIC.as_bytes())
    {
        return decrypt_hybrid(private_key, &ciphertext[CRYPTO_HYBRID_MAGIC.len()..]);
    }
    // 直接 RSA
    private_key
        .oaep_decrypt::<Sha256>(ciphertext)
        .map_err(|_| DECRYPTION_ERROR.to_string())
}

fn decrypt_hybrid(private_key: &PrivateKey, data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 2 {
        return Err("混合加密数据过短".to_string());
    }
    let key_len = u16::from_be_bytes([data[0], data[1]]) as usize;
    if data.len() < 2 + key_len {
        return Err("混合加密数据不完整".to_string());
    }
    let encrypted_key = &data[2..2 + key_len];
    let encrypted_data = &data[2 + key_len..];
    let session_key = private_key
        .oaep_decrypt::<Sha256>(encrypted_key)
        .map_err(|_| DECRYPTION_ERROR.to_string())?;
    // Go 侧这里会 panic（会话密钥长度不合法时）；换成明确报错
    let cipher = Aes256Gcm::new_from_slice(&session_key)
        .map_err(|_| format!("crypto/aes: invalid key length {}", session_key.len()))?;
    if encrypted_data.len() < GCM_NONCE_BYTES {
        return Err("AES 数据过短".to_string());
    }
    let (nonce, encrypted_body) = encrypted_data.split_at(GCM_NONCE_BYTES);
    cipher
        .decrypt(Nonce::from_slice(nonce), encrypted_body)
        .map_err(|_| AUTHENTICATION_FAILED.to_string())
}

// ── PEM 解码（Go `encoding/pem.Decode` 的移植）──

/// 找到下一个 PEM 块，返回 (类型, 解出的字节)；没有合法块返回 None。
/// 块必须起于行首、止于行尾
pub fn pem_decode(data: &[u8]) -> Option<(String, Vec<u8>)> {
    let mut rest = data;
    let mut end_trailer_index: isize = 0;
    loop {
        if end_trailer_index < 0 || end_trailer_index as usize > rest.len() {
            return None;
        }
        rest = &rest[end_trailer_index as usize..];

        // 先找第一条 END 行，再回找它之前最后一条 BEGIN 行——跳过没有配对 END 的重复 BEGIN
        let end_index = find_bytes(rest, PEM_END)?;
        end_trailer_index = (end_index + PEM_END.len()) as isize;
        let Some(begin_index) = rfind_bytes(&rest[..end_index], &PEM_START[1..]) else {
            continue;
        };
        if begin_index > 0 && rest[begin_index - 1] != b'\n' {
            continue;
        }
        let skipped = begin_index + PEM_START.len() - 1;
        rest = &rest[skipped..];
        let mut end_index = end_index as isize - skipped as isize;
        end_trailer_index -= skipped as isize;

        let (type_line, after_type_line, consumed) = get_line(rest);
        rest = after_type_line;
        end_index -= consumed as isize;
        end_trailer_index -= consumed as isize;
        if !type_line.ends_with(PEM_END_OF_LINE) {
            continue;
        }
        let type_name = &type_line[..type_line.len() - PEM_END_OF_LINE.len()];

        // 头部行（`Key: Value`）：逐行吃掉，直到第一条不含冒号的行（正文首行）
        let mut header_count = 0usize;
        loop {
            if rest.is_empty() {
                return None;
            }
            let (line, next, consumed) = get_line(rest);
            if !line.contains(&b':') {
                break;
            }
            header_count += 1;
            rest = next;
            end_index -= consumed as isize;
            end_trailer_index -= consumed as isize;
        }
        // 有头部时 END 行之前必有换行
        if header_count > 0 && end_index < 0 {
            continue;
        }
        if end_trailer_index < 0 || end_trailer_index as usize > rest.len() {
            continue;
        }

        // `-----` 之后应是同一类型，再接五个连字符
        let end_trailer = &rest[end_trailer_index as usize..];
        let end_trailer_len = type_name.len() + PEM_END_OF_LINE.len();
        if end_trailer.len() < end_trailer_len {
            continue;
        }
        let (end_marker, rest_of_end_line) = end_trailer.split_at(end_trailer_len);
        if !end_marker.starts_with(type_name) || !end_marker.ends_with(PEM_END_OF_LINE) {
            continue;
        }
        // 结束行之后只能有换行
        let (trailing_line, _, _) = get_line(rest_of_end_line);
        if !trailing_line.is_empty() {
            continue;
        }

        let mut bytes = Vec::new();
        if end_index > 0 {
            // 正文里的空格与制表符被忽略
            let body: Vec<u8> = rest[..end_index as usize]
                .iter()
                .copied()
                .filter(|byte| *byte != b' ' && *byte != b'\t')
                .collect();
            bytes = decode_standard(&body).ok()?;
        }
        return Some((String::from_utf8_lossy(type_name).into_owned(), bytes));
    }
}

/// Go `getLine`：按换行切一行，返回 (行内容去掉尾部 `\r`, 其余部分, 消耗的字节数)
fn get_line(data: &[u8]) -> (&[u8], &[u8], usize) {
    match data.iter().position(|byte| *byte == b'\n') {
        None => (data, &[], data.len()),
        Some(newline_idx) => {
            let line = &data[..newline_idx];
            let line = if line.last() == Some(&b'\r') {
                &line[..line.len() - 1]
            } else {
                line
            };
            (line, &data[newline_idx + 1..], newline_idx + 1)
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .find(|&start| &haystack[start..start + needle.len()] == needle)
}

fn rfind_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .rev()
        .find(|&start| &haystack[start..start + needle.len()] == needle)
}
#[cfg(test)]
mod tests {
    use super::*;
    use rsa::pkcs8::spki::EncodePublicKey;

    /// 读取 Go CLI / openssl 生成的夹具（tests/golden/crypto——换实现时旧产物必须继续可解）
    fn fixture(name: &str) -> String {
        let fixture_path = format!("{}/tests/golden/crypto/{name}", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(&fixture_path)
            .unwrap_or_else(|read_err| panic!("{fixture_path}: {read_err}"))
    }

    /// Go 加密的密文 Rust 必须能解（直接 RSA 与混合两条路径）
    #[test]
    fn decrypts_go_ciphertexts() {
        let private_key = parse_private_key(&fixture("go_private_pkcs1.pem")).unwrap();
        let direct_ciphertext =
            decode_standard(fixture("go_direct.b64").trim().as_bytes()).unwrap();
        assert!(!direct_ciphertext.starts_with(CRYPTO_HYBRID_MAGIC.as_bytes()));
        assert_eq!(
            decrypt(&private_key, &direct_ciphertext).unwrap(),
            fixture("go_direct.plaintext").as_bytes()
        );

        let hybrid_ciphertext =
            decode_standard(fixture("go_hybrid.b64").trim().as_bytes()).unwrap();
        assert!(hybrid_ciphertext.starts_with(CRYPTO_HYBRID_MAGIC.as_bytes()));
        assert_eq!(
            decrypt(&private_key, &hybrid_ciphertext).unwrap(),
            fixture("go_hybrid.plaintext").as_bytes()
        );
    }

    /// Go 与 openssl 的各种密钥包装都能解析；非 RSA 密钥给出 Go 的原文文案；
    /// 同一把密钥的 DER 编码与 Go 逐字节相同
    #[test]
    fn parses_key_wrappers() {
        let public_pem = fixture("go_public.pem");
        let from_pem = parse_public_key(&public_pem).unwrap();
        let from_base64 = parse_public_key(&fixture("go_public.pem.b64")).unwrap();
        assert_eq!(from_pem, from_base64);
        assert_eq!(from_pem.size(), 256);
        assert_eq!(
            parse_public_key(&fixture("pkcs1_public.pem")).unwrap(),
            from_pem
        );
        assert_eq!(
            parse_public_key(&fixture("cert_rsa_public.pem"))
                .unwrap()
                .size(),
            256
        );

        let from_pkcs1 = parse_private_key(&fixture("go_private_pkcs1.pem")).unwrap();
        assert_eq!(
            parse_private_key(&fixture("go_private_pkcs8.pem")).unwrap(),
            from_pkcs1
        );
        assert_eq!(from_pkcs1.to_public_key(), from_pem);

        let (_, public_der) = pem_decode(public_pem.as_bytes()).unwrap();
        assert_eq!(
            from_pem.to_public_key_der().unwrap().as_bytes(),
            &public_der[..]
        );
        let (_, private_der) = pem_decode(fixture("go_private_pkcs1.pem").as_bytes()).unwrap();
        assert_eq!(
            from_pkcs1.to_pkcs1_der().unwrap().as_bytes(),
            &private_der[..]
        );

        assert_eq!(
            parse_public_key(&fixture("ec_public.pem")),
            Err("不是 RSA 公钥".to_string())
        );
        assert_eq!(
            parse_private_key(&fixture("ec_private_pkcs8.pem")),
            Err("不是 RSA 私钥".to_string())
        );
    }

    /// 解析失败的文案与 Go 一致
    #[test]
    fn parse_error_texts() {
        assert_eq!(
            parse_public_key("-----BEGIN PUBLIC KEY-----\n_not_base64_\n-----END PUBLIC KEY-----"),
            Err("无效的 PEM 格式".to_string())
        );
        assert_eq!(
            parse_public_key("%%%not-base64%%%"),
            Err("无法识别的公钥格式（需要 PEM 或 Base64 编码 PEM）".to_string())
        );
        assert_eq!(
            parse_public_key("aGVsbG8="),
            Err("Base64 解码后不是有效的 PEM".to_string())
        );
        assert_eq!(
            parse_public_key("-----BEGIN X-----\nAAAA\n-----END X-----"),
            Err("无法解析公钥 DER 数据".to_string())
        );
        assert_eq!(
            parse_private_key("-----BEGIN X-----\nAAAA\n-----END X-----"),
            Err("无法解析私钥 DER 数据".to_string())
        );
        assert_eq!(
            parse_private_key("%%%"),
            Err("无法识别的私钥格式".to_string())
        );
    }

    /// PEM 解码对齐 Go `encoding/pem`：行首约束、CRLF、重复 BEGIN、类型匹配、空块
    #[test]
    fn pem_decode_matches_go_rules() {
        let triple = vec![0u8, 0, 0];
        assert_eq!(
            pem_decode(b"-----BEGIN X-----\nAAAA\n-----END X-----\n"),
            Some(("X".to_string(), triple.clone()))
        );
        // 前导文本、CRLF 行尾、块后还有内容
        assert_eq!(
            pem_decode(b"intro\n-----BEGIN X-----\r\nAAAA\r\n-----END X-----\r\nafter"),
            Some(("X".to_string(), triple.clone()))
        );
        // BEGIN 不在行首：不算块
        assert_eq!(
            pem_decode(b"xx-----BEGIN X-----\nAAAA\n-----END X-----\n"),
            None
        );
        // 没有配对 END 的重复 BEGIN 被跳过
        assert_eq!(
            pem_decode(b"-----BEGIN A-----\n-----BEGIN X-----\nAAAA\n-----END X-----\n"),
            Some(("X".to_string(), triple))
        );
        assert_eq!(
            pem_decode(b"-----BEGIN X-----\nAAAA\n-----END Y-----\n"),
            None
        );
        assert_eq!(
            pem_decode(b"-----BEGIN X-----\n-----END X-----\n"),
            Some(("X".to_string(), Vec::new()))
        );
        // 结束行之后只能有换行
        assert_eq!(
            pem_decode(b"-----BEGIN X-----\nAAAA\n-----END X----- junk\n"),
            None
        );
        assert_eq!(pem_decode(b""), None);
        assert_eq!(pem_decode(b"-----BEGIN X-----\nAAAA\n"), None);
    }

    /// 自家往返：直接与混合两条路径；PEM 标签与 Go 相同（私钥 PKCS#1 / 公钥 PKIX）
    #[test]
    fn round_trip() {
        let key_pair = generate_key_pair(2048).unwrap();
        assert!(
            key_pair
                .private_pem
                .starts_with("-----BEGIN RSA PRIVATE KEY-----\n")
        );
        assert!(
            key_pair
                .private_pem
                .ends_with("-----END RSA PRIVATE KEY-----\n")
        );
        assert!(
            key_pair
                .public_pem
                .starts_with("-----BEGIN PUBLIC KEY-----\n")
        );
        assert!(key_pair.public_pem.ends_with("-----END PUBLIC KEY-----\n"));

        let public_key = parse_public_key(&key_pair.public_pem).unwrap();
        let private_key = parse_private_key(&key_pair.private_pem).unwrap();
        let short_text = "短消息".as_bytes();
        let direct_ciphertext = encrypt(&public_key, short_text).unwrap();
        assert_eq!(direct_ciphertext.len(), 256);
        assert_eq!(
            decrypt(&private_key, &direct_ciphertext).unwrap(),
            short_text
        );

        // 恰好等于 OAEP 上限（256 - 66 = 190 字节）走直接路径，多一字节走混合
        let maximum_direct = vec![b'x'; 190];
        let one_too_many = vec![b'x'; 191];
        assert_eq!(encrypt(&public_key, &maximum_direct).unwrap().len(), 256);
        let hybrid_ciphertext = encrypt(&public_key, &one_too_many).unwrap();
        assert!(hybrid_ciphertext.starts_with(CRYPTO_HYBRID_MAGIC.as_bytes()));
        assert_eq!(
            decrypt(&private_key, &hybrid_ciphertext).unwrap(),
            one_too_many
        );

        // 篡改末字节 → 认证失败；长度不对 / 密钥不匹配 → Go 的原文
        let mut tampered = hybrid_ciphertext.clone();
        *tampered.last_mut().unwrap() ^= 0x01;
        assert_eq!(
            decrypt(&private_key, &tampered),
            Err(AUTHENTICATION_FAILED.to_string())
        );
        assert_eq!(
            decrypt(&private_key, &[0u8; 10]),
            Err(DECRYPTION_ERROR.to_string())
        );
        let other_pair = generate_key_pair(2048).unwrap();
        let other_public = parse_public_key(&other_pair.public_pem).unwrap();
        assert_eq!(
            decrypt(&private_key, &encrypt(&other_public, short_text).unwrap()),
            Err(DECRYPTION_ERROR.to_string())
        );
    }
}
