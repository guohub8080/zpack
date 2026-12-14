//! `zpack crypto`：RSA 密钥生成 / 公钥加密 / 私钥解密 + 随机密码 / UUID（`cli/crypto.go` 的移植）。
//!
//! 命令层只管参数解析与输出契约；RSA 引擎（密钥格式、混合加密、PEM 解码）在子模块 `rsa_engine`。
//! 数值旗标沿用 Go 侧的 `fmt.Sscanf("%d")` 前缀语义（`--bits 2048x` → 2048）——
//! 这是该命令的既有行为，收紧会改变 error_info。

mod rsa_engine;

use rand::Rng;
use rsa::{PrivateKey, PublicKey};

use crate::contract::args;
use crate::contract::gopath;
use crate::contract::gotext;
use crate::contract::json::Json;
use crate::contract::{Hooks, Outcome};
use crate::tools::base64::{decode_standard, encode_standard, file_output_json};

/// 默认密钥位数（2048 = 安全与速度平衡点）
const CRYPTO_DEFAULT_BITS: i64 = 2048;

/// `--bits` 允许的最小值
const RSA_BITS_MIN: i64 = 512;

/// `--bits` 允许的最大值
const RSA_BITS_MAX: i64 = 4096;

/// `--bits` 必须是它的倍数
const RSA_BITS_STEP: i64 = 256;

/// Go 拒绝生成比它更短的密钥（文案随 Go 原文）
const MINIMUM_RSA_KEY_BITS: i64 = 1024;

/// 随机密码的最短长度
const CRYPTO_PASSWORD_MIN_LENGTH: i64 = 4;

/// 随机密码的最长长度
const CRYPTO_PASSWORD_MAX_LENGTH: i64 = 128;

/// 随机密码 / UUID 的最大生成条数
const CRYPTO_RANDOM_MAX_COUNT: i64 = 100;

/// 随机密码的缺省长度
const PASSWORD_DEFAULT_LENGTH: i64 = 16;

/// 随机密码 / UUID 的缺省条数
const RANDOM_DEFAULT_COUNT: i64 = 1;

/// UUID 的字节数
const UUID_BYTES: usize = 16;

/// 带值的旗标（数据输入的位置参数解析要跳过它们及其值）
const VALUE_FLAGS: [&str; 5] = ["--key", "--key-file", "--output", "--bits", "--file"];

/// `crypto` 命令入口
pub fn run(command_args: &[String], hooks: &mut Hooks) -> Outcome {
    let subcommand = args::first_positional(command_args).unwrap_or_default();
    let rest_args = args::rest_after_first_positional(command_args);
    match subcommand.as_str() {
        "genkey" => gen_key(&rest_args),
        "encrypt" => encrypt(&rest_args, hooks),
        "decrypt" => decrypt(&rest_args, hooks),
        "password" => password(&rest_args),
        "uuid" => uuid(&rest_args),
        _ => Outcome::error(
            "用法: crypto genkey [--bits 2048] / crypto encrypt|decrypt --key-file <pem> / crypto password [--length 16] [--count 1] [--charset <字符集>] / crypto uuid [--count 1]",
        ),
    }
}

// ── 密钥生成 ──

