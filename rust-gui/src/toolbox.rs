//! 工具箱页共用的那一半：一条短命令的结果怎么读、怎么发。加密 / 解密 / 生成密钥 / Base64 /
//! 文件哈希 / 随机生成六页都从这里发命令——不进看板、没有进度，结果直接回到页面上。
//!
//! 文本态（stdout 是纯文本）与文件态（stdout 是信封）各一套读法。`hash --expect` 不匹配是
//! 判定类的「操作完成、结论为否」：信封带完整结果，照常读，判定跟着带回。

pub mod base64;
pub mod cipher;
pub mod hash;
pub mod keys;
pub mod random;

pub use base64::Base64State;
pub use cipher::CipherState;
pub use hash::HashState;
pub use keys::KeysState;
pub use random::RandomState;

use crate::engine::Reply;
use crate::format::human_size;
use crate::tasks;

/// 引擎没说原因、或信封读不出来时的兜底
const FAILED: &str = "命令执行失败";

/// 哈希信封里有一项读不出路径或哈希
const HASH_UNREADABLE: &str = "哈希结果解析失败";

/// 成功了信封里却没有产物
const NO_OUTPUT: &str = "引擎没有报告输出文件";

/// 文件态的一条结果：产物与附言，或者失败原因
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ToolResult {
    /// 产物：输出文件；生成密钥时是私钥文件
    pub output: String,
    /// 附言：产物的体积；生成密钥时是公钥文件
    pub extra: String,
    /// 失败原因；空串 = 成功
    pub error: String,
}

impl ToolResult {
    /// 一条失败的结果
    pub(crate) fn failed(error: String) -> Self {
        ToolResult {
            output: String::new(),
            extra: String::new(),
            error,
        }
    }

    /// 结果行的正文：产物，附言有就跟着
    pub(crate) fn summary(&self) -> String {
        if self.extra.is_empty() {
            self.output.clone()
        } else {
            format!("{}  ·  {}", self.output, self.extra)
        }
    }
}

/// 一条命令的结果 → 文件态结果。没跑起来、引擎报错都是失败（原因照搬，一句没留时兜底）；
/// 成功按信封读产物与体积，生成密钥（信封带 private_key）两把钥匙都报给用户
pub(crate) fn tool_result_of(outcome: Result<&Reply, &str>) -> ToolResult {
    let reply = match outcome {
        Err(reason) => return ToolResult::failed(reason_or_default(reason)),
        Ok(reply) if !reply.is_ok() => {
            return ToolResult::failed(
                reply
                    .error_info
                    .clone()
                    .unwrap_or_else(|| FAILED.to_owned()),
            );
        }
        Ok(reply) => reply,
    };
    let private_key = reply.data_str("private_key").unwrap_or_default();
    if !private_key.is_empty() {
        return ToolResult {
            output: private_key,
            extra: reply.data_str("public_key").unwrap_or_default(),
            error: String::new(),
        };
    }
    // 成功了却读不出产物（不该发生）：当失败说清楚，免得结果行是半截话
    let Some(output) = reply.data_str("output").filter(|output| !output.is_empty()) else {
        return ToolResult::failed(NO_OUTPUT.to_owned());
    };
    let size = reply.data_u64("size_bytes").unwrap_or(0);
    ToolResult {
        extra: if size > 0 {
            human_size(size)
        } else {
            String::new()
        },
        output,
        error: String::new(),
    }
}

/// 一条命令的结果 → 文本态结果：stdout 去掉引擎补的末尾换行。没跑起来、引擎报错都是失败
pub(crate) fn text_of(outcome: Result<&Reply, &str>) -> Result<String, String> {
    let reply = match outcome {
        Err(reason) => return Err(reason_or_default(reason)),
        Ok(reply) if !reply.is_ok() => {
            return Err(reply
                .error_info
                .clone()
                .unwrap_or_else(|| FAILED.to_owned()));
        }
        Ok(reply) => reply,
    };
    Ok(reply
        .stdout
        .as_deref()
        .unwrap_or_default()
        .trim_end_matches('\n')
        .to_owned())
}

/// 一个文件的哈希
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HashEntry {
    /// 文件的完整路径
    pub path: String,
    pub size: u64,
    /// 十六进制小写
    pub hash: String,
}

