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
pub const AES_SALT_LEN: usize = 16;

/// AES-256 的密钥长度（字节）
const AES_KEY_LEN: usize = 32;

/// 派生密钥总长：加密钥 32 + 认证钥 32 + 密码校验值 2
const DERIVED_KEY_LEN: usize = 66;

/// CTR 初始计数值：小端计数器的首字节是 1（其余为 0）
const CTR_INITIAL_COUNTER: u8 = 1;

/// AES 块长（字节）
const AES_BLOCK_LEN: usize = 16;

/// 一批生成的计数器块数：AES-NI 后端一口交错加密多块，比逐块调用快数倍
const KEYSTREAM_BATCH_BLOCKS: usize = 8;

/// 一批密钥流的字节数
const KEYSTREAM_BATCH_BYTES: usize = KEYSTREAM_BATCH_BLOCKS * AES_BLOCK_LEN;

/// WinZip AES 强度：3 = AES-256
const AES_STRENGTH_256: u8 = 3;

/// AE-X 版本：2 = AE-2（CRC 恒为 0，完整性全靠认证码）
const AE_VERSION_2: u16 = 2;

/// WinZip AES 流式编码器：头（盐 + 密码校验值）→ 逐段加密（认证码同步累计）→ 尾部认证码
pub struct AesEncoder {
    cipher: aes::Aes256,
    /// 下一个要加密的计数器块（小端递增）
    counter: [u8; AES_BLOCK_LEN],
    /// 上一批没用完的密钥流
    keystream: [u8; AES_BLOCK_LEN],
    /// `keystream` 里用到哪儿了（等于块长 = 没有剩的）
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
        Self::with_salt(password, salt)
    }

    /// 派生密钥组；盐由调用方给（归档写入端按条目顺序取盐：同输入跨并行度逐字节可比）
    pub fn with_salt(password: &[u8], salt: [u8; AES_SALT_LEN]) -> Self {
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

    /// 原地加密一段数据，认证码同步吸收密文。密钥流按 16 字节的块成批生成，对齐区间整块
    /// XOR；只有首尾的零头走逐字节——密文与逐字节写法逐字节等价（计数器小端递增不变）
    pub fn encrypt(&mut self, bytes: &mut [u8]) {
        let mut rest = &mut *bytes;
        // 首部零头：先把上一批剩下的密钥流用完
        if self.keystream_pos != AES_BLOCK_LEN {
            let take = (AES_BLOCK_LEN - self.keystream_pos).min(rest.len());
            xor_with(
                &mut rest[..take],
                &self.keystream[self.keystream_pos..AES_BLOCK_LEN],
            );
            self.keystream_pos += take;
            rest = &mut rest[take..];
        }
        // 对齐区间：成批生成密钥流，整块 XOR。每批只取整块数——不足一块的零头留给尾部处理
        while rest.len() >= AES_BLOCK_LEN {
            let take = rest.len().min(KEYSTREAM_BATCH_BYTES) / AES_BLOCK_LEN * AES_BLOCK_LEN;
            let keystream = self.next_keystream(take / AES_BLOCK_LEN);
            xor_with(&mut rest[..take], &keystream[..take]);
            rest = &mut rest[take..];
        }
        // 尾部零头：再取一块，剩下的留给下一次
        if !rest.is_empty() {
            let keystream = self.next_keystream(1);
            xor_with(rest, &keystream[..AES_BLOCK_LEN]);
            self.keystream.copy_from_slice(&keystream[..AES_BLOCK_LEN]);
            self.keystream_pos = rest.len();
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

    /// 加密接下来的 `block_count` 个计数器块，得到一段密钥流（只填前 `block_count` 块，
    /// 其余留 0）。计数器小端递增（首字节先加、向高位进位）
    fn next_keystream(&mut self, block_count: usize) -> [u8; KEYSTREAM_BATCH_BYTES] {
        let mut blocks = [aes::Block::default(); KEYSTREAM_BATCH_BLOCKS];
        for block in &mut blocks[..block_count] {
            *block = self.counter.into();
            for counter_byte in &mut self.counter {
                *counter_byte = counter_byte.wrapping_add(1);
                if *counter_byte != 0 {
                    break;
                }
            }
        }
        self.cipher.encrypt_blocks(&mut blocks[..block_count]);
        let mut keystream = [0u8; KEYSTREAM_BATCH_BYTES];
        for (block_idx, block) in blocks[..block_count].iter().enumerate() {
            keystream[block_idx * AES_BLOCK_LEN..(block_idx + 1) * AES_BLOCK_LEN]
                .copy_from_slice(block.as_slice());
        }
        keystream
    }
}

/// `data[i] ^= keystream[i]`
fn xor_with(data: &mut [u8], keystream: &[u8]) {
    for (byte, &key_byte) in data.iter_mut().zip(keystream) {
        *byte ^= key_byte;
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
            let keystream = aes::Block::from(counter);
            let mut keystream_block = keystream;
            cipher.encrypt_block(&mut keystream_block);
            plain.extend(
                cipher_block
                    .iter()
                    .zip(keystream_block.iter())
                    .map(|(&cipher_byte, &key_byte)| cipher_byte ^ key_byte),
            );
            for counter_byte in &mut counter {
                *counter_byte = counter_byte.wrapping_add(1);
                if *counter_byte != 0 {
                    break;
                }
            }
        }
        plain
    }

    /// 成批加密的参照写法：逐字节判断分支 + 单块加密（成批写法之前的旧实现，照规格写）
    struct ByteWiseCtr {
        cipher: aes::Aes256,
        counter: [u8; AES_BLOCK_LEN],
        keystream: [u8; AES_BLOCK_LEN],
        keystream_pos: usize,
        mac: Hmac<sha1::Sha1>,
    }

    impl ByteWiseCtr {
        fn new(salt: &[u8], password: &[u8]) -> Self {
            let mut derived = [0u8; DERIVED_KEY_LEN];
            pbkdf2::pbkdf2_hmac::<sha1::Sha1>(password, salt, AES_ITERATIONS, &mut derived);
            let mut counter = [0u8; AES_BLOCK_LEN];
            counter[0] = CTR_INITIAL_COUNTER;
            ByteWiseCtr {
                cipher: aes::Aes256::new_from_slice(&derived[..AES_KEY_LEN]).unwrap(),
                counter,
                keystream: [0u8; AES_BLOCK_LEN],
                keystream_pos: AES_BLOCK_LEN,
                mac: Hmac::<sha1::Sha1>::new_from_slice(&derived[AES_KEY_LEN..AES_KEY_LEN * 2])
                    .unwrap(),
            }
        }

        fn encrypt(&mut self, bytes: &mut [u8]) {
            for byte in bytes.iter_mut() {
                if self.keystream_pos == AES_BLOCK_LEN {
                    let mut block = aes::Block::from(self.counter);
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
                *byte ^= self.keystream[self.keystream_pos];
                self.keystream_pos += 1;
            }
            self.mac.update(bytes);
        }

        fn finish(self) -> [u8; AES_HMAC_LEN] {
            let mac_bytes = self.mac.finalize().into_bytes();
            let mut auth_code = [0u8; AES_HMAC_LEN];
            auth_code.copy_from_slice(&mac_bytes[..AES_HMAC_LEN]);
            auth_code
        }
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

    /// 成批加密与逐字节参照写法逐字节等价：0 到几百字节的每种长度、各种不对齐的分段、
    /// 以及跨计数器进位的大块（1MiB = 65536 块：计数字节 1 向字节 2 进位）
    #[test]
    fn batch_encrypt_matches_byte_wise_reference() {
        const SALT: [u8; AES_SALT_LEN] = [0x37; AES_SALT_LEN];
        let payload: Vec<u8> = (0..4 * 1024 * 1024 + 123u32)
            .map(|position| (position.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();

        // 每种长度整条加密一次
        for len in 0..=600usize {
            let mut batch = payload[..len].to_vec();
            let mut reference = payload[..len].to_vec();
            let mut batch_encoder = AesEncoder::with_salt(b"pw", SALT);
            let mut reference_encoder = ByteWiseCtr::new(&SALT, b"pw");
            batch_encoder.encrypt(&mut batch);
            reference_encoder.encrypt(&mut reference);
            assert_eq!(batch, reference, "长度 {len}");
            assert_eq!(batch_encoder.finish(), reference_encoder.finish());
        }

        // 不对齐的分段（每段都落在块中间）
        let mut batch = payload.clone();
        let mut reference = payload.clone();
        let mut batch_encoder = AesEncoder::with_salt(b"pw", SALT);
        let mut reference_encoder = ByteWiseCtr::new(&SALT, b"pw");
        let mut offset = 0;
        for piece_len in [1usize, 7, 9, 14, 15, 1, 31, 33, 4_097, 65_533, 1, 2, 3] {
            let end = (offset + piece_len).min(batch.len());
            batch_encoder.encrypt(&mut batch[offset..end]);
            reference_encoder.encrypt(&mut reference[offset..end]);
            offset = end;
        }
        batch_encoder.encrypt(&mut batch[offset..]);
        reference_encoder.encrypt(&mut reference[offset..]);
        assert_eq!(batch, reference);
        assert_eq!(batch_encoder.finish(), reference_encoder.finish());

        // 成批写法自己也解得回去（规格解密器）
        let mut whole = payload.clone();
        let mut whole_encoder = AesEncoder::with_salt(b"pw", SALT);
        let header = whole_encoder.header();
        whole_encoder.encrypt(&mut whole);
        whole.extend_from_slice(&whole_encoder.finish());
        assert_eq!(decrypt(header, &whole, b"pw"), payload);
    }

    /// 盐由调用方给：同一个盐、同一个密码，头、密文与认证码都与「随机取盐」的那个完全一致
    #[test]
    fn with_salt_matches_new_for_the_same_salt() {
        let mut rng = rand::rng();
        let mut random_encoder = AesEncoder::new("pw".as_bytes(), &mut rng);
        let random_header = random_encoder.header();
        let salt: [u8; AES_SALT_LEN] = random_header[..AES_SALT_LEN].try_into().unwrap();
        let payload: Vec<u8> = (0..100_000u32).map(|position| position as u8).collect();
        let mut random_bytes = payload.clone();
        random_encoder.encrypt(&mut random_bytes);
        let random_auth = random_encoder.finish();

        let mut given_encoder = AesEncoder::with_salt("pw".as_bytes(), salt);
        assert_eq!(given_encoder.header(), random_header);
        let mut given_bytes = payload;
        given_encoder.encrypt(&mut given_bytes);
        assert_eq!(given_bytes, random_bytes);
        assert_eq!(given_encoder.finish(), random_auth);
        // 换个盐：密钥不同，密文不同
        let mut other_encoder = AesEncoder::with_salt("pw".as_bytes(), [1; AES_SALT_LEN]);
        let mut other_bytes = random_bytes.clone();
        other_encoder.encrypt(&mut other_bytes);
        assert_ne!(other_bytes, random_bytes);
    }
}