fn gen_key(rest_args: &[String]) -> Outcome {
    let mut bits = CRYPTO_DEFAULT_BITS;
    if let Some(bits_text) = args::flag_value(rest_args, "--bits") {
        match args::parse_int_prefix(&bits_text) {
            Some(parsed)
                if (RSA_BITS_MIN..=RSA_BITS_MAX).contains(&parsed)
                    && parsed % RSA_BITS_STEP == 0 =>
            {
                bits = parsed
            }
            _ => {
                return Outcome::error(format!(
                    "--bits 需要 {RSA_BITS_MIN}-{RSA_BITS_MAX} 的 {RSA_BITS_STEP} 倍数整数，收到: {bits_text}"
                ));
            }
        }
    }
    if bits < MINIMUM_RSA_KEY_BITS {
        return Outcome::error(format!(
            "密钥生成失败: crypto/rsa: {bits}-bit keys are insecure (see https://go.dev/pkg/crypto/rsa#hdr-Minimum_key_size)"
        ));
    }
    let key_pair = match rsa_engine::generate_key_pair(bits as usize) {
        Ok(key_pair) => key_pair,
        Err(gen_err) => return Outcome::error(format!("密钥生成失败: {gen_err}")),
    };
    // --output 前缀：密钥落盘（私钥 0600 保护 / 公钥 0644 共享）。
    // 已存在即拒绝：覆盖旧密钥会让旧公钥加密的数据永久无法解开——换名字或先删除旧文件
    if let Some(output_prefix) = args::flag_value(rest_args, "--output") {
        let priv_path = format!("{output_prefix}_private.pem");
        let pub_path = format!("{output_prefix}_public.pem");
        for existing in [&priv_path, &pub_path] {
            if std::fs::metadata(existing).is_ok() {
                return Outcome::error(format!("密钥文件已存在: {existing}"));
            }
        }
        if let Err(write_err) =
            gopath::write_file(&priv_path, key_pair.private_pem.as_bytes(), 0o600)
        {
            return Outcome::error(format!("无法写入私钥文件: {write_err}"));
        }
        if let Err(write_err) = gopath::write_file(&pub_path, key_pair.public_pem.as_bytes(), 0o644)
        {
            return Outcome::error(format!("无法写入公钥文件: {write_err}"));
        }
        return Outcome::success_json(&Json::object(vec![
            ("bits", Json::Int(bits)),
            ("public_key", Json::str(pub_path)),
            ("private_key", Json::str(priv_path)),
        ]));
    }
    // Base64 包装先算（PEM 文本随后被移进载荷）
    let public_b64 = encode_standard(key_pair.public_pem.as_bytes());
    let private_b64 = encode_standard(key_pair.private_pem.as_bytes());
    Outcome::success_json(&Json::object(vec![
        ("bits", Json::Int(bits)),
        ("public_key", Json::str(key_pair.public_pem)),
        ("private_key", Json::str(key_pair.private_pem)),
        ("public_b64", Json::str(public_b64)),
        ("private_b64", Json::str(private_b64)),
    ]))
}

// ── 加密 / 解密 ──

fn encrypt(rest_args: &[String], hooks: &mut Hooks) -> Outcome {
    if let Some(shadow_err) = output_shadowing_input(rest_args) {
        return Outcome::error(shadow_err);
    }
    let public_key = match resolve_public_key(rest_args) {
        Ok(public_key) => public_key,
        Err(key_err) => return Outcome::error(key_err),
    };
    let data = match resolve_data(rest_args, hooks) {
        Ok(data) => data,
        Err(data_err) => return Outcome::error(data_err),
    };
    let ciphertext = match rsa_engine::encrypt(&public_key, &data) {
        Ok(ciphertext) => ciphertext,
        Err(encrypt_err) => return Outcome::error(format!("加密失败: {encrypt_err}")),
    };
    let encoded = encode_standard(&ciphertext);
    if let Some(output_path) = resolve_output(rest_args) {
        if let Err(write_err) = gopath::write_file(&output_path, encoded.as_bytes(), 0o644) {
            return Outcome::error(format!("无法写入文件: {write_err}"));
        }
        return file_output_json(&output_path, encoded.len());
    }
    Outcome::text(encoded)
}