/// `hash` 命令读出来的结果
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Hashes {
    /// 每个文件的哈希
    pub entries: Vec<HashEntry>,
    /// `--expect` 的判定；没带期望值是 None
    pub matched: Option<bool>,
}

/// 一条命令的结果 → 哈希结果。没跑起来、引擎报错、一个文件都没有都是失败（原因照搬）；
/// 判定类失败（不匹配）照常带回结果
///
/// 信封有两种形态：只计算时是一串文件（`files`）；带了 `--expect` 是单个文件——路径、哈希与
/// 判定直接摆在 data 里，没有 `files`。（Go 版的哈希页只认 `files`：填了期望值一律显示
/// 「命令执行失败」，校验功能从没生效过。）
pub(crate) fn hashes_of(outcome: Result<&Reply, &str>) -> Result<Hashes, String> {
    let reply = match outcome {
        Err(reason) => return Err(reason_or_default(reason)),
        Ok(reply) => reply,
    };
    let failed = || {
        Err(reply
            .error_info
            .clone()
            .filter(|reason| !reason.is_empty())
            .unwrap_or_else(|| FAILED.to_owned()))
    };
    let Some(data) = reply.data_value() else {
        return failed();
    };
    let entries = match data.get("files") {
        Some(files) => {
            let Some(files) = files.as_array() else {
                return failed();
            };
            let mut entries = Vec::with_capacity(files.len());
            for file in files {
                entries.push(entry_of(file).ok_or_else(|| HASH_UNREADABLE.to_owned())?);
            }
            entries
        }
        // 带了期望值：单个文件，字段直接摆在 data 里
        None => {
            let Some(entry) = entry_of(&data) else {
                return failed();
            };
            vec![entry]
        }
    };
    if entries.is_empty() {
        return failed();
    }
    Ok(Hashes {
        entries,
        matched: data.get("is_match").and_then(|matched| matched.as_bool()),
    })
}

/// 信封里一个文件的路径、体积、哈希；缺路径或哈希是 None
fn entry_of(file: &serde_json::Value) -> Option<HashEntry> {
    let path = file.get("path")?.as_str()?;
    let hash = file.get("hash")?.as_str()?;
    Some(HashEntry {
        path: path.to_owned(),
        size: file
            .get("size_bytes")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        hash: hash.to_owned(),
    })
}

/// 跑一条文件态的短命令，结果回到页面上（[`tool_result_of`]）。只能在界面线程上调
pub(crate) fn run_tool(args: Vec<String>, done: impl FnOnce(ToolResult) + 'static) {
    tasks::run_brief(args, None, move |outcome| {
        done(tool_result_of(outcome.as_ref().map_err(String::as_str)));
    });
}

/// 跑一条文本态的短命令，结果回到页面上（[`text_of`]）。`input` 喂给引擎的标准输入——
/// 文本内容一律走 stdin 而不是 argv：引擎把首个不以「-」开头的参数当文本，明文以「-」开头时
/// 会被当成旗标跳过；argv 另有平台长度上限。只能在界面线程上调
pub(crate) fn run_text(
    args: Vec<String>,
    input: Option<Vec<u8>>,
    done: impl FnOnce(Result<String, String>) + 'static,
) {
    tasks::run_brief(args, input, move |outcome| {
        done(text_of(outcome.as_ref().map_err(String::as_str)));
    });
}

/// 跑一条 `hash` 命令，结果回到页面上（[`hashes_of`]）。只能在界面线程上调
pub(crate) fn run_hashes(args: Vec<String>, done: impl FnOnce(Result<Hashes, String>) + 'static) {
    tasks::run_brief(args, None, move |outcome| {
        done(hashes_of(outcome.as_ref().map_err(String::as_str)));
    });
}

/// 一条命令没成的原因：没跑起来、引擎报错都算（原因照搬，一句没留时兜底）；成了是 None
pub(crate) fn failure_of(outcome: Result<&Reply, &str>) -> Option<String> {
    match outcome {
        Err(reason) => Some(reason_or_default(reason)),
        Ok(reply) if !reply.is_ok() => Some(
            reply
                .error_info
                .clone()
                .unwrap_or_else(|| FAILED.to_owned()),
        ),
        Ok(_) => None,
    }
}

