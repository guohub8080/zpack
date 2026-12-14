//! WinZip AES 写入（AE-2，AES-256）：PBKDF2-HMAC-SHA1 ×1000 派生「加密钥 + 认证钥 + 2 字节
//! 密码校验值」，AES-CTR（**小端计数器**——与 NIST 的大端相反）加密，尾部 10 字节 HMAC-SHA1
//! 认证码。读取侧由 zip crate 接管；规格同 Go 侧 `core/crypto.go`（那边是标准库自实现）。
//!
//! `ctr` crate 只有标准的大端计数器，这里只用 `aes` 的块加密原语，计数器逻辑自己写。

use aes::cipher::{BlockCipherEncrypt, KeyInit};
use hmac::{Hmac, Mac};

/// WinZip AES 密钥派生迭代数（规格恒定 1000）
const AES_ITERATIONS: u32 = 1000;

/// 尾部认证码长度（HMAC-SHA1 截断 10 字节）
const AES_HMAC_LEN: usize = 10;

/// AES-256 的盐长度（字节）
const AES_SALT_LEN: usize = 16;

/// AES-256 的密钥长度（字节）
const AES_KEY_LEN: usize = 32;

/// 派生密钥总长：加密钥 32 + 认证钥 32 + 密码校验值 2
const DERIVED_KEY_LEN: usize = 66;

/// CTR 初始计数值：小端计数器的首字节是 1（其余为 0）
const CTR_INITIAL_COUNTER: u8 = 1;

/// AES 块长（字节）
const AES_BLOCK_LEN: usize = 16;

/// WinZip AES 强度：3 = AES-256
const AES_STRENGTH_256: u8 = 3;

/// AE-X 版本：2 = AE-2（CRC 恒为 0，完整性全靠认证码）
const AE_VERSION_2: u16 = 2;

/// WinZip AES 流式编码器：头（盐 + 密码校验值）→ 逐段加密（认证码同步累计）→ 尾部认证码
pub struct AesEncoder {
    cipher: aes::Aes256,
    /// 小端递增的计数器块
    counter: [u8; AES_BLOCK_LEN],
    keystream: [u8; AES_BLOCK_LEN],
    keystream_pos: usize,
    /// 只对密文计（认证码自身不入 MAC）
    mac: Hmac<sha1::Sha1>,
    /// 盐 + 密码校验值，写在密文前面
    header: [u8; AES_SALT_LEN + 2],
}

impl AesEncoder {
    /// 派生密钥组；盐取自 `rng`
    pub fn new(password: &[u8], rng: &mut impl rand::Rng) -> Self {
        let mut salt = [0u8; AES_SALT_LEN];
        rng.fill_bytes(&mut salt);
        let mut derived = [0u8; DERIVED_KEY_LEN];
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, &salt, AES_ITERATIONS, &mut derived);
        let cipher =
            aes::Aes256::new_from_slice(&derived[..AES_KEY_LEN]).expect("AES-256 密钥恒为 32 字节");
        let mac = Hmac::<sha1::Sha1>::new_from_slice(&derived[AES_KEY_LEN..AES_KEY_LEN * 2])
            .expect("HMAC 密钥长度任意");
        let mut header = [0u8; AES_SALT_LEN + 2];
        header[..AES_SALT_LEN].copy_from_slice(&salt);
        header[AES_SALT_LEN..].copy_from_slice(&derived[AES_KEY_LEN * 2..]);
        let mut counter = [0u8; AES_BLOCK_LEN];
        counter[0] = CTR_INITIAL_COUNTER;
        AesEncoder {
            cipher,
            counter,
            keystream: [0u8; AES_BLOCK_LEN],
            keystream_pos: AES_BLOCK_LEN,
            mac,
            header,
        }
    }

    /// 写在密文前面的盐 + 密码校验值
    pub fn header(&self) -> [u8; AES_SALT_LEN + 2] {
        self.header
    }

    /// 原地加密一段数据，认证码同步吸收密文
    pub fn encrypt(&mut self, bytes: &mut [u8]) {
        for byte in bytes.iter_mut() {
            if self.keystream_pos == AES_BLOCK_LEN {
                self.refill_keystream();
            }
            *byte ^= self.keystream[self.keystream_pos];
            self.keystream_pos += 1;
        }
        self.mac.update(bytes);
    }

    /// 尾部认证码（HMAC-SHA1 的前 10 字节）
    pub fn finish(self) -> [u8; AES_HMAC_LEN] {
        let mac_bytes = self.mac.finalize().into_bytes();
        let mut auth_code = [0u8; AES_HMAC_LEN];
        auth_code.copy_from_slice(&mac_bytes[..AES_HMAC_LEN]);
        auth_code
    }

    /// 加密一个计数器块得到下一段密钥流，计数器小端递增（首字节先加、向高位进位）
    fn refill_keystream(&mut self) {
        let mut block =
            aes::Block::try_from(self.counter.as_slice()).expect("计数器块恒为 16 字节");
        self.cipher.encrypt_block(&mut block);
        self.keystream.copy_from_slice(block.as_slice());
        self.keystream_pos = 0;
        for counter_byte in &mut self.counter {
            *counter_byte = counter_byte.wrapping_add(1);
            if *counter_byte != 0 {
                break;
            }
        }
    }
}