fn decrypt(rest_args: &[String], hooks: &mut Hooks) -> Outcome {
    if let Some(shadow_err) = output_shadowing_input(rest_args) {
        return Outcome::error(shadow_err);
    }
    let private_key = match resolve_private_key(rest_args) {
        Ok(private_key) => private_key,
        Err(key_err) => return Outcome::error(key_err),
    };
    let data = match resolve_data(rest_args, hooks) {
        Ok(data) => data,
        Err(data_err) => return Outcome::error(data_err),
    };
    let ciphertext = match decode_standard(gotext::trim_space(&data)) {
        Ok(ciphertext) => ciphertext,
        Err(decode_err) => return Outcome::error(format!("无效的 Base64 密文: {decode_err}")),
    };
    let plaintext = match rsa_engine::decrypt(&private_key, &ciphertext) {
        Ok(plaintext) => plaintext,
        Err(decrypt_err) => {
            return Outcome::error(format!("解密失败（密钥不匹配或数据损坏）: {decrypt_err}"));
        }
    };
    if let Some(output_path) = resolve_output(rest_args) {
        if let Err(write_err) = gopath::write_file(&output_path, &plaintext, 0o644) {
            return Outcome::error(format!("无法写入文件: {write_err}"));
        }
        return file_output_json(&output_path, plaintext.len());
    }
    // stdout：二进制安全输出，不补换行
    Outcome::raw(plaintext)
}

// ── 输入输出辅助 ──

/// 公钥输入：缺省给出「需要公钥」的引导文案
fn resolve_public_key(rest_args: &[String]) -> Result<PublicKey, String> {
    let key_content = match resolve_key(rest_args)? {
        Some(key_content) => key_content,
        None => return Err("需要公钥：--key <PEM文本> 或 --key-file <路径>".to_string()),
    };
    rsa_engine::parse_public_key(&String::from_utf8_lossy(&key_content))
        .map_err(|key_err| format!("无法解析公钥: {key_err}"))
}

/// 私钥输入：缺省给出「需要私钥」的引导文案
fn resolve_private_key(rest_args: &[String]) -> Result<PrivateKey, String> {
    let key_content = match resolve_key(rest_args)? {
        Some(key_content) => key_content,
        None => return Err("需要私钥：--key <PEM文本> 或 --key-file <路径>".to_string()),
    };
    rsa_engine::parse_private_key(&String::from_utf8_lossy(&key_content))
        .map_err(|key_err| format!("无法解析私钥: {key_err}"))
}

/// 密钥输入：--key <文本> 或 --key-file <路径>（先出现的说了算）
fn resolve_key(rest_args: &[String]) -> Result<Option<Vec<u8>>, String> {
    let mut arg_idx = 0;
    while arg_idx < rest_args.len() {
        match rest_args[arg_idx].as_str() {
            "--key" => {
                if arg_idx + 1 >= rest_args.len() {
                    return Err("--key 缺少值".to_string());
                }
                return Ok(Some(rest_args[arg_idx + 1].clone().into_bytes()));
            }
            "--key-file" => {
                if arg_idx + 1 >= rest_args.len() {
                    return Err("--key-file 缺少值".to_string());
                }
                return gopath::read_file(&rest_args[arg_idx + 1])
                    .map(Some)
                    .map_err(|read_err| format!("无法读取密钥文件: {read_err}"));
            }
            _ => {}
        }
        arg_idx += 1;
    }
    Ok(None)
}

/// 数据输入：位置参数 或 --file <路径> 或 stdin
fn resolve_data(rest_args: &[String], hooks: &mut Hooks) -> Result<Vec<u8>, String> {
    let mut arg_idx = 0;
    while arg_idx < rest_args.len() {
        if rest_args[arg_idx] == "--file" {
            if arg_idx + 1 >= rest_args.len() {
                return Err("--file 缺少值".to_string());
            }
            return gopath::read_file(&rest_args[arg_idx + 1])
                .map_err(|read_err| format!("无法读取文件: {read_err}"));
        }
        arg_idx += 1;
    }
    // 位置参数（跳过所有旗标及其值）
    let mut skip_next = false;
    for arg in rest_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if VALUE_FLAGS.contains(&arg.as_str()) {
            skip_next = true;
            continue;
        }
        if !arg.starts_with('-') {
            return Ok(arg.clone().into_bytes());
        }
    }
    // stdin（读失败的字节照单全收——Go 侧同样忽略读错误）
    Ok((hooks.read_stdin)().unwrap_or_default())
}