/// 命令没跑起来的原因；一句都没留时兜底
fn reason_or_default(reason: &str) -> String {
    if reason.is_empty() {
        FAILED.to_owned()
    } else {
        reason.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一条结果：退出码与信封里的两段
    fn reply(exit_code: i32, data: Option<&str>, error_info: Option<&str>) -> Reply {
        Reply {
            exit_code,
            data: data.map(str::to_owned),
            error_info: error_info.map(str::to_owned),
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        }
    }

    /// 带纯文本输出的一条结果
    fn text_reply(exit_code: i32, stdout: &str) -> Reply {
        Reply {
            stdout: Some(stdout.to_owned()),
            ..reply(exit_code, None, None)
        }
    }

    /// 文件态：产物带着体积；没有体积就不带附言
    #[test]
    fn file_result_reads_output_and_size() {
        let encrypted = tool_result_of(Ok(&reply(
            0,
            Some(r#"{"output":"a.enc","size_bytes":344}"#),
            None,
        )));
        assert_eq!(encrypted.error, "");
        assert_eq!(encrypted.summary(), "a.enc  ·  344B");

        let bare = tool_result_of(Ok(&reply(
            0,
            Some(r#"{"output":"a.dec","size_bytes":0}"#),
            None,
        )));
        assert_eq!(bare.summary(), "a.dec");
    }

    /// 生成密钥：两把钥匙都报——私钥是产物，公钥是附言
    #[test]
    fn key_pair_reports_both_files() {
        let keys = tool_result_of(Ok(&reply(
            0,
            Some(r#"{"bits":2048,"public_key":"/k/public.pem","private_key":"/k/private.pem"}"#),
            None,
        )));
        assert_eq!(keys.output, "/k/private.pem");
        assert_eq!(keys.extra, "/k/public.pem");
        assert_eq!(keys.summary(), "/k/private.pem  ·  /k/public.pem");
    }

    /// 文件态失败：引擎的原因照搬；没跑起来、一句没留、成功却没有产物各有兜底
    #[test]
    fn file_failures_keep_the_engine_reason() {
        let rejected = tool_result_of(Ok(&reply(
            1,
            None,
            Some("无法解析公钥: 无法识别的公钥格式（需要 PEM 或 Base64 编码 PEM）"),
        )));
        assert_eq!(
            rejected.error,
            "无法解析公钥: 无法识别的公钥格式（需要 PEM 或 Base64 编码 PEM）"
        );
        assert_eq!(rejected.summary(), "");

        assert_eq!(
            tool_result_of(Err("未找到 zpack 引擎")).error,
            "未找到 zpack 引擎"
        );
        assert_eq!(tool_result_of(Err("")).error, "命令执行失败");
        assert_eq!(
            tool_result_of(Ok(&reply(1, None, None))).error,
            "命令执行失败"
        );
        assert_eq!(
            tool_result_of(Ok(&reply(0, None, None))).error,
            "引擎没有报告输出文件"
        );
        assert_eq!(
            tool_result_of(Ok(&reply(0, Some(r#"{"output":""}"#), None))).error,
            "引擎没有报告输出文件"
        );
    }

    /// 文本态：去掉引擎补的末尾换行，中间与开头的换行不动；没有输出是空串
    #[test]
    fn text_result_trims_the_final_newline_only() {
        assert_eq!(
            text_of(Ok(&text_reply(0, "aGVsbG8=\n"))),
            Ok("aGVsbG8=".to_owned())
        );
        assert_eq!(
            text_of(Ok(&text_reply(0, "一\n二\n\n"))),
            Ok("一\n二".to_owned())
        );
        assert_eq!(text_of(Ok(&text_reply(0, "  x\n"))), Ok("  x".to_owned()));
        assert_eq!(text_of(Ok(&text_reply(0, ""))), Ok(String::new()));
    }

    /// 文本态失败：信封里的原因；信封之外的原因是 stderr 的第一行（引擎接线已经取好）
    #[test]
    fn text_failures_carry_the_reason() {
        assert_eq!(
            text_of(Ok(&reply(
                1,
                None,
                Some("无效的 Base64 输入: illegal base64 data at input byte 3")
            ))),
            Err("无效的 Base64 输入: illegal base64 data at input byte 3".to_owned())
        );
        assert_eq!(
            text_of(Err("起不了引擎 /x/zpack：拒绝访问")),
            Err("起不了引擎 /x/zpack：拒绝访问".to_owned())
        );
        assert_eq!(text_of(Err("")), Err("命令执行失败".to_owned()));
        assert_eq!(
            text_of(Ok(&reply(3, None, None))),
            Err("命令执行失败".to_owned())
        );
    }

    /// 没成的原因：引擎的原因照搬；没跑起来、一句没留有兜底；成了是 None
    #[test]
    fn failures_carry_the_reason_and_success_is_none() {
        assert_eq!(
            failure_of(Ok(&reply(
                1,
                None,
                Some("按优先级试过 2 个引擎都没转成：…")
            ))),
            Some("按优先级试过 2 个引擎都没转成：…".to_owned())
        );
        assert_eq!(failure_of(Err("")), Some("命令执行失败".to_owned()));
        assert_eq!(
            failure_of(Ok(&reply(3, None, None))),
            Some("命令执行失败".to_owned())
        );
        assert_eq!(failure_of(Ok(&reply(0, Some("{}"), None))), None);
    }

    /// 哈希：每个文件的路径、体积、哈希；不带期望值时没有判定
    #[test]
    fn hashes_list_every_file() {
        let hashes = hashes_of(Ok(&reply(
            0,
            Some(
                r#"{"algorithm":"sha256","files":[{"path":"/a.txt","size_bytes":12,"hash":"fa26"},{"path":"/b.txt","size_bytes":12,"hash":"f957"}]}"#,
            ),
            None,
        )))
        .expect("读得出");
        assert_eq!(
            hashes.entries,
            vec![
                HashEntry {
                    path: "/a.txt".to_owned(),
                    size: 12,
                    hash: "fa26".to_owned()
                },
                HashEntry {
                    path: "/b.txt".to_owned(),
                    size: 12,
                    hash: "f957".to_owned()
                }
            ]
        );
        assert_eq!(hashes.matched, None);
    }

    /// 期望值：信封里没有 `files`，单个文件的路径、哈希与判定直接摆在 data 里；匹配与不匹配
    /// 都带回结果，不匹配的退出码是 1（判定类的「结论为否」）
    #[test]
    fn expected_value_comes_back_as_a_verdict() {
        let matched = hashes_of(Ok(&reply(
            0,
            Some(r#"{"is_match":true,"algorithm":"sha1","path":"/a.txt","size_bytes":12,"hash":"e194","expected":"e194"}"#),
            None,
        )))
        .expect("匹配读得出");
        assert_eq!(matched.matched, Some(true));
        assert_eq!(matched.entries.len(), 1);

        let mismatched = hashes_of(Ok(&reply(
            1,
            Some(r#"{"is_match":false,"algorithm":"crc32","path":"/a.txt","size_bytes":12,"hash":"3f4e","expected":"0000"}"#),
            None,
        )))
        .expect("不匹配也读得出");
        assert_eq!(mismatched.matched, Some(false));
        assert_eq!(mismatched.entries[0].hash, "3f4e");
    }

    /// 哈希失败：引擎的原因照搬（目录、未知算法、期望值位数不对）；一个文件都没有、
    /// 信封读不出、有一项缺字段都是失败
    #[test]
    fn hash_failures_keep_the_engine_reason() {
        let verdict = "不支持对目录计算哈希: /tmp/work";
        assert_eq!(
            hashes_of(Ok(&reply(1, None, Some(verdict)))),
            Err(verdict.to_owned())
        );
        assert_eq!(
            hashes_of(Ok(&reply(1, None, None))),
            Err("命令执行失败".to_owned())
        );
        assert_eq!(
            hashes_of(Ok(&reply(
                0,
                Some(r#"{"algorithm":"md5","files":[]}"#),
                None
            ))),
            Err("命令执行失败".to_owned())
        );
        assert_eq!(
            hashes_of(Ok(&reply(0, Some(r#"{"algorithm":"md5"}"#), None))),
            Err("命令执行失败".to_owned())
        );
        assert_eq!(
            hashes_of(Ok(&reply(
                0,
                Some(r#"{"files":[{"path":"/a.txt"}]}"#),
                None
            ))),
            Err("哈希结果解析失败".to_owned())
        );
        assert_eq!(
            hashes_of(Ok(&reply(
                0,
                Some(r#"{"is_match":false,"path":"/a.txt"}"#),
                None
            ))),
            Err("命令执行失败".to_owned()),
            "两种形态都不像：没有哈希就没有结果"
        );
        assert_eq!(hashes_of(Err("")), Err("命令执行失败".to_owned()));
    }
}