/// WinZip AES 的 0x9901 扩展字段：版本 2（AE-2）+ `AE` + 强度 3（AES-256）+ 内层真实压缩方法。
/// 内层方法必须如实写——写死 Deflate 而载荷实为 Store 时，读取端解不出来
pub fn aes_extra_field(inner_method: u16) -> [u8; 11] {
    let mut extra = [0u8; 11];
    extra[..2].copy_from_slice(&AES_EXTRA_ID.to_le_bytes());
    extra[2..4].copy_from_slice(&7u16.to_le_bytes());
    extra[4..6].copy_from_slice(&AE_VERSION_2.to_le_bytes());
    extra[6] = b'A';
    extra[7] = b'E';
    extra[8] = AES_STRENGTH_256;
    extra[9..].copy_from_slice(&inner_method.to_le_bytes());
    extra
}

/// 扩展字段 ID：WinZip AES
const AES_EXTRA_ID: u16 = 0x9901;

#[cfg(test)]
mod tests {
    use super::*;

    /// 解出一段密文：按规格重新派生密钥，小端计数器 CTR 解密，核对认证码
    fn decrypt(header: [u8; 18], ciphertext: &[u8], password: &[u8]) -> Vec<u8> {
        let (salt, verify) = header.split_at(AES_SALT_LEN);
        let mut derived = [0u8; DERIVED_KEY_LEN];
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, salt, AES_ITERATIONS, &mut derived);
        assert_eq!(&derived[AES_KEY_LEN * 2..], verify, "密码校验值");
        let cipher = aes::Aes256::new_from_slice(&derived[..AES_KEY_LEN]).unwrap();
        let (body, auth_code) = ciphertext.split_at(ciphertext.len() - AES_HMAC_LEN);
        let mut mac =
            Hmac::<sha1::Sha1>::new_from_slice(&derived[AES_KEY_LEN..AES_KEY_LEN * 2]).unwrap();
        mac.update(body);
        assert_eq!(
            &mac.finalize().into_bytes()[..AES_HMAC_LEN],
            auth_code,
            "认证码"
        );
        let mut counter = [0u8; AES_BLOCK_LEN];
        counter[0] = CTR_INITIAL_COUNTER;
        let mut plain = Vec::with_capacity(body.len());
        for cipher_block in body.chunks(AES_BLOCK_LEN) {
            let mut keystream = aes::Block::try_from(counter.as_slice()).unwrap();
            cipher.encrypt_block(&mut keystream);
            plain.extend(
                cipher_block
                    .iter()
                    .zip(keystream.iter())
                    .map(|(&cipher_byte, &key_byte)| cipher_byte ^ key_byte),
            );
            // 计数器首字节是 1，每块之后加 1（50KB 数据足够跨多次进位）
            counter[0] = counter[0].wrapping_add(1);
            if counter[0] == 0 {
                counter[1] = counter[1].wrapping_add(1);
            }
        }
        plain
    }

    /// 整条加密 → 按规格解回；分段加密与整条加密结果一致（流式写入的前提）
    #[test]
    fn encrypt_then_decrypt() {
        let mut rng = rand::rng();
        let payload: Vec<u8> = (0..50_000u32)
            .map(|position| (position.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();

        let mut whole = payload.clone();
        let mut whole_encoder = AesEncoder::new("秘密 pw".as_bytes(), &mut rng);
        let whole_header = whole_encoder.header();
        whole_encoder.encrypt(&mut whole);
        whole.extend_from_slice(&whole_encoder.finish());
        assert_eq!(whole.len(), payload.len() + AES_HMAC_LEN);
        assert_eq!(decrypt(whole_header, &whole, "秘密 pw".as_bytes()), payload);

        // 分段（不按块对齐的边界）
        let mut piecewise = payload.clone();
        let mut piece_encoder = AesEncoder::new("秘密 pw".as_bytes(), &mut rng);
        let piece_header = piece_encoder.header();
        let mut offset = 0;
        for piece_len in [1, 15, 16, 17, 4095, 7, 20_000, 3] {
            let end = (offset + piece_len).min(piecewise.len());
            piece_encoder.encrypt(&mut piecewise[offset..end]);
            offset = end;
            if offset == piecewise.len() {
                break;
            }
        }
        piece_encoder.encrypt(&mut piecewise[offset..]);
        piecewise.extend_from_slice(&piece_encoder.finish());
        assert_eq!(piecewise.len(), whole.len());
        assert_eq!(
            decrypt(piece_header, &piecewise, "秘密 pw".as_bytes()),
            payload
        );

        // 空载荷
        let empty_encoder = AesEncoder::new(b"", &mut rng);
        let empty_header = empty_encoder.header();
        let auth_code = empty_encoder.finish();
        let mut empty = Vec::new();
        empty.extend_from_slice(&auth_code);
        assert!(decrypt(empty_header, &empty, b"").is_empty());
        // 同一密码两次盐不同（密文不同）
        assert_ne!(whole_header, piece_header);

        // 扩展字段
        assert_eq!(
            aes_extra_field(0),
            [0x01, 0x99, 7, 0, 2, 0, b'A', b'E', 3, 0, 0]
        );
        assert_eq!(&aes_extra_field(8)[9..], &[8, 0]);
    }
}