/// 输出目标：--output 文件 / stdout
fn resolve_output(rest_args: &[String]) -> Option<String> {
    args::flag_value(rest_args, "--output")
}

/// `--output` 指向这次要读的文件（数据文件或密钥文件）时给出拒绝的话。数据是先整个读进内存、
/// 再往输出写的——路径是同一个的话，源文件就被密文 / 明文盖掉了
fn output_shadowing_input(rest_args: &[String]) -> Option<String> {
    let output_path = resolve_output(rest_args)?;
    [("输入文件", "--file"), ("密钥文件", "--key-file")]
        .into_iter()
        .filter_map(|(what, flag_name)| {
            let input_path = args::flag_value(rest_args, flag_name)?;
            same_file(&output_path, &input_path).then(|| {
                format!("输出文件不能是{what}本身: {output_path}——写出去会把它盖掉，换一个输出路径")
            })
        })
        .next()
}

/// 两个路径是不是同一个文件：都在盘上时按规范化后的真实路径比（`a/./b` 与 `a/b`、
/// 符号链接与本体都算同一个），否则按写法比
fn same_file(first: &str, second: &str) -> bool {
    match (std::fs::canonicalize(first), std::fs::canonicalize(second)) {
        (Ok(first_real), Ok(second_real)) => first_real == second_real,
        _ => first == second,
    }
}

// ── 随机密码 / UUID ──

/// 密码的一个字符类：启用的类各保底 1 字符，再并入候选池随机填充
struct Charset<'text> {
    chars: &'text str,
    on: bool,
}

/// 解析密码 / UUID 的布尔旗标；值不合法时给出 Go 的原文文案
fn random_bool_flag(
    rest_args: &[String],
    flag_name: &str,
    default_on: bool,
) -> Result<bool, String> {
    match args::bool_flag(rest_args, flag_name) {
        Ok(Some(value)) => Ok(value),
        Ok(None) => Ok(default_on),
        Err(value_text) => Err(format!("{flag_name} 需要 true/false，收到: {value_text}")),
    }
}

/// 解析 `--charset`：`--charset <字符集>` 与 `--charset=<字符集>` 两式都收（`=` 形态优先）。
/// 给了但为空串也照实返回（Some("")），由调用方判错
fn charset_flag_value(rest_args: &[String]) -> Option<String> {
    // 旗标名（`=` 形态的前缀与裸旗标名都由它推出）
    const FLAG_NAME: &str = "--charset";
    let inline_prefix = format!("{FLAG_NAME}=");
    if let Some(inline_value) = rest_args
        .iter()
        .find_map(|arg| arg.strip_prefix(&inline_prefix))
    {
        return Some(inline_value.to_string());
    }
    rest_args
        .iter()
        .position(|arg| arg == FLAG_NAME)
        .filter(|arg_idx| arg_idx + 1 < rest_args.len())
        .map(|arg_idx| rest_args[arg_idx + 1].clone())
}

/// 把启用的字符类并成一个候选池：字符去重，按首次出现的顺序
fn charset_pool(charsets: &[Charset]) -> String {
    let mut pool = String::new();
    for charset in charsets.iter().filter(|charset| charset.on) {
        for character in charset.chars.chars() {
            if !pool.contains(character) {
                pool.push(character);
            }
        }
    }
    pool
}

/// `--count` 的解析（密码与 UUID 同一条文案）
fn resolve_count(rest_args: &[String]) -> Result<i64, String> {
    match args::flag_value(rest_args, "--count") {
        None => Ok(RANDOM_DEFAULT_COUNT),
        Some(count_text) => match args::parse_int_prefix(&count_text) {
            Some(parsed) if (1..=CRYPTO_RANDOM_MAX_COUNT).contains(&parsed) => Ok(parsed),
            _ => Err(format!(
                "--count 需要 1-{CRYPTO_RANDOM_MAX_COUNT} 整数，收到: {count_text}"
            )),
        },
    }
}

/// 生成随机密码：stdout 纯文本（count>1 逐行）。
/// 每个启用的字符类保底 1 字符再随机填充 + 洗牌
fn password(rest_args: &[String]) -> Outcome {
    let mut length = PASSWORD_DEFAULT_LENGTH;
    if let Some(length_text) = args::flag_value(rest_args, "--length") {
        match args::parse_int_prefix(&length_text) {
            Some(parsed)
                if (CRYPTO_PASSWORD_MIN_LENGTH..=CRYPTO_PASSWORD_MAX_LENGTH).contains(&parsed) =>
            {
                length = parsed
            }
            _ => {
                return Outcome::error(format!(
                    "--length 需要 {CRYPTO_PASSWORD_MIN_LENGTH}-{CRYPTO_PASSWORD_MAX_LENGTH} 整数，收到: {length_text}"
                ));
            }
        }
    }
    let count = match resolve_count(rest_args) {
        Ok(count) => count,
        Err(count_err) => return Outcome::error(count_err),
    };
    // 字符类按 Go 的字面量顺序逐个解析（哪个先写错就先报哪个）
    let mut effective: Vec<Charset> = Vec::with_capacity(5);
    for (chars, flag_name) in [
        ("abcdefghijklmnopqrstuvwxyz", "--lower"),
        ("ABCDEFGHIJKLMNOPQRSTUVWXYZ", "--upper"),
        ("0123456789", "--digit"),
        ("!@#$%^&*()-_=+[]{}<>?,.", "--symbol"),
    ] {
        match random_bool_flag(rest_args, flag_name, true) {
            Ok(on) => effective.push(Charset { chars, on }),
            Err(flag_err) => return Outcome::error(flag_err),
        }
    }
    // --charset：自定义字符集——当作第五个字符类，同样保底 1 字符
    let custom_text = charset_flag_value(rest_args);
    if let Some(custom_charset) = custom_text.as_deref() {
        if custom_charset.is_empty() {
            return Outcome::error(format!(
                "--charset 需要非空的字符集（合法 UTF-8），收到: {}",
                gotext::quote(custom_charset)
            ));
        }
        effective.push(Charset {
            chars: custom_charset,
            on: true,
        });
    }
    let pool = charset_pool(&effective);
    if pool.is_empty() {
        return Outcome::error(
            "至少启用一个字符类（--lower/--upper/--digit/--symbol 不能全部为 false），或用 --charset 指定自定义字符集",
        );
    }
    let mut lines: Vec<String> = Vec::with_capacity(count as usize);
    for _ in 0..count {
        lines.push(generate_password(length, &effective, &pool));
    }
    Outcome::text(lines.join("\n"))
}

/// 保底每类 1 字符 + 随机填充 + Fisher-Yates 洗牌
fn generate_password(length: i64, charsets: &[Charset], pool: &str) -> String {
    let mut runes: Vec<char> = Vec::with_capacity(length as usize);
    for charset in charsets.iter().filter(|charset| charset.on) {
        runes.push(random_rune(charset.chars));
    }
    while runes.len() < length as usize {
        runes.push(random_rune(pool));
    }
    for idx in (1..runes.len()).rev() {
        let swap_idx = random_below(idx as u64 + 1) as usize;
        runes.swap(idx, swap_idx);
    }
    runes.truncate(length as usize);
    runes.into_iter().collect()
}

/// 从字符集里取一个随机字符（按 rune 取：自定义字符集可以含非 ASCII 字符）
fn random_rune(chars: &str) -> char {
    let candidates: Vec<char> = chars.chars().collect();
    let pick_idx = random_below(candidates.len() as u64) as usize;
    candidates[pick_idx]
}

/// 均匀的 `[0, bound)` 随机数（拒绝采样防模偏）
fn random_below(bound: u64) -> u64 {
    let mut rng = rand::rng();
    // 可被 bound 整除的区间上限；落在区间外的样本丢弃
    let zone = u64::MAX - (u64::MAX % bound);
    loop {
        let value = rng.next_u64();
        if value < zone {
            return value % bound;
        }
    }
}

/// 生成 UUID v4：stdout 纯文本（count>1 逐行）
fn uuid(rest_args: &[String]) -> Outcome {
    let count = match resolve_count(rest_args) {
        Ok(count) => count,
        Err(count_err) => return Outcome::error(count_err),
    };
    let upper = match random_bool_flag(rest_args, "--upper", false) {
        Ok(upper) => upper,
        Err(flag_err) => return Outcome::error(flag_err),
    };
    let no_dash = match random_bool_flag(rest_args, "--no-dash", false) {
        Ok(no_dash) => no_dash,
        Err(flag_err) => return Outcome::error(flag_err),
    };
    let mut lines: Vec<String> = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let mut id = generate_uuid();
        if no_dash {
            id = id.replace('-', "");
        }
        if upper {
            id = id.to_uppercase();
        }
        lines.push(id);
    }
    Outcome::text(lines.join("\n"))
}

/// v4：16 随机字节 + version/variant 位
fn generate_uuid() -> String {
    let mut bytes_raw = [0u8; UUID_BYTES];
    rand::rng().fill_bytes(&mut bytes_raw);
    bytes_raw[6] = (bytes_raw[6] & 0x0f) | 0x40;
    bytes_raw[8] = (bytes_raw[8] & 0x3f) | 0x80;
    let mut out = String::with_capacity(36);
    for (byte_idx, byte) in bytes_raw.iter().enumerate() {
        if matches!(byte_idx, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn stdout_text(outcome: &Outcome) -> String {
        String::from_utf8(outcome.stdout.clone()).expect("stdout 是合法 UTF-8")
    }

    fn quiet_hooks() -> Hooks {
        Hooks {
            log: std::sync::Arc::new(|_: &crate::contract::LogLine| {}),
            read_stdin: Box::new(|| Ok(Vec::new())),
        }
    }

    /// 输出与输入是同一个文件（数据文件或密钥文件）：拒绝，源文件原封不动。
    /// 数据先整个读进内存再往输出写——同一个路径的话源文件就被密文盖掉了
    #[test]
    fn output_on_top_of_an_input_is_refused() {
        let dir = std::env::temp_dir().join(format!("zpack-crypto-shadow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let text_of = |name: &str| dir.join(name).to_str().unwrap().to_owned();
        let generated = gen_key(&owned(&["--bits", "1024", "--output", &text_of("kp")]));
        assert_eq!(generated.exit_code, 0, "{}", stdout_text(&generated));
        let source = text_of("secret.txt");
        let public_key = text_of("kp_public.pem");
        let private_key = text_of("kp_private.pem");
        std::fs::write(&source, b"top secret").unwrap();

        // 输出 = 输入文件
        let mut hooks = quiet_hooks();
        let refused = encrypt(
            &owned(&[
                "--key-file",
                &public_key,
                "--file",
                &source,
                "--output",
                &source,
            ]),
            &mut hooks,
        );
        assert_eq!(
            refused.stdout,
            Outcome::error(format!(
                "输出文件不能是输入文件本身: {source}——写出去会把它盖掉，换一个输出路径"
            ))
            .stdout
        );
        assert_eq!(
            std::fs::read(&source).unwrap(),
            b"top secret",
            "源文件原封不动"
        );

        // 输出 = 密钥文件
        let refused = encrypt(
            &owned(&[
                "--key-file",
                &public_key,
                "--file",
                &source,
                "--output",
                &public_key,
            ]),
            &mut hooks,
        );
        assert_eq!(
            refused.stdout,
            Outcome::error(format!(
                "输出文件不能是密钥文件本身: {public_key}——写出去会把它盖掉，换一个输出路径"
            ))
            .stdout
        );
        assert!(
            std::fs::read_to_string(&public_key)
                .unwrap()
                .starts_with("-----BEGIN")
        );

        // 解密同理；写法不同但指向同一个文件（中间多一层 `.`）也算同一个
        let odd_spelling = format!("{}/./secret.txt", dir.to_str().unwrap());
        let refused = decrypt(
            &owned(&[
                "--key-file",
                &private_key,
                "--file",
                &source,
                "--output",
                &odd_spelling,
            ]),
            &mut hooks,
        );
        assert_eq!(
            refused.stdout,
            Outcome::error(format!(
                "输出文件不能是输入文件本身: {odd_spelling}——写出去会把它盖掉，换一个输出路径"
            ))
            .stdout
        );

        // 不是同一个文件：照常
        let ciphertext = text_of("secret.enc");
        let written = encrypt(
            &owned(&[
                "--key-file",
                &public_key,
                "--file",
                &source,
                "--output",
                &ciphertext,
            ]),
            &mut hooks,
        );
        assert_eq!(written.exit_code, 0, "{}", stdout_text(&written));
        assert_eq!(std::fs::read(&source).unwrap(), b"top secret");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 参数校验的文案与 Go 一致（含 Sscanf 前缀语义）
    #[test]
    fn password_argument_errors() {
        assert_eq!(
            password(&owned(&["--length", "3"])).stdout,
            Outcome::error("--length 需要 4-128 整数，收到: 3").stdout
        );
        assert_eq!(
            password(&owned(&["--count", "101"])).stdout,
            Outcome::error("--count 需要 1-100 整数，收到: 101").stdout
        );
        assert_eq!(
            password(&owned(&["--upper", "maybe"])).stdout,
            Outcome::error("--upper 需要 true/false，收到: maybe").stdout
        );
        assert_eq!(
            password(&owned(&["--lower", "false", "--upper=false", "--digit", "0", "--symbol=no"])).stdout,
            Outcome::error("至少启用一个字符类（--lower/--upper/--digit/--symbol 不能全部为 false），或用 --charset 指定自定义字符集").stdout
        );
        assert_eq!(
            password(&owned(&["--charset="])).stdout,
            Outcome::error("--charset 需要非空的字符集（合法 UTF-8），收到: \"\"").stdout
        );
        // 字符类的报错顺序：lower → upper → digit → symbol
        assert_eq!(
            password(&owned(&["--symbol", "x", "--digit", "y"])).stdout,
            Outcome::error("--digit 需要 true/false，收到: y").stdout
        );
    }

    /// 生成结果：长度按 rune 计、每类保底 1 字符、自定义字符集生效
    #[test]
    fn password_generation_shape() {
        assert_eq!(
            stdout_text(&password(&owned(&[]))).trim().chars().count(),
            16
        );
        let long_text = stdout_text(&password(&owned(&["--length", "128x"])))
            .trim()
            .to_string();
        assert_eq!(long_text.chars().count(), 128);
        // 四类全关 + 自定义字符集：全部字符来自该集合
        let custom_text = stdout_text(&password(&owned(&[
            "--lower",
            "false",
            "--upper",
            "false",
            "--digit",
            "false",
            "--symbol",
            "false",
            "--charset",
            "中文abc",
        ])))
        .trim()
        .to_string();
        assert_eq!(custom_text.chars().count(), 16);
        assert!(
            custom_text
                .chars()
                .all(|character| "中文abc".contains(character))
        );
        // digit 关闭 → 不含数字
        let no_digit_text = stdout_text(&password(&owned(&["--digit", "false"])))
            .trim()
            .to_string();
        assert!(
            !no_digit_text
                .chars()
                .any(|character| character.is_ascii_digit())
        );
        // count 条：逐行
        let three_lines = stdout_text(&password(&owned(&["--count", "3"])))
            .trim()
            .lines()
            .count();
        assert_eq!(three_lines, 3);
    }

    /// UUID：v4 的 version / variant 位、--no-dash、--upper
    #[test]
    fn uuid_shape() {
        let id = stdout_text(&uuid(&owned(&[]))).trim().to_string();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
        assert_eq!(id.matches('-').count(), 4);
        let compact_text = stdout_text(&uuid(&owned(&["--no-dash", "--count", "2"])))
            .trim()
            .to_string();
        assert!(
            compact_text
                .lines()
                .all(|line| line.len() == 32 && !line.contains('-'))
        );
        let upper_text = stdout_text(&uuid(&owned(&["--upper"]))).trim().to_string();
        assert_eq!(upper_text, upper_text.to_uppercase());
        assert_eq!(
            uuid(&owned(&["--count", "0"])).stdout,
            Outcome::error("--count 需要 1-100 整数，收到: 0").stdout
        );
        assert_eq!(
            uuid(&owned(&["--upper", "nope"])).stdout,
            Outcome::error("--upper 需要 true/false，收到: nope").stdout
        );
    }

    /// 旗标解析的边角
    #[test]
    fn flag_helpers() {
        assert_eq!(
            charset_flag_value(&owned(&["--charset=abc", "--charset", "xyz"])),
            Some("abc".to_string())
        );
        assert_eq!(
            charset_flag_value(&owned(&["--charset", "xyz"])),
            Some("xyz".to_string())
        );
        assert_eq!(charset_flag_value(&owned(&["--charset"])), None);
        let mut hooks = Hooks {
            log: std::sync::Arc::new(|_| {}),
            read_stdin: Box::new(|| Ok(b"from-stdin".to_vec())),
        };
        let positional = resolve_data(
            &owned(&["--key-file", "k.pem", "--bits", "abc", "hello"]),
            &mut hooks,
        )
        .unwrap();
        assert_eq!(positional, b"hello");
        let from_stdin = resolve_data(&owned(&["--key", "k"]), &mut hooks).unwrap();
        assert_eq!(from_stdin, b"from-stdin");
        assert_eq!(
            resolve_key(&owned(&["--key-file"])),
            Err("--key-file 缺少值".to_string())
        );
        assert_eq!(gen_key(&owned(&["--bits", "512"])).exit_code, 1);
        assert!(
            stdout_text(&gen_key(&owned(&["--bits", "512"]))).contains("512-bit keys are insecure")
        );
        assert_eq!(
            gen_key(&owned(&["--bits", "0"])).stdout,
            Outcome::error("--bits 需要 512-4096 的 256 倍数整数，收到: 0").stdout
        );
    }

    /// 密钥落盘：文件权限、已存在即拒绝
    #[cfg(unix)]
    #[test]
    fn genkey_writes_files() {
        let work_dir = std::env::temp_dir().join(format!("zpack-crypto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work_dir);
        std::fs::create_dir_all(&work_dir).unwrap();
        let prefix = work_dir.join("key").to_str().unwrap().to_string();
        let outcome = gen_key(&owned(&["--bits", "1024", "--output", &prefix]));
        assert_eq!(outcome.exit_code, 0, "{}", stdout_text(&outcome));
        use std::os::unix::fs::PermissionsExt;
        let private_mode = std::fs::metadata(format!("{prefix}_private.pem"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let public_mode = std::fs::metadata(format!("{prefix}_public.pem"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(private_mode, 0o600);
        assert_eq!(public_mode, 0o644);
        let again = gen_key(&owned(&["--bits", "1024", "--output", &prefix]));
        assert_eq!(
            again.stdout,
            Outcome::error(format!("密钥文件已存在: {prefix}_private.pem")).stdout
        );
        let _ = std::fs::remove_dir_all(&work_dir);
    }
}
